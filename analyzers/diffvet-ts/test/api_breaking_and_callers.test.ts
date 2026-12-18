import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";

import {
  PROTOCOL_VERSION,
  analyzeRequest,
  type AnalyzeRequest,
} from "../src/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PACKAGE_ROOT = path.resolve(__dirname, "..", "..");
const WORKSPACE_ROOT = path.join(PACKAGE_ROOT, "fixtures", "sample-workspace");
const ORDER_REL = "packages/core/src/order.ts";
const ORDER_ABS = path.join(WORKSPACE_ROOT, ORDER_REL);

function readBaselineOrder(): string {
  return fs.readFileSync(ORDER_ABS, "utf8");
}

function makeOrderRequest(
  afterContent: string,
  hunk: {
    oldStart: number;
    oldCount: number;
    newStart: number;
    newCount: number;
    addedLines: number[];
    removedLines: number[];
  },
  status: "modified" | "deleted" = "modified",
): AnalyzeRequest {
  const beforeContent = readBaselineOrder();
  return {
    protocol_version: PROTOCOL_VERSION,
    analyzer: "ts",
    repo_root: WORKSPACE_ROOT,
    source_label: "staged",
    options: {
      hunk_scoped: true,
      caller_impact: true,
      strict_null_checks: true,
    },
    files: [
      {
        path: ORDER_REL,
        status,
        hunks: [
          {
            hunk_id: "hunk-api-1",
            old_start: hunk.oldStart,
            old_count: hunk.oldCount,
            new_start: hunk.newStart,
            new_count: hunk.newCount,
            added_lines: hunk.addedLines,
            removed_lines: hunk.removedLines,
          },
        ],
        before_content: beforeContent,
        after_content: status === "deleted" ? null : afterContent,
      },
    ],
  };
}

describe("Breaking exported API contract detection & multi-package caller impact", () => {
  it("flags added required parameter on exported function with cross-package callers without mutating disk", () => {
    const before = readBaselineOrder();
    const after = before.replace(
      "export async function createOrder(input: OrderInput, dryRun = false): Promise<string> {",
      "export async function createOrder(input: OrderInput, tenantId: string, dryRun = false): Promise<string> {",
    );
    assert.notEqual(before, after);

    const result = analyzeRequest(
      makeOrderRequest(after, {
        oldStart: 14,
        oldCount: 4,
        newStart: 14,
        newCount: 4,
        addedLines: [15],
        removedLines: [15],
      }),
    );

    // Ensure disk was never mutated by the overlay host
    assert.equal(fs.readFileSync(ORDER_ABS, "utf8"), before);

    const breaking = result.findings.find(
      (f) => f.rule_id === "ts.api-breaking-change" && f.symbol === "createOrder",
    );
    assert.ok(breaking, `expected ts.api-breaking-change for createOrder, got: ${JSON.stringify(result.findings)}`);
    assert.equal(breaking.severity, "error");
    assert.equal(breaking.category, "contract");
    assert.equal(breaking.hunk_id, "hunk-api-1");
    assert.ok(breaking.remediation_hint.length > 0);
    assert.match(breaking.explanation, /Required parameter count increased/);

    const meta = result.metadata.find(
      (m) => m.kind === "public_api_impact" && m.symbol === "createOrder",
    );
    assert.ok(meta, `expected public_api_impact metadata for createOrder`);
    assert.equal(meta.breaking, true);
    assert.ok((meta.caller_count ?? 0) >= 2, `expected >= 2 callers, got ${meta.caller_count}`);
    const callers = meta.callers ?? [];
    assert.ok(
      callers.some((c) => c.startsWith("packages/core/src/internalConsumer.ts:L")),
      `expected same-package caller in internalConsumer.ts, got ${JSON.stringify(callers)}`,
    );
    assert.ok(
      callers.some((c) => c.startsWith("packages/app/src/checkout.ts:L")),
      `expected cross-package caller in checkout.ts via barrel re-export, got ${JSON.stringify(callers)}`,
    );
    const affectedPkgs = meta.attributes?.["affected_packages"] as string[] | undefined;
    assert.ok(
      affectedPkgs?.includes("@sample/app"),
      `expected @sample/app in affected_packages, got ${JSON.stringify(affectedPkgs)}`,
    );
  });

  it("flags narrowed class method visibility and finds cross-package callers", () => {
    const before = readBaselineOrder();
    const after = before.replace(
      "  public formatLabel(id: string): string {",
      "  private formatLabel(id: string): string {",
    );

    const result = analyzeRequest(
      makeOrderRequest(after, {
        oldStart: 23,
        oldCount: 5,
        newStart: 23,
        newCount: 5,
        addedLines: [25],
        removedLines: [25],
      }),
    );

    const breaking = result.findings.find(
      (f) => f.rule_id === "ts.api-breaking-change" && f.symbol === "OrderService.formatLabel",
    );
    assert.ok(breaking, `expected visibility narrowing finding, got ${JSON.stringify(result.findings)}`);
    assert.equal(breaking.category, "contract");
    assert.match(breaking.title, /Narrowed visibility/);

    const meta = result.metadata.find(
      (m) => m.kind === "public_api_impact" && m.symbol === "OrderService.formatLabel",
    );
    assert.ok(meta);
    assert.ok(
      (meta.callers ?? []).some((c) => c.startsWith("packages/app/src/reporting.ts:L")),
      `expected caller in reporting.ts, got ${JSON.stringify(meta.callers)}`,
    );
    assert.ok(
      (meta.callers ?? []).some((c) => c.startsWith("packages/core/src/internalConsumer.ts:L")),
      `expected caller in internalConsumer.ts, got ${JSON.stringify(meta.callers)}`,
    );
  });

  it("flags breaking interface, enum, and type alias changes with caller metadata", () => {
    const before = readBaselineOrder();
    const after = before
      .replace('  Submitted = "submitted",', '  Submitted = "SUBMITTED",')
      .replace('export type Currency = "USD" | "EUR" | "GBP";', 'export type Currency = "USD" | "EUR";')
      .replace("  currency?: Currency;", "  currency?: Currency;\n  tenantId: string;");

    const result = analyzeRequest(
      makeOrderRequest(after, {
        oldStart: 1,
        oldCount: 15,
        newStart: 1,
        newCount: 16,
        addedLines: [3, 7, 13],
        removedLines: [3, 7],
      }),
    );

    const symbols = new Set(
      result.findings
        .filter((f) => f.rule_id === "ts.api-breaking-change")
        .map((f) => f.symbol),
    );
    assert.ok(symbols.has("OrderStatus.Submitted"), `expected enum value break in ${[...symbols]}`);
    assert.ok(symbols.has("Currency"), `expected union type alias break in ${[...symbols]}`);
    assert.ok(symbols.has("OrderInput.tenantId"), `expected required interface prop break in ${[...symbols]}`);

    const enumMeta = result.metadata.find((m) => m.symbol === "OrderStatus.Submitted");
    assert.ok(enumMeta && (enumMeta.caller_count ?? 0) >= 2);
    assert.ok((enumMeta.callers ?? []).some((c) => c.startsWith("packages/app/src/checkout.ts:L")));
    assert.ok((enumMeta.callers ?? []).some((c) => c.startsWith("packages/app/src/reporting.ts:L")));

    const ifaceMeta = result.metadata.find((m) => m.symbol === "OrderInput.tenantId");
    assert.ok(ifaceMeta && (ifaceMeta.caller_count ?? 0) >= 2);
  });

  it("flags removed exports and deleted files cleanly", () => {
    const result = analyzeRequest(
      makeOrderRequest(
        "",
        {
          oldStart: 1,
          oldCount: 38,
          newStart: 0,
          newCount: 0,
          addedLines: [],
          removedLines: [1, 15, 20],
        },
        "deleted",
      ),
    );

    const removedSymbols = new Set(
      result.findings
        .filter((f) => f.rule_id === "ts.api-breaking-change")
        .map((f) => f.symbol),
    );
    assert.ok(removedSymbols.has("createOrder"));
    assert.ok(removedSymbols.has("OrderService"));
    assert.ok(removedSymbols.has("OrderStatus"));
    assert.ok(removedSymbols.has("OrderInput"));
  });

  it("stays silent on non-breaking optional additions and formatting-only edits", () => {
    const before = readBaselineOrder();
    const after = before
      .replace(
        "  currency?: Currency;",
        "  currency?: Currency;\n  note?: string;",
      )
      .replace(
        "export async function createOrder(input: OrderInput, dryRun = false): Promise<string> {",
        "export async function createOrder(\n  input: OrderInput,\n  dryRun = false,\n  traceId?: string,\n): Promise<string> {",
      )
      .replace(
        "  const prefix = dryRun ? \"dry\" : \"ord\";",
        "  const prefix = dryRun ? \"dry\" : (traceId ?? \"ord\");",
      );

    const result = analyzeRequest(
      makeOrderRequest(after, {
        oldStart: 9,
        oldCount: 10,
        newStart: 9,
        newCount: 14,
        addedLines: [13, 16, 17, 18, 19, 20, 21],
        removedLines: [15, 16],
      }),
    );

    const breaking = result.findings.filter((f) => f.rule_id === "ts.api-breaking-change");
    assert.equal(breaking.length, 0, `unexpected breaking findings: ${JSON.stringify(breaking)}`);
  });

  it("flags return type widening, parameter type incompatibility, and class abstract/constructor breaks", () => {
    const before = readBaselineOrder();
    const after = before
      .replace(
        "export class OrderService {",
        "export abstract class OrderService {",
      )
      .replace(
        "export function formatOrderSummary(\n  orderId: string,\n  customer: { name: string } | undefined,\n): string {",
        "export function formatOrderSummary(\n  orderId: number,\n  customer: { name: string } | undefined,\n): string | undefined {",
      );

    const result = analyzeRequest(
      makeOrderRequest(after, {
        oldStart: 19,
        oldCount: 19,
        newStart: 19,
        newCount: 19,
        addedLines: [20, 30, 31, 32, 33],
        removedLines: [20, 30, 31, 32, 33],
      }),
    );

    const abstractBreak = result.findings.find(
      (f) => f.rule_id === "ts.api-breaking-change" && f.symbol === "OrderService",
    );
    assert.ok(abstractBreak, `expected class_made_abstract finding, got ${JSON.stringify(result.findings)}`);
    assert.match(abstractBreak.title, /abstract/);

    const fnBreak = result.findings.find(
      (f) => f.rule_id === "ts.api-breaking-change" && f.symbol === "formatOrderSummary",
    );
    assert.ok(fnBreak, `expected formatOrderSummary signature break, got ${JSON.stringify(result.findings)}`);
    assert.match(fnBreak.explanation, /Parameter `orderId` type changed incompatibly/);
  });

  it("identifies a leading inserted required parameter accurately and detects shorthand callers", () => {
    const before = readBaselineOrder();
    const after = before.replace(
      "export async function createOrder(input: OrderInput, dryRun = false): Promise<string> {",
      "export async function createOrder(tenantId: string, input: OrderInput, dryRun = false): Promise<string> {",
    );
    const shorthandCaller = [
      'import { createOrder } from "./order.js";',
      "export const apiBag = { createOrder };",
      "",
    ].join("\n");

    const req = makeOrderRequest(after, {
      oldStart: 14,
      oldCount: 4,
      newStart: 14,
      newCount: 4,
      addedLines: [15],
      removedLines: [15],
    });
    req.files?.push({
      path: "packages/core/src/shorthandCaller.ts",
      status: "added",
      hunks: [
        {
          hunk_id: "h-shorthand",
          old_start: 0,
          old_count: 0,
          new_start: 1,
          new_count: 2,
          added_lines: [1, 2],
          removed_lines: [],
        },
      ],
      before_content: null,
      after_content: shorthandCaller,
    });

    const result = analyzeRequest(req);
    const breaking = result.findings.find(
      (f) => f.rule_id === "ts.api-breaking-change" && f.symbol === "createOrder",
    );
    assert.ok(breaking);
    assert.match(breaking.explanation, /added `tenantId: string`/);

    const meta = result.metadata.find((m) => m.symbol === "createOrder");
    assert.ok(meta);
    assert.ok(
      (meta.callers ?? []).includes("packages/core/src/shorthandCaller.ts:L2"),
      `expected shorthand caller in metadata, got ${JSON.stringify(meta.callers)}`,
    );
  });

  it("handles overloaded class methods and avoids duplicating target member diffs on barrel re-exports", () => {
    const beforeOrder = [
      readBaselineOrder(),
      "export class Parser {",
      "  public parse(raw: string): number;",
      "  public parse(raw: number): string;",
      "  public parse(raw: string | number): number | string {",
      "    return typeof raw === 'string' ? raw.length : String(raw);",
      "  }",
      "}",
      "",
    ].join("\n");

    // Remove the `parse(raw: number): string` overload
    const afterOrder = [
      readBaselineOrder(),
      "export class Parser {",
      "  public parse(raw: string): number;",
      "  public parse(raw: string): number {",
      "    return raw.length;",
      "  }",
      "}",
      "",
    ].join("\n");

    const indexPath = "packages/core/src/index.ts";
    const beforeIndex = fs.readFileSync(path.join(WORKSPACE_ROOT, indexPath), "utf8");
    // Remove `formatOrderSummary` re-export while touching index.ts alongside order.ts
    const afterIndex = beforeIndex.replace("  formatOrderSummary,\n", "");

    const result = analyzeRequest({
      protocol_version: PROTOCOL_VERSION,
      analyzer: "ts",
      repo_root: WORKSPACE_ROOT,
      options: { hunk_scoped: true, caller_impact: false, strict_null_checks: true },
      files: [
        {
          path: ORDER_REL,
          status: "modified",
          hunks: [
            {
              hunk_id: "h-overload",
              old_start: 38,
              old_count: 8,
              new_start: 38,
              new_count: 7,
              added_lines: [40, 41, 42],
              removed_lines: [40, 41, 42, 43],
            },
          ],
          before_content: beforeOrder,
          after_content: afterOrder,
        },
        {
          path: indexPath,
          status: "modified",
          hunks: [
            {
              hunk_id: "h-barrel",
              old_start: 1,
              old_count: 8,
              new_start: 1,
              new_count: 7,
              added_lines: [],
              removed_lines: [5],
            },
          ],
          before_content: beforeIndex,
          after_content: afterIndex,
        },
      ],
    });

    const parserBreak = result.findings.find(
      (f) => f.rule_id === "ts.api-breaking-change" && f.symbol === "Parser.parse",
    );
    assert.ok(parserBreak, `expected overload break on Parser.parse, got ${JSON.stringify(result.findings)}`);

    const indexFindings = result.findings.filter(
      (f) => f.path === indexPath && f.rule_id === "ts.api-breaking-change",
    );
    assert.deepEqual(
      indexFindings.map((f) => f.symbol),
      ["formatOrderSummary"],
      `expected only removed re-export on index.ts, got ${JSON.stringify(indexFindings)}`,
    );
  });
});

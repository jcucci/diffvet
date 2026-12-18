import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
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

describe("Hunk-scoped semantic diagnostics & nullability hazards (ts.<TSxxxx>)", () => {
  it("reports strict-null dereference, type mismatch, and missing exhaustiveness only inside changed hunks", () => {
    const targetRel = "packages/app/src/reporting.ts";

    const beforeContent = [
      'import { OrderService, OrderStatus } from "@sample/core";',
      "",
      "// Pre-existing untouched error on line 4 (must NEVER be spammed)",
      'const preexistingBrokenCount: number = "still-broken";',
      "",
      "export function describeStatus(status: OrderStatus): string {",
      "  switch (status) {",
      "    case OrderStatus.Draft:",
      '      return "draft";',
      "    case OrderStatus.Submitted:",
      '      return "submitted";',
      "    case OrderStatus.Paid:",
      '      return "paid";',
      "  }",
      "}",
      "",
      "export function renderOrderHeader(id: string): string {",
      "  const service = new OrderService();",
      "  return service.formatLabel(id) + preexistingBrokenCount;",
      "}",
      "",
    ].join("\n");

    const afterContent = [
      'import { OrderService, OrderStatus } from "@sample/core";',
      "",
      "// Pre-existing untouched error on line 4 (must NEVER be spammed)",
      'const preexistingBrokenCount: number = "still-broken";',
      "",
      "export function describeStatus(status: OrderStatus): string {",
      "  switch (status) {",
      "    case OrderStatus.Draft:",
      '      return "draft";',
      "    case OrderStatus.Submitted:",
      '      return "submitted";',
      "  }",
      "}",
      "",
      "export function renderOrderHeader(id: string, user: { name: string } | undefined): string {",
      "  const service = new OrderService();",
      "  const total: number = id;",
      "  const label = user.name;",
      "  return service.formatLabel(label) + total + preexistingBrokenCount;",
      "}",
      "",
    ].join("\n");

    const req: AnalyzeRequest = {
      protocol_version: PROTOCOL_VERSION,
      analyzer: "ts",
      repo_root: WORKSPACE_ROOT,
      source_label: "working tree",
      options: { hunk_scoped: true, caller_impact: false, strict_null_checks: true },
      files: [
        {
          path: targetRel,
          status: "modified",
          hunks: [
            {
              hunk_id: "h-exhaust",
              old_start: 6,
              old_count: 10,
              new_start: 6,
              new_count: 8,
              added_lines: [6],
              removed_lines: [12, 13],
            },
            {
              hunk_id: "h-null-type",
              old_start: 17,
              old_count: 4,
              new_start: 15,
              new_count: 6,
              added_lines: [15, 17, 18, 19],
              removed_lines: [17, 19],
            },
          ],
          before_content: beforeContent,
          after_content: afterContent,
        },
      ],
    };

    const result = analyzeRequest(req);

    // Pre-existing untouched error on line 4 MUST NOT appear
    const line4Findings = result.findings.filter((f) => f.line_start === 4);
    assert.equal(line4Findings.length, 0, `pre-existing error leaked: ${JSON.stringify(line4Findings)}`);

    // Missing switch exhaustiveness (TS2366) on line 6
    const exhaust = result.findings.find((f) => f.rule_id === "ts.TS2366");
    assert.ok(exhaust, `expected ts.TS2366, got ${JSON.stringify(result.findings)}`);
    assert.equal(exhaust.severity, "error");
    assert.ok(exhaust.remediation_hint.length > 0);

    // Type mismatch (TS2322) on line 17
    const typeMismatch = result.findings.find(
      (f) => f.rule_id === "ts.TS2322" && f.line_start === 17,
    );
    assert.ok(typeMismatch, `expected ts.TS2322 on line 17, got ${JSON.stringify(result.findings)}`);
    assert.equal(typeMismatch.hunk_id, "h-null-type");

    // Strict null dereference (TS18048 or TS2532) on line 18
    const nullHazard = result.findings.find(
      (f) =>
        (f.rule_id === "ts.TS18048" || f.rule_id === "ts.TS2532") &&
        f.line_start === 18,
    );
    assert.ok(nullHazard, `expected strict null diagnostic on line 18, got ${JSON.stringify(result.findings)}`);
    assert.equal(nullHazard.severity, "error");
    assert.equal(nullHazard.category, "reliability");
  });
});

describe("Agent-specific semantic review smells", () => {
  it("flags ts.unsafe-type-escape for as any, as unknown as T, and nullable ! while allowing safe casts", () => {
    const targetRel = "packages/app/src/checkout.ts";
    const beforeContent = fs.readFileSync(path.join(WORKSPACE_ROOT, targetRel), "utf8");

    const afterContent = [
      'import { type OrderInput } from "@sample/core";',
      "",
      "export function parseEscapes(",
      "  raw: string,",
      "  maybeUser: { name: string } | undefined,",
      "  definiteUser: { name: string },",
      "): string {",
      "  const a = raw as any;",
      "  const b = raw as unknown as OrderInput;",
      "  const c = maybeUser!.name;",
      "  const d = (maybeUser! as any).name;",
      '  const safeConst = { mode: "fast" } as const;',
      "  const safeUnknown: unknown = raw as unknown;",
      "  const safeNonNull = definiteUser!.name;",
      "  return `${String(a)}-${b.customerId}-${c}-${String(d)}-${safeConst.mode}-${String(safeUnknown)}-${safeNonNull}`;",
      "}",
      "",
    ].join("\n");

    const result = analyzeRequest({
      protocol_version: PROTOCOL_VERSION,
      analyzer: "ts",
      repo_root: WORKSPACE_ROOT,
      options: { hunk_scoped: true, caller_impact: false, strict_null_checks: true },
      files: [
        {
          path: targetRel,
          status: "modified",
          hunks: [
            {
              hunk_id: "h-escapes",
              old_start: 1,
              old_count: 1,
              new_start: 1,
              new_count: 16,
              added_lines: [8, 9, 10, 11, 12, 13, 14, 15],
              removed_lines: [],
            },
          ],
          before_content: beforeContent,
          after_content: afterContent,
        },
      ],
    });

    const escapes = result.findings.filter((f) => f.rule_id === "ts.unsafe-type-escape");
    const lines = escapes.map((f) => f.line_start).sort((a, b) => a - b);

    assert.deepEqual(
      lines,
      [8, 9, 10, 11, 11],
      `expected unsafe-type-escape on lines 8, 9, 10, and both nested escapes on line 11; got ${JSON.stringify(escapes)}`,
    );
    for (const f of escapes) {
      assert.equal(f.category, "escape_hatch");
      assert.ok(f.remediation_hint.length > 0);
    }
  });

  it("flags ts.floating-promise via TypeChecker and stays quiet on properly handled promises", () => {
    const targetRel = "packages/app/src/checkout.ts";
    const beforeContent = fs.readFileSync(path.join(WORKSPACE_ROOT, targetRel), "utf8");

    const afterContent = [
      'import { OrderService, createOrder, type OrderInput } from "@sample/core";',
      "",
      "export async function handleOrders(input: OrderInput, flag: boolean): Promise<string> {",
      "  const service = new OrderService();",
      "  // Positive cases: floating promises",
      "  createOrder(input);",
      "  service.submitOrder('ord-1').then((ok) => console.log(ok));",
      "  if (flag) {",
      "    flag && service.submitOrder('ord-2');",
      "    createOrder(input) || 'fallback';",
      "  }",
      "  // Negative cases: properly handled or non-Promise calls",
      "  const id = await createOrder(input);",
      "  const assigned = service.submitOrder(id);",
      "  await assigned;",
      "  service.submitOrder(id).catch((err) => console.error(err));",
      "  service.submitOrder(id).then(() => {}, () => {});",
      "  void service.submitOrder(id);",
      "  service.formatLabel(id);",
      "  return createOrder(input);",
      "}",
      "",
    ].join("\n");

    const result = analyzeRequest({
      protocol_version: PROTOCOL_VERSION,
      analyzer: "ts",
      repo_root: WORKSPACE_ROOT,
      options: { hunk_scoped: true, caller_impact: false, strict_null_checks: true },
      files: [
        {
          path: targetRel,
          status: "modified",
          hunks: [
            {
              hunk_id: "h-promises",
              old_start: 1,
              old_count: 1,
              new_start: 1,
              new_count: 21,
              added_lines: [6, 7, 9, 10, 13, 14, 15, 16, 17, 18, 19, 20],
              removed_lines: [],
            },
          ],
          before_content: beforeContent,
          after_content: afterContent,
        },
      ],
    });

    const floating = result.findings.filter((f) => f.rule_id === "ts.floating-promise");
    const lines = floating.map((f) => f.line_start).sort((a, b) => a - b);

    assert.deepEqual(
      lines,
      [6, 7, 9, 10],
      `expected floating-promise strictly on lines 6, 7, 9, 10; got ${JSON.stringify(floating)}`,
    );
    for (const f of floating) {
      assert.equal(f.category, "reliability");
      assert.match(f.explanation, /Promise/);
      assert.ok(f.remediation_hint.length > 0);
    }
  });

  it("flags ts.unused-symbol for newly introduced dead imports, locals, helpers, and private members", () => {
    const targetRel = "packages/app/src/reporting.ts";
    const beforeContent = fs.readFileSync(path.join(WORKSPACE_ROOT, targetRel), "utf8");

    const afterContent = [
      'import { OrderService, OrderStatus, createOrder } from "@sample/core";',
      "",
      "function deadHelper(x: number): number {",
      "  return x * 2;",
      "}",
      "",
      "export class Reporter {",
      "  private staleCache = 0;",
      "  private usedSecret = 'ok';",
      "  public render(id: string): string {",
      "    const unusedLocal = 123;",
      "    const _intentionallyIgnored = 456;",
      "    using disposableGuard = { [Symbol.dispose]() {} };",
      "    const source = { omitted: 1, keep: id };",
      "    const { omitted, ...rest } = source;",
      "    const svc = new OrderService();",
      "    const label = svc.formatLabel(rest.keep);",
      "    return `${label}:${OrderStatus.Paid}:${this.usedSecret}`;",
      "  }",
      "}",
      "",
    ].join("\n");

    const result = analyzeRequest({
      protocol_version: PROTOCOL_VERSION,
      analyzer: "ts",
      repo_root: WORKSPACE_ROOT,
      options: { hunk_scoped: true, caller_impact: false, strict_null_checks: true },
      files: [
        {
          path: targetRel,
          status: "modified",
          hunks: [
            {
              hunk_id: "h-unused",
              old_start: 1,
              old_count: 1,
              new_start: 1,
              new_count: 20,
              added_lines: [1, 3, 8, 9, 11, 12, 13, 14, 15, 16, 17, 18],
              removed_lines: [],
            },
          ],
          before_content: beforeContent,
          after_content: afterContent,
        },
      ],
    });

    const unused = result.findings.filter((f) => f.rule_id === "ts.unused-symbol");
    const symbols = unused.map((f) => f.symbol).sort();

    assert.deepEqual(
      symbols,
      ["createOrder", "deadHelper", "staleCache", "unusedLocal"],
      `unexpected unused-symbol set: ${JSON.stringify(unused)}`,
    );
    for (const f of unused) {
      assert.equal(f.category, "maintainability");
      assert.ok(f.remediation_hint.length > 0);
    }
  });
});

describe("Standalone fallback without tsconfig.json & JS support", () => {
  it("analyzes standalone JS/TS files cleanly when no tsconfig.json exists", () => {
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "diffvet-ts-standalone-"));
    try {
      const jsBefore = [
        "export async function fetchUser(id) {",
        "  return { id };",
        "}",
        "",
      ].join("\n");

      const jsAfter = [
        "export async function fetchUser(id, requiredToken) {",
        "  return { id, requiredToken };",
        "}",
        "",
        "export function trigger(id) {",
        "  const deadTemp = 42;",
        '  fetchUser(id, "tok");',
        "}",
        "",
      ].join("\n");

      const result = analyzeRequest({
        protocol_version: PROTOCOL_VERSION,
        analyzer: "ts",
        repo_root: tmpDir,
        options: { hunk_scoped: true, caller_impact: false, strict_null_checks: true },
        files: [
          {
            path: "src/api.js",
            status: "modified",
            hunks: [
              {
                hunk_id: "h-js",
                old_start: 1,
                old_count: 3,
                new_start: 1,
                new_count: 8,
                added_lines: [1, 2, 5, 6, 7, 8],
                removed_lines: [1, 2],
              },
            ],
            before_content: jsBefore,
            after_content: jsAfter,
          },
        ],
      });

      assert.equal(result.filesAnalyzed, 1);
      assert.ok(
        result.diagnostics.some(
          (d) => d.level === "info" && d.message.includes("No tsconfig.json found"),
        ),
        `expected standalone fallback info diagnostic, got ${JSON.stringify(result.diagnostics)}`,
      );
      assert.ok(
        result.findings.some((f) => f.rule_id === "ts.api-breaking-change" && f.symbol === "fetchUser"),
        `expected breaking API finding on JS function, got ${JSON.stringify(result.findings)}`,
      );
      assert.ok(
        result.findings.some((f) => f.rule_id === "ts.floating-promise" && f.line_start === 7),
        `expected floating promise finding in JS, got ${JSON.stringify(result.findings)}`,
      );
      assert.ok(
        result.findings.some((f) => f.rule_id === "ts.unused-symbol" && f.symbol === "deadTemp"),
        `expected unused symbol finding in JS, got ${JSON.stringify(result.findings)}`,
      );
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });
});

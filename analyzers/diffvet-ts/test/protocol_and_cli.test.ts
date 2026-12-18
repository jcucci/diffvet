import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";

import {
  ANALYZER_NAME,
  ANALYZER_VERSION,
  HunkSpanIndex,
  PROTOCOL_VERSION,
  parseAnalyzerOptions,
  resolveRepoPath,
  sanitizeSafeRelPath,
  type SidecarMessage,
} from "../src/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PACKAGE_ROOT = path.resolve(__dirname, "..", "..");
const CLI_PATH = path.join(PACKAGE_ROOT, "dist", "cli.js");

function runCliSubprocess(
  args: string[],
  stdinPayload?: string,
): { status: number | null; stdout: string; stderr: string; durationMs: number } {
  const started = Date.now();
  const proc = spawnSync(process.execPath, [CLI_PATH, ...args], {
    input: stdinPayload,
    encoding: "utf8",
    timeout: 15000,
  });
  return {
    status: proc.status,
    stdout: proc.stdout ?? "",
    stderr: proc.stderr ?? "",
    durationMs: Date.now() - started,
  };
}

function parseNdjson(stdout: string): SidecarMessage[] {
  return stdout
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .map((line) => JSON.parse(line) as SidecarMessage);
}

describe("CLI flags & Protocol v1 stdio handshake", () => {
  it("prints version on --version and -V", () => {
    for (const flag of ["--version", "-V"]) {
      const res = runCliSubprocess([flag]);
      assert.equal(res.status, 0);
      assert.equal(res.stdout.trim(), `${ANALYZER_NAME} ${ANALYZER_VERSION}`);
      assert.equal(res.stderr, "");
    }
  });

  it("prints usage on --help and -h", () => {
    for (const flag of ["--help", "-h"]) {
      const res = runCliSubprocess([flag]);
      assert.equal(res.status, 0);
      assert.match(res.stdout, /Usage: diffvet-ts/);
      assert.match(res.stdout, /--stdio/);
      assert.equal(res.stderr, "");
    }
  });

  it("rejects unrecognized flags with exit code 2 and stderr message only", () => {
    const res = runCliSubprocess(["--bogus-flag"]);
    assert.equal(res.status, 2);
    assert.equal(res.stdout, "");
    assert.match(res.stderr, /unrecognized argument/);
  });

  it("completes fast empty-file doctor probe with hello + done and zero stderr", () => {
    const req = JSON.stringify({
      protocol_version: PROTOCOL_VERSION,
      analyzer: "ts",
      repo_root: "/nonexistent/repo/should-not-be-read",
      source_label: "doctor",
      options: {},
      files: [],
    });

    const res = runCliSubprocess(["--stdio"], `${req}\n`);
    assert.equal(res.status, 0, `stderr: ${res.stderr}`);
    assert.equal(res.stderr, "");

    const messages = parseNdjson(res.stdout);
    assert.equal(messages.length, 2);
    assert.deepEqual(messages[0], {
      type: "hello",
      protocol_version: 1,
      analyzer: "diffvet-ts",
      version: ANALYZER_VERSION,
    });
    assert.equal(messages[1]?.type, "done");
    if (messages[1]?.type === "done") {
      assert.equal(messages[1].files_analyzed, 0);
      assert.equal(typeof messages[1].duration_ms, "number");
    }
  });

  it("works in default stdio mode without --stdio flag", () => {
    const req = JSON.stringify({
      protocol_version: PROTOCOL_VERSION,
      analyzer: "ts",
      repo_root: PACKAGE_ROOT,
      source_label: "doctor",
      files: [],
    });

    const res = runCliSubprocess([], `${req}\n`);
    assert.equal(res.status, 0);
    const messages = parseNdjson(res.stdout);
    assert.equal(messages[0]?.type, "hello");
    assert.equal(messages[1]?.type, "done");
  });

  it("handles invalid JSON with exit code 2 and stderr log", () => {
    const res = runCliSubprocess(["--stdio"], "{not-valid-json");
    assert.equal(res.status, 2);
    assert.match(res.stderr, /invalid request JSON/);
    const messages = parseNdjson(res.stdout);
    assert.equal(messages[0]?.type, "hello");
  });

  it("emits warning diagnostic and exits 0 on unsupported protocol_version", () => {
    const req = JSON.stringify({
      protocol_version: 99,
      analyzer: "ts",
      repo_root: PACKAGE_ROOT,
      files: [],
    });
    const res = runCliSubprocess(["--stdio"], `${req}\n`);
    assert.equal(res.status, 0);
    assert.equal(res.stderr, "");

    const messages = parseNdjson(res.stdout);
    assert.equal(messages[0]?.type, "hello");
    assert.equal(messages[1]?.type, "diagnostic");
    if (messages[1]?.type === "diagnostic") {
      assert.equal(messages[1].level, "warn");
      assert.match(messages[1].message, /Unsupported protocol_version/);
    }
    assert.equal(messages[2]?.type, "done");
  });

  it("streams schema-valid NDJSON (hello, finding, metadata, done) end-to-end via stdio", () => {
    const workspaceRoot = path.join(PACKAGE_ROOT, "fixtures", "sample-workspace");
    const orderRel = "packages/core/src/order.ts";
    const before = fs.readFileSync(path.join(workspaceRoot, orderRel), "utf8");
    const after = before.replace(
      "export async function createOrder(input: OrderInput, dryRun = false): Promise<string> {",
      "export async function createOrder(input: OrderInput, region: string, dryRun = false): Promise<string> {",
    );

    const req = JSON.stringify({
      protocol_version: PROTOCOL_VERSION,
      analyzer: "ts",
      repo_root: workspaceRoot,
      source_label: "staged",
      options: { hunk_scoped: true, caller_impact: true, strict_null_checks: true },
      files: [
        {
          path: orderRel,
          status: "modified",
          hunks: [
            {
              hunk_id: "h-e2e",
              old_start: 14,
              old_count: 4,
              new_start: 14,
              new_count: 4,
              added_lines: [15],
              removed_lines: [15],
            },
          ],
          before_content: before,
          after_content: after,
        },
      ],
    });

    const res = runCliSubprocess(["--stdio"], `${req}\n`);
    assert.equal(res.status, 0, `stderr: ${res.stderr}`);
    assert.equal(res.stderr, "");

    const messages = parseNdjson(res.stdout);
    assert.equal(messages[0]?.type, "hello");
    assert.equal(messages[messages.length - 1]?.type, "done");

    const validSeverities = new Set(["info", "warn", "error"]);
    const validCategories = new Set([
      "security",
      "scope",
      "observability",
      "noise",
      "escape_hatch",
      "shortcut",
      "tests",
      "reliability",
      "contract",
      "maintainability",
      "duplication",
    ]);

    const findings = messages.filter((m) => m.type === "finding");
    const metadata = messages.filter((m) => m.type === "metadata");
    assert.ok(findings.length >= 1, "expected at least one finding");
    assert.ok(metadata.length >= 1, "expected at least one public_api_impact metadata record");

    for (const msg of findings) {
      if (msg.type === "finding") {
        assert.ok(msg.rule_id.startsWith("ts."));
        assert.ok(validSeverities.has(msg.severity));
        assert.equal(msg.path, orderRel);
        assert.ok(msg.line_start >= 1);
        assert.ok(msg.title.length > 0);
        assert.ok(msg.explanation.length > 0);
        assert.ok(msg.remediation_hint.length > 0);
        if (msg.category !== undefined) {
          assert.ok(validCategories.has(msg.category));
        }
      }
    }

    const impact = metadata.find(
      (m) => m.type === "metadata" && m.kind === "public_api_impact",
    );
    assert.ok(impact && impact.type === "metadata");
    assert.equal(impact.breaking, true);
    assert.ok((impact.caller_count ?? 0) >= 2);
    assert.ok(Array.isArray(impact.callers) && impact.callers.length >= 2);
  });
});

describe("Path sanitization, options parsing, and HunkSpanIndex", () => {
  it("rejects path traversal and absolute paths in sanitizeSafeRelPath", () => {
    assert.equal(sanitizeSafeRelPath("src/order.ts"), "src/order.ts");
    assert.equal(sanitizeSafeRelPath("./src\\order.ts"), "src/order.ts");
    assert.equal(sanitizeSafeRelPath("../outside.ts"), undefined);
    assert.equal(sanitizeSafeRelPath("src/../../outside.ts"), undefined);
    assert.equal(sanitizeSafeRelPath("/etc/passwd"), undefined);
    assert.equal(sanitizeSafeRelPath("C:/Windows/System32"), undefined);
    assert.equal(resolveRepoPath("/tmp/repo", "../escape.ts"), undefined);
  });

  it("parses PRESET_TS options accurately", () => {
    const opts = parseAnalyzerOptions({
      hunk_scoped: false,
      caller_impact: false,
      strict_null_checks: true,
      tsconfig: "packages/core/tsconfig.json",
      max_callers: 10,
    });
    assert.equal(opts.hunk_scoped, false);
    assert.equal(opts.caller_impact, false);
    assert.equal(opts.strict_null_checks, true);
    assert.equal(opts.tsconfig, "packages/core/tsconfig.json");
    assert.equal(opts.max_callers, 10);
  });

  it("tracks added lines, new/old spans, and hunk anchoring", () => {
    const idx = HunkSpanIndex.fromHunks([
      {
        hunk_id: "h1",
        old_start: 10,
        old_count: 3,
        new_start: 10,
        new_count: 5,
        added_lines: [12, 13],
        removed_lines: [11],
      },
    ]);

    assert.equal(idx.overlapsStrictlyAddedLines(12, 12), true);
    assert.equal(idx.overlapsStrictlyAddedLines(10, 11), false);
    assert.equal(idx.overlapsNewHunk(10, 10), true);
    assert.equal(idx.overlapsOldHunk(11, 11), true);
    assert.equal(idx.overlapsOldHunk(20, 22), false);
    assert.equal(idx.findHunkIdForNewSpan(12, 14), "h1");
    assert.equal(idx.findHunkIdForOldSpan(11, 11), "h1");
    assert.equal(idx.anchorNewLineForOldSpan(11, 11), 10);
  });
});

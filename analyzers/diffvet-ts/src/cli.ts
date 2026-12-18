#!/usr/bin/env node
/**
 * CLI entry point for `diffvet-ts`, the first-party TypeScript/JavaScript Deep Analyzer sidecar
 * for diffvet (Protocol v1, NDJSON over stdio).
 */

import fs from "node:fs";
import { Readable, Writable } from "node:stream";
import { fileURLToPath } from "node:url";

import {
  ANALYZER_NAME,
  ANALYZER_VERSION,
  PROTOCOL_VERSION,
  helloMessage,
  type AnalyzeRequest,
  type SidecarMessage,
} from "./protocol.js";

const USAGE = `Usage: ${ANALYZER_NAME} [--stdio] [--version] [--help]

First-party TypeScript/JavaScript Deep Analyzer sidecar for diffvet (Protocol v1).
Reads one JSON AnalyzeRequest from stdin and streams NDJSON records to stdout.

Options:
      --stdio    Run in JSON-over-stdio mode (default)
  -V, --version  Print version and exit
  -h, --help     Print this help message and exit
`;

function writeMessage(output: Writable, message: SidecarMessage): void {
  output.write(`${JSON.stringify(message)}\n`);
}

async function readAll(input: Readable): Promise<string> {
  const chunks: Buffer[] = [];
  for await (const chunk of input) {
    chunks.push(typeof chunk === "string" ? Buffer.from(chunk, "utf8") : Buffer.from(chunk));
  }
  return Buffer.concat(chunks).toString("utf8");
}

function finishWithWarning(output: Writable, message: string, startedMs: number): number {
  writeMessage(output, {
    type: "diagnostic",
    level: "warn",
    message,
  });
  writeMessage(output, {
    type: "done",
    files_analyzed: 0,
    duration_ms: Math.max(0, Date.now() - startedMs),
  });
  return 0;
}

export async function runStdio(
  input: Readable,
  output: Writable,
  error: Writable,
): Promise<number> {
  const startedMs = Date.now();
  writeMessage(output, helloMessage());

  const rawRequest = (await readAll(input)).trim();
  if (rawRequest.length === 0) {
    return finishWithWarning(output, "Empty analysis request received on stdin.", startedMs);
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(rawRequest);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    error.write(`${ANALYZER_NAME}: invalid request JSON: ${msg}\n`);
    return 2;
  }

  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    error.write(`${ANALYZER_NAME}: request payload must be a JSON object\n`);
    return 2;
  }

  const request = parsed as AnalyzeRequest;
  if (request.protocol_version !== PROTOCOL_VERSION) {
    return finishWithWarning(
      output,
      `Unsupported protocol_version ${String(request.protocol_version)}; expected ${PROTOCOL_VERSION}.`,
      startedMs,
    );
  }

  // Fast empty-file doctor probe: emit hello + done immediately without loading TypeScript or tsconfig.
  const files = Array.isArray(request.files) ? request.files : [];
  if (files.length === 0) {
    writeMessage(output, {
      type: "done",
      files_analyzed: 0,
      duration_ms: Math.max(0, Date.now() - startedMs),
    });
    return 0;
  }

  // Lazy-import the TypeScript analyzer only when there are actual files to inspect.
  const { analyzeRequest } = await import("./analyzer.js");
  const result = analyzeRequest({ ...request, files });

  for (const diag of result.diagnostics) {
    writeMessage(output, diag);
  }
  for (const finding of result.findings) {
    writeMessage(output, finding);
  }
  for (const meta of result.metadata) {
    writeMessage(output, meta);
  }

  writeMessage(output, {
    type: "done",
    files_analyzed: result.filesAnalyzed,
    duration_ms: result.durationMs,
  });

  return 0;
}

export async function runCli(
  argv: readonly string[],
  input: Readable = process.stdin,
  output: Writable = process.stdout,
  error: Writable = process.stderr,
): Promise<number> {
  for (const arg of argv) {
    if (arg === "--version" || arg === "-V") {
      output.write(`${ANALYZER_NAME} ${ANALYZER_VERSION}\n`);
      return 0;
    }
    if (arg === "--help" || arg === "-h") {
      output.write(USAGE);
      return 0;
    }
    if (arg === "--stdio") {
      continue;
    }
    error.write(
      `${ANALYZER_NAME}: unrecognized argument \`${arg}\` (run with \`--help\` for usage)\n`,
    );
    return 2;
  }

  try {
    return await runStdio(input, output, error);
  } catch (err) {
    const msg = err instanceof Error ? err.stack ?? err.message : String(err);
    error.write(`${ANALYZER_NAME}: fatal error: ${msg}\n`);
    return 1;
  }
}

function isDirectEntry(): boolean {
  if (!process.argv[1]) {
    return false;
  }
  try {
    return fs.realpathSync(process.argv[1]) === fs.realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return process.argv[1] === fileURLToPath(import.meta.url);
  }
}

if (isDirectEntry()) {
  runCli(process.argv.slice(2)).then((code) => {
    process.exitCode = code;
  });
}

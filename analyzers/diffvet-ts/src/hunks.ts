/**
 * Hunk coordinate index for anchoring findings and scoping diagnostics to changed lines.
 */

import type { AnalyzeHunkRequest } from "./protocol.js";

interface HunkSpan {
  start: number;
  end: number;
  hunkId: string;
}

function normalizeRange(start: number, end: number): [number, number] {
  const s = start <= 0 ? 1 : start;
  const e = end < s ? s : end;
  return [s, e];
}

export class HunkSpanIndex {
  private readonly newSpans: HunkSpan[] = [];
  private readonly oldSpans: HunkSpan[] = [];
  private readonly addedLines = new Set<number>();
  private readonly removedLines = new Set<number>();
  private firstHunkNewStart: number | undefined;

  private constructor() {}

  static fromHunks(hunks: readonly AnalyzeHunkRequest[] | undefined): HunkSpanIndex {
    const index = new HunkSpanIndex();
    if (!hunks) {
      return index;
    }

    for (const hunk of hunks) {
      if (hunk.new_count > 0) {
        const start = Math.max(1, hunk.new_start);
        const end = start + Math.max(0, hunk.new_count - 1);
        if (index.firstHunkNewStart === undefined) {
          index.firstHunkNewStart = start;
        }
        index.newSpans.push({ start, end, hunkId: hunk.hunk_id });
      }
      if (hunk.old_count > 0) {
        const start = Math.max(1, hunk.old_start);
        const end = start + Math.max(0, hunk.old_count - 1);
        index.oldSpans.push({ start, end, hunkId: hunk.hunk_id });
      }
      if (hunk.added_lines) {
        for (const line of hunk.added_lines) {
          if (line > 0) {
            index.addedLines.add(line);
          }
        }
      }
      if (hunk.removed_lines) {
        for (const line of hunk.removed_lines) {
          if (line > 0) {
            index.removedLines.add(line);
          }
        }
      }
    }

    return index;
  }

  /**
   * Returns true if `start..=end` overlaps at least one added line
   * (falling back to new hunk spans when `added_lines` is empty, e.g. pure-deletion hunks).
   */
  overlapsAddedLines(start: number, end: number): boolean {
    const [s, e] = normalizeRange(start, end);
    if (this.addedLines.size === 0) {
      return this.overlapsNewHunk(s, e);
    }
    for (let line = s; line <= e; line++) {
      if (this.addedLines.has(line)) {
        return true;
      }
    }
    return false;
  }

  /**
   * Returns true if `start..=end` strictly overlaps at least one explicitly added line.
   */
  overlapsStrictlyAddedLines(start: number, end: number): boolean {
    const [s, e] = normalizeRange(start, end);
    for (let line = s; line <= e; line++) {
      if (this.addedLines.has(line)) {
        return true;
      }
    }
    return false;
  }

  overlapsNewHunk(start: number, end: number): boolean {
    const [s, e] = normalizeRange(start, end);
    return this.newSpans.some((span) => s <= span.end && e >= span.start);
  }

  overlapsOldHunk(start: number, end: number): boolean {
    const [s, e] = normalizeRange(start, end);
    if (this.removedLines.size > 0) {
      for (let line = s; line <= e; line++) {
        if (this.removedLines.has(line)) {
          return true;
        }
      }
    }
    return this.oldSpans.some((span) => s <= span.end && e >= span.start);
  }

  findHunkIdForNewSpan(start: number, end: number): string | undefined {
    const [s, e] = normalizeRange(start, end);
    const match = this.newSpans.find((span) => s <= span.end && e >= span.start);
    return match?.hunkId;
  }

  findHunkIdForOldSpan(start: number, end: number): string | undefined {
    const [s, e] = normalizeRange(start, end);
    const oldMatch = this.oldSpans.find((span) => s <= span.end && e >= span.start);
    if (oldMatch) {
      return oldMatch.hunkId;
    }
    return this.newSpans[0]?.hunkId ?? this.oldSpans[0]?.hunkId;
  }

  anchorNewLineForOldSpan(oldStart: number, oldEnd: number): number {
    const [s, e] = normalizeRange(oldStart, oldEnd);
    const oldMatch = this.oldSpans.find((span) => s <= span.end && e >= span.start);
    if (oldMatch) {
      const pairedNew = this.newSpans.find((span) => span.hunkId === oldMatch.hunkId);
      if (pairedNew) {
        return Math.max(1, pairedNew.start);
      }
    }
    return this.firstHunkNewStart ?? Math.max(1, s);
  }

  isEmpty(): boolean {
    return this.newSpans.length === 0 && this.oldSpans.length === 0;
  }

  hasAddedLines(): boolean {
    return this.addedLines.size > 0;
  }
}

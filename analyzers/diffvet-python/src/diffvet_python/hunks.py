"""Hunk coordinate index for anchoring findings and scoping diagnostics to changed lines."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Iterable

from diffvet_python.protocol import AnalyzeHunkRequest


@dataclass(frozen=True)
class _HunkSpan:
    start: int
    end: int
    hunk_id: str


def _normalize_range(start: int, end: int) -> tuple[int, int]:
    s = 1 if start <= 0 else start
    e = s if end < s else end
    return s, e


class HunkSpanIndex:
    """Line-level and hunk-box overlap index for a single changed file."""

    def __init__(
        self,
        new_spans: list[_HunkSpan],
        old_spans: list[_HunkSpan],
        added_lines: set[int],
        removed_lines: set[int],
        first_hunk_new_start: int | None,
    ) -> None:
        self._new_spans = new_spans
        self._old_spans = old_spans
        self._added_lines = added_lines
        self._removed_lines = removed_lines
        self._first_hunk_new_start = first_hunk_new_start

    @classmethod
    def from_hunks(cls, hunks: Iterable[AnalyzeHunkRequest]) -> HunkSpanIndex:
        new_spans: list[_HunkSpan] = []
        old_spans: list[_HunkSpan] = []
        added_lines: set[int] = set()
        removed_lines: set[int] = set()
        first_new_start: int | None = None

        for hunk in hunks:
            if hunk.new_count > 0:
                start = max(1, hunk.new_start)
                end = start + max(0, hunk.new_count - 1)
                if first_new_start is None:
                    first_new_start = start
                new_spans.append(_HunkSpan(start=start, end=end, hunk_id=hunk.hunk_id))
            if hunk.old_count > 0:
                start = max(1, hunk.old_start)
                end = start + max(0, hunk.old_count - 1)
                old_spans.append(_HunkSpan(start=start, end=end, hunk_id=hunk.hunk_id))
            for line in hunk.added_lines:
                if line > 0:
                    added_lines.add(line)
            for line in hunk.removed_lines:
                if line > 0:
                    removed_lines.add(line)

        return cls(
            new_spans=new_spans,
            old_spans=old_spans,
            added_lines=added_lines,
            removed_lines=removed_lines,
            first_hunk_new_start=first_new_start,
        )

    def overlaps_added_lines(self, start: int, end: int) -> bool:
        """Return True if `start..=end` overlaps an added line (falling back to new hunk spans)."""
        s, e = _normalize_range(start, end)
        if not self._added_lines:
            return self.overlaps_new_hunk(s, e)
        return any(line in self._added_lines for line in range(s, e + 1))

    def overlaps_strictly_added_lines(self, start: int, end: int) -> bool:
        """Return True only when `start..=end` overlaps an explicitly added line."""
        s, e = _normalize_range(start, end)
        return any(line in self._added_lines for line in range(s, e + 1))

    def overlaps_new_hunk(self, start: int, end: int) -> bool:
        """Return True if `start..=end` intersects any new-side hunk box."""
        s, e = _normalize_range(start, end)
        return any(s <= span.end and e >= span.start for span in self._new_spans)

    def overlaps_old_hunk(self, start: int, end: int) -> bool:
        """Return True if `start..=end` intersects removed lines or an old-side hunk box."""
        s, e = _normalize_range(start, end)
        if self._removed_lines and any(line in self._removed_lines for line in range(s, e + 1)):
            return True
        return any(s <= span.end and e >= span.start for span in self._old_spans)

    def find_hunk_id_for_new_span(self, start: int, end: int) -> str | None:
        """Return the enclosing hunk ID for a new-file line range, if any."""
        s, e = _normalize_range(start, end)
        for span in self._new_spans:
            if s <= span.end and e >= span.start:
                return span.hunk_id
        return None

    def find_hunk_id_for_old_span(self, start: int, end: int) -> str | None:
        """Return the enclosing hunk ID for an old-file line range, with fallback."""
        s, e = _normalize_range(start, end)
        for span in self._old_spans:
            if s <= span.end and e >= span.start:
                return span.hunk_id
        if self._new_spans:
            return self._new_spans[0].hunk_id
        if self._old_spans:
            return self._old_spans[0].hunk_id
        return None

    def anchor_new_line_for_old_span(self, old_start: int, old_end: int) -> int:
        """Map a removed old-file span onto an appropriate new-file line anchor."""
        s, e = _normalize_range(old_start, old_end)
        for old_span in self._old_spans:
            if s <= old_span.end and e >= old_span.start:
                for new_span in self._new_spans:
                    if new_span.hunk_id == old_span.hunk_id:
                        return max(1, new_span.start)
        if self._first_hunk_new_start is not None:
            return self._first_hunk_new_start
        return max(1, s)

    def is_empty(self) -> bool:
        return not self._new_spans and not self._old_spans

    def has_added_lines(self) -> bool:
        return bool(self._added_lines)

    @property
    def added_lines(self) -> frozenset[int]:
        return frozenset(self._added_lines)

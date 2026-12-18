package protocol

// HunkSpan represents an inclusive 1-based line range belonging to a diff hunk.
type HunkSpan struct {
	Start  uint32
	End    uint32
	HunkID string
}

// HunkSpanIndex indexes diff hunk line spans and exact added/removed line sets
// for anchoring findings and scoping diagnostics to changed lines.
type HunkSpanIndex struct {
	newSpans          []HunkSpan
	oldSpans          []HunkSpan
	addedLines        map[uint32]struct{}
	removedLines      map[uint32]struct{}
	firstHunkNewStart uint32
}

// NewHunkSpanIndex constructs a HunkSpanIndex from ordered diff hunks.
func NewHunkSpanIndex(hunks []AnalyzeHunkRequest) *HunkSpanIndex {
	idx := &HunkSpanIndex{
		addedLines:   make(map[uint32]struct{}),
		removedLines: make(map[uint32]struct{}),
	}

	for _, h := range hunks {
		if h.NewCount > 0 {
			start := maxUint32(1, h.NewStart)
			end := start + h.NewCount - 1
			if idx.firstHunkNewStart == 0 {
				idx.firstHunkNewStart = start
			}
			idx.newSpans = append(idx.newSpans, HunkSpan{
				Start:  start,
				End:    end,
				HunkID: h.HunkID,
			})
		}
		if h.OldCount > 0 {
			start := maxUint32(1, h.OldStart)
			end := start + h.OldCount - 1
			idx.oldSpans = append(idx.oldSpans, HunkSpan{
				Start:  start,
				End:    end,
				HunkID: h.HunkID,
			})
		}
		for _, line := range h.AddedLines {
			if line > 0 {
				idx.addedLines[line] = struct{}{}
			}
		}
		for _, line := range h.RemovedLines {
			if line > 0 {
				idx.removedLines[line] = struct{}{}
			}
		}
	}

	return idx
}

func normalizeRange(start, end uint32) (uint32, uint32) {
	s := start
	if s == 0 {
		s = 1
	}
	e := end
	if e < s {
		e = s
	}
	return s, e
}

func maxUint32(a, b uint32) uint32 {
	if a > b {
		return a
	}
	return b
}

// OverlapsAddedLines returns true if start..=end overlaps at least one added line,
// falling back to new-file hunk spans when added_lines is empty (e.g., pure deletions).
func (idx *HunkSpanIndex) OverlapsAddedLines(start, end uint32) bool {
	if idx == nil {
		return false
	}
	s, e := normalizeRange(start, end)
	if len(idx.addedLines) == 0 {
		return idx.OverlapsNewHunk(s, e)
	}
	for line := s; line <= e; line++ {
		if _, ok := idx.addedLines[line]; ok {
			return true
		}
	}
	return false
}

// OverlapsStrictlyAddedLines returns true if start..=end overlaps at least one
// explicitly added line.
func (idx *HunkSpanIndex) OverlapsStrictlyAddedLines(start, end uint32) bool {
	if idx == nil || len(idx.addedLines) == 0 {
		return false
	}
	s, e := normalizeRange(start, end)
	for line := s; line <= e; line++ {
		if _, ok := idx.addedLines[line]; ok {
			return true
		}
	}
	return false
}

// OverlapsNewHunk returns true if start..=end overlaps any new-file hunk span.
func (idx *HunkSpanIndex) OverlapsNewHunk(start, end uint32) bool {
	if idx == nil {
		return false
	}
	s, e := normalizeRange(start, end)
	for _, sp := range idx.newSpans {
		if s <= sp.End && e >= sp.Start {
			return true
		}
	}
	return false
}

// OverlapsOldHunk returns true if start..=end overlaps any removed line or old-file hunk span.
func (idx *HunkSpanIndex) OverlapsOldHunk(start, end uint32) bool {
	if idx == nil {
		return false
	}
	s, e := normalizeRange(start, end)
	if len(idx.removedLines) > 0 {
		for line := s; line <= e; line++ {
			if _, ok := idx.removedLines[line]; ok {
				return true
			}
		}
	}
	for _, sp := range idx.oldSpans {
		if s <= sp.End && e >= sp.Start {
			return true
		}
	}
	return false
}

// FindHunkIDForNewSpan returns the hunk_id whose new-file span overlaps start..=end.
func (idx *HunkSpanIndex) FindHunkIDForNewSpan(start, end uint32) string {
	if idx == nil {
		return ""
	}
	s, e := normalizeRange(start, end)
	for _, sp := range idx.newSpans {
		if s <= sp.End && e >= sp.Start {
			return sp.HunkID
		}
	}
	return ""
}

// FindHunkIDForOldSpan returns the hunk_id whose old-file span overlaps start..=end,
// falling back to the first available hunk when the file was modified or deleted.
func (idx *HunkSpanIndex) FindHunkIDForOldSpan(start, end uint32) string {
	if idx == nil {
		return ""
	}
	s, e := normalizeRange(start, end)
	for _, sp := range idx.oldSpans {
		if s <= sp.End && e >= sp.Start {
			return sp.HunkID
		}
	}
	if len(idx.newSpans) > 0 {
		return idx.newSpans[0].HunkID
	}
	if len(idx.oldSpans) > 0 {
		return idx.oldSpans[0].HunkID
	}
	return ""
}

// AnchorNewLineForOldSpan returns a sensible 1-based new-file line anchor for a
// removed declaration whose old span was oldStart..=oldEnd.
func (idx *HunkSpanIndex) AnchorNewLineForOldSpan(oldStart, oldEnd uint32) uint32 {
	if idx == nil {
		return maxUint32(1, oldStart)
	}
	s, e := normalizeRange(oldStart, oldEnd)
	for _, oldSp := range idx.oldSpans {
		if s <= oldSp.End && e >= oldSp.Start {
			for _, newSp := range idx.newSpans {
				if newSp.HunkID == oldSp.HunkID {
					return maxUint32(1, newSp.Start)
				}
			}
		}
	}
	if idx.firstHunkNewStart > 0 {
		return idx.firstHunkNewStart
	}
	return maxUint32(1, s)
}

// IsEmpty reports whether no hunks were indexed.
func (idx *HunkSpanIndex) IsEmpty() bool {
	return idx == nil || (len(idx.newSpans) == 0 && len(idx.oldSpans) == 0)
}

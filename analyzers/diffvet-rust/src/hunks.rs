//! Hunk coordinate index for anchoring findings and filtering diagnostics to changed lines.

use std::collections::HashSet;

use crate::protocol::AnalyzeHunkRequest;

/// Indexed coordinate spans and exact added/removed line sets for one changed file.
#[derive(Debug, Clone, Default)]
pub struct HunkSpanIndex {
    new_spans: Vec<(u32, u32, String)>,
    old_spans: Vec<(u32, u32, String)>,
    added_lines: HashSet<u32>,
    removed_lines: HashSet<u32>,
    first_hunk_new_start: Option<u32>,
}

impl HunkSpanIndex {
    /// Builds a [`HunkSpanIndex`] from the ordered hunks in an [`crate::protocol::AnalyzeFileRequest`].
    #[must_use]
    pub fn from_hunks(hunks: &[AnalyzeHunkRequest]) -> Self {
        let mut index = Self::default();
        for hunk in hunks {
            if hunk.new_count > 0 {
                let start = hunk.new_start.max(1);
                let end = start.saturating_add(hunk.new_count.saturating_sub(1));
                if index.first_hunk_new_start.is_none() {
                    index.first_hunk_new_start = Some(start);
                }
                index.new_spans.push((start, end, hunk.hunk_id.clone()));
            }
            if hunk.old_count > 0 {
                let start = hunk.old_start.max(1);
                let end = start.saturating_add(hunk.old_count.saturating_sub(1));
                index.old_spans.push((start, end, hunk.hunk_id.clone()));
            }
            for &line in &hunk.added_lines {
                if line > 0 {
                    index.added_lines.insert(line);
                }
            }
            for &line in &hunk.removed_lines {
                if line > 0 {
                    index.removed_lines.insert(line);
                }
            }
        }
        index
    }

    /// Returns `true` if `start..=end` overlaps at least one added line (falling back to new hunk
    /// spans when `added_lines` is empty, e.g. for pure-deletion hunks).
    #[must_use]
    pub fn overlaps_added_lines(&self, start: u32, end: u32) -> bool {
        let (s, e) = normalize_range(start, end);
        if self.added_lines.is_empty() {
            return self.overlaps_new_hunk(s, e);
        }
        (s..=e).any(|line| self.added_lines.contains(&line))
    }

    /// Returns `true` if `start..=end` strictly overlaps at least one explicitly added line.
    #[must_use]
    pub fn overlaps_strictly_added_lines(&self, start: u32, end: u32) -> bool {
        let (s, e) = normalize_range(start, end);
        (s..=e).any(|line| self.added_lines.contains(&line))
    }

    /// Returns `true` if `start..=end` overlaps any new-file hunk span.
    #[must_use]
    pub fn overlaps_new_hunk(&self, start: u32, end: u32) -> bool {
        let (s, e) = normalize_range(start, end);
        self.new_spans
            .iter()
            .any(|(hs, he, _)| s <= *he && e >= *hs)
    }

    /// Returns `true` if `start..=end` overlaps any removed line or old-file hunk span.
    #[must_use]
    pub fn overlaps_old_hunk(&self, start: u32, end: u32) -> bool {
        let (s, e) = normalize_range(start, end);
        if !self.removed_lines.is_empty() && (s..=e).any(|line| self.removed_lines.contains(&line))
        {
            return true;
        }
        self.old_spans
            .iter()
            .any(|(hs, he, _)| s <= *he && e >= *hs)
    }

    /// Finds the `hunk_id` whose new-file span overlaps `start..=end`.
    #[must_use]
    pub fn find_hunk_id_for_new_span(&self, start: u32, end: u32) -> Option<String> {
        let (s, e) = normalize_range(start, end);
        self.new_spans
            .iter()
            .find(|(hs, he, _)| s <= *he && e >= *hs)
            .map(|(_, _, id)| id.clone())
    }

    /// Finds the `hunk_id` whose old-file span overlaps `start..=end`, falling back to the first
    /// available new or old hunk when the file was modified/deleted.
    #[must_use]
    pub fn find_hunk_id_for_old_span(&self, start: u32, end: u32) -> Option<String> {
        let (s, e) = normalize_range(start, end);
        if let Some((_, _, id)) = self
            .old_spans
            .iter()
            .find(|(hs, he, _)| s <= *he && e >= *hs)
        {
            return Some(id.clone());
        }
        self.new_spans
            .first()
            .or_else(|| self.old_spans.first())
            .map(|(_, _, id)| id.clone())
    }

    /// Returns a sensible new-file anchor line for a removed item whose old span was `old_start..=old_end`.
    #[must_use]
    pub fn anchor_new_line_for_old_span(&self, old_start: u32, old_end: u32) -> u32 {
        let (s, e) = normalize_range(old_start, old_end);
        if let Some(old_id) = self
            .old_spans
            .iter()
            .find(|(hs, he, _)| s <= *he && e >= *hs)
            .map(|(_, _, id)| id)
            && let Some((new_start, _, _)) = self.new_spans.iter().find(|(_, _, id)| id == old_id)
        {
            return (*new_start).max(1);
        }
        self.first_hunk_new_start.unwrap_or_else(|| s.max(1))
    }

    /// Returns `true` if no hunks were recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.new_spans.is_empty() && self.old_spans.is_empty()
    }
}

const fn normalize_range(start: u32, end: u32) -> (u32, u32) {
    let s = if start == 0 { 1 } else { start };
    let e = if end < s { s } else { end };
    (s, e)
}

#[cfg(test)]
mod tests {
    use super::HunkSpanIndex;
    use crate::protocol::AnalyzeHunkRequest;

    fn sample_hunk() -> AnalyzeHunkRequest {
        AnalyzeHunkRequest {
            hunk_id: "h1".to_owned(),
            old_start: 10,
            old_count: 3,
            new_start: 10,
            new_count: 5,
            added_lines: vec![12, 13],
            removed_lines: vec![11],
        }
    }

    #[test]
    fn overlaps_added_and_old_spans_accurately() {
        let idx = HunkSpanIndex::from_hunks(&[sample_hunk()]);
        assert!(idx.overlaps_added_lines(12, 12));
        assert!(idx.overlaps_added_lines(11, 12));
        assert!(!idx.overlaps_added_lines(10, 11));
        assert!(idx.overlaps_new_hunk(10, 10));
        assert!(idx.overlaps_old_hunk(11, 11));
        assert!(!idx.overlaps_old_hunk(20, 22));
        assert_eq!(idx.find_hunk_id_for_new_span(12, 14).as_deref(), Some("h1"));
        assert_eq!(idx.find_hunk_id_for_old_span(11, 11).as_deref(), Some("h1"));
    }
}

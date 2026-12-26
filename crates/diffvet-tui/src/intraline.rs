//! Paired-line intra-line token and delimiter-aware diff highlighting for `diffvet-tui`.
//!
//! Inspired by Difftastic's novel-token emphasis and structural delimiter matching:
//! - Pairs adjacent `Removed` / `Added` runs within each hunk using order-preserving similarity
//!   alignment so pure insertions/deletions and unrelated rewrites stay clean.
//! - Prefers Tree-sitter [`LineHighlightSpan`] token boundaries when syntax highlights are
//!   available, falling back to code-aware word tokenization and character-level refinement for
//!   unsupported file types.
//! - Preserves balanced delimiter pairs (`()`, `[]`, `{}`, and type-attached `<>`) so wrapping or
//!   unwrapping an expression (`foo(x)` -> `bar(foo(x))`, `foo(x)` -> `foo(bar(x))`, `x` -> `(x)`)
//!   emphasizes only the added/removed wrapper tokens and delimiters rather than the inner body.
//! - Detects leading-indentation shifts and emits [`IntralineSpanKind::IndentDim`] instead of
//!   emphasizing whitespace or the whole line.

use std::collections::HashMap;

use diffvet_core::{DiffLineKind, FileDiff, FileStatus, Hunk};
use diffvet_langs::{HighlightKind, LineHighlightSpan};

use crate::highlight::FileHighlights;
use crate::ui::char_display_width;

/// Maximum byte length of a line eligible for full intra-line token diffing.
const MAX_LINE_BYTES: usize = 4_096;
/// Maximum `removed_len * added_len` product for quadratic run-pairing DP.
const MAX_PAIRING_CELLS: usize = 4_096;
/// Maximum line count for positional fallback pairing when a hunk run exceeds `MAX_PAIRING_CELLS`.
const MAX_POSITIONAL_RUN_LEN: usize = 256;
/// Maximum tokens per line for quadratic token-alignment DP before falling back to prefix/suffix.
const MAX_TOKENS_PER_LINE: usize = 256;
/// Maximum characters per token for character-level LCS refinement on unsupported files.
const MAX_CHAR_LCS_LEN: usize = 96;
/// Minimum normalized similarity (`0..=1000`) required to pair a removed line with an added line.
const MIN_LINE_SIMILARITY: u32 = 350;
/// Maximum iterative passes for delimiter-pair consistency repair.
const MAX_DELIM_REPAIR_PASSES: usize = 4;

/// Kind of intra-line visual decoration applied to a UTF-8 byte range of a diff line.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntralineSpanKind {
    /// Novel added or removed token/delimiter emphasized over the row background.
    Emphasis,
    /// Leading-indentation whitespace shift rendered dimmed/muted instead of emphasized.
    IndentDim,
}

/// Non-overlapping intra-line decoration span with 0-based UTF-8 byte offsets relative to a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IntralineSpan {
    /// Inclusive 0-based UTF-8 start byte offset within the line.
    pub start_byte: usize,
    /// Exclusive 0-based UTF-8 end byte offset within the line.
    pub end_byte: usize,
    /// Visual decoration kind (`Emphasis` or `IndentDim`).
    pub kind: IntralineSpanKind,
}

/// Cached per-line intra-line diff decoration spans for a single [`FileDiff`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileIntralineDiff {
    lines: HashMap<(usize, usize), Vec<IntralineSpan>>,
}

impl FileIntralineDiff {
    /// Returns the sorted, non-overlapping intra-line spans for `(hunk_index, line_index)`.
    #[must_use]
    pub fn for_diff_line(&self, hunk_index: usize, line_index: usize) -> &[IntralineSpan] {
        self.lines
            .get(&(hunk_index, line_index))
            .map_or(&[], Vec::as_slice)
    }

    /// Returns `true` when no diff lines in this file carry intra-line decorations.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// Computes cached intra-line token and delimiter-aware diff spans across all hunks of `file_diff`.
///
/// Binary files and files with zero hunks return an empty [`FileIntralineDiff`] in `O(1)`.
/// When `highlights` is provided and active for a side, Tree-sitter [`LineHighlightSpan`]s guide
/// token boundaries; otherwise word and character-level fallbacks are used cleanly.
#[must_use]
pub fn build_file_intraline_diff(
    file_diff: &FileDiff,
    highlights: Option<&FileHighlights>,
) -> FileIntralineDiff {
    if file_diff.status == FileStatus::Binary || file_diff.hunks.is_empty() {
        return FileIntralineDiff::default();
    }

    let mut lines = HashMap::new();
    for (hunk_idx, hunk) in file_diff.hunks.iter().enumerate() {
        process_hunk_runs(hunk_idx, hunk, highlights, &mut lines);
    }

    FileIntralineDiff { lines }
}

fn process_hunk_runs(
    hunk_idx: usize,
    hunk: &Hunk,
    highlights: Option<&FileHighlights>,
    out: &mut HashMap<(usize, usize), Vec<IntralineSpan>>,
) {
    let mut i = 0usize;
    let total = hunk.lines.len();
    while i < total {
        if hunk.lines[i].kind != DiffLineKind::Removed {
            i += 1;
            continue;
        }
        let rem_start = i;
        while i < total && hunk.lines[i].kind == DiffLineKind::Removed {
            i += 1;
        }
        let rem_end = i;

        let add_start = i;
        while i < total && hunk.lines[i].kind == DiffLineKind::Added {
            i += 1;
        }
        let add_end = i;

        if add_start == add_end {
            continue;
        }

        let rem_indices: Vec<usize> = (rem_start..rem_end).collect();
        let add_indices: Vec<usize> = (add_start..add_end).collect();
        let pairs = pair_change_run(hunk, &rem_indices, &add_indices);

        for (old_idx, new_idx) in pairs {
            let old_line = &hunk.lines[old_idx];
            let new_line = &hunk.lines[new_idx];
            let old_syntax = highlights.map_or(&[][..], |h| {
                h.for_diff_line(
                    hunk_idx,
                    old_idx,
                    old_line.kind,
                    old_line.old_line_no,
                    old_line.new_line_no,
                )
            });
            let new_syntax = highlights.map_or(&[][..], |h| {
                h.for_diff_line(
                    hunk_idx,
                    new_idx,
                    new_line.kind,
                    new_line.old_line_no,
                    new_line.new_line_no,
                )
            });

            let (old_spans, new_spans) =
                diff_line_pair(&old_line.content, &new_line.content, old_syntax, new_syntax);
            if !old_spans.is_empty() {
                out.insert((hunk_idx, old_idx), old_spans);
            }
            if !new_spans.is_empty() {
                out.insert((hunk_idx, new_idx), new_spans);
            }
        }
    }
}

/// Pairs lines in an adjacent `(removed, added)` slice block using order-preserving weighted
/// similarity matching, returning `(removed_offset, added_offset)` pairs.
pub(crate) fn pair_line_slices(removed: &[&str], added: &[&str]) -> Vec<(usize, usize)> {
    let m = removed.len();
    let n = added.len();
    if m == 0 || n == 0 {
        return Vec::new();
    }

    if m.saturating_mul(n) > MAX_PAIRING_CELLS {
        if m == n && m <= MAX_POSITIONAL_RUN_LEN {
            return (0..m)
                .filter(|&i| line_similarity(removed[i], added[i]) >= MIN_LINE_SIMILARITY)
                .map(|i| (i, i))
                .collect();
        }
        return Vec::new();
    }

    let scores = build_slice_similarity_matrix(removed, added);
    let dp = solve_pairing_dp(&scores, m, n);
    backtrack_slice_pairs(m, n, &scores, &dp)
}

/// Pairs lines in an adjacent `(removed_run, added_run)` block using order-preserving weighted
/// similarity matching.
fn pair_change_run(
    hunk: &Hunk,
    rem_indices: &[usize],
    add_indices: &[usize],
) -> Vec<(usize, usize)> {
    let removed: Vec<&str> = rem_indices
        .iter()
        .map(|&idx| hunk.lines[idx].content.as_str())
        .collect();
    let added: Vec<&str> = add_indices
        .iter()
        .map(|&idx| hunk.lines[idx].content.as_str())
        .collect();
    pair_line_slices(&removed, &added)
        .into_iter()
        .map(|(r, a)| (rem_indices[r], add_indices[a]))
        .collect()
}

fn build_slice_similarity_matrix(removed: &[&str], added: &[&str]) -> Vec<u32> {
    let m = removed.len();
    let n = added.len();
    let rem_profiles: Vec<LineSimProfile<'_>> = removed
        .iter()
        .map(|line| LineSimProfile::from_line(line))
        .collect();
    let add_profiles: Vec<LineSimProfile<'_>> = added
        .iter()
        .map(|line| LineSimProfile::from_line(line))
        .collect();

    let mut scores = vec![0u32; m * n];
    for r in 0..m {
        for a in 0..n {
            let sim = line_similarity_profiles(&rem_profiles[r], &add_profiles[a]);
            if sim >= MIN_LINE_SIMILARITY {
                scores[r * n + a] = sim;
            }
        }
    }
    scores
}

fn solve_pairing_dp(scores: &[u32], m: usize, n: usize) -> Vec<u32> {
    let cols = n + 1;
    let mut dp = vec![0u32; (m + 1) * cols];
    for r in 1..=m {
        for a in 1..=n {
            let mut best = dp[(r - 1) * cols + a].max(dp[r * cols + (a - 1)]);
            let pair_score = scores[(r - 1) * n + (a - 1)];
            if pair_score > 0 {
                let diag_bonus = u32::from(r == a);
                best = best.max(
                    dp[(r - 1) * cols + (a - 1)]
                        .saturating_add(pair_score)
                        .saturating_add(diag_bonus),
                );
            }
            dp[r * cols + a] = best;
        }
    }
    dp
}

fn backtrack_slice_pairs(m: usize, n: usize, scores: &[u32], dp: &[u32]) -> Vec<(usize, usize)> {
    let cols = n + 1;
    let mut pairs = Vec::new();
    let mut r = m;
    let mut a = n;
    while r > 0 && a > 0 {
        let pair_score = scores[(r - 1) * n + (a - 1)];
        let diag_bonus = u32::from(r == a);
        let matched = pair_score > 0
            && dp[r * cols + a]
                == dp[(r - 1) * cols + (a - 1)]
                    .saturating_add(pair_score)
                    .saturating_add(diag_bonus);
        if matched {
            pairs.push((r - 1, a - 1));
            r -= 1;
            a -= 1;
        } else if dp[(r - 1) * cols + a] >= dp[r * cols + (a - 1)] {
            r -= 1;
        } else {
            a -= 1;
        }
    }
    pairs.reverse();
    pairs
}

struct LineSimProfile<'a> {
    body: &'a str,
    sorted_tokens: Vec<&'a str>,
    substantive_count: usize,
    too_long: bool,
}

impl<'a> LineSimProfile<'a> {
    fn from_line(line: &'a str) -> Self {
        if line.len() > MAX_LINE_BYTES {
            return Self {
                body: "",
                sorted_tokens: Vec::new(),
                substantive_count: 0,
                too_long: true,
            };
        }
        let body = &line[leading_indent_len(line)..];
        let mut raw = Vec::new();
        tokenize_plain_segment(body, 0, &mut raw);
        let mut sorted_tokens: Vec<&'a str> = raw
            .into_iter()
            .filter(|t| !t.is_whitespace)
            .map(|t| t.text)
            .collect();
        sorted_tokens.sort_unstable();
        let substantive_count = sorted_tokens
            .iter()
            .filter(|t| is_substantive_token(t))
            .count();
        Self {
            body,
            sorted_tokens,
            substantive_count,
            too_long: false,
        }
    }
}

fn line_similarity(old_line: &str, new_line: &str) -> u32 {
    let old_profile = LineSimProfile::from_line(old_line);
    let new_profile = LineSimProfile::from_line(new_line);
    line_similarity_profiles(&old_profile, &new_profile)
}

fn line_similarity_profiles(old: &LineSimProfile<'_>, new: &LineSimProfile<'_>) -> u32 {
    if old.too_long || new.too_long {
        return 0;
    }

    if old.body == new.body {
        return if old.body.is_empty() { 500 } else { 1_000 };
    }
    if old.body.is_empty() || new.body.is_empty() {
        return 0;
    }

    let total_toks = old
        .sorted_tokens
        .len()
        .saturating_add(new.sorted_tokens.len());
    if total_toks == 0 {
        return 0;
    }

    let (shared_all, shared_substantive) =
        sorted_multiset_overlap(&old.sorted_tokens, &new.sorted_tokens);
    if shared_substantive > 0 {
        let dice = ratio_per_mille(shared_all.saturating_mul(2), total_toks);
        let min_substantive = old.substantive_count.min(new.substantive_count);
        // Wrapping/unwrapping (`x` -> `bar(foo(x))`) retains all substantive tokens of the shorter side.
        let containment = if min_substantive > 0 {
            ratio_per_mille(shared_substantive, min_substantive)
        } else {
            0
        };
        let combined = dice.max(containment.saturating_mul(7) / 10);
        if combined > 0 {
            return combined;
        }
    }

    // Fallback for single-word / typo edits (e.g. `color` -> `colour`, `recieve` -> `receive`).
    if old.sorted_tokens.len() <= 3 && new.sorted_tokens.len() <= 3 {
        let char_sim = char_prefix_suffix_similarity(old.body, new.body);
        if char_sim >= 500 {
            return char_sim;
        }
    }

    0
}

fn is_substantive_token(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
}

/// Allocation-free `O(|a| + |b|)` multiset intersection over pre-sorted token slices.
fn sorted_multiset_overlap(a: &[&str], b: &[&str]) -> (usize, usize) {
    let mut i = 0usize;
    let mut j = 0usize;
    let mut shared_all = 0usize;
    let mut shared_substantive = 0usize;
    while i < a.len() && j < b.len() {
        match a[i].cmp(b[j]) {
            std::cmp::Ordering::Equal => {
                shared_all += 1;
                if is_substantive_token(a[i]) {
                    shared_substantive += 1;
                }
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
        }
    }
    (shared_all, shared_substantive)
}

fn ratio_per_mille(num: usize, den: usize) -> u32 {
    if den == 0 {
        return 0;
    }
    let scaled = num.saturating_mul(1_000) / den;
    u32::try_from(scaled).unwrap_or(1_000)
}

fn char_prefix_suffix_similarity(a: &str, b: &str) -> u32 {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let max_len = a_chars.len().max(b_chars.len());
    if max_len == 0 {
        return 0;
    }
    let prefix = a_chars
        .iter()
        .zip(&b_chars)
        .take_while(|(x, y)| x == y)
        .count();
    let rem_a = &a_chars[prefix..];
    let rem_b = &b_chars[prefix..];
    let suffix = rem_a
        .iter()
        .rev()
        .zip(rem_b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    ratio_per_mille(prefix.saturating_add(suffix), max_len)
}

/// Computes intra-line decoration spans for a single paired `(old_line, new_line)`.
///
/// - When the two lines differ only in leading indentation, returns [`IntralineSpanKind::IndentDim`]
///   on the shifted leading whitespace with zero [`IntralineSpanKind::Emphasis`] spans.
/// - When Tree-sitter `old_syntax` or `new_syntax` spans are present, uses syntax token boundaries
///   for Difftastic-style novel-token emphasis and delimiter-aware wrapper matching.
/// - When neither side has syntax highlights (unsupported files or syntax highlighting disabled),
///   falls back to word tokenization with character-level refinement on high-similarity token edits.
#[must_use]
pub fn diff_line_pair(
    old_line: &str,
    new_line: &str,
    old_syntax: &[LineHighlightSpan],
    new_syntax: &[LineHighlightSpan],
) -> (Vec<IntralineSpan>, Vec<IntralineSpan>) {
    if old_line == new_line || old_line.len() > MAX_LINE_BYTES || new_line.len() > MAX_LINE_BYTES {
        return (Vec::new(), Vec::new());
    }

    let (old_indent, new_indent) = (leading_indent_len(old_line), leading_indent_len(new_line));
    let (old_body, new_body) = (&old_line[old_indent..], &new_line[new_indent..]);
    let common_ws = old_line[..old_indent]
        .bytes()
        .zip(new_line[..new_indent].bytes())
        .take_while(|(a, b)| a == b)
        .count();

    let (mut old_spans, mut new_spans) = (Vec::new(), Vec::new());
    if old_body == new_body {
        push_indent_dim_spans(
            common_ws,
            old_indent,
            new_indent,
            &mut old_spans,
            &mut new_spans,
        );
        return (old_spans, new_spans);
    }
    if old_body.is_empty() || new_body.is_empty() {
        return (old_spans, new_spans);
    }

    let has_syntax = !old_syntax.is_empty() || !new_syntax.is_empty();
    let old_tokens = tokenize_line_body(old_line, old_indent, old_syntax);
    let new_tokens = tokenize_line_body(new_line, new_indent, new_syntax);

    let related =
        if old_tokens.len() > MAX_TOKENS_PER_LINE || new_tokens.len() > MAX_TOKENS_PER_LINE {
            append_prefix_suffix_fallback(
                old_body,
                old_indent,
                new_body,
                new_indent,
                &mut old_spans,
                &mut new_spans,
            );
            !old_spans.is_empty() || !new_spans.is_empty()
        } else {
            diff_token_bodies(
                old_body,
                old_indent,
                new_body,
                new_indent,
                &old_tokens,
                &new_tokens,
                has_syntax,
                &mut old_spans,
                &mut new_spans,
            )
        };

    if related {
        push_indent_dim_spans(
            common_ws,
            old_indent,
            new_indent,
            &mut old_spans,
            &mut new_spans,
        );
    }
    (merge_spans(old_spans), merge_spans(new_spans))
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pure body-diff helper keeps diff_line_pair concise without allocating intermediate structs"
)]
fn diff_token_bodies(
    old_body: &str,
    old_indent: usize,
    new_body: &str,
    new_indent: usize,
    old_tokens: &[Token<'_>],
    new_tokens: &[Token<'_>],
    has_syntax: bool,
    old_spans: &mut Vec<IntralineSpan>,
    new_spans: &mut Vec<IntralineSpan>,
) -> bool {
    let (mut old_to_new, mut new_to_old) = align_tokens(old_tokens, new_tokens);
    let old_partners = compute_delimiter_partners(old_tokens);
    let new_partners = compute_delimiter_partners(new_tokens);

    repair_delimiter_alignment(
        old_tokens,
        new_tokens,
        &old_partners,
        &new_partners,
        &mut old_to_new,
        &mut new_to_old,
    );

    let matched_non_ws = old_to_new
        .iter()
        .enumerate()
        .filter(|&(oi, mapped)| mapped.is_some() && !old_tokens[oi].is_whitespace)
        .count();

    if matched_non_ws == 0 {
        if !has_syntax && char_prefix_suffix_similarity(old_body, new_body) >= 500 {
            append_char_diff_spans(
                old_body, old_indent, new_body, new_indent, old_spans, new_spans,
            );
            return true;
        }
        return false;
    }

    collect_emphasis_spans(
        old_tokens,
        new_tokens,
        &old_to_new,
        has_syntax,
        old_spans,
        new_spans,
    );
    true
}

fn push_indent_dim_spans(
    common_ws: usize,
    old_indent: usize,
    new_indent: usize,
    old_spans: &mut Vec<IntralineSpan>,
    new_spans: &mut Vec<IntralineSpan>,
) {
    if common_ws < old_indent {
        old_spans.push(IntralineSpan {
            start_byte: common_ws,
            end_byte: old_indent,
            kind: IntralineSpanKind::IndentDim,
        });
    }
    if common_ws < new_indent {
        new_spans.push(IntralineSpan {
            start_byte: common_ws,
            end_byte: new_indent,
            kind: IntralineSpanKind::IndentDim,
        });
    }
}

fn leading_indent_len(line: &str) -> usize {
    line.bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DelimKind {
    Paren,
    Bracket,
    Brace,
    Angle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DelimRole {
    Open(DelimKind),
    Close(DelimKind),
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Token<'a> {
    start: usize,
    end: usize,
    text: &'a str,
    delim: DelimRole,
    is_whitespace: bool,
}

fn tokenize_line_body<'a>(
    line: &'a str,
    body_start: usize,
    syntax_spans: &[LineHighlightSpan],
) -> Vec<Token<'a>> {
    let mut tokens = Vec::new();
    let line_len = line.len();
    if body_start >= line_len {
        return tokens;
    }

    if syntax_spans.is_empty() {
        tokenize_plain_segment(&line[body_start..], body_start, &mut tokens);
        return tokens;
    }

    let mut cursor = body_start;
    for span in syntax_spans {
        let start = span.start_byte.clamp(body_start, line_len);
        let end = span.end_byte.clamp(start, line_len);
        if start >= end || !line.is_char_boundary(start) || !line.is_char_boundary(end) {
            continue;
        }
        if start < cursor {
            continue;
        }
        if start > cursor {
            tokenize_plain_segment(&line[cursor..start], cursor, &mut tokens);
        }

        let seg = &line[start..end];
        let keep_atomic = match span.kind {
            HighlightKind::Keyword
            | HighlightKind::Function
            | HighlightKind::Type
            | HighlightKind::Number => !seg.chars().any(is_delim_or_ws),
            HighlightKind::String => !seg.chars().any(char::is_whitespace),
            HighlightKind::Comment | HighlightKind::Operator | _ => false,
        };

        if keep_atomic {
            tokens.push(Token {
                start,
                end,
                text: seg,
                delim: DelimRole::None,
                is_whitespace: false,
            });
        } else {
            tokenize_plain_segment(seg, start, &mut tokens);
        }
        cursor = end;
    }

    if cursor < line_len {
        tokenize_plain_segment(&line[cursor..], cursor, &mut tokens);
    }

    tokens
}

fn is_delim_or_ws(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>')
}

fn is_latin_word_char(ch: char) -> bool {
    if ch == '_' {
        return true;
    }
    ch.is_alphanumeric() && char_display_width(ch) == 1
}

fn scan_run_end(segment: &str, start: usize, pred: impl Fn(char) -> bool) -> usize {
    let mut end = start;
    for ch in segment[start..].chars() {
        if pred(ch) {
            end += ch.len_utf8();
        } else {
            break;
        }
    }
    end
}

fn tokenize_plain_segment<'a>(segment: &'a str, base_offset: usize, out: &mut Vec<Token<'a>>) {
    let bytes = segment.as_bytes();
    let mut i = 0usize;

    while let Some(ch) = segment[i..].chars().next() {
        let (end, delim, is_whitespace) = if ch.is_whitespace() {
            (
                scan_run_end(segment, i, char::is_whitespace),
                DelimRole::None,
                true,
            )
        } else if let Some(op_len) = multi_char_operator_len(&bytes[i..]) {
            (i + op_len, DelimRole::None, false)
        } else if let Some(delim) = single_char_delim(ch) {
            (i + ch.len_utf8(), delim, false)
        } else if is_latin_word_char(ch) {
            (
                scan_run_end(segment, i, is_latin_word_char),
                DelimRole::None,
                false,
            )
        } else {
            (i + ch.len_utf8(), DelimRole::None, false)
        };

        out.push(Token {
            start: base_offset + i,
            end: base_offset + end,
            text: &segment[i..end],
            delim,
            is_whitespace,
        });
        i = end;
    }
}

const fn single_char_delim(ch: char) -> Option<DelimRole> {
    match ch {
        '(' => Some(DelimRole::Open(DelimKind::Paren)),
        ')' => Some(DelimRole::Close(DelimKind::Paren)),
        '[' => Some(DelimRole::Open(DelimKind::Bracket)),
        ']' => Some(DelimRole::Close(DelimKind::Bracket)),
        '{' => Some(DelimRole::Open(DelimKind::Brace)),
        '}' => Some(DelimRole::Close(DelimKind::Brace)),
        '<' => Some(DelimRole::Open(DelimKind::Angle)),
        '>' => Some(DelimRole::Close(DelimKind::Angle)),
        _ => None,
    }
}

fn multi_char_operator_len(rem: &[u8]) -> Option<usize> {
    if rem.len() >= 3 && matches!(&rem[..3], b"..=" | b"===" | b"!==" | b"<<=" | b">>=") {
        return Some(3);
    }
    // Intentionally omit `<<` and `>>` so nested generic closers like `Option<Vec<T>>` stay split
    // into individual angle-bracket delimiter tokens.
    if rem.len() >= 2
        && matches!(
            &rem[..2],
            b"=="
                | b"!="
                | b"<="
                | b">="
                | b"->"
                | b"=>"
                | b"::"
                | b"&&"
                | b"||"
                | b"+="
                | b"-="
                | b"*="
                | b"/="
                | b".."
                | b"//"
                | b"/*"
                | b"*/"
        )
    {
        return Some(2);
    }
    None
}

#[derive(Default)]
struct DelimStacks {
    stacks: [Vec<usize>; 4],
}

impl DelimStacks {
    const fn slot(kind: DelimKind) -> usize {
        match kind {
            DelimKind::Paren => 0,
            DelimKind::Bracket => 1,
            DelimKind::Brace => 2,
            DelimKind::Angle => 3,
        }
    }

    fn push(&mut self, kind: DelimKind, idx: usize) {
        self.stacks[Self::slot(kind)].push(idx);
    }

    fn pop_pair(&mut self, kind: DelimKind, close_idx: usize, partners: &mut [Option<usize>]) {
        if let Some(open) = self.stacks[Self::slot(kind)].pop() {
            partners[open] = Some(close_idx);
            partners[close_idx] = Some(open);
        }
    }

    fn clear_angles(&mut self) {
        self.stacks[Self::slot(DelimKind::Angle)].clear();
    }
}

fn is_generic_angle_attached(tokens: &[Token<'_>], idx: usize) -> bool {
    let Some(prev) = idx.checked_sub(1).and_then(|p| tokens.get(p)) else {
        return false;
    };
    !prev.is_whitespace
        && (prev.text == "::"
            || prev
                .text
                .chars()
                .last()
                .is_some_and(|c| c.is_alphanumeric() || c == '_'))
}

/// Computes symmetric delimiter partner indices for balanced `()`, `[]`, `{}` pairs and
/// identifier-attached generic `<>` pairs (avoiding comparison operators like `a < b && c > d`).
fn compute_delimiter_partners(tokens: &[Token<'_>]) -> Vec<Option<usize>> {
    let mut partners = vec![None; tokens.len()];
    let mut stacks = DelimStacks::default();

    for (idx, tok) in tokens.iter().enumerate() {
        match tok.delim {
            DelimRole::Open(DelimKind::Angle) => {
                if is_generic_angle_attached(tokens, idx) {
                    stacks.push(DelimKind::Angle, idx);
                }
            }
            DelimRole::Open(kind) => {
                if kind == DelimKind::Brace {
                    stacks.clear_angles();
                }
                stacks.push(kind, idx);
            }
            DelimRole::Close(kind) => {
                if kind == DelimKind::Brace {
                    stacks.clear_angles();
                }
                stacks.pop_pair(kind, idx, &mut partners);
            }
            DelimRole::None => {
                if matches!(tok.text, ";" | "&&" | "||" | "==" | "!=") {
                    stacks.clear_angles();
                }
            }
        }
    }

    partners
}

/// Contiguity-aware token LCS alignment returning `(old_to_new, new_to_old)`.
///
/// Substantive tokens score higher than whitespace, and consecutive matched runs receive a small
/// contiguity bonus so unchanged expressions stay grouped together cleanly.
fn align_tokens(
    old_tokens: &[Token<'_>],
    new_tokens: &[Token<'_>],
) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
    let m = old_tokens.len();
    let n = new_tokens.len();
    let cols = n + 1;
    let neg_inf = i32::MIN / 4;

    let mut match_dp = vec![neg_inf; (m + 1) * cols];
    let mut skip_dp = vec![0i32; (m + 1) * cols];

    for i in 1..=m {
        let old_tok = old_tokens[i - 1];
        let tok_weight: i32 = if old_tok.is_whitespace { 4 } else { 10 };
        for j in 1..=n {
            let idx = i * cols + j;
            let best_up = match_dp[(i - 1) * cols + j].max(skip_dp[(i - 1) * cols + j]);
            let best_left = match_dp[i * cols + (j - 1)].max(skip_dp[i * cols + (j - 1)]);
            skip_dp[idx] = best_up.max(best_left);

            if old_tok.text == new_tokens[j - 1].text {
                let prev_diag = (i - 1) * cols + (j - 1);
                let from_match = if match_dp[prev_diag] > neg_inf / 2 {
                    match_dp[prev_diag].saturating_add(tok_weight + 2)
                } else {
                    neg_inf
                };
                let from_skip = skip_dp[prev_diag].saturating_add(tok_weight);
                match_dp[idx] = from_match.max(from_skip);
            }
        }
    }

    let mut old_to_new = vec![None; m];
    let mut new_to_old = vec![None; n];

    let mut i = m;
    let mut j = n;
    let mut in_match = match_dp[m * cols + n] >= skip_dp[m * cols + n];

    while i > 0 && j > 0 {
        let idx = i * cols + j;
        if in_match && match_dp[idx] > neg_inf / 2 {
            old_to_new[i - 1] = Some(j - 1);
            new_to_old[j - 1] = Some(i - 1);
            let tok_weight: i32 = if old_tokens[i - 1].is_whitespace {
                4
            } else {
                10
            };
            let prev_diag = (i - 1) * cols + (j - 1);
            let from_match = if match_dp[prev_diag] > neg_inf / 2 {
                match_dp[prev_diag].saturating_add(tok_weight + 2)
            } else {
                neg_inf
            };
            in_match = match_dp[idx] == from_match;
            i -= 1;
            j -= 1;
        } else {
            let best_up = match_dp[(i - 1) * cols + j].max(skip_dp[(i - 1) * cols + j]);
            let best_left = match_dp[i * cols + (j - 1)].max(skip_dp[i * cols + (j - 1)]);
            if best_up >= best_left {
                in_match = match_dp[(i - 1) * cols + j] >= skip_dp[(i - 1) * cols + j];
                i -= 1;
            } else {
                in_match = match_dp[i * cols + (j - 1)] >= skip_dp[i * cols + (j - 1)];
                j -= 1;
            }
        }
    }

    (old_to_new, new_to_old)
}

/// Repairs cross-paired and wrapper-detached delimiter matches symmetrically across `old` and `new`.
fn repair_delimiter_alignment(
    old_tokens: &[Token<'_>],
    new_tokens: &[Token<'_>],
    old_partners: &[Option<usize>],
    new_partners: &[Option<usize>],
    old_to_new: &mut [Option<usize>],
    new_to_old: &mut [Option<usize>],
) {
    for _ in 0..MAX_DELIM_REPAIR_PASSES {
        let changed_fwd = repair_direction(
            old_tokens,
            new_tokens,
            old_partners,
            new_partners,
            old_to_new,
            new_to_old,
        );
        let changed_rev = repair_direction(
            new_tokens,
            old_tokens,
            new_partners,
            old_partners,
            new_to_old,
            old_to_new,
        );
        if !changed_fwd && !changed_rev {
            break;
        }
    }
}

fn repair_direction(
    src_tokens: &[Token<'_>],
    dst_tokens: &[Token<'_>],
    src_partners: &[Option<usize>],
    dst_partners: &[Option<usize>],
    src_to_dst: &mut [Option<usize>],
    dst_to_src: &mut [Option<usize>],
) -> bool {
    let mut changed = false;
    for s_open in 0..src_tokens.len() {
        let Some(s_close) = src_partners[s_open].filter(|&c| c > s_open) else {
            continue;
        };
        let DelimRole::Open(kind) = src_tokens[s_open].delim else {
            continue;
        };
        if repair_single_pair(
            kind,
            s_open,
            s_close,
            dst_tokens,
            dst_partners,
            src_to_dst,
            dst_to_src,
        ) {
            changed = true;
        }
    }
    changed
}

fn repair_single_pair(
    kind: DelimKind,
    s_open: usize,
    s_close: usize,
    dst_tokens: &[Token<'_>],
    dst_partners: &[Option<usize>],
    src_to_dst: &mut [Option<usize>],
    dst_to_src: &mut [Option<usize>],
) -> bool {
    match (src_to_dst[s_open], src_to_dst[s_close]) {
        (Some(d_open), Some(d_close)) if dst_partners[d_open] != Some(d_close) => {
            let Some((new_open, new_close)) = choose_consistent_delimiter_pair(
                s_open,
                s_close,
                d_open,
                d_close,
                dst_partners,
                src_to_dst,
                dst_to_src,
            ) else {
                return false;
            };
            remap_pair(s_open, s_close, new_open, new_close, src_to_dst, dst_to_src);
            true
        }
        (Some(d_open), Some(d_close))
            if dst_partners[d_open] == Some(d_close)
                && d_open > 0
                && dst_to_src[d_open - 1].is_none() =>
        {
            let Some((outer_open, outer_close)) = find_enclosing_attached_pair(
                kind,
                s_open,
                s_close,
                d_open,
                d_close,
                dst_tokens,
                dst_partners,
                src_to_dst,
                dst_to_src,
            ) else {
                return false;
            };
            remap_pair(
                s_open,
                s_close,
                outer_open,
                outer_close,
                src_to_dst,
                dst_to_src,
            );
            true
        }
        (Some(d_open), None) => try_bind_partner_half(
            s_close,
            dst_partners[d_open].filter(|&tc| tc > d_open),
            src_to_dst,
            dst_to_src,
        ),
        (None, Some(d_close)) => try_bind_partner_half(
            s_open,
            dst_partners[d_close].filter(|&to| to < d_close),
            src_to_dst,
            dst_to_src,
        ),
        _ => false,
    }
}

fn try_bind_partner_half(
    src_idx: usize,
    target: Option<usize>,
    src_to_dst: &mut [Option<usize>],
    dst_to_src: &mut [Option<usize>],
) -> bool {
    let Some(dst_idx) = target else {
        return false;
    };
    if dst_to_src[dst_idx].is_some() || !can_remap_monotonic(src_idx, dst_idx, src_to_dst) {
        return false;
    }
    src_to_dst[src_idx] = Some(dst_idx);
    dst_to_src[dst_idx] = Some(src_idx);
    true
}

fn choose_consistent_delimiter_pair(
    s_open: usize,
    s_close: usize,
    d_open: usize,
    d_close: usize,
    dst_partners: &[Option<usize>],
    src_to_dst: &[Option<usize>],
    dst_to_src: &[Option<usize>],
) -> Option<(usize, usize)> {
    let cand_a = dst_partners[d_open]
        .filter(|&tc| {
            tc > d_open && dst_to_src[tc].is_none() && can_remap_monotonic(s_close, tc, src_to_dst)
        })
        .map(|tc| (d_open, tc));
    let cand_b = dst_partners[d_close]
        .filter(|&to| {
            to < d_close && dst_to_src[to].is_none() && can_remap_monotonic(s_open, to, src_to_dst)
        })
        .map(|to| (to, d_close));

    match (cand_a, cand_b) {
        (Some(a), Some(b)) => {
            let score_a = pair_attachment_score(s_open, s_close, a.0, a.1, src_to_dst, dst_to_src);
            let score_b = pair_attachment_score(s_open, s_close, b.0, b.1, src_to_dst, dst_to_src);
            if score_a >= score_b { Some(a) } else { Some(b) }
        }
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pure delimiter-pair lookup inspects source/destination alignment tables without allocating"
)]
fn find_enclosing_attached_pair(
    kind: DelimKind,
    s_open: usize,
    s_close: usize,
    d_open: usize,
    d_close: usize,
    dst_tokens: &[Token<'_>],
    dst_partners: &[Option<usize>],
    src_to_dst: &[Option<usize>],
    dst_to_src: &[Option<usize>],
) -> Option<(usize, usize)> {
    let expected_prev_src = s_open.checked_sub(1);

    for cand_open in (0..d_open).rev() {
        if dst_tokens[cand_open].delim != DelimRole::Open(kind) || dst_to_src[cand_open].is_some() {
            continue;
        }
        let Some(cand_close) = dst_partners[cand_open] else {
            continue;
        };
        if cand_close <= d_close || dst_to_src[cand_close].is_some() {
            continue;
        }
        let attached_to_caller = cand_open > 0
            && expected_prev_src.is_some()
            && dst_to_src[cand_open - 1] == expected_prev_src;
        if attached_to_caller
            && can_remap_monotonic(s_open, cand_open, src_to_dst)
            && can_remap_monotonic(s_close, cand_close, src_to_dst)
        {
            return Some((cand_open, cand_close));
        }
    }
    None
}

fn pair_attachment_score(
    s_open: usize,
    s_close: usize,
    d_open: usize,
    d_close: usize,
    src_to_dst: &[Option<usize>],
    dst_to_src: &[Option<usize>],
) -> u8 {
    let mut score = 0u8;
    if s_open > 0 && d_open > 0 && dst_to_src[d_open - 1] == Some(s_open - 1) {
        score += 3;
    }
    if s_open + 1 < src_to_dst.len()
        && d_open + 1 < dst_to_src.len()
        && dst_to_src[d_open + 1] == Some(s_open + 1)
    {
        score += 2;
    }
    if s_close > 0 && d_close > 0 && dst_to_src[d_close - 1] == Some(s_close - 1) {
        score += 2;
    }
    if s_close + 1 < src_to_dst.len()
        && d_close + 1 < dst_to_src.len()
        && dst_to_src[d_close + 1] == Some(s_close + 1)
    {
        score += 1;
    }
    score
}

fn remap_pair(
    s_open: usize,
    s_close: usize,
    new_d_open: usize,
    new_d_close: usize,
    src_to_dst: &mut [Option<usize>],
    dst_to_src: &mut [Option<usize>],
) {
    if let Some(old_d_open) = src_to_dst[s_open] {
        dst_to_src[old_d_open] = None;
    }
    if let Some(old_d_close) = src_to_dst[s_close] {
        dst_to_src[old_d_close] = None;
    }
    src_to_dst[s_open] = Some(new_d_open);
    src_to_dst[s_close] = Some(new_d_close);
    dst_to_src[new_d_open] = Some(s_open);
    dst_to_src[new_d_close] = Some(s_close);
}

fn can_remap_monotonic(s_idx: usize, target_d: usize, src_to_dst: &[Option<usize>]) -> bool {
    if let Some(prev_d) = src_to_dst[..s_idx].iter().rev().flatten().next().copied() {
        if prev_d >= target_d {
            return false;
        }
    }
    if let Some(next_d) = src_to_dst[s_idx + 1..].iter().flatten().next().copied() {
        if next_d <= target_d {
            return false;
        }
    }
    true
}

/// Walks unmatched gaps between consecutive matched token anchors and emits `Emphasis` spans,
/// applying character-level refinement on single-token replacements when Tree-sitter highlights
/// are absent (`!has_syntax`).
fn collect_emphasis_spans(
    old_tokens: &[Token<'_>],
    new_tokens: &[Token<'_>],
    old_to_new: &[Option<usize>],
    has_syntax: bool,
    old_out: &mut Vec<IntralineSpan>,
    new_out: &mut Vec<IntralineSpan>,
) {
    let mut anchors: Vec<(usize, usize)> = old_to_new
        .iter()
        .enumerate()
        .filter_map(|(oi, ni)| ni.map(|n| (oi, n)))
        .collect();
    anchors.push((old_tokens.len(), new_tokens.len()));

    let mut prev_o = 0usize;
    let mut prev_n = 0usize;

    for (next_o, next_n) in anchors {
        let old_gap = &old_tokens[prev_o..next_o];
        let new_gap = &new_tokens[prev_n..next_n];

        if !has_syntax
            && old_gap.len() == 1
            && new_gap.len() == 1
            && !old_gap[0].is_whitespace
            && !new_gap[0].is_whitespace
            && old_gap[0].delim == DelimRole::None
            && new_gap[0].delim == DelimRole::None
            && is_substantive_token(old_gap[0].text)
            && is_substantive_token(new_gap[0].text)
            && char_prefix_suffix_similarity(old_gap[0].text, new_gap[0].text) >= 500
        {
            append_char_diff_spans(
                old_gap[0].text,
                old_gap[0].start,
                new_gap[0].text,
                new_gap[0].start,
                old_out,
                new_out,
            );
        } else {
            for tok in old_gap {
                old_out.push(IntralineSpan {
                    start_byte: tok.start,
                    end_byte: tok.end,
                    kind: IntralineSpanKind::Emphasis,
                });
            }
            for tok in new_gap {
                new_out.push(IntralineSpan {
                    start_byte: tok.start,
                    end_byte: tok.end,
                    kind: IntralineSpanKind::Emphasis,
                });
            }
        }

        prev_o = next_o.saturating_add(1);
        prev_n = next_n.saturating_add(1);
    }
}

/// Character-level diff refinement for high-similarity token edits in unsupported files.
fn append_char_diff_spans(
    old_text: &str,
    old_offset: usize,
    new_text: &str,
    new_offset: usize,
    old_out: &mut Vec<IntralineSpan>,
    new_out: &mut Vec<IntralineSpan>,
) {
    let old_chars: Vec<(usize, char)> = old_text.char_indices().collect();
    let new_chars: Vec<(usize, char)> = new_text.char_indices().collect();

    if old_chars.len() > MAX_CHAR_LCS_LEN || new_chars.len() > MAX_CHAR_LCS_LEN {
        append_prefix_suffix_fallback(old_text, old_offset, new_text, new_offset, old_out, new_out);
        return;
    }

    let m = old_chars.len();
    let n = new_chars.len();
    let cols = n + 1;
    let mut dp = vec![0u16; (m + 1) * cols];

    for i in 1..=m {
        for j in 1..=n {
            dp[i * cols + j] = if old_chars[i - 1].1 == new_chars[j - 1].1 {
                dp[(i - 1) * cols + (j - 1)].saturating_add(1)
            } else {
                dp[(i - 1) * cols + j].max(dp[i * cols + (j - 1)])
            };
        }
    }

    let mut old_matched = vec![false; m];
    let mut new_matched = vec![false; n];
    let mut i = m;
    let mut j = n;
    while i > 0 && j > 0 {
        if old_chars[i - 1].1 == new_chars[j - 1].1 {
            old_matched[i - 1] = true;
            new_matched[j - 1] = true;
            i -= 1;
            j -= 1;
        } else if dp[(i - 1) * cols + j] >= dp[i * cols + (j - 1)] {
            i -= 1;
        } else {
            j -= 1;
        }
    }

    push_unmatched_char_spans(&old_chars, &old_matched, old_offset, old_out);
    push_unmatched_char_spans(&new_chars, &new_matched, new_offset, new_out);
}

fn push_unmatched_char_spans(
    chars: &[(usize, char)],
    matched: &[bool],
    base_offset: usize,
    out: &mut Vec<IntralineSpan>,
) {
    for (idx, &(byte_pos, ch)) in chars.iter().enumerate() {
        if !matched[idx] {
            out.push(IntralineSpan {
                start_byte: base_offset + byte_pos,
                end_byte: base_offset + byte_pos + ch.len_utf8(),
                kind: IntralineSpanKind::Emphasis,
            });
        }
    }
}

/// Linear-time UTF-8-safe common-prefix / common-suffix fallback for very long lines/tokens.
fn append_prefix_suffix_fallback(
    old_text: &str,
    old_offset: usize,
    new_text: &str,
    new_offset: usize,
    old_out: &mut Vec<IntralineSpan>,
    new_out: &mut Vec<IntralineSpan>,
) {
    let prefix_bytes: usize = old_text
        .chars()
        .zip(new_text.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();

    let rem_old = &old_text[prefix_bytes..];
    let rem_new = &new_text[prefix_bytes..];

    let suffix_bytes: usize = rem_old
        .chars()
        .rev()
        .zip(rem_new.chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();

    let old_diff_end = old_text.len().saturating_sub(suffix_bytes);
    let new_diff_end = new_text.len().saturating_sub(suffix_bytes);

    if prefix_bytes == 0 && suffix_bytes == 0 {
        return;
    }

    if prefix_bytes < old_diff_end {
        old_out.push(IntralineSpan {
            start_byte: old_offset + prefix_bytes,
            end_byte: old_offset + old_diff_end,
            kind: IntralineSpanKind::Emphasis,
        });
    }
    if prefix_bytes < new_diff_end {
        new_out.push(IntralineSpan {
            start_byte: new_offset + prefix_bytes,
            end_byte: new_offset + new_diff_end,
            kind: IntralineSpanKind::Emphasis,
        });
    }
}

/// Sorts and merges contiguous spans with identical [`IntralineSpanKind`].
fn merge_spans(mut spans: Vec<IntralineSpan>) -> Vec<IntralineSpan> {
    spans.retain(|s| s.start_byte < s.end_byte);
    spans.sort_by_key(|s| (s.start_byte, s.end_byte));

    let mut merged: Vec<IntralineSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        if let Some(last) = merged.last_mut() {
            if last.kind == span.kind && span.start_byte <= last.end_byte {
                last.end_byte = last.end_byte.max(span.end_byte);
                continue;
            }
        }
        merged.push(span);
    }
    merged
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use diffvet_core::{DiffLine, DiffLineKind, FileDiff, FileStatus, Hunk, HunkId};
    use diffvet_langs::{HighlightKind, LineHighlightSpan};

    use crate::highlight::build_file_highlights;

    use super::{IntralineSpan, IntralineSpanKind, build_file_intraline_diff, diff_line_pair};

    fn slices<'a>(line: &'a str, spans: &[IntralineSpan], kind: IntralineSpanKind) -> Vec<&'a str> {
        spans
            .iter()
            .filter(|s| s.kind == kind)
            .map(|s| &line[s.start_byte..s.end_byte])
            .collect()
    }

    #[test]
    fn emphasizes_only_wrapper_tokens_and_delimiters_when_wrapping_and_unwrapping() {
        // 1. Outer function wrapper: `foo(x)` -> `bar(foo(x))`
        let old = "foo(x)";
        let new = "bar(foo(x))";
        let (old_spans, new_spans) = diff_line_pair(old, new, &[], &[]);
        assert_eq!(old_spans, Vec::new());
        assert_eq!(
            slices(new, &new_spans, IntralineSpanKind::Emphasis),
            vec!["bar(", ")"]
        );

        // 2. Unwrapping outer function: `bar(foo(x))` -> `foo(x)`
        let (unwrap_old, unwrap_new) = diff_line_pair(new, old, &[], &[]);
        assert_eq!(
            slices(new, &unwrap_old, IntralineSpanKind::Emphasis),
            vec!["bar(", ")"]
        );
        assert_eq!(unwrap_new, Vec::new());

        // 3. Parenthesis wrapper: `x` -> `(x)` and `(x)` -> `x`
        let (p_old, p_new) = diff_line_pair("x", "(x)", &[], &[]);
        assert_eq!(p_old, Vec::new());
        assert_eq!(
            slices("(x)", &p_new, IntralineSpanKind::Emphasis),
            vec!["(", ")"]
        );
        let (up_old, up_new) = diff_line_pair("(x)", "x", &[], &[]);
        assert_eq!(
            slices("(x)", &up_old, IntralineSpanKind::Emphasis),
            vec!["(", ")"]
        );
        assert_eq!(up_new, Vec::new());

        // 4. Inner function wrapper: `foo(x)` -> `foo(bar(x))` keeps outer `foo(...)` intact.
        let inner_new = "foo(bar(x))";
        let (in_old, in_new) = diff_line_pair("foo(x)", inner_new, &[], &[]);
        assert_eq!(in_old, Vec::new());
        assert_eq!(
            slices(inner_new, &in_new, IntralineSpanKind::Emphasis),
            vec!["bar(", ")"]
        );

        // 5. Inner unwrapping: `foo(bar(x))` -> `foo(x)`
        let (un_in_old, un_in_new) = diff_line_pair(inner_new, "foo(x)", &[], &[]);
        assert_eq!(
            slices(inner_new, &un_in_old, IntralineSpanKind::Emphasis),
            vec!["bar(", ")"]
        );
        assert_eq!(un_in_new, Vec::new());

        // 6. Generic angle-bracket wrapper: `Vec<T>` -> `Option<Vec<T>>`
        let gen_old = "Vec<T>";
        let gen_new = "Option<Vec<T>>";
        let (g_old, g_new) = diff_line_pair(gen_old, gen_new, &[], &[]);
        assert_eq!(g_old, Vec::new());
        assert_eq!(
            slices(gen_new, &g_new, IntralineSpanKind::Emphasis),
            vec!["Option<", ">"]
        );
    }

    #[test]
    fn dims_leading_indentation_only_shifts_without_emphasizing_code() {
        let old = "    let x = compute(a, b);";
        let new = "        let x = compute(a, b);";
        let (old_spans, new_spans) = diff_line_pair(old, new, &[], &[]);

        assert_eq!(old_spans, Vec::new());
        assert_eq!(
            new_spans,
            vec![IntralineSpan {
                start_byte: 4,
                end_byte: 8,
                kind: IntralineSpanKind::IndentDim,
            }]
        );
        assert_eq!(
            slices(new, &new_spans, IntralineSpanKind::Emphasis),
            Vec::<&str>::new()
        );

        // Mixed tabs-to-spaces indentation shift dims both sides without emphasizing the body.
        let tab_old = "\treturn value;";
        let space_new = "    return value;";
        let (t_old, t_new) = diff_line_pair(tab_old, space_new, &[], &[]);
        assert_eq!(
            slices(tab_old, &t_old, IntralineSpanKind::IndentDim),
            vec!["\t"]
        );
        assert_eq!(
            slices(space_new, &t_new, IntralineSpanKind::IndentDim),
            vec!["    "]
        );
        assert_eq!(
            slices(tab_old, &t_old, IntralineSpanKind::Emphasis),
            Vec::<&str>::new()
        );
        assert_eq!(
            slices(space_new, &t_new, IntralineSpanKind::Emphasis),
            Vec::<&str>::new()
        );

        // Combined re-indentation + token change dims indentation and emphasizes only the token.
        let both_old = "  let x = 1;";
        let both_new = "      let x = 2;";
        let (b_old, b_new) = diff_line_pair(both_old, both_new, &[], &[]);
        assert_eq!(
            slices(both_old, &b_old, IntralineSpanKind::Emphasis),
            vec!["1"]
        );
        assert_eq!(
            slices(both_new, &b_new, IntralineSpanKind::IndentDim),
            vec!["    "]
        );
        assert_eq!(
            slices(both_new, &b_new, IntralineSpanKind::Emphasis),
            vec!["2"]
        );
    }

    #[test]
    fn prefers_treesitter_token_spans_and_falls_back_to_word_and_char_for_unsupported_files() {
        // Tree-sitter spans keep novel identifiers & compact strings as whole semantic tokens.
        let old_code = "let old_val = \"legacy\";";
        let new_code = "let new_val = \"valid\";";
        let old_syn = vec![
            LineHighlightSpan {
                start_byte: 0,
                end_byte: 3,
                kind: HighlightKind::Keyword,
            },
            LineHighlightSpan {
                start_byte: 14,
                end_byte: 22,
                kind: HighlightKind::String,
            },
        ];
        let new_syn = vec![
            LineHighlightSpan {
                start_byte: 0,
                end_byte: 3,
                kind: HighlightKind::Keyword,
            },
            LineHighlightSpan {
                start_byte: 14,
                end_byte: 21,
                kind: HighlightKind::String,
            },
        ];
        let (ts_old, ts_new) = diff_line_pair(old_code, new_code, &old_syn, &new_syn);
        assert_eq!(
            slices(old_code, &ts_old, IntralineSpanKind::Emphasis),
            vec!["old_val", "\"legacy\""]
        );
        assert_eq!(
            slices(new_code, &ts_new, IntralineSpanKind::Emphasis),
            vec!["new_val", "\"valid\""]
        );

        // Unsupported file (no syntax spans) uses word diff + character-level typo refinement.
        let old_txt = "fix typo: helllo color data";
        let new_txt = "fix typo: hello colour data";
        let (txt_old, txt_new) = diff_line_pair(old_txt, new_txt, &[], &[]);
        assert_eq!(
            slices(old_txt, &txt_old, IntralineSpanKind::Emphasis),
            vec!["l"]
        );
        assert_eq!(
            slices(new_txt, &txt_new, IntralineSpanKind::Emphasis),
            vec!["u"]
        );

        // UTF-8 / CJK text without spaces diffs cleanly at character boundaries without panicking.
        let old_cjk = "日本語テスト";
        let new_cjk = "日本語デモ";
        let (cjk_old, cjk_new) = diff_line_pair(old_cjk, new_cjk, &[], &[]);
        assert_eq!(
            slices(old_cjk, &cjk_old, IntralineSpanKind::Emphasis),
            vec!["テスト"]
        );
        assert_eq!(
            slices(new_cjk, &cjk_new, IntralineSpanKind::Emphasis),
            vec!["デモ"]
        );
    }

    fn diff_line(
        kind: DiffLineKind,
        old_line_no: Option<u32>,
        new_line_no: Option<u32>,
        content: &str,
    ) -> DiffLine {
        DiffLine {
            kind,
            old_line_no,
            new_line_no,
            content: content.to_owned(),
        }
    }

    #[test]
    fn pairs_best_matching_lines_in_unbalanced_runs_and_skips_unrelated_lines() {
        let lines = vec![
            diff_line(
                DiffLineKind::Context,
                Some(1),
                Some(1),
                "pub fn verify(count: usize) -> bool {",
            ),
            diff_line(DiffLineKind::Removed, Some(2), None, "    count > 0"),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(2),
                "    // verify threshold",
            ),
            diff_line(DiffLineKind::Added, None, Some(3), "    let tag = \"ok\";"),
            diff_line(DiffLineKind::Added, None, Some(4), "    count > 7"),
            diff_line(DiffLineKind::Context, Some(3), Some(5), "}"),
        ];
        let path = PathBuf::from("src/lib.rs");
        let hunk = Hunk {
            id: HunkId::compute(&path, 1, 3, 1, 5, &lines),
            header: "@@ -1,3 +1,5 @@".to_owned(),
            section_header: None,
            old_start: 1,
            old_count: 3,
            new_start: 1,
            new_count: 5,
            lines,
        };
        let file = FileDiff::new(path, None, FileStatus::Modified, vec![hunk]);
        let highlights = build_file_highlights(&file, &HashMap::new());
        let intraline = build_file_intraline_diff(&file, Some(&highlights));

        assert_eq!(intraline.for_diff_line(0, 2), &[]);
        assert_eq!(intraline.for_diff_line(0, 3), &[]);
        assert_eq!(
            slices(
                "    count > 0",
                intraline.for_diff_line(0, 1),
                IntralineSpanKind::Emphasis
            ),
            vec!["0"]
        );
        assert_eq!(
            slices(
                "    count > 7",
                intraline.for_diff_line(0, 4),
                IntralineSpanKind::Emphasis
            ),
            vec!["7"]
        );

        let (unrel_old, unrel_new) = diff_line_pair(
            "pub fn legacy() -> i32 {",
            "plain documentation note",
            &[],
            &[],
        );
        assert_eq!(unrel_old, Vec::new());
        assert_eq!(unrel_new, Vec::new());
    }

    #[test]
    fn handles_binary_empty_and_overlong_lines_without_panicking() {
        let binary = FileDiff::new(
            PathBuf::from("img.png"),
            None,
            FileStatus::Binary,
            Vec::new(),
        );
        assert!(build_file_intraline_diff(&binary, None).is_empty());

        let huge_a = "a".repeat(5_000);
        let huge_b = format!("{}b", "a".repeat(4_999));
        let (h_old, h_new) = diff_line_pair(&huge_a, &huge_b, &[], &[]);
        assert_eq!(h_old, Vec::new());
        assert_eq!(h_new, Vec::new());

        // Lines exceeding MAX_TOKENS_PER_LINE use linear UTF-8-safe prefix/suffix fallback.
        let many_old = format!("{} old_tail", "a ".repeat(260));
        let many_new = format!("{} new_tail", "a ".repeat(260));
        let (m_old, m_new) = diff_line_pair(&many_old, &many_new, &[], &[]);
        assert_eq!(
            slices(&many_old, &m_old, IntralineSpanKind::Emphasis),
            vec!["old"]
        );
        assert_eq!(
            slices(&many_new, &m_new, IntralineSpanKind::Emphasis),
            vec!["new"]
        );
    }

    #[test]
    fn tokenizes_comparison_operators_without_false_angle_pairing_and_skips_unrelated_indent_dim() {
        // `<=` and `>=` stay atomic operators rather than splitting into `<` / `>` + `=`.
        let cmp_old = "if a <= b { return; }";
        let cmp_new = "if a >= b { return; }";
        let (co, cn) = diff_line_pair(cmp_old, cmp_new, &[], &[]);
        assert_eq!(
            slices(cmp_old, &co, IntralineSpanKind::Emphasis),
            vec!["<="]
        );
        assert_eq!(
            slices(cmp_new, &cn, IntralineSpanKind::Emphasis),
            vec![">="]
        );

        // Compact `a<=b, c>=d` does not falsely pair `<` with `>` as generic brackets.
        let compact_old = "check(a<=b, c>=d)";
        let compact_new = "check(a<=b, c>=e)";
        let (ko, kn) = diff_line_pair(compact_old, compact_new, &[], &[]);
        assert_eq!(
            slices(compact_old, &ko, IntralineSpanKind::Emphasis),
            vec!["d"]
        );
        assert_eq!(
            slices(compact_new, &kn, IntralineSpanKind::Emphasis),
            vec!["e"]
        );

        // Unrelated lines with different indentation (or blank vs code) emit zero stray IndentDim.
        let (uo, un) = diff_line_pair("  foo()", "      completely_different_bar", &[], &[]);
        assert_eq!(uo, Vec::new());
        assert_eq!(un, Vec::new());

        let (bo, bn) = diff_line_pair("  ", "      let x = 1;", &[], &[]);
        assert_eq!(bo, Vec::new());
        assert_eq!(bn, Vec::new());
    }
}

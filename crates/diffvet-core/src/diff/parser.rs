//! Byte-oriented unified diff parser supporting `git diff` and plain `diff -u` patches.

use std::path::{Path, PathBuf};

use crate::diff::model::{DiffLine, DiffLineKind, FileDiff, FileStatus, Hunk, HunkId};
use crate::{Error, Result};

/// Maximum number of leading bytes inspected for NUL bytes when classifying binary files,
/// matching git's `FIRST_FEW_BYTES` heuristic (`8000`).
pub(crate) const BINARY_CHECK_BYTES: usize = 8000;

/// Upper bound on initial hunk line vector pre-allocation from untrusted hunk headers.
const MAX_HUNK_PREALLOC_LINES: usize = 4096;

/// Returns `true` if `bytes` appear to be binary using git's NUL-byte heuristic.
#[must_use]
pub(crate) fn is_binary_bytes(bytes: &[u8]) -> bool {
    let inspect_len = bytes.len().min(BINARY_CHECK_BYTES);
    bytes[..inspect_len].contains(&0)
}

/// Parses a unified diff byte stream into a list of normalized [`FileDiff`] entries.
///
/// Supports `git diff` output (including renames, copies, empty files, binary files,
/// `GIT binary patch`, C-quoted paths, and spaces in filenames) as well as plain
/// `diff -u` patches and non-UTF8 file content.
///
/// # Errors
///
/// Returns [`Error::PatchParse`] if a hunk header or hunk body is structurally malformed.
pub fn parse_unified_diff(input: &[u8]) -> Result<Vec<FileDiff>> {
    let mut state = ParserState::default();

    for (idx, raw_line) in iter_lines(input).enumerate() {
        let line_no = idx + 1;
        state.process_line(line_no, raw_line)?;
    }

    state.finish()
}

/// Synthesizes a [`FileDiff`] for an untracked working-tree file.
#[must_use]
pub(crate) fn build_untracked_file_diff(path: PathBuf, bytes: Vec<u8>) -> FileDiff {
    if is_binary_bytes(&bytes) {
        let mut file = FileDiff::new(path, None, FileStatus::Binary, Vec::new());
        file.is_untracked = true;
        return file;
    }

    let mut is_non_utf8 = std::str::from_utf8(&bytes).is_err();
    let mut lines = Vec::new();

    for (idx, raw_line) in iter_lines(&bytes).enumerate() {
        let (content, lossy) = decode_lossy(raw_line);
        is_non_utf8 |= lossy;
        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        lines.push(DiffLine {
            kind: DiffLineKind::Added,
            old_line_no: None,
            new_line_no: Some(line_no),
            content,
        });
    }

    let hunks = if lines.is_empty() {
        Vec::new()
    } else {
        let new_count = u32::try_from(lines.len()).unwrap_or(u32::MAX);
        let header = format!("@@ -0,0 +1,{new_count} @@");
        let id = HunkId::compute(&path, 0, 0, 1, new_count, &lines);
        vec![Hunk {
            id,
            header,
            section_header: None,
            old_start: 0,
            old_count: 0,
            new_start: 1,
            new_count,
            lines,
        }]
    };

    let mut file = FileDiff::new(path, None, FileStatus::Added, hunks);
    file.is_untracked = true;
    file.is_non_utf8 = is_non_utf8;
    file.set_contents(None, Some(bytes));
    file
}

/// Splits `input` on `\n`, stripping a single trailing `\r` from each line and omitting
/// any phantom trailing empty slice after a final `\n`.
fn iter_lines(input: &[u8]) -> impl Iterator<Item = &[u8]> {
    let trimmed = input.strip_suffix(b"\n").unwrap_or(input);
    let is_empty = input.is_empty();
    trimmed
        .split(|&byte| byte == b'\n')
        .take(if is_empty { 0 } else { usize::MAX })
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
}

/// Decodes bytes into a UTF-8 string lossily, returning `(decoded, had_invalid_utf8)`.
fn decode_lossy(bytes: &[u8]) -> (String, bool) {
    match std::str::from_utf8(bytes) {
        Ok(valid) => (valid.to_owned(), false),
        Err(_) => (String::from_utf8_lossy(bytes).into_owned(), true),
    }
}

#[derive(Default)]
struct ParserState {
    files: Vec<FileDiff>,
    current_file: Option<FileBuilder>,
    current_hunk: Option<HunkBuilder>,
    in_git_binary_patch: bool,
}

impl ParserState {
    fn process_line(&mut self, line_no: usize, raw_line: &[u8]) -> Result<()> {
        if self.in_git_binary_patch {
            if raw_line.starts_with(b"diff --git ") {
                self.in_git_binary_patch = false;
            } else {
                return Ok(());
            }
        }

        if let Some(hunk) = self.current_hunk.as_mut() {
            if hunk.needs_more_lines() {
                let had_invalid_utf8 = hunk.push_raw_line(line_no, raw_line)?;
                if had_invalid_utf8 {
                    if let Some(file) = self.current_file.as_mut() {
                        file.is_non_utf8 = true;
                    }
                }
                if !hunk.needs_more_lines() {
                    self.flush_hunk();
                }
                return Ok(());
            }
            self.flush_hunk();
        }

        // Metadata line emitted immediately after a hunk line that lacks a trailing newline.
        if raw_line.starts_with(b"\\ ") {
            return Ok(());
        }

        if let Some(rest) = raw_line.strip_prefix(b"diff --git ") {
            self.flush_file();
            let parsed = parse_git_diff_header_paths(rest);
            let mut builder = FileBuilder::new(HeaderOrigin::Git);
            builder.old_path = parsed.old_path;
            builder.new_path = parsed.new_path;
            builder.src_prefix = parsed.src_prefix;
            builder.dst_prefix = parsed.dst_prefix;
            self.current_file = Some(builder);
            return Ok(());
        }

        if raw_line.starts_with(b"@@ ") {
            if self.current_file.is_none() {
                return Err(Error::PatchParse {
                    line: line_no,
                    message: "encountered hunk header before any file header".to_owned(),
                });
            }
            let hunk = HunkBuilder::parse_header(line_no, raw_line)?;
            if let Some(file) = self.current_file.as_mut() {
                file.is_non_utf8 |= hunk.header_had_invalid_utf8;
            }
            if hunk.needs_more_lines() {
                self.current_hunk = Some(hunk);
            } else if let Some(file) = self.current_file.as_mut() {
                file.raw_hunks.push(hunk);
            }
            return Ok(());
        }

        self.process_header_line(raw_line);
        Ok(())
    }

    fn process_header_line(&mut self, raw_line: &[u8]) {
        if let Some(rest) = raw_line.strip_prefix(b"--- ") {
            let should_start_new_file = match self.current_file.as_ref() {
                None => true,
                Some(file) => file.saw_minus_header || !file.raw_hunks.is_empty(),
            };
            if should_start_new_file {
                self.flush_file();
                self.current_file = Some(FileBuilder::new(HeaderOrigin::PlainUnified));
            }
            if let Some(file) = self.current_file.as_mut() {
                file.saw_minus_header = true;
                let parsed = parse_plus_minus_path(rest);
                if parsed == b"/dev/null" {
                    file.change_hint = FileChangeHint::Added;
                } else {
                    file.minus_raw_path = Some(parsed);
                }
            }
            return;
        }

        if let Some(rest) = raw_line.strip_prefix(b"+++ ") {
            if let Some(file) = self.current_file.as_mut() {
                let parsed = parse_plus_minus_path(rest);
                if parsed == b"/dev/null" {
                    file.change_hint = FileChangeHint::Deleted;
                } else {
                    file.plus_raw_path = Some(parsed);
                }
            }
            return;
        }

        let Some(file) = self.current_file.as_mut() else {
            // Ignore preamble lines (e.g., commit messages in `git format-patch` or `git show`).
            if let Some((old_path, new_path)) = parse_binary_files_line(raw_line, None, None) {
                let mut builder = FileBuilder::new(HeaderOrigin::PlainUnified);
                builder.old_path = old_path;
                builder.new_path = new_path;
                builder.is_binary = true;
                self.files.push(builder.finish());
            }
            return;
        };

        if raw_line.starts_with(b"new file mode ") {
            file.change_hint = FileChangeHint::Added;
        } else if raw_line.starts_with(b"deleted file mode ") {
            file.change_hint = FileChangeHint::Deleted;
        } else if let Some(rest) = raw_line.strip_prefix(b"rename from ") {
            file.change_hint = FileChangeHint::Renamed;
            file.old_path = Some(bytes_to_path(unquote_git_path(rest)));
        } else if let Some(rest) = raw_line.strip_prefix(b"rename to ") {
            file.change_hint = FileChangeHint::Renamed;
            file.new_path = Some(bytes_to_path(unquote_git_path(rest)));
        } else if let Some(rest) = raw_line.strip_prefix(b"copy from ") {
            file.change_hint = FileChangeHint::Copied;
            file.old_path = Some(bytes_to_path(unquote_git_path(rest)));
        } else if let Some(rest) = raw_line.strip_prefix(b"copy to ") {
            file.change_hint = FileChangeHint::Copied;
            file.new_path = Some(bytes_to_path(unquote_git_path(rest)));
        } else if raw_line == b"GIT binary patch" {
            file.is_binary = true;
            self.in_git_binary_patch = true;
        } else if let Some((old_path, new_path)) =
            parse_binary_files_line(raw_line, file.src_prefix, file.dst_prefix)
        {
            file.is_binary = true;
            if file.old_path.is_none() {
                file.old_path = old_path;
            }
            if file.new_path.is_none() {
                file.new_path = new_path;
            }
        }
    }

    fn flush_hunk(&mut self) {
        if let Some(hunk) = self.current_hunk.take() {
            if let Some(file) = self.current_file.as_mut() {
                file.raw_hunks.push(hunk);
            }
        }
    }

    fn flush_file(&mut self) {
        self.flush_hunk();
        if let Some(file) = self.current_file.take() {
            if file.has_any_path() {
                self.files.push(file.finish());
            }
        }
    }

    fn finish(mut self) -> Result<Vec<FileDiff>> {
        if let Some(hunk) = &self.current_hunk {
            if hunk.needs_more_lines() {
                return Err(Error::PatchParse {
                    line: hunk.header_line_no,
                    message: format!(
                        "truncated hunk: expected {} more old line(s) and {} more new line(s)",
                        hunk.remaining_old, hunk.remaining_new
                    ),
                });
            }
        }
        self.flush_file();
        Ok(self.files)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HeaderOrigin {
    Git,
    PlainUnified,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileChangeHint {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
}

struct FileBuilder {
    origin: HeaderOrigin,
    change_hint: FileChangeHint,
    saw_minus_header: bool,
    is_binary: bool,
    is_non_utf8: bool,
    src_prefix: Option<&'static [u8]>,
    dst_prefix: Option<&'static [u8]>,
    old_path: Option<PathBuf>,
    new_path: Option<PathBuf>,
    minus_raw_path: Option<Vec<u8>>,
    plus_raw_path: Option<Vec<u8>>,
    raw_hunks: Vec<HunkBuilder>,
}

impl FileBuilder {
    fn new(origin: HeaderOrigin) -> Self {
        Self {
            origin,
            change_hint: FileChangeHint::Modified,
            saw_minus_header: false,
            is_binary: false,
            is_non_utf8: false,
            src_prefix: None,
            dst_prefix: None,
            old_path: None,
            new_path: None,
            minus_raw_path: None,
            plus_raw_path: None,
            raw_hunks: Vec::new(),
        }
    }

    fn has_any_path(&self) -> bool {
        self.old_path.is_some()
            || self.new_path.is_some()
            || self.minus_raw_path.is_some()
            || self.plus_raw_path.is_some()
    }

    fn finish(self) -> FileDiff {
        let strip_plain_ab = self.origin == HeaderOrigin::PlainUnified
            && has_git_ab_prefixes(
                self.minus_raw_path.as_deref(),
                self.plus_raw_path.as_deref(),
            );

        let minus_prefix = if self.origin == HeaderOrigin::Git {
            self.src_prefix
        } else if strip_plain_ab {
            Some(b"a/".as_slice())
        } else {
            None
        };
        let plus_prefix = if self.origin == HeaderOrigin::Git {
            self.dst_prefix
        } else if strip_plain_ab {
            Some(b"b/".as_slice())
        } else {
            None
        };

        let minus_path = self.minus_raw_path.map(|bytes| {
            let stripped = match minus_prefix {
                Some(prefix) => strip_prefix_bytes(&bytes, prefix),
                None => bytes,
            };
            bytes_to_path(stripped)
        });
        let plus_path = self.plus_raw_path.map(|bytes| {
            let stripped = match plus_prefix {
                Some(prefix) => strip_prefix_bytes(&bytes, prefix),
                None => bytes,
            };
            bytes_to_path(stripped)
        });

        let has_distinct_source = matches!(
            self.change_hint,
            FileChangeHint::Renamed | FileChangeHint::Copied
        );

        let resolved_old = if has_distinct_source {
            self.old_path.or(minus_path)
        } else {
            minus_path.or(self.old_path)
        };
        let resolved_new = if has_distinct_source {
            self.new_path.or(plus_path)
        } else {
            plus_path.or(self.new_path)
        };

        let status = if self.is_binary {
            FileStatus::Binary
        } else {
            match self.change_hint {
                FileChangeHint::Renamed => FileStatus::Renamed,
                FileChangeHint::Added | FileChangeHint::Copied => FileStatus::Added,
                FileChangeHint::Deleted => FileStatus::Deleted,
                FileChangeHint::Modified => FileStatus::Modified,
            }
        };

        let (path, old_path) = match status {
            FileStatus::Deleted => (
                resolved_old.or(resolved_new).unwrap_or_else(PathBuf::new),
                None,
            ),
            FileStatus::Renamed => (
                resolved_new
                    .or_else(|| resolved_old.clone())
                    .unwrap_or_else(PathBuf::new),
                resolved_old,
            ),
            FileStatus::Added if self.change_hint == FileChangeHint::Copied => (
                resolved_new
                    .or_else(|| resolved_old.clone())
                    .unwrap_or_else(PathBuf::new),
                resolved_old,
            ),
            FileStatus::Binary if has_distinct_source => (
                resolved_new
                    .or_else(|| resolved_old.clone())
                    .unwrap_or_else(PathBuf::new),
                resolved_old,
            ),
            FileStatus::Added | FileStatus::Modified | FileStatus::Binary => (
                resolved_new.or(resolved_old).unwrap_or_else(PathBuf::new),
                None,
            ),
        };

        let hunks = self
            .raw_hunks
            .into_iter()
            .map(|hunk| hunk.finish(&path))
            .collect();

        let mut file = FileDiff::new(path, old_path, status, hunks);
        file.is_non_utf8 = self.is_non_utf8;
        file
    }
}

struct HunkBuilder {
    header_line_no: usize,
    header: String,
    header_had_invalid_utf8: bool,
    section_header: Option<String>,
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
    next_old_line: u32,
    next_new_line: u32,
    remaining_old: u32,
    remaining_new: u32,
    lines: Vec<DiffLine>,
}

impl HunkBuilder {
    fn parse_header(line_no: usize, raw_line: &[u8]) -> Result<Self> {
        let (header, header_had_invalid_utf8) = decode_lossy(raw_line);
        let Some(after_open) = header.strip_prefix("@@ ") else {
            return Err(Error::PatchParse {
                line: line_no,
                message: format!("invalid hunk header: `{header}`"),
            });
        };

        let Some(close_idx) = after_open.find(" @@") else {
            return Err(Error::PatchParse {
                line: line_no,
                message: format!("missing closing `@@` in hunk header: `{header}`"),
            });
        };

        let range_spec = &after_open[..close_idx];
        let trailing = after_open[close_idx + 3..].trim();
        let section_header = (!trailing.is_empty()).then(|| trailing.to_owned());

        let mut parts = range_spec.split_whitespace();
        let Some(old_part) = parts.next() else {
            return Err(Error::PatchParse {
                line: line_no,
                message: format!("missing old range in hunk header: `{header}`"),
            });
        };
        let Some(new_part) = parts.next() else {
            return Err(Error::PatchParse {
                line: line_no,
                message: format!("missing new range in hunk header: `{header}`"),
            });
        };

        let (old_start, old_count) = parse_hunk_range(line_no, old_part, '-')?;
        let (new_start, new_count) = parse_hunk_range(line_no, new_part, '+')?;

        let prealloc = usize::try_from(old_count.saturating_add(new_count))
            .unwrap_or(MAX_HUNK_PREALLOC_LINES)
            .min(MAX_HUNK_PREALLOC_LINES);

        Ok(Self {
            header_line_no: line_no,
            header,
            header_had_invalid_utf8,
            section_header,
            old_start,
            old_count,
            new_start,
            new_count,
            next_old_line: old_start,
            next_new_line: new_start,
            remaining_old: old_count,
            remaining_new: new_count,
            lines: Vec::with_capacity(prealloc),
        })
    }

    fn needs_more_lines(&self) -> bool {
        self.remaining_old > 0 || self.remaining_new > 0
    }

    fn push_raw_line(&mut self, line_no: usize, raw_line: &[u8]) -> Result<bool> {
        if raw_line.starts_with(b"\\ ") {
            return Ok(false);
        }

        if raw_line.is_empty() {
            if self.remaining_old > 0 && self.remaining_new > 0 {
                self.lines.push(DiffLine {
                    kind: DiffLineKind::Context,
                    old_line_no: Some(self.next_old_line),
                    new_line_no: Some(self.next_new_line),
                    content: String::new(),
                });
                self.next_old_line = self.next_old_line.saturating_add(1);
                self.next_new_line = self.next_new_line.saturating_add(1);
                self.remaining_old -= 1;
                self.remaining_new -= 1;
                return Ok(false);
            }
            return Err(Error::PatchParse {
                line: line_no,
                message: "unexpected empty line inside hunk".to_owned(),
            });
        }

        let (&prefix, body) = raw_line.split_first().ok_or_else(|| Error::PatchParse {
            line: line_no,
            message: "empty hunk line".to_owned(),
        })?;

        let (content, had_invalid_utf8) = decode_lossy(body);

        match prefix {
            b' ' => {
                if self.remaining_old == 0 || self.remaining_new == 0 {
                    return Err(Error::PatchParse {
                        line: line_no,
                        message: "unexpected context line exceeding hunk counts".to_owned(),
                    });
                }
                self.lines.push(DiffLine {
                    kind: DiffLineKind::Context,
                    old_line_no: Some(self.next_old_line),
                    new_line_no: Some(self.next_new_line),
                    content,
                });
                self.next_old_line = self.next_old_line.saturating_add(1);
                self.next_new_line = self.next_new_line.saturating_add(1);
                self.remaining_old -= 1;
                self.remaining_new -= 1;
            }
            b'+' => {
                if self.remaining_new == 0 {
                    return Err(Error::PatchParse {
                        line: line_no,
                        message: "unexpected added line exceeding hunk new count".to_owned(),
                    });
                }
                self.lines.push(DiffLine {
                    kind: DiffLineKind::Added,
                    old_line_no: None,
                    new_line_no: Some(self.next_new_line),
                    content,
                });
                self.next_new_line = self.next_new_line.saturating_add(1);
                self.remaining_new -= 1;
            }
            b'-' => {
                if self.remaining_old == 0 {
                    return Err(Error::PatchParse {
                        line: line_no,
                        message: "unexpected removed line exceeding hunk old count".to_owned(),
                    });
                }
                self.lines.push(DiffLine {
                    kind: DiffLineKind::Removed,
                    old_line_no: Some(self.next_old_line),
                    new_line_no: None,
                    content,
                });
                self.next_old_line = self.next_old_line.saturating_add(1);
                self.remaining_old -= 1;
            }
            _ => {
                return Err(Error::PatchParse {
                    line: line_no,
                    message: format!("unexpected hunk line prefix `{}`", char::from(prefix)),
                });
            }
        }

        Ok(had_invalid_utf8)
    }

    fn finish(self, path: &Path) -> Hunk {
        let id = HunkId::compute(
            path,
            self.old_start,
            self.old_count,
            self.new_start,
            self.new_count,
            &self.lines,
        );
        Hunk {
            id,
            header: self.header,
            section_header: self.section_header,
            old_start: self.old_start,
            old_count: self.old_count,
            new_start: self.new_start,
            new_count: self.new_count,
            lines: self.lines,
        }
    }
}

fn parse_hunk_range(line_no: usize, token: &str, prefix: char) -> Result<(u32, u32)> {
    let Some(rest) = token.strip_prefix(prefix) else {
        return Err(Error::PatchParse {
            line: line_no,
            message: format!("expected `{prefix}` prefix in hunk range `{token}`"),
        });
    };

    if let Some((start_str, count_str)) = rest.split_once(',') {
        let start = start_str.parse::<u32>().map_err(|_| Error::PatchParse {
            line: line_no,
            message: format!("invalid hunk start line `{start_str}`"),
        })?;
        let count = count_str.parse::<u32>().map_err(|_| Error::PatchParse {
            line: line_no,
            message: format!("invalid hunk line count `{count_str}`"),
        })?;
        Ok((start, count))
    } else {
        let start = rest.parse::<u32>().map_err(|_| Error::PatchParse {
            line: line_no,
            message: format!("invalid hunk start line `{rest}`"),
        })?;
        Ok((start, 1))
    }
}

fn has_git_ab_prefixes(minus: Option<&[u8]>, plus: Option<&[u8]>) -> bool {
    match (minus, plus) {
        (Some(m), Some(p)) => m.starts_with(b"a/") && p.starts_with(b"b/"),
        (Some(m), None) => m.starts_with(b"a/"),
        (None, Some(p)) => p.starts_with(b"b/"),
        (None, None) => false,
    }
}

fn strip_prefix_bytes(bytes: &[u8], prefix: &[u8]) -> Vec<u8> {
    bytes
        .strip_prefix(prefix)
        .map_or_else(|| bytes.to_vec(), <[u8]>::to_vec)
}

/// Known git diff source path prefixes (standard `a/` plus `diff.mnemonicPrefix` variants).
const GIT_SRC_PREFIXES: &[&[u8]] = &[b"a/", b"c/", b"i/", b"o/", b"1/"];

/// Known git diff destination path prefixes (standard `b/` plus `diff.mnemonicPrefix` variants).
const GIT_DST_PREFIXES: &[&[u8]] = &[b"b/", b"w/", b"i/", b"c/", b"o/", b"2/"];

struct ParsedGitHeader {
    old_path: Option<PathBuf>,
    new_path: Option<PathBuf>,
    src_prefix: Option<&'static [u8]>,
    dst_prefix: Option<&'static [u8]>,
}

fn match_known_prefix(bytes: &[u8], prefixes: &[&'static [u8]]) -> Option<&'static [u8]> {
    prefixes
        .iter()
        .copied()
        .find(|prefix| bytes.starts_with(prefix))
}

/// Parses `<left> <right>` from a `diff --git ` header, supporting standard `a/`/`b/`,
/// `diff.mnemonicPrefix` (`c/`/`w/`, `i/`/`w/`, `c/`/`i/`, `o/`/`w/`), `diff.noprefix`,
/// spaces in filenames, and C-quoted paths.
fn parse_git_diff_header_paths(rest: &[u8]) -> ParsedGitHeader {
    if rest.starts_with(b"\"") {
        if let Some((left_raw, after_left)) = consume_quoted_token(rest) {
            let right_part = after_left.strip_prefix(b" ").unwrap_or(after_left);
            let right_raw = if right_part.starts_with(b"\"") {
                consume_quoted_token(right_part)
                    .map_or_else(|| unquote_git_path(right_part), |(raw, _)| raw)
            } else {
                right_part.to_vec()
            };
            let (src_prefix, dst_prefix) = detect_prefix_pair(&left_raw, &right_raw);
            let old_path = bytes_to_path(match src_prefix {
                Some(p) => strip_prefix_bytes(&left_raw, p),
                None => left_raw,
            });
            let new_path = bytes_to_path(match dst_prefix {
                Some(p) => strip_prefix_bytes(&right_raw, p),
                None => right_raw,
            });
            return ParsedGitHeader {
                old_path: Some(old_path),
                new_path: Some(new_path),
                src_prefix,
                dst_prefix,
            };
        }
    }

    // Fast exact match for identical unquoted paths with a git prefix pair: `<src><X> <dst><X>`.
    if rest.len() >= 5 && (rest.len() - 5) % 2 == 0 {
        let half = (rest.len() - 5) / 2;
        if let Some(src_prefix) = match_known_prefix(rest, GIT_SRC_PREFIXES) {
            let left = &rest[2..2 + half];
            let sep_idx = 2 + half;
            if rest[sep_idx] == b' ' {
                let right_with_prefix = &rest[sep_idx + 1..];
                if let Some(dst_prefix) = match_known_prefix(right_with_prefix, GIT_DST_PREFIXES) {
                    if src_prefix != dst_prefix && &right_with_prefix[2..] == left {
                        let path = bytes_to_path(left.to_vec());
                        return ParsedGitHeader {
                            old_path: Some(path.clone()),
                            new_path: Some(path),
                            src_prefix: Some(src_prefix),
                            dst_prefix: Some(dst_prefix),
                        };
                    }
                }
            }
        }
    }

    // Fast exact match for identical unquoted paths under `diff.noprefix = true`: `<X> <X>`.
    if rest.len() >= 3 && (rest.len() - 1) % 2 == 0 {
        let half = (rest.len() - 1) / 2;
        if rest[half] == b' ' && rest[..half] == rest[half + 1..] {
            let path = bytes_to_path(rest[..half].to_vec());
            return ParsedGitHeader {
                old_path: Some(path.clone()),
                new_path: Some(path),
                src_prefix: None,
                dst_prefix: None,
            };
        }
    }

    // Fallback for renames/different paths: scan for a ` <dst>` or ` "<dst>` separator.
    let src_prefix = match_known_prefix(rest, GIT_SRC_PREFIXES);
    for &dst_prefix in GIT_DST_PREFIXES {
        let sep = [b' ', dst_prefix[0], dst_prefix[1]];
        if let Some(split_pos) = find_subslice(rest, &sep) {
            let left = match src_prefix {
                Some(p) => strip_prefix_bytes(&rest[..split_pos], p),
                None => rest[..split_pos].to_vec(),
            };
            let right_raw = &rest[split_pos + 1..];
            let right = strip_prefix_bytes(right_raw, dst_prefix);
            return ParsedGitHeader {
                old_path: Some(bytes_to_path(left)),
                new_path: Some(bytes_to_path(right)),
                src_prefix,
                dst_prefix: Some(dst_prefix),
            };
        }

        let quoted_sep = [b' ', b'"', dst_prefix[0], dst_prefix[1]];
        if let Some(split_pos) = find_subslice(rest, &quoted_sep) {
            let left = match src_prefix {
                Some(p) => strip_prefix_bytes(&rest[..split_pos], p),
                None => rest[..split_pos].to_vec(),
            };
            let right = strip_prefix_bytes(&unquote_git_path(&rest[split_pos + 1..]), dst_prefix);
            return ParsedGitHeader {
                old_path: Some(bytes_to_path(left)),
                new_path: Some(bytes_to_path(right)),
                src_prefix,
                dst_prefix: Some(dst_prefix),
            };
        }
    }

    ParsedGitHeader {
        old_path: None,
        new_path: None,
        src_prefix: None,
        dst_prefix: None,
    }
}

fn detect_prefix_pair(left: &[u8], right: &[u8]) -> (Option<&'static [u8]>, Option<&'static [u8]>) {
    if left == right {
        // Under `diff.noprefix = true`, identical paths share no distinct `src`/`dst` prefix.
        return (None, None);
    }
    let src = match_known_prefix(left, GIT_SRC_PREFIXES);
    let dst = match_known_prefix(right, GIT_DST_PREFIXES);
    match (src, dst) {
        (Some(s), Some(d)) if s != d => (Some(s), Some(d)),
        _ => (None, None),
    }
}

/// Parses `Binary files <left> and <right> differ`.
fn parse_binary_files_line(
    line: &[u8],
    src_prefix: Option<&[u8]>,
    dst_prefix: Option<&[u8]>,
) -> Option<(Option<PathBuf>, Option<PathBuf>)> {
    let inner = line
        .strip_prefix(b"Binary files ")?
        .strip_suffix(b" differ")?;
    let sep = find_subslice(inner, b" and ")?;
    let left_raw = unquote_git_path(&inner[..sep]);
    let right_raw = unquote_git_path(&inner[sep + 5..]);

    let effective_src = src_prefix.or_else(|| match_known_prefix(&left_raw, GIT_SRC_PREFIXES));
    let effective_dst = dst_prefix.or_else(|| match_known_prefix(&right_raw, GIT_DST_PREFIXES));

    let old_path = (left_raw != b"/dev/null").then(|| {
        let stripped = match effective_src {
            Some(p) => strip_prefix_bytes(&left_raw, p),
            None => left_raw,
        };
        bytes_to_path(stripped)
    });
    let new_path = (right_raw != b"/dev/null").then(|| {
        let stripped = match effective_dst {
            Some(p) => strip_prefix_bytes(&right_raw, p),
            None => right_raw,
        };
        bytes_to_path(stripped)
    });

    Some((old_path, new_path))
}

/// Parses the path token from a `--- ` or `+++ ` line, stripping any trailing tab/timestamp.
fn parse_plus_minus_path(rest: &[u8]) -> Vec<u8> {
    if rest.starts_with(b"\"") {
        if let Some((decoded, _)) = consume_quoted_token(rest) {
            return decoded;
        }
    }
    let without_tab = match rest.iter().position(|&b| b == b'\t') {
        Some(tab_idx) => &rest[..tab_idx],
        None => rest,
    };
    without_tab.to_vec()
}

/// Unquotes a git C-style quoted path (`"..."`), returning raw decoded bytes.
fn unquote_git_path(raw: &[u8]) -> Vec<u8> {
    if raw.len() >= 2 && raw.starts_with(b"\"") && raw.ends_with(b"\"") {
        if let Some((decoded, _)) = consume_quoted_token(raw) {
            return decoded;
        }
    }
    raw.to_vec()
}

/// Consumes a leading C-quoted token `"..."`, returning `(decoded_bytes, remainder)`.
fn consume_quoted_token(input: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let rest = input.strip_prefix(b"\"")?;
    let mut out = Vec::with_capacity(rest.len());
    let mut i = 0;

    while i < rest.len() {
        match rest[i] {
            b'"' => return Some((out, &rest[i + 1..])),
            b'\\' => {
                i += 1;
                if i >= rest.len() {
                    return None;
                }
                match rest[i] {
                    b'a' => out.push(0x07),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'v' => out.push(0x0b),
                    b'\\' => out.push(b'\\'),
                    b'"' => out.push(b'"'),
                    b'0'..=b'7' => {
                        if i + 2 < rest.len()
                            && (b'0'..=b'7').contains(&rest[i + 1])
                            && (b'0'..=b'7').contains(&rest[i + 2])
                        {
                            let value = (u16::from(rest[i] - b'0') << 6)
                                | (u16::from(rest[i + 1] - b'0') << 3)
                                | u16::from(rest[i + 2] - b'0');
                            out.push(u8::try_from(value & 0xff).unwrap_or(0));
                            i += 2;
                        } else {
                            out.push(rest[i]);
                        }
                    }
                    other => out.push(other),
                }
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }

    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(unix)]
fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(OsString::from_vec(bytes))
}

#[cfg(not(unix))]
fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::Error;
    use crate::diff::model::{DiffLineKind, FileStatus};

    use super::{build_untracked_file_diff, is_binary_bytes, parse_unified_diff};

    #[test]
    fn parses_empty_diff() {
        assert_eq!(parse_unified_diff(b"").unwrap().len(), 0);
        assert_eq!(parse_unified_diff(b"\n\n").unwrap().len(), 0);
    }

    #[test]
    fn parses_modified_file_with_exact_line_numbers_and_section_header() {
        let patch = concat!(
            "diff --git a/src/lib.rs b/src/lib.rs\n",
            "index 1111111..2222222 100644\n",
            "--- a/src/lib.rs\n",
            "+++ b/src/lib.rs\n",
            "@@ -10,3 +10,4 @@ pub fn compute() {\n",
            " let a = 1;\n",
            "-let b = 2;\n",
            "+let b = 20;\n",
            "+let c = 30;\n",
            " let sum = a + b;\n",
        );

        let files = parse_unified_diff(patch.as_bytes()).unwrap();
        assert_eq!(files.len(), 1);
        let file = &files[0];
        assert_eq!(file.path, Path::new("src/lib.rs"));
        assert_eq!(file.old_path, None);
        assert_eq!(file.status, FileStatus::Modified);
        assert_eq!(file.hunks.len(), 1);

        let hunk = &file.hunks[0];
        assert_eq!(hunk.old_start, 10);
        assert_eq!(hunk.old_count, 3);
        assert_eq!(hunk.new_start, 10);
        assert_eq!(hunk.new_count, 4);
        assert_eq!(hunk.section_header.as_deref(), Some("pub fn compute() {"));
        assert_eq!(hunk.lines.len(), 5);

        assert_eq!(hunk.lines[0].kind, DiffLineKind::Context);
        assert_eq!(hunk.lines[0].old_line_no, Some(10));
        assert_eq!(hunk.lines[0].new_line_no, Some(10));

        assert_eq!(hunk.lines[1].kind, DiffLineKind::Removed);
        assert_eq!(hunk.lines[1].old_line_no, Some(11));
        assert_eq!(hunk.lines[1].new_line_no, None);

        assert_eq!(hunk.lines[2].kind, DiffLineKind::Added);
        assert_eq!(hunk.lines[2].old_line_no, None);
        assert_eq!(hunk.lines[2].new_line_no, Some(11));

        assert_eq!(hunk.lines[3].kind, DiffLineKind::Added);
        assert_eq!(hunk.lines[3].old_line_no, None);
        assert_eq!(hunk.lines[3].new_line_no, Some(12));

        assert_eq!(hunk.lines[4].kind, DiffLineKind::Context);
        assert_eq!(hunk.lines[4].old_line_no, Some(12));
        assert_eq!(hunk.lines[4].new_line_no, Some(13));
    }

    #[test]
    fn parses_omitted_counts_and_no_newline_marker() {
        let patch = concat!(
            "diff --git a/note.txt b/note.txt\n",
            "--- a/note.txt\n",
            "+++ b/note.txt\n",
            "@@ -1 +1 @@\n",
            "-old\n",
            "\\ No newline at end of file\n",
            "+new\n",
            "\\ No newline at end of file\n",
        );

        let files = parse_unified_diff(patch.as_bytes()).unwrap();
        assert_eq!(files.len(), 1);
        let hunk = &files[0].hunks[0];
        assert_eq!(hunk.old_start, 1);
        assert_eq!(hunk.old_count, 1);
        assert_eq!(hunk.new_start, 1);
        assert_eq!(hunk.new_count, 1);
        assert_eq!(hunk.lines.len(), 2);
        assert_eq!(hunk.lines[0].content, "old");
        assert_eq!(hunk.lines[0].old_line_no, Some(1));
        assert_eq!(hunk.lines[1].content, "new");
        assert_eq!(hunk.lines[1].new_line_no, Some(1));
    }

    #[test]
    fn parses_removed_triple_dash_inside_hunk_without_starting_new_file() {
        let patch = concat!(
            "diff --git a/doc.md b/doc.md\n",
            "--- a/doc.md\n",
            "+++ b/doc.md\n",
            "@@ -1,3 +1,2 @@\n",
            " # Title\n",
            "----\n",
            " Body\n",
        );

        let files = parse_unified_diff(patch.as_bytes()).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].hunks[0].lines[1].kind, DiffLineKind::Removed);
        assert_eq!(files[0].hunks[0].lines[1].content, "---");
        assert_eq!(files[0].hunks[0].lines[1].old_line_no, Some(2));
        assert_eq!(files[0].hunks[0].lines[2].old_line_no, Some(3));
        assert_eq!(files[0].hunks[0].lines[2].new_line_no, Some(2));
    }

    #[test]
    fn parses_renames_copies_empty_files_and_spaces_in_paths() {
        let patch = concat!(
            "diff --git a/old dir/file one.txt b/new dir/file two.txt\n",
            "similarity index 100%\n",
            "rename from old dir/file one.txt\n",
            "rename to new dir/file two.txt\n",
            "diff --git a/src.rs b/copied.rs\n",
            "similarity index 100%\n",
            "copy from src.rs\n",
            "copy to copied.rs\n",
            "diff --git a/empty with space.txt b/empty with space.txt\n",
            "new file mode 100644\n",
            "index 0000000..e69de29\n",
        );

        let files = parse_unified_diff(patch.as_bytes()).unwrap();
        assert_eq!(files.len(), 3);

        assert_eq!(files[0].status, FileStatus::Renamed);
        assert_eq!(
            files[0].old_path.as_deref(),
            Some(Path::new("old dir/file one.txt"))
        );
        assert_eq!(files[0].path, Path::new("new dir/file two.txt"));
        assert_eq!(files[0].hunks.len(), 0);

        assert_eq!(files[1].status, FileStatus::Added);
        assert_eq!(files[1].old_path.as_deref(), Some(Path::new("src.rs")));
        assert_eq!(files[1].path, Path::new("copied.rs"));

        assert_eq!(files[2].status, FileStatus::Added);
        assert_eq!(files[2].path, Path::new("empty with space.txt"));
        assert_eq!(files[2].hunks.len(), 0);
    }

    #[test]
    fn parses_binary_files_and_git_binary_patch() {
        let patch = concat!(
            "diff --git a/logo.png b/logo.png\n",
            "new file mode 100644\n",
            "index 0000000..1234567\n",
            "Binary files /dev/null and b/logo.png differ\n",
            "diff --git a/icon.bin b/icon.bin\n",
            "index 1111111..2222222 100644\n",
            "GIT binary patch\n",
            "literal 4\n",
            "LcmZQzU|<0R00000\n",
            "\n",
            "diff --git a/readme.md b/readme.md\n",
            "--- a/readme.md\n",
            "+++ b/readme.md\n",
            "@@ -1 +1,2 @@\n",
            " hello\n",
            "+world\n",
        );

        let files = parse_unified_diff(patch.as_bytes()).unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].status, FileStatus::Binary);
        assert_eq!(files[0].path, Path::new("logo.png"));
        assert_eq!(files[0].hunks.len(), 0);

        assert_eq!(files[1].status, FileStatus::Binary);
        assert_eq!(files[1].path, Path::new("icon.bin"));
        assert_eq!(files[1].hunks.len(), 0);

        assert_eq!(files[2].status, FileStatus::Modified);
        assert_eq!(files[2].path, Path::new("readme.md"));
        assert_eq!(files[2].hunks.len(), 1);
    }

    #[test]
    fn parses_plain_unified_diff_without_git_header() {
        let patch = concat!(
            "--- foo.txt\t2026-01-01 00:00:00.000000000 +0000\n",
            "+++ foo.txt\t2026-01-02 00:00:00.000000000 +0000\n",
            "@@ -1,2 +1,2 @@\n",
            "-alpha\n",
            "+beta\n",
            " gamma\n",
            "--- bar.txt\t2026-01-01 00:00:00.000000000 +0000\n",
            "+++ /dev/null\t2026-01-02 00:00:00.000000000 +0000\n",
            "@@ -1 +0,0 @@\n",
            "-gone\n",
        );

        let files = parse_unified_diff(patch.as_bytes()).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, Path::new("foo.txt"));
        assert_eq!(files[0].status, FileStatus::Modified);
        assert_eq!(files[1].path, Path::new("bar.txt"));
        assert_eq!(files[1].status, FileStatus::Deleted);
    }

    #[test]
    fn parses_c_quoted_git_paths_and_non_utf8_hunk_lines() {
        let mut patch = Vec::new();
        patch.extend_from_slice(b"diff --git \"a/caf\\303\\251.txt\" \"b/caf\\303\\251.txt\"\n");
        patch.extend_from_slice(b"--- \"a/caf\\303\\251.txt\"\n");
        patch.extend_from_slice(b"+++ \"b/caf\\303\\251.txt\"\n");
        patch.extend_from_slice(b"@@ -1 +1 @@\n");
        patch.extend_from_slice(b"-latin1: caf\xe9\n");
        patch.extend_from_slice(b"+utf8: caf\xc3\xa9\n");

        let files = parse_unified_diff(&patch).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, Path::new("caf\u{00e9}.txt"));
        assert!(files[0].is_non_utf8);
        assert_eq!(files[0].hunks[0].lines[0].content, "latin1: caf\u{fffd}");
        assert_eq!(files[0].hunks[0].lines[1].content, "utf8: caf\u{00e9}");
    }

    #[test]
    fn parses_mnemonic_prefix_and_noprefix_git_diffs() {
        let patch = concat!(
            "diff --git c/src/lib.rs w/src/lib.rs\n",
            "index 1111111..2222222 100644\n",
            "--- c/src/lib.rs\n",
            "+++ w/src/lib.rs\n",
            "@@ -1 +1 @@\n",
            "-old\n",
            "+new\n",
            "diff --git src/noprefix.rs src/noprefix.rs\n",
            "index 1111111..2222222 100644\n",
            "--- src/noprefix.rs\n",
            "+++ src/noprefix.rs\n",
            "@@ -1 +1 @@\n",
            "-before\n",
            "+after\n",
        );

        let files = parse_unified_diff(patch.as_bytes()).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, Path::new("src/lib.rs"));
        assert_eq!(files[0].status, FileStatus::Modified);
        assert_eq!(files[1].path, Path::new("src/noprefix.rs"));
        assert_eq!(files[1].status, FileStatus::Modified);
    }

    #[test]
    fn parses_multiple_hunks_with_shifted_line_numbers_and_distinct_ids() {
        let patch = concat!(
            "diff --git a/multi.rs b/multi.rs\n",
            "--- a/multi.rs\n",
            "+++ b/multi.rs\n",
            "@@ -1,2 +1,4 @@\n",
            " line1\n",
            "+inserted_a\n",
            "+inserted_b\n",
            " line2\n",
            "@@ -20,2 +22,1 @@\n",
            "-removed_20\n",
            " line21\n",
        );

        let files = parse_unified_diff(patch.as_bytes()).unwrap();
        assert_eq!(files.len(), 1);
        let hunks = &files[0].hunks;
        assert_eq!(hunks.len(), 2);
        assert_ne!(hunks[0].id, hunks[1].id);
        assert_eq!(hunks[0].additions(), 2);
        assert_eq!(hunks[0].deletions(), 0);
        assert_eq!(hunks[1].additions(), 0);
        assert_eq!(hunks[1].deletions(), 1);
        assert_eq!(hunks[1].lines[0].old_line_no, Some(20));
        assert_eq!(hunks[1].lines[0].new_line_no, None);
        assert_eq!(hunks[1].lines[1].old_line_no, Some(21));
        assert_eq!(hunks[1].lines[1].new_line_no, Some(22));
    }

    #[test]
    fn rejects_huge_hunk_counts_without_overflow_or_oom() {
        let patch = concat!(
            "diff --git a/a.rs b/a.rs\n",
            "--- a/a.rs\n",
            "+++ b/a.rs\n",
            "@@ -1,4000000000 +1,4000000000 @@\n",
        );
        let err = parse_unified_diff(patch.as_bytes()).unwrap_err();
        assert!(matches!(err, Error::PatchParse { line: 4, .. }));
    }

    #[test]
    fn rejects_malformed_hunk_header() {
        let patch = concat!(
            "diff --git a/a.rs b/a.rs\n",
            "--- a/a.rs\n",
            "+++ b/a.rs\n",
            "@@ -bad +1 @@\n",
        );
        let err = parse_unified_diff(patch.as_bytes()).unwrap_err();
        assert!(matches!(err, Error::PatchParse { line: 4, .. }));
    }

    #[test]
    fn builds_untracked_text_and_binary_file_diffs() {
        assert!(is_binary_bytes(b"\x89PNG\r\n\x1a\n\x00\x00"));
        assert!(!is_binary_bytes(b"hello world\n"));

        let text = build_untracked_file_diff(
            Path::new("new.rs").to_path_buf(),
            b"line1\nline2\n".to_vec(),
        );
        assert!(text.is_untracked);
        assert_eq!(text.status, FileStatus::Added);
        assert_eq!(text.hunks.len(), 1);
        assert_eq!(text.hunks[0].new_start, 1);
        assert_eq!(text.hunks[0].new_count, 2);
        assert_eq!(text.after_content_utf8(), Some("line1\nline2\n"));
        assert_eq!(text.before_bytes(), None);

        let bin = build_untracked_file_diff(Path::new("blob.bin").to_path_buf(), vec![0, 1, 2, 3]);
        assert!(bin.is_untracked);
        assert_eq!(bin.status, FileStatus::Binary);
        assert_eq!(bin.hunks.len(), 0);
        assert_eq!(bin.after_bytes(), None);
    }
}

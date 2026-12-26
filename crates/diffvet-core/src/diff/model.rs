//! Normalized diff domain model shared across all `diffvet` workflows.

use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Complete, normalized set of file changes produced by a [`DiffSource`](super::DiffSource).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffSet {
    /// Human-readable description of the diff origin (e.g., `"working tree"`, `"staged"`, `"main...HEAD"`).
    pub source_label: String,
    /// Canonical repository root when the diff originated from a git repository.
    pub repo_root: Option<PathBuf>,
    /// Ordered list of file diffs.
    pub files: Vec<FileDiff>,
}

impl DiffSet {
    /// Creates a new [`DiffSet`].
    #[must_use]
    pub fn new(
        source_label: impl Into<String>,
        repo_root: Option<PathBuf>,
        files: Vec<FileDiff>,
    ) -> Self {
        Self {
            source_label: source_label.into(),
            repo_root,
            files,
        }
    }

    /// Returns `true` if there are no changed files in this diff set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Returns the number of changed files.
    #[must_use]
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Returns the total number of hunks across all files.
    #[must_use]
    pub fn total_hunks(&self) -> usize {
        self.files.iter().map(|file| file.hunks.len()).sum()
    }

    /// Returns the total number of added lines across all files.
    #[must_use]
    pub fn total_additions(&self) -> usize {
        self.files.iter().map(FileDiff::additions).sum()
    }

    /// Returns the total number of removed lines across all files.
    #[must_use]
    pub fn total_deletions(&self) -> usize {
        self.files.iter().map(FileDiff::deletions).sum()
    }

    /// Looks up a file diff by its current path.
    #[must_use]
    pub fn find_file(&self, path: &Path) -> Option<&FileDiff> {
        self.files.iter().find(|file| file.path == path)
    }

    /// Looks up a hunk by its stable [`HunkId`], returning its enclosing file and hunk.
    #[must_use]
    pub fn find_hunk(&self, id: &HunkId) -> Option<(&FileDiff, &Hunk)> {
        for file in &self.files {
            if let Some(hunk) = file.hunks.iter().find(|hunk| &hunk.id == id) {
                return Some((file, hunk));
            }
        }
        None
    }
}

/// High-level change classification for a file in a [`DiffSet`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    /// Newly added file (including untracked files and copies).
    Added,
    /// Existing text file modified in place.
    Modified,
    /// Existing file removed.
    Deleted,
    /// Existing file moved/renamed (with optional content edits).
    Renamed,
    /// Binary file (added, modified, deleted, or renamed with binary content).
    Binary,
}

/// Normalized diff for a single file, including hunks and optional before/after contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// Current (new) repository-relative path of the file. For deleted files, this is the deleted path.
    pub path: PathBuf,
    /// Previous repository-relative path when the file was renamed or copied.
    pub old_path: Option<PathBuf>,
    /// File change status.
    pub status: FileStatus,
    /// Ordered diff hunks for text files; empty for binary files, empty files, or pure metadata changes.
    pub hunks: Vec<Hunk>,
    /// Whether this file originated as an untracked working-tree file.
    pub is_untracked: bool,
    /// Whether non-UTF8 bytes were encountered while decoding this file's diff or contents.
    pub is_non_utf8: bool,
    before_content: Option<Vec<u8>>,
    after_content: Option<Vec<u8>>,
}

impl FileDiff {
    /// Creates a new [`FileDiff`] without loaded before/after contents.
    #[must_use]
    pub fn new(
        path: PathBuf,
        old_path: Option<PathBuf>,
        status: FileStatus,
        hunks: Vec<Hunk>,
    ) -> Self {
        Self {
            path,
            old_path,
            status,
            hunks,
            is_untracked: false,
            is_non_utf8: false,
            before_content: None,
            after_content: None,
        }
    }

    /// Attaches raw before/after file contents and returns the updated [`FileDiff`].
    #[must_use]
    pub fn with_contents(mut self, before: Option<Vec<u8>>, after: Option<Vec<u8>>) -> Self {
        self.set_contents(before, after);
        self
    }

    /// Sets raw before/after file contents on this [`FileDiff`].
    pub fn set_contents(&mut self, before: Option<Vec<u8>>, after: Option<Vec<u8>>) {
        if before
            .as_deref()
            .is_some_and(|b| std::str::from_utf8(b).is_err())
            || after
                .as_deref()
                .is_some_and(|b| std::str::from_utf8(b).is_err())
        {
            self.is_non_utf8 = true;
        }
        self.before_content = before;
        self.after_content = after;
    }

    /// Returns the raw file bytes before the change, if available.
    #[must_use]
    pub fn before_bytes(&self) -> Option<&[u8]> {
        self.before_content.as_deref()
    }

    /// Returns the raw file bytes after the change, if available.
    #[must_use]
    pub fn after_bytes(&self) -> Option<&[u8]> {
        self.after_content.as_deref()
    }

    /// Returns the file content before the change decoded as UTF-8 (lossy for non-UTF8 files).
    #[must_use]
    pub fn before_content(&self) -> Option<Cow<'_, str>> {
        self.before_content.as_deref().map(String::from_utf8_lossy)
    }

    /// Returns the file content after the change decoded as UTF-8 (lossy for non-UTF8 files).
    #[must_use]
    pub fn after_content(&self) -> Option<Cow<'_, str>> {
        self.after_content.as_deref().map(String::from_utf8_lossy)
    }

    /// Returns the strict UTF-8 content before the change, or `None` if absent or invalid UTF-8.
    #[must_use]
    pub fn before_content_utf8(&self) -> Option<&str> {
        self.before_content
            .as_deref()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
    }

    /// Returns the strict UTF-8 content after the change, or `None` if absent or invalid UTF-8.
    #[must_use]
    pub fn after_content_utf8(&self) -> Option<&str> {
        self.after_content
            .as_deref()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
    }

    /// Returns the number of added lines across all hunks in this file.
    #[must_use]
    pub fn additions(&self) -> usize {
        self.hunks.iter().map(Hunk::additions).sum()
    }

    /// Returns the number of removed lines across all hunks in this file.
    #[must_use]
    pub fn deletions(&self) -> usize {
        self.hunks.iter().map(Hunk::deletions).sum()
    }
}

/// Stable, deterministic identifier for a [`Hunk`].
///
/// Computed via SHA-256 over the file path, hunk coordinates, and hunk lines so
/// the identifier remains identical across runs, machines, and Rust releases.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HunkId(String);

impl HunkId {
    /// Computes a deterministic [`HunkId`] for a hunk.
    #[must_use]
    pub fn compute(
        path: &Path,
        old_start: u32,
        old_count: u32,
        new_start: u32,
        new_count: u32,
        lines: &[DiffLine],
    ) -> Self {
        let mut hasher = Sha256::new();
        let path_bytes = path.to_string_lossy();
        hasher.update(path_bytes.as_bytes());
        hasher.update(&[0]);
        hasher.update(&old_start.to_be_bytes());
        hasher.update(&old_count.to_be_bytes());
        hasher.update(&new_start.to_be_bytes());
        hasher.update(&new_count.to_be_bytes());
        for line in lines {
            let tag = match line.kind {
                DiffLineKind::Context => b' ',
                DiffLineKind::Added => b'+',
                DiffLineKind::Removed => b'-',
            };
            hasher.update(&[tag]);
            hasher.update(line.content.as_bytes());
            hasher.update(b"\n");
        }
        let digest = hasher.finalize();
        // Use the first 16 bytes (128 bits -> 32 lowercase hex chars) for strong collision resistance.
        let mut hex = String::with_capacity(32);
        for byte in &digest[..16] {
            let _ = fmt::Write::write_fmt(&mut hex, format_args!("{byte:02x}"));
        }
        Self(hex)
    }

    /// Returns the hexadecimal string representation of this hunk ID.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for HunkId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for HunkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Contiguous region of changed and surrounding context lines within a [`FileDiff`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// Stable deterministic identifier for this hunk.
    pub id: HunkId,
    /// Full unified diff hunk header line (e.g., `@@ -10,6 +10,8 @@ fn example()`).
    pub header: String,
    /// Optional function or section context following the closing `@@`.
    pub section_header: Option<String>,
    /// Starting 1-based line number in the old file (`0` when adding into an empty/new file).
    pub old_start: u32,
    /// Number of old-file lines covered by this hunk.
    pub old_count: u32,
    /// Starting 1-based line number in the new file (`0` when deleting an entire file).
    pub new_start: u32,
    /// Number of new-file lines covered by this hunk.
    pub new_count: u32,
    /// Ordered diff lines within this hunk.
    pub lines: Vec<DiffLine>,
}

impl Hunk {
    /// Returns the number of added lines in this hunk.
    #[must_use]
    pub fn additions(&self) -> usize {
        self.lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Added)
            .count()
    }

    /// Returns the number of removed lines in this hunk.
    #[must_use]
    pub fn deletions(&self) -> usize {
        self.lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Removed)
            .count()
    }
}

/// Classification of an individual line inside a [`Hunk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiffLineKind {
    /// Unchanged context line present in both old and new versions.
    Context,
    /// Line present only in the new version.
    Added,
    /// Line present only in the old version.
    Removed,
}

/// Single line inside a [`Hunk`] with exact old/new line coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// Line classification.
    pub kind: DiffLineKind,
    /// 1-based line number in the old file (`None` for [`DiffLineKind::Added`]).
    pub old_line_no: Option<u32>,
    /// 1-based line number in the new file (`None` for [`DiffLineKind::Removed`]).
    pub new_line_no: Option<u32>,
    /// Line content without the unified diff prefix character or trailing newline.
    pub content: String,
}

/// Pure-Rust SHA-256 implementation (FIPS 180-4) used for deterministic [`HunkId`] generation
/// without external dependencies.
struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_bits: u64,
}

impl Sha256 {
    const INITIAL_STATE: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    fn new() -> Self {
        Self {
            state: Self::INITIAL_STATE,
            buffer: [0; 64],
            buffer_len: 0,
            total_bits: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self
            .total_bits
            .wrapping_add((data.len() as u64).wrapping_mul(8));

        if self.buffer_len > 0 {
            let needed = 64 - self.buffer_len;
            let take = data.len().min(needed);
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];

            if self.buffer_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }

        let mut chunks = data.chunks_exact(64);
        for chunk in &mut chunks {
            let mut block = [0u8; 64];
            block.copy_from_slice(chunk);
            self.compress(&block);
        }

        let remainder = chunks.remainder();
        if !remainder.is_empty() {
            self.buffer[..remainder.len()].copy_from_slice(remainder);
            self.buffer_len = remainder.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let total_bits = self.total_bits;
        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;

        if self.buffer_len > 56 {
            self.buffer[self.buffer_len..64].fill(0);
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
        }

        self.buffer[self.buffer_len..56].fill(0);
        self.buffer[56..64].copy_from_slice(&total_bits.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (idx, word) in self.state.iter().enumerate() {
            out[idx * 4..(idx + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut schedule = [0u32; 64];
        for (idx, chunk) in block.chunks_exact(4).enumerate() {
            schedule[idx] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = schedule[i - 15].rotate_right(7)
                ^ schedule[i - 15].rotate_right(18)
                ^ (schedule[i - 15] >> 3);
            let s1 = schedule[i - 2].rotate_right(17)
                ^ schedule[i - 2].rotate_right(19)
                ^ (schedule[i - 2] >> 10);
            schedule[i] = schedule[i - 16]
                .wrapping_add(s0)
                .wrapping_add(schedule[i - 7])
                .wrapping_add(s1);
        }

        let [
            mut v0,
            mut v1,
            mut v2,
            mut v3,
            mut v4,
            mut v5,
            mut v6,
            mut v7,
        ] = self.state;

        for (&round_k, &word) in Self::K.iter().zip(&schedule) {
            let s1 = v4.rotate_right(6) ^ v4.rotate_right(11) ^ v4.rotate_right(25);
            let ch = (v4 & v5) ^ ((!v4) & v6);
            let temp1 = v7
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(round_k)
                .wrapping_add(word);
            let s0 = v0.rotate_right(2) ^ v0.rotate_right(13) ^ v0.rotate_right(22);
            let maj = (v0 & v1) ^ (v0 & v2) ^ (v1 & v2);
            let temp2 = s0.wrapping_add(maj);

            v7 = v6;
            v6 = v5;
            v5 = v4;
            v4 = v3.wrapping_add(temp1);
            v3 = v2;
            v2 = v1;
            v1 = v0;
            v0 = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(v0);
        self.state[1] = self.state[1].wrapping_add(v1);
        self.state[2] = self.state[2].wrapping_add(v2);
        self.state[3] = self.state[3].wrapping_add(v3);
        self.state[4] = self.state[4].wrapping_add(v4);
        self.state[5] = self.state[5].wrapping_add(v5);
        self.state[6] = self.state[6].wrapping_add(v6);
        self.state[7] = self.state[7].wrapping_add(v7);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{DiffLine, DiffLineKind, FileDiff, FileStatus, HunkId, Sha256};

    #[test]
    fn sha256_matches_standard_test_vector() {
        let mut hasher = Sha256::new();
        hasher.update(b"abc");
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(64);
        for byte in digest {
            let _ = std::fmt::Write::write_fmt(&mut hex, format_args!("{byte:02x}"));
        }
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn hunk_id_is_deterministic_and_sensitive_to_changes() {
        let lines = vec![
            DiffLine {
                kind: DiffLineKind::Context,
                old_line_no: Some(1),
                new_line_no: Some(1),
                content: "fn main() {".to_owned(),
            },
            DiffLine {
                kind: DiffLineKind::Added,
                old_line_no: None,
                new_line_no: Some(2),
                content: "    println!(\"hi\");".to_owned(),
            },
        ];

        let id_a = HunkId::compute(Path::new("src/main.rs"), 1, 1, 1, 2, &lines);
        let id_b = HunkId::compute(Path::new("src/main.rs"), 1, 1, 1, 2, &lines);
        let id_other_path = HunkId::compute(Path::new("src/lib.rs"), 1, 1, 1, 2, &lines);

        assert_eq!(id_a, id_b);
        assert_eq!(id_a.as_str().len(), 32);
        assert_ne!(id_a, id_other_path);
    }

    #[test]
    fn file_diff_handles_utf8_and_non_utf8_contents() {
        let file = FileDiff::new(
            Path::new("latin1.txt").to_path_buf(),
            None,
            FileStatus::Modified,
            Vec::new(),
        )
        .with_contents(Some(b"caf\xe9\n".to_vec()), Some(b"hello\n".to_vec()));

        assert!(file.is_non_utf8);
        assert_eq!(file.before_bytes(), Some(&b"caf\xe9\n"[..]));
        assert_eq!(file.before_content().as_deref(), Some("caf\u{fffd}\n"));
        assert_eq!(file.before_content_utf8(), None);
        assert_eq!(file.after_content_utf8(), Some("hello\n"));
    }
}

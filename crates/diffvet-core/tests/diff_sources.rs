//! Integration tests for all four MVP [`DiffSource`] implementations using
//! isolated temporary git repositories and unified diff fixtures.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use diffvet_core::{
    CommitRange, DiffLineKind, DiffSource, Error, FileStatus, Staged, StdinPatch, WorkingTree,
};

#[cfg(test)]
mod helpers {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_REPO_ID: AtomicU64 = AtomicU64::new(0);

    /// Isolated temporary directory with automatic cleanup on drop.
    pub struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        pub fn new(prefix: &str) -> Self {
            let id = NEXT_REPO_ID.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("diffvet-{prefix}-{pid}-{id}"));
            if path.exists() {
                fs::remove_dir_all(&path).unwrap();
            }
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        pub fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    /// Temporary git repository helper for deterministic integration tests.
    pub struct TempGitRepo {
        dir: TempDir,
    }

    impl TempGitRepo {
        pub fn init(prefix: &str) -> Self {
            let dir = TempDir::new(prefix);
            let repo = Self { dir };
            repo.git(&["init", "-b", "main"]);
            repo.git(&["config", "user.name", "Diffvet Test"]);
            repo.git(&["config", "user.email", "test@diffvet.local"]);
            repo.git(&["config", "commit.gpgsign", "false"]);
            repo.git(&["config", "core.autocrlf", "false"]);
            repo
        }

        pub fn path(&self) -> &Path {
            self.dir.path()
        }

        pub fn git(&self, args: &[&str]) -> Vec<u8> {
            let output = Command::new("git")
                .arg("-C")
                .arg(self.path())
                .args(args)
                .output()
                .expect("failed to invoke git");
            assert!(
                output.status.success(),
                "git {:?} failed (status {:?}):\nstdout: {}\nstderr: {}",
                args,
                output.status.code(),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            output.stdout
        }

        pub fn write_bytes(&self, rel: &str, bytes: &[u8]) {
            let full = self.path().join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(full, bytes).unwrap();
        }

        pub fn write_str(&self, rel: &str, content: &str) {
            self.write_bytes(rel, content.as_bytes());
        }

        pub fn remove_file(&self, rel: &str) {
            fs::remove_file(self.path().join(rel)).unwrap();
        }

        pub fn commit_all(&self, message: &str) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-m", message]);
        }
    }
}

use helpers::{TempDir, TempGitRepo};

#[test]
fn working_tree_handles_clean_repo_and_non_git_dir() {
    let repo = TempGitRepo::init("wt-clean");
    repo.write_str("README.md", "# diffvet\n");
    repo.commit_all("initial commit");

    let diff = WorkingTree::new(repo.path()).load().unwrap();
    assert!(diff.is_empty());
    assert_eq!(diff.file_count(), 0);
    assert_eq!(diff.total_hunks(), 0);
    assert_eq!(diff.total_additions(), 0);
    assert_eq!(diff.total_deletions(), 0);
    assert_eq!(diff.source_label, "working tree");
    assert!(diff.repo_root.is_some());

    let plain_dir = TempDir::new("not-git");
    let err = WorkingTree::new(plain_dir.path()).load().unwrap_err();
    assert!(matches!(err, Error::NotAGitRepository { .. }));
}

#[test]
fn working_tree_captures_modifications_renames_deletions_and_subdirectories() {
    let repo = TempGitRepo::init("wt-tracked");
    repo.write_str("src/lib.rs", "fn a() {}\nfn b() {}\nfn c() {}\n");
    repo.write_str("src/both.rs", "line1\nline2\nline3\n");
    repo.write_str("old/rename_me.txt", "alpha\nbeta\ngamma\ndelta\n");
    repo.write_str("pure_old.txt", "same content\n");
    repo.write_str("delete_me.txt", "goodbye\nworld\n");
    repo.commit_all("initial commit");

    // 1. Unstaged modification.
    repo.write_str(
        "src/lib.rs",
        "fn a() {}\nfn b_updated() {}\nfn c() {}\nfn d() {}\n",
    );

    // 2. Both staged AND further unstaged modification on the same file.
    repo.write_str("src/both.rs", "line1\nline2_staged\nline3\n");
    repo.git(&["add", "src/both.rs"]);
    repo.write_str("src/both.rs", "line1\nline2_unstaged\nline3\n");

    // 3. Rename with edits (staged via git mv).
    fs::create_dir_all(repo.path().join("new")).unwrap();
    repo.git(&["mv", "old/rename_me.txt", "new/renamed.txt"]);
    repo.write_str("new/renamed.txt", "alpha\nbeta\ngamma\ndelta\nepsilon\n");

    // 4. Pure 100% rename with no edits.
    repo.git(&["mv", "pure_old.txt", "pure_new.txt"]);

    // 5. Deletion (unstaged).
    repo.remove_file("delete_me.txt");

    // Load from a nested subdirectory to verify repo-root normalization.
    let diff = WorkingTree::new(repo.path().join("src")).load().unwrap();
    assert_eq!(diff.file_count(), 5);
    assert_eq!(diff.total_hunks(), 4);
    assert_eq!(diff.total_additions(), 4);
    assert_eq!(diff.total_deletions(), 4);

    // Modified file: exact line numbers and before/after content.
    let lib = diff.find_file(Path::new("src/lib.rs")).unwrap();
    assert_eq!(lib.status, FileStatus::Modified);
    assert!(!lib.is_untracked);
    assert_eq!(
        lib.before_content_utf8(),
        Some("fn a() {}\nfn b() {}\nfn c() {}\n")
    );
    assert_eq!(
        lib.after_content_utf8(),
        Some("fn a() {}\nfn b_updated() {}\nfn c() {}\nfn d() {}\n")
    );
    let hunk = &lib.hunks[0];
    assert_eq!(hunk.old_start, 1);
    assert_eq!(hunk.old_count, 3);
    assert_eq!(hunk.new_start, 1);
    assert_eq!(hunk.new_count, 4);
    assert_eq!(hunk.lines[0].kind, DiffLineKind::Context);
    assert_eq!(hunk.lines[0].old_line_no, Some(1));
    assert_eq!(hunk.lines[0].new_line_no, Some(1));
    assert_eq!(hunk.lines[1].kind, DiffLineKind::Removed);
    assert_eq!(hunk.lines[1].old_line_no, Some(2));
    assert_eq!(hunk.lines[1].new_line_no, None);
    assert_eq!(hunk.lines[2].kind, DiffLineKind::Added);
    assert_eq!(hunk.lines[2].old_line_no, None);
    assert_eq!(hunk.lines[2].new_line_no, Some(2));
    assert_eq!(hunk.lines[4].kind, DiffLineKind::Added);
    assert_eq!(hunk.lines[4].new_line_no, Some(4));

    // Staged + unstaged file reflects net HEAD -> working tree diff.
    let both = diff.find_file(Path::new("src/both.rs")).unwrap();
    assert_eq!(both.before_content_utf8(), Some("line1\nline2\nline3\n"));
    assert_eq!(
        both.after_content_utf8(),
        Some("line1\nline2_unstaged\nline3\n")
    );

    // Rename with edits.
    let renamed = diff.find_file(Path::new("new/renamed.txt")).unwrap();
    assert_eq!(renamed.status, FileStatus::Renamed);
    assert_eq!(
        renamed.old_path.as_deref(),
        Some(Path::new("old/rename_me.txt"))
    );
    assert_eq!(
        renamed.before_content_utf8(),
        Some("alpha\nbeta\ngamma\ndelta\n")
    );
    assert_eq!(
        renamed.after_content_utf8(),
        Some("alpha\nbeta\ngamma\ndelta\nepsilon\n")
    );

    // Pure rename without edits.
    let pure = diff.find_file(Path::new("pure_new.txt")).unwrap();
    assert_eq!(pure.status, FileStatus::Renamed);
    assert_eq!(pure.old_path.as_deref(), Some(Path::new("pure_old.txt")));
    assert_eq!(pure.hunks.len(), 0);
    assert_eq!(pure.before_content_utf8(), Some("same content\n"));
    assert_eq!(pure.after_content_utf8(), Some("same content\n"));

    // Deleted file.
    let deleted = diff.find_file(Path::new("delete_me.txt")).unwrap();
    assert_eq!(deleted.status, FileStatus::Deleted);
    assert_eq!(deleted.before_content_utf8(), Some("goodbye\nworld\n"));
    assert_eq!(deleted.after_bytes(), None);
    assert_eq!(deleted.hunks[0].new_start, 0);
    assert_eq!(deleted.hunks[0].new_count, 0);

    // Hunk lookup and determinism across repeated loads.
    let hunk_id = lib.hunks[0].id.clone();
    let (found_file, found_hunk) = diff.find_hunk(&hunk_id).unwrap();
    assert_eq!(found_file.path, Path::new("src/lib.rs"));
    assert_eq!(found_hunk.id, hunk_id);

    let second_load = WorkingTree::new(repo.path()).load().unwrap();
    assert_eq!(diff, second_load);
}

#[test]
fn working_tree_captures_untracked_binary_ignored_and_non_utf8_files() {
    let repo = TempGitRepo::init("wt-edge");
    repo.write_str(".gitignore", "ignored.log\n");
    repo.write_bytes("assets/logo.bin", &[0x89, 0x50, 0x4e, 0x47, 0x00, 0x01]);
    repo.write_bytes("assets/move_bin.bin", &[0x00, 0x01, 0x02, 0x03]);
    repo.write_bytes("latin1.txt", b"caf\xe9\nsecond\n");
    repo.commit_all("initial commit");

    // Modified binary file & 100% renamed binary file.
    repo.write_bytes(
        "assets/logo.bin",
        &[0x89, 0x50, 0x4e, 0x47, 0x00, 0xff, 0xfe],
    );
    repo.git(&["mv", "assets/move_bin.bin", "assets/moved_bin.bin"]);

    // Non-UTF8 text file modified.
    repo.write_bytes("latin1.txt", b"caf\xe9\nna\xefve\n");

    // Untracked files: text, empty, binary, non-UTF8, and ignored.
    repo.write_str(
        "untracked/new_module.rs",
        "pub fn hi() {}\n// second line\n",
    );
    repo.write_str("untracked/empty.txt", "");
    repo.write_bytes("untracked/raw.bin", &[0xde, 0xad, 0x00, 0xbe, 0xef]);
    repo.write_bytes("untracked/latin1_new.txt", b"r\xe9sum\xe9\n");
    repo.write_str("ignored.log", "should not appear\n");

    let diff = WorkingTree::new(repo.path()).load().unwrap();
    assert!(diff.find_file(Path::new("ignored.log")).is_none());

    // Binary modified & binary pure rename.
    let bin = diff.find_file(Path::new("assets/logo.bin")).unwrap();
    assert_eq!(bin.status, FileStatus::Binary);
    assert_eq!(bin.hunks.len(), 0);
    assert_eq!(bin.before_bytes(), None);
    assert_eq!(bin.after_bytes(), None);

    let moved_bin = diff.find_file(Path::new("assets/moved_bin.bin")).unwrap();
    assert_eq!(moved_bin.status, FileStatus::Binary);
    assert_eq!(
        moved_bin.old_path.as_deref(),
        Some(Path::new("assets/move_bin.bin"))
    );
    assert_eq!(moved_bin.hunks.len(), 0);
    assert_eq!(moved_bin.before_bytes(), None);
    assert_eq!(moved_bin.after_bytes(), None);

    // Non-UTF8 tracked file: raw bytes preserved, lossy text works without panic.
    let latin1 = diff.find_file(Path::new("latin1.txt")).unwrap();
    assert_eq!(latin1.status, FileStatus::Modified);
    assert!(latin1.is_non_utf8);
    assert_eq!(latin1.before_bytes(), Some(&b"caf\xe9\nsecond\n"[..]));
    assert_eq!(latin1.after_bytes(), Some(&b"caf\xe9\nna\xefve\n"[..]));
    assert_eq!(latin1.before_content_utf8(), None);
    assert_eq!(
        latin1.after_content().as_deref(),
        Some("caf\u{fffd}\nna\u{fffd}ve\n")
    );

    // Untracked text file.
    let untracked = diff
        .find_file(Path::new("untracked/new_module.rs"))
        .unwrap();
    assert_eq!(untracked.status, FileStatus::Added);
    assert!(untracked.is_untracked);
    assert_eq!(untracked.before_bytes(), None);
    assert_eq!(
        untracked.after_content_utf8(),
        Some("pub fn hi() {}\n// second line\n")
    );
    assert_eq!(untracked.hunks.len(), 1);
    assert_eq!(untracked.hunks[0].old_start, 0);
    assert_eq!(untracked.hunks[0].old_count, 0);
    assert_eq!(untracked.hunks[0].new_start, 1);
    assert_eq!(untracked.hunks[0].new_count, 2);
    assert_eq!(untracked.hunks[0].lines[0].new_line_no, Some(1));
    assert_eq!(untracked.hunks[0].lines[1].new_line_no, Some(2));

    // Untracked empty file.
    let empty = diff.find_file(Path::new("untracked/empty.txt")).unwrap();
    assert_eq!(empty.status, FileStatus::Added);
    assert!(empty.is_untracked);
    assert_eq!(empty.hunks.len(), 0);
    assert_eq!(empty.after_bytes(), Some(&b""[..]));

    // Untracked binary file.
    let untracked_bin = diff.find_file(Path::new("untracked/raw.bin")).unwrap();
    assert_eq!(untracked_bin.status, FileStatus::Binary);
    assert!(untracked_bin.is_untracked);
    assert_eq!(untracked_bin.hunks.len(), 0);
    assert_eq!(untracked_bin.after_bytes(), None);

    // Untracked non-UTF8 text file.
    let untracked_latin1 = diff
        .find_file(Path::new("untracked/latin1_new.txt"))
        .unwrap();
    assert_eq!(untracked_latin1.status, FileStatus::Added);
    assert!(untracked_latin1.is_untracked);
    assert!(untracked_latin1.is_non_utf8);
    assert_eq!(untracked_latin1.after_bytes(), Some(&b"r\xe9sum\xe9\n"[..]));
    assert_eq!(
        untracked_latin1.hunks[0].lines[0].content,
        "r\u{fffd}sum\u{fffd}"
    );
}

#[test]
fn working_tree_and_staged_handle_unborn_repository_without_commits() {
    let repo = TempGitRepo::init("unborn");
    repo.write_str("staged.rs", "fn staged_v1() {}\n");
    repo.git(&["add", "staged.rs"]);
    // Further modify staged file in working tree.
    repo.write_str("staged.rs", "fn staged_v1() {}\nfn working_v2() {}\n");
    repo.write_str("untracked.txt", "hello\n");
    repo.write_bytes("untracked.bin", &[0, 255, 1]);

    let staged = Staged::new(repo.path()).load().unwrap();
    assert_eq!(staged.file_count(), 1);
    let staged_file = staged.find_file(Path::new("staged.rs")).unwrap();
    assert_eq!(staged_file.status, FileStatus::Added);
    assert_eq!(staged_file.before_bytes(), None);
    assert_eq!(
        staged_file.after_content_utf8(),
        Some("fn staged_v1() {}\n")
    );

    let wt = WorkingTree::new(repo.path()).load().unwrap();
    assert_eq!(wt.file_count(), 3);
    let wt_staged = wt.find_file(Path::new("staged.rs")).unwrap();
    assert_eq!(wt_staged.status, FileStatus::Added);
    assert_eq!(wt_staged.before_bytes(), None);
    assert_eq!(
        wt_staged.after_content_utf8(),
        Some("fn staged_v1() {}\nfn working_v2() {}\n")
    );
    assert_eq!(
        wt.find_file(Path::new("untracked.txt")).unwrap().status,
        FileStatus::Added
    );
    assert_eq!(
        wt.find_file(Path::new("untracked.bin")).unwrap().status,
        FileStatus::Binary
    );
}

#[test]
fn staged_reads_index_content_ignoring_further_unstaged_edits() {
    let repo = TempGitRepo::init("staged-index");
    repo.write_str("app.rs", "const V: u32 = 1;\n");
    repo.write_str("keep.rs", "unchanged\n");
    repo.write_str("drop.rs", "to remove\n");
    repo.write_str("old_name.rs", "one\ntwo\nthree\n");
    repo.commit_all("initial");

    // Nothing staged yet even with unstaged edit.
    repo.write_str("keep.rs", "dirty unstaged\n");
    assert!(Staged::new(repo.path()).load().unwrap().is_empty());

    // Stage V=2, then overwrite working tree with V=3 without staging.
    repo.write_str("app.rs", "const V: u32 = 2;\n");
    repo.git(&["add", "app.rs"]);
    repo.write_str("app.rs", "const V: u32 = 3;\n");

    // Stage deletion and rename.
    repo.git(&["rm", "drop.rs"]);
    repo.git(&["mv", "old_name.rs", "new_name.rs"]);

    let diff = Staged::new(repo.path()).load().unwrap();
    assert_eq!(diff.source_label, "staged");
    assert_eq!(diff.file_count(), 3);

    let app = diff.find_file(Path::new("app.rs")).unwrap();
    assert_eq!(app.status, FileStatus::Modified);
    assert_eq!(app.before_content_utf8(), Some("const V: u32 = 1;\n"));
    assert_eq!(app.after_content_utf8(), Some("const V: u32 = 2;\n"));
    assert_eq!(app.hunks[0].lines[1].content, "const V: u32 = 2;");

    let dropped = diff.find_file(Path::new("drop.rs")).unwrap();
    assert_eq!(dropped.status, FileStatus::Deleted);
    assert_eq!(dropped.before_content_utf8(), Some("to remove\n"));
    assert_eq!(dropped.after_bytes(), None);

    let renamed = diff.find_file(Path::new("new_name.rs")).unwrap();
    assert_eq!(renamed.status, FileStatus::Renamed);
    assert_eq!(renamed.old_path.as_deref(), Some(Path::new("old_name.rs")));
    assert_eq!(renamed.before_content_utf8(), Some("one\ntwo\nthree\n"));
    assert_eq!(renamed.after_content_utf8(), Some("one\ntwo\nthree\n"));
}

#[test]
fn commit_range_supports_double_dot_triple_dot_single_ref_and_rejects_invalid_ranges() {
    let repo = TempGitRepo::init("commit-range");
    repo.write_str("shared.rs", "line1\nline2\nline3\n");
    repo.write_str("main_only.rs", "base\n");
    repo.write_str("to_delete.rs", "remove me\n");
    repo.commit_all("base commit");

    // Branch `feature` off base commit.
    repo.git(&["checkout", "-b", "feature"]);
    repo.write_str("shared.rs", "line1\nline2_feature\nline3\n");
    repo.write_str("feature_added.rs", "pub fn feat() {}\n");
    repo.remove_file("to_delete.rs");
    repo.commit_all("feature commit");

    // Advance `main` independently so `main...feature` differs from `main..feature`.
    repo.git(&["checkout", "main"]);
    repo.write_str("main_only.rs", "updated on main\n");
    repo.commit_all("advance main");

    // Switch back to feature and leave dirty working-tree edits (must not pollute commit range!).
    repo.git(&["checkout", "feature"]);
    repo.write_str("shared.rs", "dirty working tree\n");

    // Triple-dot `main...HEAD` must diff merge-base(main, HEAD) -> HEAD (excluding main_only.rs).
    let triple = CommitRange::new(repo.path(), "main...HEAD").load().unwrap();
    assert_eq!(triple.source_label, "main...HEAD");
    assert!(triple.find_file(Path::new("main_only.rs")).is_none());
    assert_eq!(triple.file_count(), 3);

    let shared = triple.find_file(Path::new("shared.rs")).unwrap();
    assert_eq!(shared.status, FileStatus::Modified);
    assert_eq!(shared.before_content_utf8(), Some("line1\nline2\nline3\n"));
    assert_eq!(
        shared.after_content_utf8(),
        Some("line1\nline2_feature\nline3\n")
    );

    let added = triple.find_file(Path::new("feature_added.rs")).unwrap();
    assert_eq!(added.status, FileStatus::Added);
    assert_eq!(added.before_bytes(), None);
    assert_eq!(added.after_content_utf8(), Some("pub fn feat() {}\n"));

    let deleted = triple.find_file(Path::new("to_delete.rs")).unwrap();
    assert_eq!(deleted.status, FileStatus::Deleted);
    assert_eq!(deleted.before_content_utf8(), Some("remove me\n"));
    assert_eq!(deleted.after_bytes(), None);

    // Double-dot `main..HEAD` includes the reverse of `main_only.rs` as well.
    let double = CommitRange::new(repo.path(), "main..HEAD").load().unwrap();
    assert!(double.find_file(Path::new("main_only.rs")).is_some());

    // Single ref `HEAD` compares HEAD against working tree (dirty `shared.rs`).
    let single = CommitRange::new(repo.path(), "HEAD").load().unwrap();
    let single_shared = single.find_file(Path::new("shared.rs")).unwrap();
    assert_eq!(
        single_shared.before_content_utf8(),
        Some("line1\nline2_feature\nline3\n")
    );
    assert_eq!(
        single_shared.after_content_utf8(),
        Some("dirty working tree\n")
    );

    // Empty range `HEAD..HEAD`.
    let empty = CommitRange::new(repo.path(), "HEAD..HEAD").load().unwrap();
    assert!(empty.is_empty());

    // Invalid ranges return structured InvalidCommitRange errors.
    for bad in [
        "",
        "   ",
        "--output=evil",
        " --output=evil",
        "HEAD..--flag",
        "HEAD...--all",
        "--all...HEAD",
        "HEAD --stat",
        "nonexistent..HEAD",
        "a..b..c",
    ] {
        let err = CommitRange::new(repo.path(), bad).load().unwrap_err();
        assert!(
            matches!(err, Error::InvalidCommitRange { .. }),
            "expected InvalidCommitRange for `{bad}`, got {err:?}"
        );
    }
}

#[test]
fn working_tree_supports_unborn_sha256_repo_and_large_untracked_binary() {
    let dir = TempDir::new("sha256-unborn");
    let run_git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    };

    run_git(&["init", "--object-format=sha256", "-b", "main"]);
    fs::write(dir.path().join("staged.rs"), b"fn sha256_ok() {}\n").unwrap();
    run_git(&["add", "staged.rs"]);

    // Untracked binary larger than the 8000-byte binary detection prefix.
    let mut big_bin = vec![0x00; 32 * 1024];
    big_bin[0] = 0x89;
    fs::write(dir.path().join("big.bin"), &big_bin).unwrap();

    let diff = WorkingTree::new(dir.path()).load().unwrap();
    assert_eq!(diff.file_count(), 2);
    assert_eq!(
        diff.find_file(Path::new("staged.rs"))
            .unwrap()
            .after_content_utf8(),
        Some("fn sha256_ok() {}\n")
    );
    let bin = diff.find_file(Path::new("big.bin")).unwrap();
    assert_eq!(bin.status, FileStatus::Binary);
    assert!(bin.is_untracked);
    assert_eq!(bin.after_bytes(), None);
}

#[test]
fn commit_range_handles_renames_binary_and_non_utf8_across_commits() {
    let repo = TempGitRepo::init("commit-range-edge");
    repo.write_str("old.rs", "one\ntwo\nthree\nfour\n");
    repo.write_bytes("blob.bin", &[0x00, 0x01, 0x02]);
    repo.write_bytes("latin.txt", b"caf\xe9\n");
    repo.commit_all("c1");

    repo.git(&["mv", "old.rs", "renamed.rs"]);
    repo.write_str("renamed.rs", "one\ntwo\nthree\nfour\nfive\n");
    repo.write_bytes("blob.bin", &[0x00, 0x01, 0x09, 0x0a]);
    repo.write_bytes("latin.txt", b"caf\xe9\nna\xefve\n");
    repo.commit_all("c2");

    let diff = CommitRange::new(repo.path(), "HEAD~1..HEAD")
        .load()
        .unwrap();
    assert_eq!(diff.file_count(), 3);

    let renamed = diff.find_file(Path::new("renamed.rs")).unwrap();
    assert_eq!(renamed.status, FileStatus::Renamed);
    assert_eq!(renamed.old_path.as_deref(), Some(Path::new("old.rs")));
    assert_eq!(
        renamed.before_content_utf8(),
        Some("one\ntwo\nthree\nfour\n")
    );
    assert_eq!(
        renamed.after_content_utf8(),
        Some("one\ntwo\nthree\nfour\nfive\n")
    );

    let bin = diff.find_file(Path::new("blob.bin")).unwrap();
    assert_eq!(bin.status, FileStatus::Binary);
    assert_eq!(bin.before_bytes(), None);
    assert_eq!(bin.after_bytes(), None);

    let latin = diff.find_file(Path::new("latin.txt")).unwrap();
    assert_eq!(latin.status, FileStatus::Modified);
    assert!(latin.is_non_utf8);
    assert_eq!(latin.before_bytes(), Some(&b"caf\xe9\n"[..]));
    assert_eq!(latin.after_bytes(), Some(&b"caf\xe9\nna\xefve\n"[..]));
}

#[test]
fn stdin_patch_matches_git_diff_hunk_ids_and_handles_edge_cases() {
    let repo = TempGitRepo::init("stdin-parity");
    repo.write_str("dir with space/hello.rs", "fn one() {}\nfn two() {}\n");
    repo.write_str("old.rs", "a\nb\nc\nd\n");
    repo.write_bytes("bin.dat", &[0, 1, 2]);
    repo.commit_all("initial");

    repo.write_str(
        "dir with space/hello.rs",
        "fn one() {}\nfn two_v2() {}\nfn three() {}\n",
    );
    repo.git(&["mv", "old.rs", "new.rs"]);
    repo.write_str("new.rs", "a\nb\nc\nd\ne\n");
    repo.write_bytes("bin.dat", &[0, 9, 8, 7]);

    let raw_patch = repo.git(&["diff", "HEAD", "-M"]);

    // Verify dynamic dispatch through `Box<dyn DiffSource>`.
    let sources: Vec<Box<dyn DiffSource>> = vec![
        Box::new(WorkingTree::new(repo.path())),
        Box::new(StdinPatch::from_reader(Cursor::new(raw_patch)).unwrap()),
    ];
    let from_git = sources[0].load().unwrap();
    let from_stdin = sources[1].load().unwrap();

    assert_eq!(from_stdin.source_label, "stdin");
    assert_eq!(from_stdin.repo_root, None);
    assert_eq!(from_stdin.file_count(), from_git.file_count());

    for git_file in &from_git.files {
        let stdin_file = from_stdin.find_file(&git_file.path).unwrap();
        assert_eq!(stdin_file.status, git_file.status);
        assert_eq!(stdin_file.old_path, git_file.old_path);
        assert_eq!(stdin_file.hunks, git_file.hunks);
        assert_eq!(stdin_file.before_bytes(), None);
        assert_eq!(stdin_file.after_bytes(), None);
    }

    // Empty reader yields an empty DiffSet.
    let empty = StdinPatch::from_reader(Cursor::new(Vec::<u8>::new()))
        .unwrap()
        .load()
        .unwrap();
    assert!(empty.is_empty());

    // CRLF patch with commit preamble.
    let crlf_patch = concat!(
        "From 0123456789abcdef Mon Sep 17 00:00:00 2001\r\n",
        "Subject: [PATCH] example\r\n",
        "\r\n",
        "diff --git a/crlf.txt b/crlf.txt\r\n",
        "--- a/crlf.txt\r\n",
        "+++ b/crlf.txt\r\n",
        "@@ -1,2 +1,2 @@\r\n",
        "-old line\r\n",
        "+new line\r\n",
        " keep\r\n",
    );
    let crlf_diff = StdinPatch::from(crlf_patch).load().unwrap();
    assert_eq!(crlf_diff.file_count(), 1);
    assert_eq!(crlf_diff.files[0].hunks[0].lines[0].content, "old line");
    assert_eq!(crlf_diff.files[0].hunks[0].lines[1].content, "new line");
}

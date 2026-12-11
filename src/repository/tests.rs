use super::git::{changes, status};
#[cfg(windows)]
use super::host::location;
use super::*;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn opens_real_worktree_and_reads_diffs_without_changing_the_index() {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("unstaged test {} {timestamp}", std::process::id()));
    fs::create_dir(&root).unwrap();
    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let fixture = Fixture(root);
    let root = &fixture.0;
    let git = |args: &[&str]| {
        let result = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["-c", "core.autocrlf=false", "-c", "commit.gpgSign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    git(&["init", "--quiet", "--initial-branch=main", "--template="]);
    fs::write(root.join("tracked.txt"), "old\n").unwrap();
    fs::write(root.join("reverted.txt"), "original\n").unwrap();
    fs::create_dir(root.join("baseline folder")).unwrap();
    let deleted = Path::new("baseline folder/removed note.txt");
    fs::write(root.join(deleted), "only in HEAD\n").unwrap();
    fs::write(root.join("large.txt"), vec![b'x'; SOURCE_LIMIT + 1]).unwrap();
    git(&["add", "--", "."]);
    git(&[
        "-c",
        "user.name=Unstaged Test",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "--quiet",
        "-m",
        "baseline",
    ]);
    fs::write(root.join("reverted.txt"), "edited then reverted\n").unwrap();
    git(&["add", "--", "reverted.txt"]);
    fs::write(root.join("reverted.txt"), "original\n").unwrap();
    fs::write(root.join("tracked.txt"), "new\n").unwrap();
    fs::write(root.join("untracked note.txt"), "untracked contents\n").unwrap();

    assert_review(
        root,
        "tracked.txt",
        "untracked note.txt",
        "+new",
        "+untracked contents",
    );

    let history = GitHistory::default();
    let open = history.action("Open folder", false);
    let (repo, _) = Repository::open(root.clone(), Some(open)).unwrap();
    let opened = history.entries();
    assert_eq!(opened.len(), 3);
    assert!(opened.iter().all(|entry| {
        entry.action_id == opened[0].action_id && !entry.background && !entry.failed()
    }));
    let index_before_baseline_reads = fs::read(root.join(".git/index")).unwrap();
    assert_eq!(
        repo.read_baseline_source(Path::new("tracked.txt")).unwrap(),
        "old\n"
    );
    assert_eq!(repo.read_source(Path::new("tracked.txt")).unwrap(), "new\n");
    assert!(matches!(repo.baseline().len(), 40 | 64));
    assert!(repo.baseline().bytes().all(|byte| byte.is_ascii_hexdigit()));
    fs::remove_file(root.join(deleted)).unwrap();
    assert_eq!(
        repo.read_baseline_source(deleted).unwrap(),
        "only in HEAD\n"
    );
    assert!(
        repo.read_baseline_source(Path::new("baseline folder"))
            .is_err()
    );
    assert!(
        repo.read_baseline_source(Path::new("../tracked.txt"))
            .is_err()
    );
    assert!(
        repo.read_baseline_source(Path::new("large.txt"))
            .unwrap_err()
            .contains("size limit")
    );
    assert_eq!(
        fs::read(root.join(".git/index")).unwrap(),
        index_before_baseline_reads
    );
    fs::write(root.join("tracked.txt"), "changed again\n").unwrap();
    let (refreshed, changes) = repo.refresh().unwrap();
    let tracked = changes
        .iter()
        .find(|change| change.path == "tracked.txt")
        .unwrap();
    assert!(refreshed.patch(tracked).unwrap().contains("+changed again"));
    let untracked = changes.iter().find(|change| change.untracked).unwrap();
    assert!(
        refreshed
            .patch(untracked)
            .unwrap()
            .contains("+untracked contents")
    );
    let entries = history.entries();
    let entry = entries.last().unwrap();
    let mut log = String::new();
    let ranges = entry.write_log(&mut log);
    assert!(log.lines().next().unwrap().contains("git diff · Exit 1"));
    assert_eq!(&log[ranges.command], "git diff");
    assert_eq!(&log[ranges.status], "Exit 1 (expected)");
    assert!(
        log.lines()
            .nth(1)
            .unwrap()
            .starts_with("  $ git --no-optional-locks")
    );
    let transcript = entry.transcript();
    assert!(transcript.contains("Exit 1 (expected)"));
    assert!(transcript.contains("content omitted"));
    assert!(!transcript.contains("untracked contents"));
    let refreshed_entries = history.entries();
    assert_eq!(
        refreshed_entries
            .iter()
            .filter(|entry| entry.action == "Refresh")
            .count(),
        2
    );

    let invalid_history = GitHistory::default();
    let invalid = invalid_history.action("Open folder", false);
    let error =
        Repository::open(root.join("missing directory"), Some(invalid.clone())).unwrap_err();
    assert!(error.contains("Could not run Git rev-parse"));
    let failures = invalid_history.entries();
    assert_eq!(failures.len(), 1);
    let failed = &failures[0];
    assert_eq!(Some(failed.id), invalid.failure_id());
    assert!(failed.transcript().contains("missing directory"));
    assert!(failed.transcript().contains("Could not run Git rev-parse"));

    let nested = root.join("subdirectory");
    fs::create_dir(&nested).unwrap();
    let (repo, changes) = Repository::open(nested, None).unwrap();
    assert_eq!(repo.branch, "main");
    assert!(changes.iter().any(|change| change.path == "tracked.txt"));
    let tracked = Path::new("tracked.txt");
    let revision = repo.file_revision(tracked).unwrap().unwrap();
    assert_eq!(
        repo.source_revision(tracked).unwrap(),
        Some(revision.clone())
    );
    fs::write(root.join(tracked), "edited again\n").unwrap();
    assert_ne!(repo.file_revision(tracked).unwrap(), Some(revision));
}

fn assert_review(
    root: &PathBuf,
    tracked: &str,
    untracked: &str,
    tracked_line: &str,
    untracked_line: &str,
) {
    let index = fs::read(root.join(".git/index")).unwrap();
    let (repo, changes) = Repository::open(root.clone(), None).unwrap();
    assert_eq!(repo.branch, "main");
    assert_eq!(changes.len(), 2);
    let baseline = repo.read_baseline_source(Path::new(tracked)).unwrap();
    assert!(!baseline.lines().any(|line| line == &tracked_line[1..]));
    assert!(repo.read_baseline_source(Path::new(untracked)).is_err());
    for (path, line) in [(tracked, tracked_line), (untracked, untracked_line)] {
        let change = changes.iter().find(|change| change.path == path).unwrap();
        assert!(repo.patch(change).unwrap().contains(line));
        assert!(
            repo.read_source(Path::new(path))
                .unwrap()
                .lines()
                .any(|text| text == &line[1..])
        );
    }
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}

#[test]
fn reports_head_to_worktree_metadata_and_move_patches_without_index_writes() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["-c", "core.autocrlf=false", "-c", "commit.gpgSign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "--quiet", "--initial-branch=main", "--template="]);
    fs::write(
        root.join("old.txt"),
        "first\nsecond\nthird\nfourth\nfifth\n",
    )
    .unwrap();
    fs::write(root.join("modified.txt"), "old\nunchanged\n").unwrap();
    fs::write(root.join("removed.txt"), "one\ntwo\n").unwrap();
    fs::write(root.join("binary"), b"old\0data").unwrap();
    fs::write(root.join(".gitignore"), "ignored\n").unwrap();
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "--quiet",
        "-m",
        "baseline",
    ]);
    git(&["mv", "old.txt", "moved.txt"]);
    fs::write(
        root.join("moved.txt"),
        "updated\nsecond\nthird\nfourth\nfifth\n",
    )
    .unwrap();
    fs::write(root.join("modified.txt"), "new\nunchanged\n").unwrap();
    fs::remove_file(root.join("removed.txt")).unwrap();
    fs::write(root.join("binary"), b"new\0data").unwrap();
    fs::write(root.join("added.txt"), "staged\n").unwrap();
    git(&["add", "added.txt"]);
    fs::write(root.join("added.txt"), "staged\nunstaged\n").unwrap();
    fs::write(root.join("untracked.txt"), "one\ntwo").unwrap();
    fs::write(root.join("untracked-binary"), b"\0binary").unwrap();
    fs::write(root.join("untracked-large"), vec![b'x'; SOURCE_LIMIT + 1]).unwrap();
    fs::write(root.join("empty"), "").unwrap();
    fs::write(root.join("ignored"), "ignored\n").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let (repo, changes) = Repository::open(root.to_owned(), None).unwrap();
    let find = |path: &str| changes.iter().find(|change| change.path == path).unwrap();
    let check = |path, kind, added, removed| {
        let change = find(path);
        assert_eq!(change.kind, kind, "{path}");
        assert_eq!(change.counts, Some(LineCounts { added, removed }), "{path}");
    };
    check("modified.txt", ChangeKind::Modified, 1, 1);
    check("removed.txt", ChangeKind::Removed, 0, 2);
    check("added.txt", ChangeKind::Added, 2, 0);
    check(
        "moved.txt",
        ChangeKind::Moved {
            from: "old.txt".into(),
        },
        1,
        1,
    );
    check("untracked.txt", ChangeKind::Added, 2, 0);
    check("empty", ChangeKind::Added, 0, 0);
    for path in ["binary", "untracked-binary", "untracked-large"] {
        assert_eq!(find(path).counts, None, "{path}");
    }
    assert!(!changes.iter().any(|change| change.path == "ignored"));
    assert_eq!(find("moved.txt").baseline_path(), "old.txt");
    let patch = repo.patch(find("moved.txt")).unwrap();
    assert!(patch.contains("rename from old.txt"), "{patch}");
    assert!(patch.contains("-first\n+updated"), "{patch}");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}

#[test]
fn preserves_conflicts_even_without_a_net_diff() {
    let (_, _, _, conflicts) = status(b"# branch.oid abc\0# branch.head main\0u UU N... 100644 100644 100644 100644 abc def fed conflict name\t.txt\0").unwrap();
    let entries = changes(b"", &[], &conflicts).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "conflict name\t.txt");
    assert_eq!(entries[0].kind, ChangeKind::Conflicted);
    let entries = changes(
        b":100644 100644 abc 000 M\0conflict name\t.txt\01\t0\tconflict name\t.txt\0",
        &[],
        &conflicts,
    )
    .unwrap();
    assert_eq!(entries[0].kind, ChangeKind::Conflicted);
    assert_eq!(
        entries[0].counts,
        Some(LineCounts {
            added: 1,
            removed: 0
        })
    );
}

#[test]
fn parses_nul_delimited_paths_without_splitting_path_whitespace() {
    let (head, branch, untracked, conflicts) =
        status(b"# branch.oid (initial)\0# branch.head main\0? new\nfile.txt\0").unwrap();
    assert_eq!((head, branch), ("(initial)", "main"));
    let entries = changes(
        b":100644 100644 abc 000 M\0src/name\twith space.ts\02\t1\tsrc/name\twith space.ts\0",
        &untracked,
        &conflicts,
    )
    .unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path, "new\nfile.txt");
    assert!(entries[0].untracked);
    assert_eq!(entries[1].path, "src/name\twith space.ts");
    assert!(!entries[1].untracked);
    assert_eq!(
        entries[1].counts,
        Some(LineCounts {
            added: 2,
            removed: 1
        })
    );
    let entries = changes(b":100644 100644 abc abc R100\0old\nname\t.txt\0:new\tname.txt\00\t0\t\0old\nname\t.txt\0:new\tname.txt\0", &[], &[]).unwrap();
    assert_eq!(entries[0].path, ":new\tname.txt");
    assert_eq!(entries[0].baseline_path(), "old\nname\t.txt");
    assert_eq!(
        entries[0].counts,
        Some(LineCounts {
            added: 0,
            removed: 0
        })
    );
}

#[cfg(windows)]
#[test]
fn finds_wsl_distro_and_linux_path_from_windows_picker_paths() {
    for path in [
        r"\\wsl.localhost\Ubuntu\home\review space",
        r"\\?\UNC\wsl$\Ubuntu\home\review space",
    ] {
        let (directory, distro) = location(Path::new(path)).unwrap();
        assert_eq!(directory.as_os_str(), "/home/review space");
        assert_eq!(distro.as_deref(), Some("Ubuntu"));
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires a WSL fixture from tests/create_review_fixture.py"]
fn opens_wsl_worktree_from_windows() {
    let root = PathBuf::from(std::env::var_os("UNSTAGED_WSL_FIXTURE").expect("UNC fixture path"));
    assert_review(
        &root,
        "src/retry.ts",
        "src/local note.txt",
        "+export const retries = retryLimit + 1;",
        "+Document when the retry budget is exhausted.",
    );
}

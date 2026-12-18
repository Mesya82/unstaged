use super::git::{changes, status};
#[cfg(windows)]
use super::host::location;
use super::*;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn branch_fixture_git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn history_reads_root_ordinary_and_merge_commits_without_changing_worktree() {
    let fixture = tempfile::tempdir().unwrap();
    branch_fixture_git(
        fixture.path(),
        &["init", "--initial-branch=main", "--template="],
    );
    verify_history_reads(fixture.path());
}

#[cfg(windows)]
#[test]
#[ignore = "requires a Windows host with Git in a WSL distro"]
fn history_reads_root_ordinary_and_merge_commits_through_wsl() {
    let fixture = wsl_worktree();
    verify_history_reads(fixture.path());
}

#[cfg(windows)]
pub(super) fn wsl_worktree() -> tempfile::TempDir {
    let distro = std::env::var("UNSTAGED_TEST_WSL_DISTRO").unwrap();
    let fixture = tempfile::tempdir_in(format!(r"\\wsl.localhost\{distro}\tmp")).unwrap();
    let (directory, _) = location(fixture.path()).unwrap();
    let output = Command::new("wsl.exe")
        .args(["--distribution", &distro, "--cd"])
        .arg(directory)
        .args([
            "--exec",
            "git",
            "init",
            "--initial-branch=main",
            "--template=",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    fixture
}

fn verify_history_reads(root: &Path) {
    let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
    let git = |args: &[&str]| repo.line(args).unwrap();
    git(&["config", "user.name", "André Fixture"]);
    git(&["config", "user.email", "history@example.test"]);
    git(&["config", "commit.gpgSign", "false"]);
    git(&["config", "tag.gpgSign", "false"]);

    assert!(repo.history_tip(None).unwrap().is_none());
    assert!(repo.history_refs().unwrap().is_empty());
    let tracked = root.join("story.txt");
    fs::write(&tracked, "First draft\n").unwrap();
    git(&["add", "--", "story.txt"]);
    git(&["commit", "-m", "Start the story"]);
    let original = git(&["rev-parse", "HEAD"]);
    git(&["branch", "topic"]);

    fs::write(&tracked, "First draft\nMain line\n").unwrap();
    git(&["add", "--", "story.txt"]);
    git(&[
        "commit",
        "--date=2026-01-02T03:04:05+02:00",
        "-m",
        "Élargir le récit",
        "-m",
        "One paragraph.\n\nAnother paragraph.",
    ]);
    let ordinary = git(&["rev-parse", "HEAD"]);
    git(&["switch", "topic"]);
    fs::write(root.join("topic.txt"), "Topic line\n").unwrap();
    git(&["add", "--", "topic.txt"]);
    git(&["commit", "-m", "Add topic"]);
    let topic = git(&["rev-parse", "HEAD"]);
    git(&["switch", "main"]);
    git(&["merge", "--no-ff", "--no-edit", "topic"]);
    let merge = git(&["rev-parse", "HEAD"]);
    git(&["branch", "marked"]);
    git(&["tag", "-a", "marked", "-m", "Annotated marker"]);
    git(&["tag", "-a", "stable", "-m", "Stable", "refs/tags/marked"]);
    #[cfg(unix)]
    {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        assert!(
            Command::new("git")
                .current_dir(root)
                .arg("tag")
                .arg(OsStr::from_bytes(b"caf\xe9"))
                .status()
                .unwrap()
                .success()
        );
    }

    fs::write(&tracked, "Staged line\n").unwrap();
    git(&["add", "--", "story.txt"]);
    fs::write(&tracked, "Unstaged line\n").unwrap();
    let untracked = root.join("untracked.txt");
    fs::write(&untracked, "Untracked line\n").unwrap();
    let index = root.join(".git/index");
    let saved_index = fs::read(&index).unwrap();
    git(&["config", "i18n.logOutputEncoding", "ISO-8859-1"]);
    let refs = repo.history_refs().unwrap();
    assert!(
        !refs
            .iter()
            .any(|entry| entry.reference.contains('\u{fffd}'))
    );
    assert!(
        refs.iter()
            .any(|entry| entry.reference == "refs/tags/stable")
    );
    assert!(
        refs.iter()
            .any(|entry| entry.reference == "refs/heads/marked" && entry.label == "Branch · marked")
    );
    assert!(
        refs.iter()
            .any(|entry| entry.reference == "refs/tags/marked" && entry.label == "Tag · marked")
    );
    assert_eq!(
        repo.history_tip(Some("refs/tags/stable"))
            .unwrap()
            .as_deref(),
        Some(merge.as_str())
    );
    assert!(repo.history_tip(Some("refs/remotes/origin/main")).is_err());
    assert!(repo.history_tip(Some("refs/heads/deleted")).is_err());

    let tip = repo.history_tip(None).unwrap().unwrap();
    let page = repo.history_commits(&tip, 0).unwrap();
    assert_eq!(page.commits.len(), 4);
    assert!(!page.has_more);
    let merge_commit = &page.commits[0];
    assert!(
        !merge_commit
            .labels
            .iter()
            .any(|label| label.contains('\u{fffd}'))
    );
    assert_eq!(merge_commit.id, merge);
    assert_eq!(merge_commit.parents, [ordinary.clone(), topic.clone()]);
    assert!(
        merge_commit
            .labels
            .iter()
            .any(|label| label == "Branch · main")
    );
    assert!(
        merge_commit
            .labels
            .iter()
            .any(|label| label == "Tag · marked")
    );

    let first_parent = repo.history_changes(merge_commit, 0).unwrap();
    assert_eq!(first_parent.files.len(), 1);
    assert_eq!(first_parent.files[0].path, "topic.txt");
    assert!(
        repo.comparison_patch(&first_parent, &first_parent.files[0])
            .unwrap()
            .contains("+Topic line")
    );
    let second_parent = repo.history_changes(merge_commit, 1).unwrap();
    assert_eq!(second_parent.files.len(), 1);
    assert_eq!(second_parent.files[0].path, "story.txt");
    assert!(
        repo.comparison_patch(&second_parent, &second_parent.files[0])
            .unwrap()
            .contains("+Main line")
    );
    assert!(repo.history_changes(merge_commit, 2).is_err());
    let file_history = repo.file_history_commits(&tip, "topic.txt", 0).unwrap();
    assert_eq!(file_history.commits[0].id, merge);
    let topic_file = repo.history_changes(&file_history.commits[0], 0).unwrap();
    assert_eq!(topic_file.files.len(), 1);
    assert_eq!(topic_file.files[0].path, "topic.txt");

    let ordinary = page
        .commits
        .iter()
        .find(|commit| commit.id == ordinary)
        .unwrap();
    assert_eq!(ordinary.subject, "Élargir le récit");
    assert_eq!(ordinary.author, "André Fixture");
    assert_eq!(ordinary.date, "2026-01-02T03:04:05+02:00");
    assert_eq!(
        repo.history_message(ordinary).unwrap(),
        "Élargir le récit\n\nOne paragraph.\n\nAnother paragraph.\n"
    );
    assert_eq!(ordinary.parents, [original.clone()]);
    let ordinary_changes = repo.history_changes(ordinary, 0).unwrap();
    assert_eq!(ordinary_changes.files[0].kind, ChangeKind::Modified);

    let selected_tip = repo.history_tip(Some("refs/heads/topic")).unwrap().unwrap();
    assert_eq!(selected_tip, topic);
    let selected = repo.history_commits(&selected_tip, 0).unwrap();
    assert_eq!(selected.commits.len(), 2);
    let root_commit = &selected.commits[1];
    assert_eq!(root_commit.id, original);
    assert!(root_commit.parents.is_empty());
    let from_empty = repo.history_changes(root_commit, 0).unwrap();
    assert_eq!(from_empty.files.len(), 1);
    assert_eq!(from_empty.files[0].kind, ChangeKind::Added);
    assert!(
        repo.comparison_patch(&from_empty, &from_empty.files[0])
            .unwrap()
            .contains("+First draft")
    );
    assert_eq!(git(&["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(git(&["rev-parse", "HEAD"]), merge);
    assert_eq!(fs::read(index).unwrap(), saved_index);
    assert_eq!(fs::read_to_string(tracked).unwrap(), "Unstaged line\n");
    assert_eq!(fs::read_to_string(untracked).unwrap(), "Untracked line\n");
}

fn history_fixture(root: &Path) -> impl Fn(&[&str]) -> String + '_ {
    let git = move |args: &[&str]| branch_fixture_git(root, args);
    git(&["init", "--template=", "--initial-branch=main"]);
    git(&["config", "user.name", "History Fixture"]);
    git(&["config", "user.email", "history@example.test"]);
    git(&["config", "commit.gpgSign", "false"]);
    git
}

#[test]
fn history_rename_patch_preserves_the_listed_pair_across_directory_changes() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let git = history_fixture(root);
    let story = root.join("story");
    git(&["config", "diff.noprefix", "true"]);
    let config = root.join("config");
    let common = "region=eu-central\napp=projects\ndepartment=finance\nverbose=false\nmodel=default\ncache=redis\ncache_max_age=60\ntimeout=60\n";
    fs::create_dir(&config).unwrap();
    for name in ["production", "staging"] {
        fs::write(config.join(name), format!("{common}backend={name}\n")).unwrap();
    }
    fs::write(&story, "First draft\n").unwrap();
    fs::write(root.join("old.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
    git(&["add", "story", "config", "old.txt"]);
    git(&["commit", "-m", "Draft"]);
    git(&["mv", "config/production", "backup"]);
    git(&["rm", "story", "config/staging", "old.txt"]);
    fs::write(
        &config,
        format!("{common}backend=production\nlogging=true\n"),
    )
    .unwrap();
    fs::create_dir(&story).unwrap();
    fs::write(story.join("chapter"), "First draft\n").unwrap();
    fs::write(story.join("legacy"), b"caf\xe9\n").unwrap();
    fs::write(root.join("new.txt"), "five\nfour\nthree\ntwo\none\n").unwrap();
    git(&["add", "story", "config", "new.txt"]);
    git(&["update-index", "--chmod=+x", "new.txt"]);
    git(&["commit", "-m", "Move draft into chapter"]);
    let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
    let changes = repo.commit_changes(Some("HEAD^"), "HEAD").unwrap();
    let moved = changes
        .files
        .iter()
        .find(|f| f.path == "story/chapter")
        .unwrap();
    assert!(matches!(moved.kind, ChangeKind::Moved { .. }));
    assert!(changes.exact_moves[&moved.path].contains("from story "));
    let edited = changes.files.iter().find(|f| f.path == "config").unwrap();
    assert_eq!(edited.baseline_path(), "config/staging");
    let patch = repo.comparison_patch(&changes, edited).unwrap();
    assert!(patch.contains("--- a/config/staging"));
    assert!(patch.contains("-backend=staging"));
    assert!(patch.contains("+backend=production"));
    let reordered = changes.files.iter().find(|f| f.path == "new.txt").unwrap();
    assert_eq!(reordered.baseline_path(), "old.txt");
    assert!(!changes.exact_moves.contains_key("new.txt"));
    assert_eq!(changes.file_modes["new.txt"], "Mode 100644 → 100755");
    assert!(
        repo.comparison_patch(&changes, reordered)
            .unwrap()
            .contains("-one")
    );

    fs::copy(root.join("backup"), &config).unwrap();
    git(&["commit", "-am", "Identical configs"]);
    git(&["rm", "backup", "config"]);
    fs::create_dir(&config).unwrap();
    for name in ["production", "staging"] {
        fs::write(config.join(name), format!("{common}backend=production\n")).unwrap();
    }
    git(&["add", "config"]);
    git(&["commit", "-m", "Group configs"]);
    let grouped = repo.commit_changes(Some("HEAD^"), "HEAD").unwrap();
    assert_eq!(grouped.exact_moves.len(), 2);
    for file in grouped
        .files
        .iter()
        .filter(|file| file.path.starts_with("config/"))
    {
        assert!(
            grouped.exact_moves[&file.path].contains(&format!("from {} ", file.baseline_path()))
        );
    }
}

#[test]
fn history_missing_blob_does_not_hide_readable_files() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let git = history_fixture(root);
    fs::write(root.join("edited"), "Current\n").unwrap();
    fs::write(root.join("readme"), "Available\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "Current files"]);
    let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
    let missing = "a".repeat(git(&["rev-parse", "HEAD"]).len());
    let tree = repo
        .git_input_output(
            &["mktree", "--missing"],
            &format!("100644 blob {missing}\tedited\n"),
        )
        .unwrap();
    let tree = std::str::from_utf8(&tree).unwrap().trim();
    let action = GitHistory::default().action("Read commit files", false);
    let repo = repo.with_git_action(action.clone());
    let changes = repo.commit_changes(Some(tree), "HEAD").unwrap();
    assert!(changes.stats_failure.is_some());
    assert_eq!(changes.stats_failure, action.failure_id());
    assert_eq!(changes.files.len(), 2);
    assert!(changes.files.iter().all(|file| file.counts.is_none()));
    assert!(repo.comparison_patch(&changes, &changes.files[0]).is_err());
    assert!(
        repo.comparison_patch(&changes, &changes.files[1])
            .unwrap()
            .contains("+Available")
    );
}

#[test]
fn history_limits_both_sides_including_context_before_parsing() {
    use super::git::check_comparison_size;
    let header = "diff --git a/file b/file\n--- a/file\n+++ b/file\n@@ -1,50000 +1,50000 @@\n";
    let patch = format!("{header}{}{}", "-a\n".repeat(50_000), "+b\n".repeat(50_000));
    assert!(check_comparison_size(&patch).is_ok());
    assert!(check_comparison_size(&format!("{patch}\n")).is_err());
    for prefix in [" ", "+", "-"] {
        assert!(check_comparison_size(&format!("{patch}{prefix}extra\n")).is_err());
    }
    let limit = "x".repeat(SOURCE_LIMIT);
    assert!(check_comparison_size(&format!("{header}+{limit}\n")).is_err());
    assert!(check_comparison_size(&format!("{header}+{}\n", &limit[1..])).is_ok());
    let marker = "\\ No newline at end of file\n";
    assert!(check_comparison_size(&format!("{header}+{limit}\n{marker}")).is_ok());
    assert!(check_comparison_size(&format!("{header}-{limit}x\n{marker}")).is_err());
}

#[test]
fn history_shows_symlinks_and_gitlinks_even_when_git_config_hides_them() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let git = history_fixture(root);
    git(&["config", "diff.ignoreSubmodules", "all"]);
    git(&["config", "log.showRoot", "false"]);
    git(&["config", "diff.submodule", "log"]);
    let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
    for id in ["a", "b"] {
        fs::write(root.join("target"), id).unwrap();
        let link = git(&["hash-object", "-w", "target"]);
        let entry = format!("160000,{},lib", id.repeat(link.len()));
        git(&["update-index", "--add", "--cacheinfo", &entry]);
        git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("120000,{link},current"),
        ]);
        git(&["commit", "-m", "Track library"]);
    }
    let changes = repo.commit_changes(Some("HEAD^"), "HEAD").unwrap();
    assert_eq!(changes.file_modes["current"], "Symlink · 120000");
    assert_eq!(changes.file_modes["lib"], "Submodule · 160000");
    let added = repo.commit_changes(None, "HEAD^").unwrap();
    assert_eq!(added.file_modes["current"], "Symlink · 120000");
    let tip = repo.history_tip(None).unwrap().unwrap();
    let history = repo.file_history_commits(&tip, "lib", 0).unwrap();
    assert_eq!(history.commits.len(), 2);
    let gitlink = changes.files.iter().find(|f| f.path == "lib").unwrap();
    let patch = repo.comparison_patch(&changes, gitlink).unwrap();
    assert!(patch.contains("-Subproject commit aaaa"));
    assert!(patch.contains("+Subproject commit bbbb"));
}

#[cfg(unix)]
#[test]
fn history_keeps_valid_diffs_alongside_legacy_paths() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let git = history_fixture(root);
    let old = root.join(OsStr::from_bytes(b"caf\xe9"));
    fs::write(&old, "Old\n").unwrap();
    fs::write(root.join("readme"), "First\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "Import"]);
    fs::rename(old, root.join("coffee")).unwrap();
    fs::write(root.join("readme"), "First\nSecond\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "Normalize names"]);
    let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
    let first = repo.commit_changes(None, "HEAD^").unwrap();
    assert_eq!(first.unavailable, [r"caf\xe9"]);
    assert_eq!(first.files[0].path, "readme");
    let second = repo.commit_changes(Some("HEAD^"), "HEAD").unwrap();
    assert_eq!(second.unavailable, [r"caf\xe9 → coffee"]);
    assert_eq!(second.files.len(), 1);
    assert_eq!(second.files[0].counts.unwrap().added, 1);
    assert!(
        repo.comparison_patch(&second, &second.files[0])
            .unwrap()
            .contains("+Second")
    );
    assert!(changes(b":000000 100644 abc abc A\0caf\xe9\0", &[], &[]).is_err());
}

#[test]
fn history_pages_keep_the_pinned_tip_after_head_moves() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let git = history_fixture(root);
    let story = root.join("story");
    fs::write(&story, "First\n").unwrap();
    git(&["add", "--", "story"]);
    let first_tree = git(&["write-tree"]);
    fs::write(&story, "Second\n").unwrap();
    git(&["add", "--", "story"]);
    let second_tree = git(&["write-tree"]);
    let first = git(&["commit-tree", &first_tree, "-m", "First"]);
    let mut previous = first.clone();
    for tree in [&second_tree, &first_tree]
        .into_iter()
        .cycle()
        .take(HISTORY_PAGE_SIZE)
    {
        previous = git(&["commit-tree", tree, "-p", &previous, "-m", "Page fixture"]);
    }
    git(&["update-ref", "HEAD", &previous]);
    let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
    let tip = repo.history_tip(None).unwrap().unwrap();
    let page = repo.history_commits(&tip, 0).unwrap();
    assert_eq!(page.commits.len(), HISTORY_PAGE_SIZE);
    assert!(page.has_more);
    assert_eq!(page.commits[0].id, tip);
    let file_page = repo.file_history_commits(&tip, "story", 0).unwrap();
    assert_eq!(file_page.commits.len(), HISTORY_PAGE_SIZE);
    assert!(file_page.has_more);
    assert_eq!(file_page.commits[0].id, tip);

    git(&["switch", "--detach", &first]);
    assert_eq!(
        repo.history_tip(None).unwrap().as_deref(),
        Some(first.as_str())
    );
    let next = repo.history_commits(&tip, page.commits.len()).unwrap();
    assert_eq!(next.commits.len(), 1);
    assert_eq!(next.commits[0].id, first);
    assert_eq!(page.commits.last().unwrap().parents, [first.clone()]);
    assert!(!next.has_more);
    let file_next = repo
        .file_history_commits(&tip, "story", HISTORY_PAGE_SIZE)
        .unwrap();
    assert_eq!(file_next.commits.len(), 1);
    assert_eq!(file_next.commits[0].id, first);
    assert!(!file_next.has_more);
}

#[test]
fn file_history_pages_follow_renames_and_scope_the_comparison() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let git = history_fixture(root);
    let previous_path = "old [draft].txt";
    let path = "current [draft].txt";
    fs::write(root.join(previous_path), "First draft\n").unwrap();
    fs::write(root.join("other.txt"), "Other file\n").unwrap();
    git(&["add", "--all"]);
    git(&["commit", "-m", "Start"]);
    let original = git(&["rev-parse", "HEAD"]);
    git(&["mv", previous_path, path]);
    git(&["commit", "-m", "Move"]);
    let renamed = git(&["rev-parse", "HEAD"]);

    fs::write(root.join(path), "Second draft\n").unwrap();
    fs::write(root.join("other.txt"), "Unrelated content\n").unwrap();
    git(&["commit", "-am", "Edit both files"]);
    let edited = git(&["rev-parse", "HEAD"]);
    git(&["rm", "--", path]);
    git(&["commit", "-m", "Delete draft"]);
    let deleted = git(&["rev-parse", "HEAD"]);
    git(&["commit", "--allow-empty", "-m", "Does not touch the draft"]);
    let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
    let tip = repo.history_tip(None).unwrap().unwrap();

    fs::write(root.join(path), "Live replacement\n").unwrap();
    git(&["add", "--", path]);
    fs::write(root.join(path), "Unstaged replacement\n").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();

    let page = repo.file_history_commits(&tip, path, 0).unwrap();
    assert!(!page.has_more);
    assert_eq!(page.commits.len(), 4);
    for (commit, (id, actual_path, kind, expected_patch)) in page.commits.iter().zip([
        (deleted, path, ChangeKind::Removed, "-Second draft"),
        (edited, path, ChangeKind::Modified, "+Second draft"),
        (
            renamed,
            path,
            ChangeKind::Moved {
                from: previous_path.into(),
            },
            "",
        ),
        (
            original.clone(),
            previous_path,
            ChangeKind::Added,
            "+First draft",
        ),
    ]) {
        assert_eq!(commit.id, id);
        assert_eq!(commit.file_path.as_deref(), Some(actual_path));
        let comparison = repo.history_changes(commit, 0).unwrap();
        assert_eq!(comparison.files.len(), 1);
        let file = &comparison.files[0];
        assert_eq!(file.path, actual_path);
        assert_eq!(file.kind, kind);
        let patch = repo.comparison_patch(&comparison, file).unwrap();
        if expected_patch.is_empty() {
            assert!(patch.is_empty());
            assert!(comparison.exact_move(file).is_some());
        } else {
            assert!(patch.contains(expected_patch));
        }
        assert!(!patch.contains("other.txt"));
    }

    let next = repo.file_history_commits(&tip, path, 3).unwrap();
    assert_eq!(next.commits.len(), 1);
    assert_eq!(next.commits[0].id, original);
    assert_eq!(next.commits[0].file_path.as_deref(), Some(previous_path));
    assert!(
        repo.file_history_commits(&tip, "missing.txt", 0)
            .unwrap()
            .commits
            .is_empty()
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(
        fs::read_to_string(root.join(path)).unwrap(),
        "Unstaged replacement\n"
    );
    assert_eq!(repo.history_tip(None).unwrap().unwrap(), tip);
}

#[test]
fn file_history_follows_the_branch_that_renamed_the_file() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let git = history_fixture(root);
    fs::write(root.join("old"), "one\ntwo\nthree\nfour\n").unwrap();
    fs::write(root.join("draft"), "Draft document\n").unwrap();
    fs::write(root.join("before"), "First paragraph\n").unwrap();
    fs::write(root.join("retired"), "Obsolete\n").unwrap();
    fs::write(root.join("old.ts"), "export const oldName = 1;\n").unwrap();
    git(&["add", "old", "draft", "before", "retired", "old.ts"]);
    git(&["commit", "-m", "Start"]);
    git(&["switch", "-c", "topic"]);
    git(&["mv", "old", "new"]);
    git(&["mv", "old.ts", "new.ts"]);
    git(&["rm", "retired"]);
    git(&["commit", "-m", "Move"]);
    fs::write(root.join("new"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
    fs::write(root.join("new.ts"), "export const newName = 1;\n").unwrap();
    fs::write(root.join("draft"), "Draft document\nMore\n").unwrap();
    fs::write(root.join("before"), "First paragraph\nMore\n").unwrap();
    fs::write(root.join("notes"), "Topic notes\n").unwrap();
    fs::write(root.join("topic-only"), "New on topic\n").unwrap();
    git(&["add", "notes", "topic-only"]);
    git(&["commit", "-am", "Edit"]);
    git(&["switch", "main"]);
    git(&["mv", "before", "after"]);
    fs::write(root.join("old"), "ONE\ntwo\nthree\nfour\n").unwrap();
    git(&["commit", "-am", "Edit original"]);
    git(&["merge", "--no-ff", "--no-commit", "topic"]);
    git(&["mv", "draft", "final"]);
    git(&["mv", "topic-only", "published"]);
    fs::write(root.join("notes"), "Merged notes\n").unwrap();
    git(&["commit", "-am", "Resolve notes"]);

    let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
    let page = repo
        .file_history_commits(repo.baseline(), "new", 0)
        .unwrap();
    assert_eq!(
        page.commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        ["Resolve notes", "Edit", "Move", "Edit original", "Start"]
    );
    let moved = repo.history_changes(&page.commits[2], 0).unwrap();
    assert_eq!(moved.files[0].baseline_path(), "old");
    assert_eq!(moved.files[0].path, "new");
    let original = repo.history_changes(&page.commits[3], 0).unwrap();
    assert_eq!(original.files[0].path, "old");
    assert!(
        repo.comparison_patch(&original, &original.files[0])
            .unwrap()
            .contains("+ONE")
    );
    assert_eq!(page.commits[4].file_path.as_deref(), Some("old"));
    let older = repo
        .file_history_commits(repo.baseline(), "new", 2)
        .unwrap();
    assert_eq!(older.commits[0].id, page.commits[2].id);

    let published = repo
        .file_history_commits(repo.baseline(), "published", 0)
        .unwrap();
    assert_eq!(published.commits.len(), 2);
    assert_eq!(
        published.commits[1].file_path.as_deref(),
        Some("topic-only")
    );

    let rewritten = repo
        .file_history_commits(repo.baseline(), "new.ts", 0)
        .unwrap();
    assert_eq!(rewritten.commits.len(), 4);
    assert_eq!(rewritten.commits[3].file_path.as_deref(), Some("old.ts"));

    let deleted = repo
        .file_history_commits(repo.baseline(), "retired", 0)
        .unwrap();
    assert_eq!(deleted.commits[1].subject, "Move");
    assert_eq!(
        repo.history_changes(&deleted.commits[1], 0).unwrap().files[0].kind,
        ChangeKind::Removed
    );

    let reverse = repo
        .file_history_commits(repo.baseline(), "after", 0)
        .unwrap();
    assert_eq!(
        reverse
            .commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        ["Resolve notes", "Edit", "Edit original", "Start"]
    );
    assert_eq!(reverse.commits[1].file_path.as_deref(), Some("before"));
    assert_eq!(reverse.commits[2].file_path.as_deref(), Some("after"));

    let resolved = repo
        .file_history_commits(repo.baseline(), "final", 0)
        .unwrap();
    assert_eq!(resolved.commits.len(), 3);
    assert_eq!(resolved.commits[0].subject, "Resolve notes");
    assert_eq!(resolved.commits[1].subject, "Edit");
    assert_eq!(resolved.commits[1].file_path.as_deref(), Some("draft"));
    let notes = repo
        .file_history_commits(repo.baseline(), "notes", 0)
        .unwrap();
    assert_eq!(notes.commits[0].subject, "Resolve notes");
    let resolution = repo.history_changes(&notes.commits[0], 1).unwrap();
    assert_eq!(resolution.files[0].kind, ChangeKind::Modified);
}

#[test]
fn file_history_keeps_main_edits_after_a_rewrite_or_cherry_picked_rename() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let git = history_fixture(root);
    fs::write(root.join("old"), "Base document\n").unwrap();
    git(&["add", "old"]);
    git(&["commit", "-m", "Start"]);
    git(&["switch", "-c", "topic"]);
    git(&["mv", "old", "new"]);
    git(&["commit", "-m", "Move"]);
    git(&["switch", "main"]);
    git(&["cherry-pick", "-x", "topic"]);
    fs::write(root.join("new"), "Base document\nMain\n").unwrap();
    git(&["commit", "-am", "Main edit"]);
    git(&["merge", "--no-ff", "--no-edit", "topic"]);
    let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
    let page = repo
        .file_history_commits(repo.baseline(), "new", 0)
        .unwrap();
    assert_eq!(page.commits[0].preview_parent, 1);
    assert_eq!(page.commits[2].subject, "Main edit");
    assert_eq!(
        repo.history_changes(&page.commits[3], 0).unwrap().files[0].baseline_path(),
        "old"
    );

    git(&["switch", "-c", "picked", "main~2"]);
    git(&["switch", "-c", "notes", "topic"]);
    fs::write(root.join("notes"), "Notes").unwrap();
    git(&["add", "notes"]);
    git(&["commit", "-m", "Notes"]);
    git(&["switch", "picked"]);
    git(&["merge", "--no-ff", "--no-edit", "notes"]);
    let tip = repo.history_tip(None).unwrap().unwrap();
    let page = repo.file_history_commits(&tip, "new", 0).unwrap();
    assert_eq!(page.commits.len(), 3);
    for commit in &page.commits[..2] {
        let changes = repo.history_changes(commit, 0).unwrap();
        assert_eq!(changes.files[0].path, "new");
        assert_eq!(changes.files[0].baseline_path(), "old");
    }

    git(&["switch", "-c", "range", "main~3"]);
    git(&["cherry-pick", "-x", "range..main~1"]);
    git(&["switch", "-c", "extra", "main~1"]);
    fs::write(root.join("extra"), "Extra").unwrap();
    git(&["add", "extra"]);
    git(&["commit", "-m", "Extra"]);
    git(&["switch", "range"]);
    git(&["merge", "--no-ff", "--no-edit", "extra"]);
    let tip = repo.history_tip(None).unwrap().unwrap();
    let page = repo.file_history_commits(&tip, "new", 0).unwrap();
    assert_eq!(
        page.commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        ["Main edit", "Move", "Main edit", "Move", "Start"]
    );
    assert_ne!(page.commits[0].id, page.commits[2].id);

    git(&["switch", "topic"]);
    fs::write(root.join("new"), "Rewritten\n").unwrap();
    git(&["commit", "-am", "Rewrite"]);
    git(&["switch", "-c", "release", "topic~2"]);
    fs::write(root.join("old"), "Release\n").unwrap();
    git(&["commit", "-am", "Release edit"]);
    let conflict = Command::new("git")
        .current_dir(root)
        .args(["merge", "--no-ff", "--no-commit", "topic"])
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(1));
    git(&["rm", "old"]);
    git(&["commit", "-m", "Resolve"]);
    let tip = repo.history_tip(None).unwrap().unwrap();
    let page = repo.file_history_commits(&tip, "new", 0).unwrap();
    assert_eq!(
        page.commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        ["Resolve", "Rewrite", "Move", "Release edit", "Start"]
    );
    assert_eq!(page.commits[3].file_path.as_deref(), Some("old"));

    git(&["switch", "topic"]);
    git(&["merge", "-s", "ours", "-m", "Keep rewrite", "release~1"]);
    let tip = repo.history_tip(None).unwrap().unwrap();
    let page = repo.file_history_commits(&tip, "new", 0).unwrap();
    assert_eq!(
        page.commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        ["Keep rewrite", "Release edit", "Rewrite", "Move", "Start"]
    );
}

#[test]
fn file_history_previews_the_changed_parent_when_a_merge_keeps_ours() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let git = history_fixture(root);
    let path = root.join("file");
    fs::write(&path, "Base\n").unwrap();
    git(&["add", "file"]);
    git(&["commit", "-m", "Start"]);
    git(&["switch", "-c", "topic"]);
    fs::write(&path, "Topic\n").unwrap();
    git(&["commit", "-am", "Topic edit"]);
    git(&["switch", "main"]);
    fs::write(&path, "Main\n").unwrap();
    git(&["commit", "-am", "Main edit"]);
    git(&["merge", "-Xours", "-m", "Resolve", "topic"]);
    let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
    let page = repo
        .file_history_commits(repo.baseline(), "file", 0)
        .unwrap();
    assert_eq!(
        page.commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        ["Resolve", "Topic edit", "Main edit", "Start"]
    );
    let merge = &page.commits[0];
    assert_eq!(merge.preview_parent, 1);
    let diff = repo.history_changes(merge, merge.preview_parent).unwrap();
    assert!(
        repo.comparison_patch(&diff, &diff.files[0])
            .unwrap()
            .contains("-Topic")
    );

    git(&["switch", "topic"]);
    git(&["rm", "file"]);
    git(&["commit", "-m", "Delete"]);
    git(&["switch", "-c", "keep", "main~1"]);
    git(&["merge", "-s", "ours", "-m", "Keep file", "topic"]);
    let tip = repo.history_tip(None).unwrap().unwrap();
    let page = repo.file_history_commits(&tip, "file", 0).unwrap();
    assert_eq!(
        page.commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        ["Keep file", "Delete", "Topic edit", "Main edit", "Start"]
    );
    assert_eq!(
        repo.history_changes(&page.commits[1], 0).unwrap().files[0].kind,
        ChangeKind::Removed
    );
}

#[test]
fn file_history_excludes_descendants_after_a_file_becomes_a_directory() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let git = history_fixture(root);
    let story = root.join("story");
    fs::write(&story, "Draft\n").unwrap();
    git(&["add", "--all"]);
    git(&["commit", "-m", "Draft"]);
    let drafted = git(&["rev-parse", "HEAD"]);
    fs::remove_file(&story).unwrap();
    fs::create_dir(&story).unwrap();
    fs::write(story.join("chapter.txt"), "Chapter\n").unwrap();
    git(&["add", "--all"]);
    git(&["commit", "-m", "Divide into chapters"]);
    let divided = git(&["rev-parse", "HEAD"]);
    fs::write(story.join("chapter.txt"), "Edited chapter\n").unwrap();
    git(&["commit", "-am", "Edit chapter"]);

    let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
    let tip = repo.history_tip(None).unwrap().unwrap();
    let page = repo.file_history_commits(&tip, "story", 0).unwrap();
    assert_eq!(page.commits.len(), 2);
    assert_eq!(page.commits[0].id, divided);
    assert_eq!(page.commits[1].id, drafted);
    let comparison = repo.history_changes(&page.commits[0], 0).unwrap();
    assert_eq!(comparison.files.len(), 1);
    let file = &comparison.files[0];
    assert_eq!(file.path, "story");
    assert_eq!(file.kind, ChangeKind::Removed);
    let patch = repo.comparison_patch(&comparison, file).unwrap();
    assert!(patch.contains("-Draft"));
    assert!(!patch.contains("chapter.txt"));
}

#[test]
fn history_keeps_missing_parent_at_shallow_boundary() {
    let fixture = tempfile::tempdir().unwrap();
    let origin = fixture.path().join("origin");
    fs::create_dir(&origin).unwrap();
    let git = history_fixture(&origin);
    git(&["commit", "--allow-empty", "-m", "Root"]);
    let parent = git(&["rev-parse", "HEAD"]);
    git(&["commit", "--allow-empty", "-m", "Shallow tip"]);
    branch_fixture_git(
        fixture.path(),
        &["clone", "--no-local", "--depth=1", "origin", "shallow"],
    );

    let (repo, _) = Repository::open(fixture.path().join("shallow"), None).unwrap();
    let tip = repo.history_tip(None).unwrap().unwrap();
    let page = repo.history_commits(&tip, 0).unwrap();
    assert_eq!(page.commits.len(), 1);
    assert_eq!(page.commits[0].parents, [parent]);
    assert!(repo.history_changes(&page.commits[0], 0).is_err());
}

#[test]
fn push_workflow_previews_publishes_and_preserves_a_rejected_commit() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("worktree");
    fs::create_dir(&root).unwrap();
    branch_fixture_git(&root, &["init", "--initial-branch=main", "--template="]);
    verify_push_workflow(fixture.path());
}

#[cfg(windows)]
#[test]
#[ignore = "requires a Windows host with Git in a WSL distro"]
fn push_workflow_runs_through_wsl() {
    let distro = std::env::var("UNSTAGED_TEST_WSL_DISTRO").unwrap();
    let fixture = tempfile::tempdir_in(format!(r"\\wsl.localhost\{distro}\tmp")).unwrap();
    let root = fixture.path().join("worktree");
    fs::create_dir(&root).unwrap();
    let (directory, _) = location(&root).unwrap();
    let output = Command::new("wsl.exe")
        .args(["--distribution", &distro, "--cd"])
        .arg(directory)
        .args([
            "--exec",
            "git",
            "init",
            "--initial-branch=main",
            "--template=",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    verify_push_workflow(fixture.path());
}

fn verify_push_workflow(fixture: &Path) {
    let root = fixture.join("worktree");
    let locks = tempfile::tempdir().unwrap();
    let history = GitHistory::default();
    let (repo, _) = Repository::open(root.clone(), None).unwrap();
    let write = |repo: &Repository, args: &[&str]| repo.write_git(args).unwrap();
    let read = |repo: &Repository, args: &[&str]| repo.line(args).unwrap();
    let commit = |repo: &Repository, path: &str, message: &str| {
        write(repo, &["add", "--", path]);
        write(
            repo,
            &[
                "-c",
                "user.name=Push Fixture",
                "-c",
                "user.email=push@example.test",
                "-c",
                "commit.gpgSign=false",
                "commit",
                "-m",
                message,
            ],
        );
    };
    let push = |preview: &PushPreview, upstream| {
        let action = history.action("Push branch", false);
        repo.with_git_action(action)
            .push_with_lock_directory(preview, upstream, locks.path())
    };
    let remote_tip = || {
        read(
            &repo,
            &[
                "--git-dir=../remote.git",
                "rev-parse",
                "refs/heads/reviewed",
            ],
        )
    };

    write(&repo, &["init", "--bare", "--template=", "../remote.git"]);
    write(&repo, &["remote", "add", "origin", "../remote.git"]);
    fs::write(root.join("story.txt"), "First draft\n").unwrap();
    commit(&repo, "story.txt", "Start the story");
    let setup = repo.push_setup().unwrap();
    assert_eq!(setup.branch, "main");
    assert_eq!(setup.remotes[setup.remote], "origin");
    assert_eq!(setup.destination, "main");
    assert!(setup.set_upstream);
    assert!(repo.push_preview("main", "origin", "bad..ref").is_err());
    let first = repo.push_preview("main", "origin", "reviewed").unwrap();
    assert!(first.can_push(true));
    assert!(!first.destination_known());
    let commits = repo.outgoing_commits(&first, 0).unwrap();
    assert_eq!(first.count, 1);
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].subject, "Start the story");
    let changes = repo.push_changes(&first, Some(&commits[0])).unwrap();
    assert_eq!(changes.files[0].kind, ChangeKind::Added);
    assert!(
        repo.comparison_patch(&changes, &changes.files[0])
            .unwrap()
            .contains("+First draft")
    );
    assert!(
        repo.line(&[
            "--git-dir=../remote.git",
            "rev-parse",
            "--verify",
            "refs/heads/reviewed"
        ])
        .is_err()
    );

    let hook = root.join(".git/hooks/pre-push");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\necho 'local pre-push hook ran' >&2\nexit 0\n",
    )
    .unwrap();
    if cfg!(unix) || repo.distro.is_some() {
        let output = repo
            .command("chmod")
            .args(["+x", ".git/hooks/pre-push"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    push(&first, true).unwrap();
    let first_tip = remote_tip();
    assert_eq!(first_tip, commits[0].id);
    assert_eq!(
        read(&repo, &["rev-parse", "--symbolic-full-name", "@{upstream}"]),
        "refs/remotes/origin/reviewed"
    );
    let setup = repo.push_setup().unwrap();
    assert_eq!(setup.destination, "reviewed");
    assert!(!setup.set_upstream);
    let after_push = repo.push_preview("main", "origin", "reviewed").unwrap();
    assert!(after_push.destination_known());
    assert_eq!(after_push.count, 0);
    assert!(repo.outgoing_commits(&after_push, 0).unwrap().is_empty());
    assert!(!after_push.can_push(false));
    write(&repo, &["branch", "--unset-upstream"]);
    assert!(repo.push_setup().unwrap().set_upstream);
    push(&after_push, true).unwrap();
    assert_eq!(repo.push_setup().unwrap().destination, "reviewed");
    let published = repo.push_preview("main", "origin", "another").unwrap();
    assert_eq!(published.count, 0);
    assert!(published.can_push(false));
    let log = history
        .entries()
        .into_iter()
        .map(|entry| {
            let mut text = String::new();
            entry.write_log(&mut text);
            text
        })
        .collect::<String>();
    assert!(log.contains("local pre-push hook ran"));
    assert!(log.contains("[new branch]"));

    fs::write(root.join("story.txt"), "First draft\nSecond line\n").unwrap();
    commit(&repo, "story.txt", "Expand the story");
    fs::write(root.join("notes.txt"), "Review notes\n").unwrap();
    commit(&repo, "notes.txt", "Add notes");
    assert!(push(&first, false).unwrap_err().contains("changed"));
    let preview = repo.push_preview("main", "origin", "reviewed").unwrap();
    assert_eq!(preview.count, 2);
    let commits = repo.outgoing_commits(&preview, 0).unwrap();
    assert_eq!(commits[0].subject, "Add notes");
    assert_eq!(repo.push_changes(&preview, None).unwrap().files.len(), 2);
    let saved_head = read(&repo, &["rev-parse", "HEAD"]);
    let changes = repo.push_changes(&preview, Some(&commits[1])).unwrap();
    assert_eq!(changes.files[0].path, "story.txt");
    assert!(
        repo.comparison_patch(&changes, &changes.files[0])
            .unwrap()
            .contains("+Second line")
    );

    write(
        &repo,
        &["clone", "--branch", "reviewed", "../remote.git", "../peer"],
    );
    let peer = fixture.join("peer");
    let (peer_repo, _) = Repository::open(peer.clone(), None).unwrap();
    fs::write(peer.join("peer.txt"), "Remote commit\n").unwrap();
    commit(&peer_repo, "peer.txt", "Advance the remote");
    write(&peer_repo, &["push", "origin", "reviewed"]);
    let advanced = remote_tip();
    assert_ne!(advanced, first_tip);
    assert!(push(&preview, false).is_err());
    assert_eq!(remote_tip(), advanced);
    assert_eq!(read(&repo, &["rev-parse", "HEAD"]), saved_head);
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        "Review notes\n"
    );
    assert!(history.entries().iter().any(|entry| {
        let mut log = String::new();
        entry.write_log(&mut log);
        entry.failed() && log.contains("[rejected]")
    }));
    write(&repo, &["fetch", "origin"]);
    let diverged = repo.push_preview("main", "origin", "reviewed").unwrap();
    assert_eq!(diverged.behind, 1);
    assert_eq!(diverged.count, 2);
    assert!(!diverged.can_push(true));
}

#[test]
fn conflict_workflow() {
    for bridged in [false, true] {
        if bridged && !cfg!(unix) {
            continue;
        }
        let fixture = tempfile::tempdir().unwrap();
        branch_fixture_git(
            fixture.path(),
            &["init", "--initial-branch=main", "--template="],
        );
        verify_conflict_workflow(fixture.path(), bridged);
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires a Windows host with Git in a WSL distro"]
fn conflict_workflow_through_wsl() {
    let fixture = wsl_worktree();
    verify_conflict_workflow(fixture.path(), false);
}

fn verify_conflict_workflow(root: &Path, bridged: bool) {
    let locks = tempfile::tempdir().unwrap();
    let (mut repo, _) = Repository::open(root.to_owned(), None).unwrap();
    if bridged {
        repo.wsl = Some(Arc::new(wsl::Transport::default()));
    }
    let git = |args: &[&str]| repo.line(args).unwrap();
    git(&["config", "user.name", "Unstaged Test"]);
    git(&["config", "user.email", "fixture@example.invalid"]);
    git(&["config", "commit.gpgSign", "false"]);
    let paths = ["first file.txt", "second.txt"];
    let commit = |text: &str| {
        for name in paths {
            fs::write(root.join(name), text).unwrap();
        }
        git(&["add", "."]);
        git(&["commit", "-m", text]);
    };
    commit("base");
    git(&["switch", "-c", "topic"]);
    commit("topic");
    git(&["switch", "main"]);
    commit("main");
    let catalog = || {
        repo.branches(repo.git_history.action("List branches", false))
            .unwrap()
    };
    let before = catalog();
    assert!(!before.switch_blocked);
    let check = |operation, remaining: &[&str]| {
        let (current, changes) = repo.refresh().unwrap();
        let index = current.commit_index().unwrap();
        assert_eq!(index.operation, operation);
        assert_eq!(index.conflicts, remaining.len());
        for rows in [changes.as_slice(), index.changes(IndexSide::Unstaged)] {
            let paths: Vec<_> = rows
                .iter()
                .filter(|row| row.kind == ChangeKind::Conflicted)
                .map(|row| row.path.as_str())
                .collect();
            assert_eq!(paths, remaining);
        }
        assert_eq!(
            catalog().switch_blocked,
            operation.is_some() || !remaining.is_empty()
        );
        index
    };
    repo.run(&["merge", "topic"], &[1]).unwrap();
    let index = check(Some(GitOperation::Merge), &paths);
    let preview = |index: &CommitIndex| {
        let side = IndexSide::Unstaged;
        repo.index_patch(index, side, &index.changes(side)[0])
    };
    let sources = preview(&index).unwrap().conflict.unwrap();
    assert!(sources.working.contains("<<<<<<<"));
    assert_eq!(
        (sources.ours.as_str(), sources.theirs.as_str()),
        ("main", "topic")
    );
    fs::write(root.join(paths[0]), "partially resolved").unwrap();
    let patch = preview(&index).unwrap().text;
    assert!(
        patch.contains("a/first file.txt") && patch.contains("-main") && patch.contains("+topic"),
        "{patch}"
    );
    for (i, path) in paths.iter().enumerate() {
        fs::write(root.join(path), "resolved").unwrap();
        git(&["add", "--", path]);
        check(Some(GitOperation::Merge), &paths[i + 1..]);
    }
    assert_eq!(preview(&index).unwrap_err(), OUTDATED);
    let blocked = |index: &CommitIndex| {
        let error = repo
            .edit_index_with_lock_directory(
                index,
                IndexEdit::Commit("ordinary".into()),
                locks.path(),
            )
            .unwrap_err();
        assert!(error.contains("merge or rebase"), "{error}");
    };
    blocked(&repo.commit_index().unwrap());
    let switch = BranchOperation::Create {
        name: "blocked".into(),
        start: "HEAD".into(),
        switch: true,
    };
    let error = repo
        .change_branch_with_lock_directory(&before, switch, locks.path())
        .unwrap_err();
    assert!(error.contains("before switching"), "{error}");
    git(&["merge", "--abort"]);
    check(None, &[]);
    for backend in ["--merge", "--apply"] {
        repo.run(&["rebase", backend, "topic"], &[1]).unwrap();
        let patch = preview(&check(Some(GitOperation::Rebase), &paths))
            .unwrap()
            .text;
        assert!(
            patch.contains("-topic") && patch.contains("+main"),
            "{patch}"
        );
        git(&["add", "."]);
        blocked(&check(Some(GitOperation::Rebase), &[]));
        git(&["rebase", "--abort"]);
    }
    repo.run(&["merge", "--squash", "topic"], &[1]).unwrap();
    check(None, &paths);
    git(&["add", "."]);
    check(None, &[]);
    git(&["commit", "-m", "resolve squash"]);
    git(&["switch", "-c", "delete"]);
    git(&["rm", "--", paths[0]]);
    git(&["commit", "-m", "delete file"]);
    git(&["switch", "main"]);
    commit("keep");
    repo.run(&["merge", "delete"], &[1]).unwrap();
    let index = check(Some(GitOperation::Merge), &paths[..1]);
    assert!(preview(&index).unwrap_err().contains("Theirs"));
}

#[test]
fn index_workflow_stages_and_commits_only_the_selected_content() {
    let fixture = tempfile::tempdir().unwrap();
    branch_fixture_git(
        fixture.path(),
        &["init", "--initial-branch=main", "--template="],
    );
    verify_index_workflow(fixture.path(), &fixture.path().join(".git/locks"));
}

#[cfg(windows)]
#[test]
#[ignore = "requires a Windows host with Git in a WSL distro"]
fn index_workflow_runs_through_wsl() {
    let fixture = wsl_worktree();
    let locks = tempfile::tempdir().unwrap();
    verify_index_workflow(fixture.path(), locks.path());
}

fn verify_index_workflow(root: &Path, locks: &Path) {
    let history = GitHistory::default();
    let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
    let git = |args: &[&str]| repo.line(args).unwrap();
    let list = || repo.commit_index().unwrap();
    let write = |index: &CommitIndex, edit: IndexEdit| {
        let action = history.action(edit.label(), false);
        repo.with_git_action(action)
            .edit_index_with_lock_directory(index, edit, locks)
    };
    let file = |index: &CommitIndex, side, path: &str| {
        index
            .changes(side)
            .iter()
            .find(|change| change.path == path)
            .unwrap()
            .clone()
    };
    let stage = |index: &CommitIndex, name: &str| {
        write(
            index,
            IndexEdit::Files(
                IndexSide::Unstaged,
                vec![file(index, IndexSide::Unstaged, name)],
            ),
        )
        .unwrap()
    };
    let unstage = |index: &CommitIndex, name: &str| {
        write(
            index,
            IndexEdit::Files(
                IndexSide::Staged,
                vec![file(index, IndexSide::Staged, name)],
            ),
        )
        .unwrap()
    };
    git(&["config", "user.name", "Unstaged Test"]);
    git(&["config", "user.email", "fixture@example.invalid"]);
    git(&["config", "commit.gpgSign", "false"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["config", "core.hooksPath", ".git/hooks"]);
    let partial = "file [literal].txt";
    fs::write(root.join(partial), "baseline\n").unwrap();
    fs::write(root.join("old.txt"), "renamed content\n").unwrap();
    fs::write(root.join("delete.txt"), "delete me\n").unwrap();
    let index = list();
    assert!(index.head.is_unborn());
    stage(&index, partial);
    unstage(&list(), partial);
    assert_eq!(
        fs::read_to_string(root.join(partial)).unwrap(),
        "baseline\n"
    );
    let index = list();
    write(
        &index,
        IndexEdit::Files(
            IndexSide::Unstaged,
            index.changes(IndexSide::Unstaged).to_vec(),
        ),
    )
    .unwrap();
    let index = list();
    assert_eq!(index.changes(IndexSide::Staged).len(), 3);
    write(
        &index,
        IndexEdit::Files(IndexSide::Staged, index.changes(IndexSide::Staged).to_vec()),
    )
    .unwrap();
    let index = list();
    assert!(index.changes(IndexSide::Staged).is_empty());
    assert_eq!(index.changes(IndexSide::Unstaged).len(), 3);
    write(
        &index,
        IndexEdit::Files(
            IndexSide::Unstaged,
            index.changes(IndexSide::Unstaged).to_vec(),
        ),
    )
    .unwrap();
    let initial = write(
        &list(),
        IndexEdit::Commit("Initial commit\n\nBody line".into()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(initial, git(&["rev-parse", "HEAD"]));
    let commit = git(&["show", "-s", "--format=%B", "HEAD"]);
    assert_eq!(commit.trim_end(), "Initial commit\n\nBody line");

    #[cfg(unix)]
    {
        let unusual = "quote\"-backslash\\-newline\n.txt";
        fs::write(root.join(unusual), "literal path\n").unwrap();
        stage(&list(), unusual);
        assert_eq!(git(&["show", &format!(":{unusual}")]), "literal path");
        unstage(&list(), unusual);
        assert!(root.join(unusual).is_file());
        fs::remove_file(root.join(unusual)).unwrap();
    }

    fs::rename(root.join("old.txt"), root.join("new.txt")).unwrap();
    git(&["add", "-N", "--", "new.txt"]);
    let index = list();
    let rename = file(&index, IndexSide::Unstaged, "new.txt");
    assert_eq!(
        rename.kind,
        ChangeKind::Moved {
            from: "old.txt".into()
        }
    );
    assert!(
        repo.index_patch(&index, IndexSide::Unstaged, &rename)
            .unwrap()
            .text
            .contains("rename from old.txt")
    );
    stage(&index, "new.txt");
    let index = list();
    assert_eq!(file(&index, IndexSide::Staged, "new.txt").kind, rename.kind);
    unstage(&index, "new.txt");
    assert!(list().changes(IndexSide::Staged).is_empty());
    assert!(root.join("new.txt").exists());
    assert!(!root.join("old.txt").exists());
    assert_eq!(git(&["show", ":old.txt"]), "renamed content");

    fs::remove_file(root.join("delete.txt")).unwrap();
    stage(&list(), "delete.txt");
    assert_eq!(
        file(&list(), IndexSide::Staged, "delete.txt").kind,
        ChangeKind::Removed
    );
    unstage(&list(), "delete.txt");
    assert!(!root.join("delete.txt").exists());
    assert_eq!(git(&["show", ":delete.txt"]), "delete me");
    fs::create_dir(root.join("delete.txt")).unwrap();
    fs::write(root.join("delete.txt/keep.txt"), "keep unstaged\n").unwrap();
    stage(&list(), "delete.txt");
    let replaced = list();
    assert_eq!(replaced.changes(IndexSide::Staged).len(), 1);
    assert!(file(&replaced, IndexSide::Unstaged, "delete.txt/keep.txt").untracked);
    unstage(&replaced, "delete.txt");
    assert!(root.join("delete.txt/keep.txt").exists());

    fs::write(root.join(partial), "staged line\n").unwrap();
    stage(&list(), partial);
    fs::write(root.join(partial), "unstaged line\n").unwrap();
    let index = list();
    let staged = file(&index, IndexSide::Staged, partial);
    let unstaged = file(&index, IndexSide::Unstaged, partial);
    let patch = repo
        .index_patch(&index, IndexSide::Staged, &staged)
        .unwrap()
        .text;
    assert!(patch.contains("-baseline\n+staged line\n") && !patch.contains("unstaged line"));
    let patch = repo
        .index_patch(&index, IndexSide::Unstaged, &unstaged)
        .unwrap()
        .text;
    assert!(patch.contains("-staged line\n+unstaged line\n") && !patch.contains("baseline"));
    git(&["add", "--", "new.txt"]);
    assert!(
        write(&index, IndexEdit::Commit("Stale index".into()))
            .unwrap_err()
            .contains("index changed")
    );
    unstage(&list(), "new.txt");

    let hooks = root.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-commit");
    fs::write(
        &hook,
        "#!/bin/sh\nprintf 'hook stdout\\n'\nprintf 'hook stderr\\n' >&2\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(windows)]
    if repo.distro.is_some() {
        assert!(
            repo.command("chmod")
                .args(["+x", ".git/hooks/pre-commit"])
                .status()
                .unwrap()
                .success()
        );
    }
    let index = list();
    let message = "Commit index only\n\nKeep working edits";
    assert!(write(&index, IndexEdit::Commit(message.into())).is_err());
    assert_eq!(git(&["rev-parse", "HEAD"]), initial);
    let failure = history
        .entries()
        .into_iter()
        .rev()
        .find(|entry| entry.failed())
        .unwrap()
        .transcript();
    assert!(
        failure.contains("hook stdout") && failure.contains("hook stderr"),
        "{failure}"
    );
    assert!(failure.contains("Exit 1") && !failure.contains(message));
    fs::remove_file(hook).unwrap();

    git(&["config", "commit.gpgSign", "true"]);
    git(&["config", "gpg.format", "openpgp"]);
    git(&[
        "config",
        "gpg.openpgp.program",
        "unstaged-fixture-missing-gpg",
    ]);
    let signing_error = write(&list(), IndexEdit::Commit(message.into())).unwrap_err();
    assert!(signing_error.contains("sign"), "{signing_error}");
    assert_eq!(git(&["rev-parse", "HEAD"]), initial);
    git(&["config", "commit.gpgSign", "false"]);

    let oid = write(&list(), IndexEdit::Commit(message.into()))
        .unwrap()
        .unwrap();
    assert_ne!(oid, initial);
    assert_eq!(git(&["rev-parse", "HEAD"]), oid);
    assert_eq!(git(&["show", &format!("HEAD:{partial}")]), "staged line");
    assert_eq!(
        fs::read_to_string(root.join(partial)).unwrap(),
        "unstaged line\n"
    );
    assert!(list().changes(IndexSide::Staged).is_empty());
    assert_eq!(
        file(&list(), IndexSide::Unstaged, partial).kind,
        ChangeKind::Modified
    );
    let (_, changes) = repo.refresh().unwrap();
    assert!(changes.iter().any(|change| change.path == partial));
}

#[test]
fn branch_writes_preserve_local_edits_and_use_git_deletion_checks() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("main");
    let linked = fixture.path().join("agent worktree");
    let remote = fixture.path().join("local remote.git");
    let git = |args: &[&str]| branch_fixture_git(&root, args);
    fs::create_dir(&root).unwrap();
    git(&["init", "--initial-branch=main", "--template="]);
    git(&["config", "user.name", "Unstaged Test"]);
    git(&["config", "user.email", "fixture@example.invalid"]);
    git(&["config", "commit.gpgSign", "false"]);
    git(&["config", "core.autocrlf", "false"]);

    let history = GitHistory::default();
    let (repo, _) = Repository::open(root.clone(), None).unwrap();
    let locks = fixture.path().join("branch locks");
    let list = || {
        repo.branches(history.action("List branches", false))
            .unwrap()
    };
    let run = |snapshot: &BranchCatalog, operation: BranchOperation| {
        repo.with_git_action(history.action(operation.label(), false))
            .change_branch_with_lock_directory(snapshot, operation, &locks)
    };
    let unborn = list();
    assert_eq!(unborn.head.label(), "main · Unborn");
    assert!(unborn.locals.is_empty());
    fs::write(root.join(".gitignore"), "protected.bin\n").unwrap();
    fs::write(root.join("carried.txt"), "base\n").unwrap();
    fs::write(root.join("changed.txt"), "base\n").unwrap();
    fs::write(root.join("# branch.head wrong"), "rename candidate\n").unwrap();
    git(&["add", "--", "."]);
    git(&["commit", "-m", "baseline"]);
    git(&["clone", "--bare", ".", remote.to_str().unwrap()]);
    git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&["fetch", "origin"]);
    git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    git(&["remote", "add", "team/fork", remote.to_str().unwrap()]);
    git(&["fetch", "team/fork"]);
    git(&["switch", "-c", "target"]);
    fs::write(root.join("protected.bin"), b"tracked on target\n").unwrap();
    fs::write(root.join("untracked.txt"), "tracked on target\n").unwrap();
    fs::write(root.join("changed.txt"), "target\n").unwrap();
    git(&[
        "add",
        "-f",
        "--",
        "protected.bin",
        "untracked.txt",
        "changed.txt",
    ]);
    git(&["commit", "-m", "target"]);
    git(&["branch", "--", "origin/main"]);
    git(&["switch", "main"]);
    git(&[
        "worktree",
        "add",
        "-b",
        "agent",
        linked.to_str().unwrap(),
        "main",
    ]);

    let snapshot = list();
    assert_eq!(
        snapshot
            .remotes
            .iter()
            .map(|branch| (branch.label(), branch.local_name.as_str()))
            .collect::<Vec<_>>(),
        [("origin/main", "main"), ("team/fork/main", "main")]
    );
    let starts = snapshot.starting_refs().collect::<Vec<_>>();
    assert!(starts.contains(&"refs/heads/origin/main"));
    assert!(starts.contains(&"refs/remotes/origin/main"));
    assert!(!starts.contains(&"refs/remotes/origin/HEAD"));
    let alias = run(
        &snapshot,
        BranchOperation::Create {
            name: "alias-start".into(),
            start: "refs/remotes/origin/HEAD".into(),
            switch: false,
        },
    )
    .unwrap_err();
    assert!(alias.contains("starting ref"), "{alias}");
    let find = |name| {
        snapshot
            .locals
            .iter()
            .find(|branch| branch.name == name)
            .unwrap()
            .clone()
    };
    let agent = find("agent");
    assert_eq!(agent.other_worktrees.len(), 1);
    assert_eq!(
        agent.other_worktrees[0].directory.canonicalize().unwrap(),
        linked.canonicalize().unwrap()
    );
    let (linked_repo, _) = Repository::open_at(agent.other_worktrees[0].clone(), None).unwrap();
    assert_eq!(linked_repo.head.label(), "agent");
    let occupied = run(&snapshot, BranchOperation::Switch(agent.clone())).unwrap_err();
    assert!(occupied.contains("worktree"), "{occupied}");
    let occupied = run(&snapshot, BranchOperation::Delete(agent)).unwrap_err();
    assert!(occupied.contains("worktree"), "{occupied}");
    let target = find("target");
    let unmerged = run(&snapshot, BranchOperation::Delete(target.clone())).unwrap_err();
    assert!(unmerged.contains("not fully merged"), "{unmerged}");

    fs::write(root.join("carried.txt"), "staged edit\n").unwrap();
    git(&["add", "--", "carried.txt"]);
    fs::write(root.join("carried.txt"), "working edit\n").unwrap();
    for path in ["changed.txt", "untracked.txt", "protected.bin"] {
        fs::write(root.join(path), "local edit\n").unwrap();
        let error = run(&snapshot, BranchOperation::Switch(target.clone())).unwrap_err();
        assert!(
            error.contains("would be overwritten") && error.contains(path),
            "{error}"
        );
        assert_eq!(git(&["branch", "--show-current"]), "main");
        assert_eq!(fs::read_to_string(root.join(path)).unwrap(), "local edit\n");
        assert_eq!(git(&["show", ":carried.txt"]), "staged edit");
        if path == "changed.txt" {
            fs::write(root.join(path), "base\n").unwrap();
        } else {
            fs::remove_file(root.join(path)).unwrap();
        }
    }

    run(
        &snapshot,
        BranchOperation::Create {
            name: "saved".into(),
            start: "refs/heads/target".into(),
            switch: false,
        },
    )
    .unwrap();
    assert_eq!(git(&["rev-parse", "saved"]), target.tip);
    assert_eq!(git(&["branch", "--show-current"]), "main");
    let refused = run(
        &snapshot,
        BranchOperation::Create {
            name: "saved".into(),
            start: "HEAD".into(),
            switch: false,
        },
    )
    .unwrap_err();
    assert!(refused.contains("already exists"), "{refused}");
    run(
        &snapshot,
        BranchOperation::Create {
            name: "tracking".into(),
            start: "refs/remotes/origin/main".into(),
            switch: true,
        },
    )
    .unwrap();
    let tracking = list();
    assert_eq!(tracking.head.label(), "tracking");
    assert_eq!(
        tracking
            .locals
            .iter()
            .find(|branch| branch.name == "tracking")
            .unwrap()
            .upstream
            .as_deref(),
        Some("refs/remotes/origin/main")
    );

    let stale = run(&snapshot, BranchOperation::Switch(target.clone())).unwrap_err();
    assert!(stale.contains("HEAD changed"), "{stale}");
    run(&tracking, BranchOperation::Switch(target)).unwrap();
    let (refreshed, changes) = repo.refresh().unwrap();
    assert_eq!(refreshed.head.label(), "target");
    assert_eq!(
        changes
            .iter()
            .map(|change| change.path.as_str())
            .collect::<Vec<_>>(),
        ["carried.txt"]
    );
    assert_eq!(git(&["show", ":carried.txt"]), "staged edit");
    assert_eq!(
        fs::read_to_string(root.join("carried.txt")).unwrap(),
        "working edit\n"
    );

    let snapshot = list();
    let saved = snapshot
        .locals
        .iter()
        .find(|branch| branch.name == "saved")
        .unwrap()
        .clone();
    run(&snapshot, BranchOperation::Delete(saved)).unwrap();
    assert!(list().locals.iter().all(|branch| branch.name != "saved"));

    git(&["config", "status.renames", "true"]);
    git(&["mv", "--", "# branch.head wrong", "renamed"]);
    let status = git(&["status", "--porcelain=v2", "-z", "--branch"]);
    assert!(status.contains("\0# branch.head wrong\0"));
    assert_eq!(list().head.label(), "target");

    git(&["branch", "--", "(detached)"]);
    git(&["switch", "--detach"]);
    let detached = list();
    assert!(detached.head.label().starts_with("Detached HEAD · "));
    assert!(
        !detached
            .locals
            .iter()
            .any(|branch| detached.head.is_current(branch))
    );
    let named = detached
        .locals
        .iter()
        .find(|branch| branch.name == "(detached)")
        .unwrap();
    run(&detached, BranchOperation::Switch(named.clone())).unwrap();
    let attached = list();
    assert_eq!(attached.head.label(), "(detached)");
    assert!(attached.head.is_current(named));
    assert_eq!(repo.refresh().unwrap().0.head.label(), "(detached)");
}

#[test]
fn capped_write_output_preserves_git_exit_status() {
    let fixture = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| branch_fixture_git(fixture.path(), args);
    git(&["init", "--initial-branch=main", "--template="]);
    git(&[
        "-c",
        "user.name=Unstaged Test",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "commit.gpgSign=false",
        "commit",
        "--allow-empty",
        "-m",
        "Baseline",
    ]);
    let (repo, _) = Repository::open(fixture.path().to_owned(), None).unwrap();
    for (name, bridged) in [("native", false), ("bridged", true)] {
        if bridged && !cfg!(unix) {
            continue;
        }
        let history = GitHistory::default();
        let mut repo = repo.with_git_action(history.action("Test capped output", false));
        if bridged {
            repo.wsl = Some(Arc::new(wsl::Transport::default()));
        }

        let count = OUTPUT_LIMIT + 4096;
        let success = format!("alias.noisy=!git branch -- {name} && printf '%0{count}d' 0");
        repo.write_git(&["-c", &success, "noisy"]).unwrap();
        git(&["show-ref", "--verify", &format!("refs/heads/{name}")]);
        let failure =
            format!("alias.noisy=!printf '%0{count}d' 0; echo 'Git write refused' >&2; exit 124");
        let error = repo.write_git(&["-c", &failure, "noisy"]).unwrap_err();
        assert!(error.contains("Git write refused"), "{error}");

        let entries = history.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].status(), "Exit 0");
        assert_eq!(entries[1].status(), "Exit 124");
        assert!(entries[1].failed());
        assert!(
            entries
                .iter()
                .all(|entry| entry.transcript().contains("stdout limit exceeded"))
        );

        let read = format!("alias.noisy=!printf '%0{count}d' 0");
        let error = repo.run(&["-c", &read, "noisy"], &[0]).unwrap_err();
        assert!(error.contains("output exceeded"), "{error}");
    }
}

#[cfg(unix)]
#[test]
#[ignore = "exercises a real checkout past both former write deadlines"]
fn slow_checkout_finishes_through_wsl_bridge() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let git = |args: &[&str]| branch_fixture_git(root, args);
    git(&["init", "--initial-branch=main", "--template="]);
    git(&["config", "user.name", "Unstaged Test"]);
    git(&["config", "user.email", "fixture@example.invalid"]);
    git(&["config", "commit.gpgSign", "false"]);
    git(&["commit", "--allow-empty", "-m", "Baseline"]);
    git(&["switch", "-c", "target"]);
    fs::write(root.join(".gitattributes"), "z-slow.txt filter=slow\n").unwrap();
    fs::write(root.join("a-first.txt"), "first\n").unwrap();
    fs::write(root.join("z-slow.txt"), "slow\n").unwrap();
    git(&["add", "--", "."]);
    git(&["commit", "-m", "Files to check out"]);
    git(&["switch", "main"]);
    git(&["config", "filter.slow.smudge", "sleep 42; cat"]);
    git(&["config", "filter.slow.required", "true"]);

    let (mut repo, _) = Repository::open(root.to_owned(), None).unwrap();
    repo.wsl = Some(Arc::new(wsl::Transport::default()));
    let action = repo.git_history.action("Test slow switch", false);
    let catalog = repo.branches(action.clone()).unwrap();
    let target = catalog
        .locals
        .iter()
        .find(|branch| branch.name == "target")
        .unwrap()
        .clone();
    let started = std::time::Instant::now();
    repo.with_git_action(action)
        .change_branch_with_lock_directory(
            &catalog,
            BranchOperation::Switch(target),
            &root.join("locks"),
        )
        .unwrap();
    assert!(started.elapsed() > std::time::Duration::from_secs(40));
    assert_eq!(git(&["branch", "--show-current"]), "target");
    for (file, contents) in [("a-first.txt", "first"), ("z-slow.txt", "slow")] {
        assert_eq!(git(&["show", &format!(":{file}")]), contents);
        assert_eq!(
            fs::read_to_string(root.join(file)).unwrap().trim_end(),
            contents
        );
    }
}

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
    assert_eq!(repo.head.label(), "main");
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
    assert_eq!(repo.head.label(), "main");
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

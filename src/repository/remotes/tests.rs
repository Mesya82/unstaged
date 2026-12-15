use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

use super::{CommitSide, PullOutcome, PullStage, Repository};

fn git(path: &Path, args: &[&str]) -> String {
    let (path, distro) = super::super::host::location(path).unwrap();
    let mut command = if let Some(distro) = distro {
        let mut command = Command::new("wsl.exe");
        command
            .args(["--distribution", &distro, "--cd"])
            .arg(path)
            .args(["--exec", "git"]);
        command
    } else {
        let mut command = Command::new("git");
        command.current_dir(path);
        command
    };
    let output = command.args(args).output().unwrap();
    assert!(
        output.status.success(),
        "Git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn identity(path: &Path) {
    git(path, &["config", "user.name", "Unstaged Test"]);
    git(path, &["config", "user.email", "fixture@example.invalid"]);
    git(path, &["config", "commit.gpgSign", "false"]);
    git(path, &["config", "core.autocrlf", "false"]);
}

struct Fixture {
    client: PathBuf,
    upstream: PathBuf,
    locks: PathBuf,
    remote: PathBuf,
    repo: Repository,
}

impl Fixture {
    fn new(root: &Path, locks: &Path) -> Self {
        git(
            root,
            &["init", "--initial-branch=main", "--template=", "seed"],
        );
        let seed = root.join("seed");
        identity(&seed);
        fs::write(seed.join("base.txt"), b"baseline\n").unwrap();
        fs::write(seed.join(".gitignore"), b"protected.bin\n").unwrap();
        git(&seed, &["add", "--", "."]);
        git(&seed, &["commit", "-m", "baseline"]);
        git(root, &["clone", "--bare", "seed", "origin.git"]);
        git(
            root,
            &[
                "clone",
                "--config",
                "core.autocrlf=false",
                "origin.git",
                "client",
            ],
        );
        git(
            root,
            &[
                "clone",
                "--config",
                "core.autocrlf=false",
                "origin.git",
                "upstream",
            ],
        );
        let client = root.join("client");
        let upstream = root.join("upstream");
        identity(&client);
        identity(&upstream);
        let (repo, _) = Repository::open(client.clone(), None).unwrap();
        Self {
            client,
            upstream,
            locks: locks.to_owned(),
            remote: root.join("origin.git"),
            repo,
        }
    }

    fn reload(&mut self) {
        self.repo = self.repo.refresh().unwrap().0;
    }

    fn push(&self, file: &str, content: &[u8], message: &str) -> String {
        fs::write(self.upstream.join(file), content).unwrap();
        git(&self.upstream, &["add", "-f", "--", file]);
        git(&self.upstream, &["commit", "-m", message]);
        git(&self.upstream, &["push", "origin", "main"]);
        git(&self.upstream, &["rev-parse", "HEAD"])
    }

    fn fetch(&self, remote: &str) -> super::Result<super::FetchObservation> {
        self.repo.fetch_with_lock_directory(remote, &self.locks)
    }

    fn pull(&self) -> super::PullReport {
        let status = self.repo.remote_status().unwrap();
        self.repo
            .pull_with_lock_directory(&status, &self.locks, |_| {})
    }

    fn snapshot(&self) -> (String, Vec<u8>, Vec<u8>) {
        (
            git(&self.client, &["rev-parse", "HEAD"]),
            fs::read(self.client.join(".git/index")).unwrap(),
            fs::read(self.client.join("base.txt")).unwrap(),
        )
    }
}

fn verify_fetch_and_pull(root: &Path, locks: &Path) {
    let mut repo = Fixture::new(root, locks);
    let target = repo.push("base.txt", b"remote fast-forward\n", "incoming one");
    let snapshot = repo.snapshot();
    fs::write(repo.client.join("untracked.txt"), b"keep me").unwrap();
    repo.fetch("origin").unwrap();
    assert_eq!(repo.snapshot(), snapshot);
    assert_eq!(git(&repo.client, &["rev-parse", "origin/main"]), target);
    let status = repo.repo.remote_status().unwrap();
    assert!(!status.head_changed);
    assert!(status.dirty);
    let counts = status.comparison.unwrap();
    assert_eq!((counts.ahead, counts.behind), (0, 1));
    let pull = repo.pull();
    assert!(pull.fetched.is_none() && pull.refresh);
    assert!(pull.result.unwrap_err().contains("untracked files"));
    assert_eq!(
        fs::read(repo.client.join("untracked.txt")).unwrap(),
        b"keep me"
    );
    fs::remove_file(repo.client.join("untracked.txt")).unwrap();

    let pull = repo.pull();
    assert!(pull.fetched.is_some() && pull.refresh);
    assert!(matches!(
        pull.result.unwrap(),
        PullOutcome::Updated { commits: 1 }
    ));
    assert_eq!(repo.snapshot().0, target);
    assert_eq!(
        fs::read(repo.client.join("base.txt")).unwrap(),
        b"remote fast-forward\n"
    );
    assert!(git(&repo.client, &["status", "--porcelain"]).is_empty());
    assert!(repo.repo.remote_status().unwrap().head_changed);
    repo.reload();
    let pull = repo.pull();
    assert!(pull.fetched.is_some() && !pull.refresh);
    assert!(matches!(pull.result.unwrap(), PullOutcome::UpToDate));

    let target = repo.push("base.txt", b"another fast-forward\n", "incoming two");
    let status = repo.repo.remote_status().unwrap();
    assert_eq!(status.comparison.unwrap().behind, 0);
    let pull = repo.pull();
    assert!(matches!(
        pull.result.unwrap(),
        PullOutcome::Updated { commits: 1 }
    ));
    assert_eq!(repo.snapshot().0, target);
    repo.reload();

    fs::write(repo.client.join("base.txt"), b"local branch work\n").unwrap();
    git(&repo.client, &["add", "--", "base.txt"]);
    git(&repo.client, &["commit", "-m", "local work"]);
    repo.reload();
    assert!(matches!(
        repo.pull().result.unwrap(),
        PullOutcome::Ahead { commits: 1 }
    ));

    let incoming = repo.push("base.txt", b"diverged upstream work\n", "new upstream work");
    let snapshot = repo.snapshot();
    let pull = repo.pull();
    assert!(pull.fetched.is_some() && !pull.refresh);
    let PullOutcome::Diverged(comparison) = pull.result.unwrap() else {
        panic!("expected divergence")
    };
    assert_eq!((comparison.ahead, comparison.behind), (1, 1));
    assert_eq!(repo.snapshot(), snapshot);
    assert_eq!(git(&repo.client, &["rev-parse", "origin/main"]), incoming);
    let outgoing = repo
        .repo
        .remote_commits(&comparison, CommitSide::Outgoing, 0)
        .unwrap();
    assert_eq!(outgoing.len(), 1);
    assert_eq!(outgoing[0].id, snapshot.0);
    assert_eq!(outgoing[0].subject, "local work");
    repo.push(
        "base.txt",
        b"later upstream commit\n",
        "later upstream commit",
    );
    repo.fetch("origin").unwrap();
    let history = repo
        .repo
        .remote_commits(&comparison, CommitSide::Incoming, 0)
        .unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, incoming);
    assert_eq!(history[0].subject, "new upstream work");
    assert!(
        repo.repo
            .remote_commits(&comparison, CommitSide::Incoming, 1)
            .unwrap()
            .is_empty()
    );

    git(
        &repo.remote,
        &["config", "receive.denyDeleteCurrent", "ignore"],
    );
    git(&repo.upstream, &["push", "origin", "--delete", "main"]);
    let pull = repo.pull();
    assert!(pull.fetched.is_none() && !pull.refresh);
    assert!(pull.result.unwrap_err().contains("refs/heads/main"));
    assert_eq!(repo.snapshot(), snapshot);
}

#[test]
fn fetch_and_pull_against_bare_remote() {
    let fixture = tempfile::tempdir().unwrap();
    verify_fetch_and_pull(fixture.path(), &fixture.path().join("locks"));
}

#[cfg(windows)]
#[test]
#[ignore = "requires a Windows host with Git in a WSL distro"]
fn fetch_and_pull_against_bare_remote_through_wsl() {
    let distro = std::env::var("UNSTAGED_TEST_WSL_DISTRO").unwrap();
    let fixture = tempfile::tempdir_in(format!(r"\\wsl.localhost\{distro}\tmp")).unwrap();
    let locks = tempfile::tempdir().unwrap();
    verify_fetch_and_pull(fixture.path(), locks.path());
}

#[test]
fn pull_checks_worktree_after_fetch_and_protects_ignored_files() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = Fixture::new(fixture.path(), &fixture.path().join("locks"));
    repo.push(
        "protected.bin",
        b"from the remote",
        "track the ignored path",
    );
    fs::write(repo.client.join("protected.bin"), b"keep local file").unwrap();
    let snapshot = repo.snapshot();
    let status = repo.repo.remote_status().unwrap();
    assert!(!status.dirty);
    let pull = repo
        .repo
        .pull_with_lock_directory(&status, &repo.locks, |stage| {
            if stage == PullStage::FastForwarding {
                fs::write(repo.client.join("new.txt"), b"concurrent write").unwrap();
            }
        });
    assert!(pull.fetched.is_some() && pull.refresh);
    assert!(pull.result.unwrap_err().contains("untracked files"));
    assert_eq!(repo.snapshot(), snapshot);
    fs::remove_file(repo.client.join("new.txt")).unwrap();
    let pull = repo.pull();
    assert!(pull.fetched.is_some() && pull.refresh);
    assert!(pull.result.unwrap_err().contains("protected.bin"));
    assert_eq!(
        fs::read(repo.client.join("protected.bin")).unwrap(),
        b"keep local file"
    );
    assert_eq!(repo.snapshot(), snapshot);

    fs::write(repo.client.join("base.txt"), b"staged change").unwrap();
    git(&repo.client, &["add", "--", "base.txt"]);
    fs::write(repo.client.join("base.txt"), b"unstaged change").unwrap();
    let status = repo.repo.remote_status().unwrap();
    assert!(status.dirty);
    let message = status.pull_blocked.unwrap();
    assert!(message.contains("staged edits") && message.contains("unstaged edits"));
}

#[test]
fn push_counter_ignores_tracking_refs_excluded_from_fetch() {
    let root = tempfile::tempdir().unwrap();
    let mut fixture = Fixture::new(root.path(), &root.path().join("locks"));
    git(
        &fixture.client,
        &["commit", "--allow-empty", "-m", "Local change"],
    );
    fixture.reload();
    assert_eq!(fixture.repo.remote_status().unwrap().push_ahead, Some(1));
    git(
        &fixture.client,
        &["config", "--add", "remote.origin.fetch", "^refs/heads/main"],
    );
    let status = fixture.repo.remote_status().unwrap();
    assert_eq!(status.comparison.unwrap().ahead, 1);
    assert_eq!(status.push_ahead, None);
}

#[test]
fn push_counter_requires_the_upstream_as_push_destination() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(root.path(), &root.path().join("locks"));
    let client = &fixture.client;
    let status = || fixture.repo.remote_status().unwrap();
    assert_eq!(status().push_ahead, Some(0));
    git(client, &["config", "remote.origin.mirror", "true"]);
    let mirror = status();
    assert_eq!(mirror.push_ahead, None);
    assert_eq!(mirror.comparison.unwrap().behind, 0);
    git(client, &["config", "--unset", "remote.origin.mirror"]);
    git(client, &["remote", "add", "fork", "../fork.git"]);
    git(client, &["config", "remote.pushDefault", "fork"]);
    assert_eq!(status().push_ahead, None);
    git(client, &["config", "branch.main.pushRemote", "origin"]);
    assert_eq!(status().push_ahead, Some(0));
    git(client, &["config", "remote.origin.pushurl", "../other.git"]);
    let separate_url = status();
    assert_eq!(separate_url.push_ahead, None);
    assert_eq!(separate_url.comparison.unwrap().behind, 0);
    git(client, &["config", "--unset", "remote.origin.pushurl"]);
    git(client, &["config", "branch.main.pushRemote", "fork"]);
    git(client, &["config", "remote.pushDefault", "origin"]);
    assert_eq!(status().push_ahead, None);
}

#[test]
fn fetch_uses_selected_remote_and_refuses_local_branch_mappings() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let repo = Fixture::new(root, &root.join("locks"));
    let initial = repo.snapshot();
    let incoming = repo.push("base.txt", b"from the remote", "new remote commit");
    git(
        &repo.client,
        &["remote", "add", "team/fork", "../origin.git"],
    );
    repo.fetch("team/fork").unwrap();
    assert_eq!(
        git(&repo.client, &["rev-parse", "team/fork/main"]),
        incoming
    );
    let status = repo.repo.remote_status().unwrap();
    assert_eq!(status.upstream.unwrap().remote.as_deref(), Some("origin"));
    assert_eq!(status.comparison.unwrap().behind, 0);
    git(
        &repo.client,
        &[
            "config",
            "--add",
            "remote.team/fork.fetch",
            "+refs/heads/main:refs/heads/local-copy",
        ],
    );
    assert!(
        repo.fetch("team/fork")
            .unwrap_err()
            .contains("outside remote-tracking branches")
    );
    assert!(git(&repo.client, &["branch", "--list", "local-copy"]).is_empty());
    assert_eq!(repo.snapshot(), initial);
    git(&repo.client, &["branch", "--unset-upstream"]);
    let status = repo.repo.remote_status().unwrap();
    assert!(status.upstream.is_none());
    assert!(status.pull_blocked.unwrap().contains("no upstream"));
    assert!(repo.pull().fetched.is_none());
}

#[test]
fn fetch_finishes_after_the_tracking_ref_transaction_exits() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let repo = Fixture::new(root, &root.join("locks"));
    let snapshot = repo.snapshot();
    let target = repo.push("base.txt", b"incoming\n", "fetch with a background hook");
    let git_dir = repo.client.join(".git");
    let hook = git_dir.join("hooks/reference-transaction");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        b"#!/bin/sh
if test \"$1\" = committed && grep -q 'refs/remotes/origin/main$'; then
    git_dir=$(git rev-parse --absolute-git-dir) || exit 1
    printf 'tracking refs committed\n' >&2
    (
        attempt=0
        while test -d \"$git_dir\" && ! test -f \"$git_dir/release-fetch-hook\"; do
            attempt=$((attempt + 1))
            if test \"$attempt\" -ge 250; then
                : > \"$git_dir/fetch-hook-timed-out\"
                exit 0
            fi
            sleep 0.02
        done
    ) </dev/null >/dev/null &
fi
",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let history = super::super::GitHistory::default();
    let result = repo
        .repo
        .with_git_action(history.action("Fetch", false))
        .fetch_with_lock_directory("origin", &repo.locks);
    fs::write(git_dir.join("release-fetch-hook"), []).unwrap();
    result.unwrap();
    assert!(
        !git_dir.join("fetch-hook-timed-out").exists(),
        "Fetch waited for the tracking-ref hook's background process"
    );
    assert_eq!(git(&repo.client, &["rev-parse", "origin/main"]), target);
    assert_eq!(repo.snapshot(), snapshot);
    assert!(history.entries().iter().any(|entry| {
        let mut log = String::new();
        entry.write_log(&mut log);
        entry.action == "Fetch"
            && entry.status() == "Exit 0"
            && log.contains("git update-ref")
            && log.contains("tracking refs committed")
    }));
}

#[test]
fn fetch_installs_tracking_refs_without_following_symbolic_refs() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let repo = Fixture::new(root, &root.join("locks"));
    let snapshot = repo.snapshot();
    let fetch_head = repo.client.join(".git/FETCH_HEAD");
    fs::write(&fetch_head, b"existing fetch receipt\n").unwrap();
    let target = repo.push(
        "base.txt",
        b"first incoming change",
        "first incoming commit",
    );
    git(
        &repo.client,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/main:refs/remotes/origin/main",
        ],
    );
    git(
        &repo.client,
        &[
            "symbolic-ref",
            "refs/remotes/origin/main",
            "refs/heads/missing",
        ],
    );
    match repo.fetch("origin") {
        Ok(_) => assert_eq!(git(&repo.client, &["rev-parse", "origin/main"]), target),
        Err(error) => {
            assert!(error.contains("dangling symref"), "{error}");
            assert_eq!(
                git(&repo.client, &["symbolic-ref", "refs/remotes/origin/main"]),
                "refs/heads/missing"
            );
        }
    }
    assert!(git(&repo.client, &["branch", "--list", "missing"]).is_empty());
    assert_eq!(repo.snapshot(), snapshot);
    assert_eq!(fs::read(&fetch_head).unwrap(), b"existing fetch receipt\n");

    git(
        &repo.client,
        &["update-ref", "refs/remotes/fork/main", &snapshot.0],
    );
    git(
        &repo.client,
        &[
            "symbolic-ref",
            "refs/remotes/origin/main",
            "refs/remotes/fork/main",
        ],
    );
    match repo.pull().result {
        Ok(PullOutcome::Updated { commits: 1 }) => assert_eq!(repo.snapshot().0, target),
        Err(error) => {
            assert!(
                error.contains("cannot lock ref") || error.contains("symref"),
                "{error}"
            );
            assert_eq!(repo.snapshot(), snapshot);
        }
        outcome => panic!("Unexpected Pull outcome: {outcome:?}"),
    }
    assert_eq!(git(&repo.client, &["rev-parse", "fork/main"]), snapshot.0);
    assert_eq!(fs::read(&fetch_head).unwrap(), b"existing fetch receipt\n");
}

#[test]
fn fetch_ref_transaction_cancels_when_one_tracking_ref_changed() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let repo = Fixture::new(root, &root.join("locks"));
    let snapshot = repo.snapshot();
    repo.push(
        "base.txt",
        b"first incoming change",
        "first incoming commit",
    );
    let endpoint = repo.repo.remote_endpoint("origin").unwrap();
    let receipt = repo
        .repo
        .fetch_receipt(
            "origin",
            &endpoint,
            &[
                "+refs/heads/main:refs/remotes/origin/main",
                "+refs/heads/main:refs/remotes/origin/other",
            ],
        )
        .unwrap();
    git(
        &repo.client,
        &["update-ref", "refs/remotes/origin/other", &snapshot.0],
    );
    assert!(repo.repo.install_tracking_refs(&receipt).is_err());
    assert_eq!(git(&repo.client, &["rev-parse", "origin/main"]), snapshot.0);
    assert_eq!(
        git(&repo.client, &["rev-parse", "origin/other"]),
        snapshot.0
    );
    assert_eq!(repo.snapshot(), snapshot);
}

#[test]
fn pull_uses_configured_upstream_outside_the_normal_fetch_mapping() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let repo = Fixture::new(root, &root.join("locks"));
    let original = repo.snapshot().0;
    let target = repo.push("base.txt", b"release changes", "release commit");
    git(
        &repo.upstream,
        &["push", "origin", "HEAD:refs/heads/release"],
    );
    git(
        &repo.client,
        &["config", "branch.main.merge", "refs/heads/release"],
    );
    git(
        &repo.client,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/main:refs/remotes/origin/main",
        ],
    );
    let status = repo.repo.remote_status().unwrap();
    assert_eq!(status.upstream.unwrap().label, "origin/release");
    assert!(status.comparison.is_none());
    assert!(status.pull_blocked.is_none());
    let pull = repo.pull();
    assert!(pull.fetched.is_some() && pull.refresh);
    assert!(matches!(
        pull.result.unwrap(),
        PullOutcome::Updated { commits: 1 }
    ));
    assert_eq!(repo.snapshot().0, target);
    assert_eq!(git(&repo.client, &["rev-parse", "origin/main"]), original);
    assert!(git(&repo.client, &["branch", "-r", "--list", "origin/release"]).is_empty());
    assert!(!repo.client.join(".git/FETCH_HEAD").exists());
}

#[test]
fn pull_preserves_unicode_whitespace_in_refs() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let mut repo = Fixture::new(root, &root.join("locks"));
    let branch = "local\u{a0}";
    let source = "refs/heads/release\u{a0}candidate";
    let target = repo.push("base.txt", b"incoming changes", "incoming commit");
    git(
        &repo.upstream,
        &["push", "origin", &format!("HEAD:{source}")],
    );
    git(&repo.client, &["branch", "-m", branch]);
    git(
        &repo.client,
        &["config", &format!("branch.{branch}.merge"), source],
    );
    repo.reload();
    let status = repo.repo.remote_status().unwrap();
    assert_eq!(status.branch.as_deref(), Some(branch));
    assert_eq!(
        status.upstream.unwrap().label,
        "origin/release\u{a0}candidate"
    );
    assert!(!status.head_changed);
    let pull = repo.pull();
    assert!(matches!(
        pull.result.unwrap(),
        PullOutcome::Updated { commits: 1 }
    ));
    assert_eq!(repo.snapshot().0, target);
    assert_eq!(
        git(
            &repo.client,
            &["rev-parse", "origin/release\u{a0}candidate"]
        ),
        target
    );
}

#[cfg(unix)]
#[test]
fn pull_accepts_a_remote_url_with_non_utf8_path_bytes() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let repo = Fixture::new(root, &root.join("locks"));
    let target = repo.push("base.txt", b"incoming changes", "incoming commit");
    let name = OsStr::from_bytes(b"remote-\xff.git");
    let destination = root.join(name);
    fs::rename(&repo.remote, &destination).unwrap();
    assert!(
        Command::new("git")
            .current_dir(&repo.client)
            .args(["remote", "set-url", "origin"])
            .arg(destination)
            .status()
            .unwrap()
            .success()
    );
    git(&repo.client, &["remote", "add", "fork", "../seed"]);
    assert_eq!(repo.repo.remote_names().unwrap(), ["fork", "origin"]);
    repo.fetch("fork").unwrap();
    assert!(matches!(
        repo.pull().result.unwrap(),
        PullOutcome::Updated { commits: 1 }
    ));
    assert_eq!(repo.snapshot().0, target);
}

#[test]
fn divergence_history_keeps_signed_commit_ids_and_subjects() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let mut repo = Fixture::new(root, &root.join("locks"));
    let initial = repo.snapshot().0;
    let tree = git(&repo.client, &["rev-parse", "HEAD^{tree}"]);
    let commit = format!(
        "tree {tree}\nparent {initial}\nauthor Unstaged Test <fixture@example.invalid> 1700000000 +0000\ncommitter Unstaged Test <fixture@example.invalid> 1700000000 +0000\ngpgsig -----BEGIN PGP SIGNATURE-----\n fixture signature\n -----END PGP SIGNATURE-----\n\nSigned local commit\n"
    );
    fs::write(repo.client.join(".git/signed-commit"), commit).unwrap();
    let signed = git(
        &repo.client,
        &["hash-object", "-t", "commit", "-w", ".git/signed-commit"],
    );
    git(&repo.client, &["update-ref", "refs/heads/main", &signed]);
    git(&repo.client, &["config", "log.showSignature", "true"]);
    repo.reload();
    repo.push("base.txt", b"incoming changes", "incoming commit");
    let PullOutcome::Diverged(comparison) = repo.pull().result.unwrap() else {
        panic!("expected divergence");
    };
    let history = repo
        .repo
        .remote_commits(&comparison, CommitSide::Outgoing, 0)
        .unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, signed);
    assert_eq!(history[0].subject, "Signed local commit");
}

#[test]
fn pull_checks_missing_blobs_before_changing_a_partial_worktree() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let fixture_repo = Fixture::new(root, &root.join("locks"));
    git(
        &fixture_repo.remote,
        &["config", "uploadpack.allowFilter", "true"],
    );
    git(
        root,
        &[
            "clone",
            "--config",
            "core.autocrlf=false",
            "--no-local",
            "--filter=blob:none",
            "origin.git",
            "partial",
        ],
    );
    let client = root.join("partial");
    git(&fixture_repo.upstream, &["rm", "--", "base.txt"]);
    fixture_repo.push("z-new", b"new remote blob", "replace the old file");
    let (repo, _) = Repository::open(client.clone(), None).unwrap();
    let head = git(&client, &["rev-parse", "HEAD"]);
    let index = fs::read(client.join(".git/index")).unwrap();
    let old = fs::read(client.join("base.txt")).unwrap();
    let status = repo.remote_status().unwrap();
    let pull = repo.pull_with_lock_directory(&status, &fixture_repo.locks, |_| {});
    assert!(pull.fetched.is_some() && !pull.refresh);
    assert!(
        pull.result
            .unwrap_err()
            .contains("incoming file contents are unavailable")
    );
    assert_eq!(git(&client, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(client.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(client.join("base.txt")).unwrap(), old);
    assert!(!client.join("z-new").exists());
}

#[test]
fn pull_keeps_live_edits_and_discards_scratch_files_when_smudge_fails() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = Fixture::new(fixture.path(), &fixture.path().join("locks"));
    git(&repo.upstream, &["rm", "--", "base.txt"]);
    fs::create_dir(repo.upstream.join("a-new")).unwrap();
    fs::write(repo.upstream.join("a-new/incoming"), b"new file").unwrap();
    fs::write(repo.upstream.join("zz-future"), b"incoming future file").unwrap();
    fs::write(
        repo.upstream.join(".gitattributes"),
        b"z-incoming filter=unstaged-test\n",
    )
    .unwrap();
    git(
        &repo.upstream,
        &["add", "--", ".gitattributes", "a-new", "zz-future"],
    );
    repo.push(
        "z-incoming",
        b"incoming content",
        "replace the original file",
    );
    git(
        &repo.client,
        &["config", "filter.unstaged-test.required", "true"],
    );
    let smudge = concat!(
        "common=$(git rev-parse --path-format=absolute --git-common-dir) && ",
        "live=${common%/*} && mkdir -p \"$live/a-new\" && ",
        "printf editor >\"$live/a-new/editor\" && ",
        "printf edited >\"$live/a-new/incoming\" && ",
        "printf new-edit >\"$live/zz-future\" && ",
        "printf tracked-edit >\"$live/base.txt\" && exit 1",
    );
    git(
        &repo.client,
        &["config", "filter.unstaged-test.smudge", smudge],
    );

    let (head, index, _) = repo.snapshot();
    let pull = repo.pull();
    assert!(pull.fetched.is_some() && pull.refresh);
    let error = pull.result.unwrap_err();
    assert!(error.contains("smudge filter"), "{error}");
    assert_eq!(repo.snapshot(), (head, index, b"tracked-edit".to_vec()));
    assert!(!repo.client.join(".gitattributes").exists());
    assert!(!repo.client.join("z-incoming").exists());
    assert_eq!(
        fs::read(repo.client.join("a-new/editor")).unwrap(),
        b"editor"
    );
    assert_eq!(
        fs::read(repo.client.join("a-new/incoming")).unwrap(),
        b"edited"
    );
    assert_eq!(
        fs::read(repo.client.join("zz-future")).unwrap(),
        b"new-edit"
    );
}

#[test]
fn pull_preserves_concurrent_saves_to_incoming_paths_during_a_successful_filter() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = Fixture::new(fixture.path(), &fixture.path().join("locks"));
    let original = repo.snapshot();
    fs::write(
        repo.upstream.join(".gitattributes"),
        b"a-filtered filter=unstaged-pause\n",
    )
    .unwrap();
    fs::write(repo.upstream.join("a-filtered"), b"filtered incoming\n").unwrap();
    fs::write(repo.upstream.join("z-new"), b"new incoming\n").unwrap();
    git(
        &repo.upstream,
        &["add", "--", ".gitattributes", "a-filtered", "z-new"],
    );
    repo.push("base.txt", b"tracked incoming\n", "change later paths");

    git(&repo.client, &["config", "checkout.workers", "1"]);
    git(
        &repo.client,
        &["config", "filter.unstaged-pause.required", "true"],
    );
    git(
        &repo.client,
        &["config", "filter.unstaged-pause.clean", "cat"],
    );
    let smudge = concat!(
        "signals=$(git rev-parse --path-format=absolute --git-common-dir) && ",
        ": > \"$signals/filter-started\" || exit 1; ",
        "attempt=0; while ! test -f \"$signals/filter-resume\"; do ",
        "attempt=$((attempt + 1)); test \"$attempt\" -le 500 || exit 1; sleep 0.02; done; ",
        "cat && : > \"$signals/filter-finished\"",
    );
    git(
        &repo.client,
        &["config", "filter.unstaged-pause.smudge", smudge],
    );

    let tracked = repo.client.join("base.txt");
    let added = repo.client.join("z-new");
    let git_dir = repo.client.join(".git");
    let pull = thread::scope(|scope| {
        let (completed, completion) = mpsc::channel();
        let (tracked, added, git_dir) = (&tracked, &added, &git_dir);
        let editor = scope.spawn(move || {
            while !git_dir.join("filter-started").is_file() {
                assert!(
                    matches!(
                        completion.recv_timeout(Duration::from_millis(10)),
                        Err(RecvTimeoutError::Timeout)
                    ),
                    "Pull finished before the checkout filter started"
                );
            }
            fs::write(tracked, b"saved tracked edit\n").unwrap();
            fs::write(added, b"saved new file\n").unwrap();
            fs::write(git_dir.join("filter-resume"), []).unwrap();
        });
        let pull = repo.pull();
        let _ = completed.send(());
        editor.join().unwrap();
        pull
    });

    assert!(git_dir.join("filter-finished").is_file());
    assert_eq!(
        (fs::read(&tracked).unwrap(), fs::read(&added).unwrap()),
        (
            b"saved tracked edit\n".to_vec(),
            b"saved new file\n".to_vec()
        ),
        "unexpected worktree after Pull: {:?}",
        pull.result
    );
    assert!(pull.fetched.is_some() && pull.refresh);
    assert!(pull.result.is_err());
    assert_eq!(git(&repo.client, &["rev-parse", "HEAD"]), original.0);
    assert_eq!(fs::read(git_dir.join("index")).unwrap(), original.1);
    assert!(!repo.client.join(".gitattributes").exists());
    assert!(!repo.client.join("a-filtered").exists());
}

#[test]
fn pull_installs_file_directory_and_symlink_transitions() {
    let fixture = tempfile::tempdir().unwrap();
    let mut repo = Fixture::new(fixture.path(), &fixture.path().join("locks"));

    fs::write(repo.upstream.join("file-to-dir"), b"original file\n").unwrap();
    fs::create_dir(repo.upstream.join("dir-to-file")).unwrap();
    fs::write(
        repo.upstream.join("dir-to-file/old"),
        b"original directory member\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("base.txt", repo.upstream.join("link-to-file")).unwrap();
        fs::write(repo.upstream.join("file-to-link"), b"original file\n").unwrap();
    }
    git(&repo.upstream, &["add", "--all"]);
    git(&repo.upstream, &["commit", "-m", "original path types"]);
    git(&repo.upstream, &["push", "origin", "main"]);
    assert!(matches!(
        repo.pull().result,
        Ok(PullOutcome::Updated { commits: 1 })
    ));
    repo.reload();

    git(
        &repo.upstream,
        &["rm", "--", "file-to-dir", "dir-to-file/old"],
    );
    fs::create_dir(repo.upstream.join("file-to-dir")).unwrap();
    fs::write(repo.upstream.join("file-to-dir/new"), b"new member\n").unwrap();
    fs::write(repo.upstream.join("dir-to-file"), b"new file\n").unwrap();
    #[cfg(unix)]
    {
        git(
            &repo.upstream,
            &["rm", "--", "link-to-file", "file-to-link"],
        );
        fs::write(repo.upstream.join("link-to-file"), b"replacement file\n").unwrap();
        std::os::unix::fs::symlink("base.txt", repo.upstream.join("file-to-link")).unwrap();
    }
    git(&repo.upstream, &["add", "--all"]);
    git(&repo.upstream, &["commit", "-m", "change path types"]);
    git(&repo.upstream, &["push", "origin", "main"]);

    let pull = repo.pull();
    assert!(
        matches!(pull.result, Ok(PullOutcome::Updated { commits: 1 })),
        "{:?}",
        pull.result
    );
    assert_eq!(
        fs::read(repo.client.join("file-to-dir/new")).unwrap(),
        b"new member\n"
    );
    assert_eq!(
        fs::read(repo.client.join("dir-to-file")).unwrap(),
        b"new file\n"
    );
    #[cfg(unix)]
    {
        assert_eq!(
            fs::read(repo.client.join("link-to-file")).unwrap(),
            b"replacement file\n"
        );
        assert_eq!(
            fs::read_link(repo.client.join("file-to-link")).unwrap(),
            Path::new("base.txt")
        );
    }
    assert!(git(&repo.client, &["status", "--porcelain"]).is_empty());
}

#[test]
fn pull_checks_sparse_rules_against_the_current_index() {
    let fixture = tempfile::tempdir().unwrap();
    let mut repo = Fixture::new(fixture.path(), &fixture.path().join("locks"));
    fs::create_dir(repo.upstream.join("prune")).unwrap();
    let target = repo.push("prune/keep", b"keep me", "set up sparse checkout");
    git(&repo.client, &["sparse-checkout", "set", "--cone", "prune"]);
    assert!(matches!(
        repo.pull().result.unwrap(),
        PullOutcome::Updated { .. }
    ));
    assert_eq!(repo.snapshot().0, target);
    repo.reload();
    let original = repo.snapshot();
    fs::write(repo.client.join(".git/info/sparse-checkout"), b"/*\n!/*/\n").unwrap();
    repo.push("base.txt", b"incoming", "change a root file");
    let pull = repo.pull();
    assert!(pull.fetched.is_some() && pull.refresh);
    assert!(
        pull.result
            .unwrap_err()
            .contains("sparse checkout rules and index differ")
    );
    assert_eq!(repo.snapshot(), original);
    assert_eq!(
        fs::read(repo.client.join("prune/keep")).unwrap(),
        b"keep me"
    );
}

#[test]
fn pull_checks_that_conditional_config_applies_to_the_checkout() {
    let fixture = tempfile::Builder::new()
        .prefix("unstaged filter ")
        .tempdir()
        .unwrap();
    let mut repo = Fixture::new(fixture.path(), &fixture.path().join("locks"));
    repo.push(
        "worktree filter.sh",
        b"test -f \"$(git rev-parse --show-toplevel)/worktree filter.sh\" || exit 1\ncase $1 in\nclean) sed 's/^converted: //' ;;\nsmudge) test \"$(git symbolic-ref --short HEAD)\" = main && sed 's/^/converted: /' ;;\nesac\n",
        "add the repository filter",
    );
    git(&repo.client, &["pull", "--ff-only"]);
    repo.reload();
    let original = repo.snapshot();
    fs::write(
        repo.client.join(".git/branch-config"),
        b"[filter \"unstaged-test\"]\nrequired = true\nclean = cat\nsmudge = exit 1\n",
    )
    .unwrap();
    git(
        &repo.client,
        &["config", "includeIf.onbranch:main.path", "branch-config"],
    );
    fs::write(
        repo.upstream.join(".gitattributes"),
        b"base.txt filter=unstaged-test\n",
    )
    .unwrap();
    git(&repo.upstream, &["add", "--", ".gitattributes"]);
    repo.push("base.txt", b"should be filtered", "add required filter");
    let pull = repo.pull();
    assert!(pull.fetched.is_some() && pull.refresh);
    assert!(pull.result.unwrap_err().contains("smudge filter"));
    assert_eq!(repo.snapshot(), original);

    fs::write(
        repo.client.join(".git/branch-config"),
        b"[filter \"unstaged-test\"]\nclean = sh './worktree filter.sh' clean\nsmudge = sh './worktree filter.sh' smudge\n",
    )
    .unwrap();
    assert!(matches!(
        repo.pull().result.unwrap(),
        PullOutcome::Updated { .. }
    ));
    assert_eq!(
        fs::read(repo.client.join("base.txt")).unwrap(),
        b"converted: should be filtered"
    );
    assert!(git(&repo.client, &["status", "--porcelain"]).is_empty());
}

#[test]
fn pull_enforces_branch_signature_policy_with_a_stash() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = Fixture::new(fixture.path(), &fixture.path().join("locks"));
    fs::write(repo.client.join("base.txt"), b"stashed bytes").unwrap();
    git(&repo.client, &["stash", "push"]);
    git(&repo.client, &["config", "status.showStash", "true"]);
    assert!(!repo.repo.remote_status().unwrap().dirty);
    let original = repo.snapshot();
    let target = repo.push("base.txt", b"unsigned incoming", "unsigned incoming");
    git(
        &repo.client,
        &[
            "config",
            "branch.main.mergeOptions",
            "--verify-signatures --commit",
        ],
    );

    let error = repo.pull().result.unwrap_err();
    assert!(error.contains("does not have a GPG signature"), "{error}");
    assert_eq!(repo.snapshot(), original);

    git(
        &repo.client,
        &["config", "--unset", "branch.main.mergeOptions"],
    );
    assert!(matches!(
        repo.pull().result.unwrap(),
        PullOutcome::Updated { .. }
    ));
    assert_eq!(repo.snapshot().0, target);
    assert!(!git(&repo.client, &["stash", "list"]).is_empty());
}

#[test]
fn pull_rechecks_operation_markers_after_reserving_the_branch() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = Fixture::new(fixture.path(), &fixture.path().join("locks"));
    let original = repo.snapshot();
    let target = repo.push("base.txt", b"incoming", "incoming");
    let hook = repo.client.join(".git/hooks/reference-transaction");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        b"#!/bin/sh\nif test \"$1\" = prepared && grep -q 'refs/heads/main$'; then\n    git rev-parse --verify refs/remotes/origin/main >\"$(git rev-parse --git-path MERGE_HEAD)\"\nfi\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let error = repo.pull().result.unwrap_err();
    assert!(
        error.contains("Finish the current Git operation"),
        "{error}"
    );
    assert_eq!(repo.snapshot(), original);
    assert_eq!(
        fs::read_to_string(repo.client.join(".git/MERGE_HEAD"))
            .unwrap()
            .trim(),
        target
    );
}

#[test]
fn pull_rechecks_upstream_before_committing_the_prepared_checkout() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = Fixture::new(fixture.path(), &fixture.path().join("locks"));
    let original = repo.snapshot();
    fs::write(
        repo.upstream.join(".gitattributes"),
        b"base.txt filter=unstaged-test\n",
    )
    .unwrap();
    git(&repo.upstream, &["add", "--", ".gitattributes"]);
    repo.push("base.txt", b"incoming", "change the tracked file");
    git(
        &repo.client,
        &["config", "filter.unstaged-test.required", "true"],
    );
    git(
        &repo.client,
        &["config", "filter.unstaged-test.clean", "cat"],
    );
    git(
        &repo.client,
        &[
            "config",
            "filter.unstaged-test.smudge",
            "git config branch.main.merge refs/heads/changed-upstream && cat",
        ],
    );

    let pull = repo.pull();
    assert!(pull.fetched.is_some() && pull.refresh);
    assert_eq!(pull.result.unwrap_err(), super::BRANCH_CHANGED);
    assert_eq!(
        git(&repo.client, &["config", "branch.main.merge"]),
        "refs/heads/changed-upstream"
    );
    assert_eq!(repo.snapshot(), original);
    assert!(git(&repo.client, &["status", "--porcelain"]).is_empty());
}

#[test]
fn fast_forward_refuses_a_different_checked_out_branch_at_the_same_tip() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = Fixture::new(fixture.path(), &fixture.path().join("locks"));
    let original = repo.snapshot();
    let target = repo.push("base.txt", b"incoming content", "remote change");
    repo.fetch("origin").unwrap();
    let upstream = repo.repo.remote_status().unwrap().upstream.unwrap();
    git(&repo.client, &["switch", "-c", "other"]);
    let switched = repo.snapshot();
    assert_eq!(switched.0, original.0);

    let error = repo
        .repo
        .fast_forward_checked_out("main", &original.0, &target, &upstream)
        .unwrap_err();
    assert!(error.contains("checked-out branch changed"), "{error}");
    assert_eq!(repo.snapshot(), switched);
    assert_eq!(git(&repo.client, &["branch", "--show-current"]), "other");
    assert_eq!(
        git(&repo.client, &["rev-parse", "refs/heads/main"]),
        original.0
    );
}

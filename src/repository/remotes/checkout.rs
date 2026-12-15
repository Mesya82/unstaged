use std::{
    io::{self, Write},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use super::super::{
    Repository, Result,
    console::{GitAttempt, GitOutcome, STDERR_LIMIT, stderr_excerpt},
    git::{GIT_OPTIONS, drain_pipe},
};
use super::{BRANCH_CHANGED, OPERATION_MARKERS, Upstream};

const CHECKOUT: &str = include_str!("checkout.sh");
const CHECKOUT_ALIAS: &str = "alias.unstaged-checkout=!exec bash -c 'IFS= read -r size && script=$(head -c \"$size\") && eval \"$script\"' --";
const MERGE: &[&str] = &[
    "merge",
    "--ff-only",
    "--no-autostash",
    "--squash",
    "--no-commit",
    "--strategy=ort",
    "--no-overwrite-ignore",
    "--no-stat",
];

impl Repository {
    pub(super) fn write_fetch_transaction(&self, args: &[&str], input: &str) -> Result<()> {
        let action = self
            .git_action
            .clone()
            .unwrap_or_else(|| self.git_history.action("Fetch", false));
        let repo = self.with_git_action(action);
        let mut process = CheckoutProcess::start(&repo, args, args)?;
        process.write(input.as_bytes())?;
        process.finish()
    }

    pub(super) fn fast_forward_checked_out(
        &self,
        branch: &str,
        old: &str,
        target: &str,
        upstream: &Upstream,
    ) -> Result<()> {
        let changes = self.run(
            &[
                "diff-tree",
                "--no-commit-id",
                "--raw",
                "--no-abbrev",
                "--no-renames",
                "-r",
                "-z",
                old,
                target,
                "--",
            ],
            &[0],
        )?;
        let reference = format!("refs/heads/{branch}");
        // Git invokes its bundled shell on Windows. Send the script over stdin
        // to keep large command lines out of Git for Windows and the WSL launcher.
        let args = [
            [
                "-c",
                CHECKOUT_ALIAS,
                "unstaged-checkout",
                &reference,
                old,
                target,
            ]
            .as_slice(),
            OPERATION_MARKERS,
        ]
        .concat();
        let log_args = [MERGE, &["--", target]].concat();
        let mut checkout = CheckoutProcess::start(self, &args, &log_args)?;
        checkout.write(format!("{}\n", CHECKOUT.len()).as_bytes())?;
        checkout.write(CHECKOUT.as_bytes())?;
        checkout.write(format!("{}\n", changes.len()).as_bytes())?;
        checkout.write(&changes)?;
        checkout.receive("index-locked")?;

        let transaction_args = ["update-ref", "-m", "pull: Fast-forward", "--stdin", "-z"];
        let mut refs = CheckoutProcess::start(self, &transaction_args, &transaction_args)?;
        refs.send("start\0", "start: ok")?;
        let mut transaction = format!(
            "option no-deref\0update {reference}\0{target}\0{old}\0option no-deref\0update ORIG_HEAD\0{old}\0\0"
        );
        if let Some(tracking) = &upstream.reference {
            let object = self.revision_at(tracking)?.ok_or(BRANCH_CHANGED)?;
            transaction.push_str(&format!("verify {tracking}\0{object}\0"));
        }
        transaction.push_str("prepare\0");
        refs.send(&transaction, "prepare: ok")?;
        self.require_pull_target(branch, old, upstream, target)?;
        checkout.send("apply\n", "prepared")?;
        if let Err(stale) = self.require_pull_target(branch, old, upstream, target) {
            let _ = refs.finish();
            let rollback = checkout
                .send("abort\n", "aborted")
                .and_then(|_| checkout.finish());
            return Err(match rollback {
                Ok(()) => stale,
                Err(error) => format!("{stale} {error}"),
            });
        }

        let commit = refs
            .send("commit\0", "commit: ok")
            .and_then(|_| refs.finish());
        let committed = commit.is_ok() || self.commit_at(&reference)?.as_deref() == Some(target);
        if committed {
            checkout.send("commit\n", "committed")?;
            checkout.finish()?;
            let hook = ["hook", "run", "--ignore-missing", "post-merge", "--", "0"];
            let _ = CheckoutProcess::start(self, &hook, &hook).and_then(|mut hook| hook.finish());
            Ok(())
        } else {
            let _ = refs.finish();
            let rollback = checkout
                .send("abort\n", "aborted")
                .and_then(|_| checkout.finish());
            rollback.and(commit)
        }
    }
}

struct CheckoutProcess {
    child: Child,
    input: Option<ChildStdin>,
    output: Option<ChildStdout>,
    reply: Vec<u8>,
    stderr: Option<(Sender<()>, JoinHandle<(Vec<u8>, bool)>)>,
    wsl: bool,
    attempt: Option<GitAttempt>,
}

const REPLY_LIMIT: usize = 1024;
const PIPE_BUFFER_LIMIT: usize = 32 * 1024;
const PIPE_POLL: Duration = Duration::from_millis(10);
const EXIT_DRAIN: Duration = Duration::from_millis(250);
const WSL_EXIT_PREFIX: &[u8] = b"unstaged-checkout-exited: ";
const WSL_CHECKOUT: &str = r#"
export GIT_TERMINAL_PROMPT=0 GIT_NO_LAZY_FETCH=1
unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE
git "$@"
result=$?
printf '\nunstaged-checkout-exited: %d\n' "$result"
exit "$result"
"#;

impl CheckoutProcess {
    fn start(repo: &Repository, args: &[&str], log_args: &[&str]) -> Result<Self> {
        let action = repo
            .git_action
            .clone()
            .unwrap_or_else(|| repo.git_history.action("Pull", false));
        let attempt = action.start(repo, &[GIT_OPTIONS, log_args].concat(), false);
        let wsl = repo.wsl.is_some();
        let mut command = if wsl {
            // wsl.exe can wait for Linux output forwarding after Git has exited.
            let mut launcher = repo.command("/usr/bin/env");
            launcher.args([
                "-u",
                "BASH_ENV",
                "-u",
                "ENV",
                "/bin/bash",
                "--noprofile",
                "--norc",
                "-c",
                WSL_CHECKOUT,
                "unstaged-checkout",
            ]);
            launcher
        } else {
            repo.command("git")
        };
        command
            .args(GIT_OPTIONS)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .stdin(Stdio::piped());
        Self::spawn(command, wsl, attempt)
    }

    fn spawn(mut command: Command, wsl: bool, attempt: GitAttempt) -> Result<Self> {
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let error = format!("Could not start Git. {error}");
                attempt.finish(GitOutcome::Failed(error.clone()), &[], false, &[], false);
                return Err(error);
            }
        };
        let stderr = child.stderr.take().expect("piped Git diagnostics");
        let (stop, stopped) = mpsc::channel();
        let capture = thread::spawn(move || capture_diagnostics(stderr, stopped));
        Ok(Self {
            input: child.stdin.take(),
            output: child.stdout.take(),
            reply: Vec::new(),
            child,
            stderr: Some((stop, capture)),
            wsl,
            attempt: Some(attempt),
        })
    }

    fn send(&mut self, input: &str, expected: &str) -> Result<()> {
        self.write(input.as_bytes())?;
        self.receive(expected)
    }

    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        match self
            .input
            .as_mut()
            .expect("open Git input")
            .write_all(bytes)
        {
            Ok(()) => Ok(()),
            Err(_) => self.unexpected_reply(),
        }
    }

    fn receive(&mut self, expected: &str) -> Result<()> {
        let mut drain_until = None;
        loop {
            if let Some(end) = self.reply.iter().position(|byte| *byte == b'\n') {
                let line = reply_line(&self.reply[..=end]);
                if end < REPLY_LIMIT && line == expected.as_bytes() {
                    self.reply.drain(..=end);
                    return Ok(());
                }
                break;
            }
            if self.reply.len() >= REPLY_LIMIT || self.output.is_none() {
                break;
            }
            let Ok(progress) = drain_pipe(&mut self.output, &mut self.reply, PIPE_BUFFER_LIMIT)
            else {
                break;
            };
            if drain_until.is_none() {
                match self.child.try_wait() {
                    Ok(Some(_)) => drain_until = Some(Instant::now() + EXIT_DRAIN),
                    Ok(None) => {}
                    Err(_) => break,
                }
            }
            if drain_until.is_some_and(|deadline| Instant::now() >= deadline) {
                break;
            }
            if !progress {
                thread::sleep(PIPE_POLL);
            }
        }
        self.unexpected_reply()
    }

    fn unexpected_reply(&mut self) -> Result<()> {
        self.finish()
            .and(Err("Git did not acknowledge the transaction.".into()))
    }

    fn finish(&mut self) -> Result<()> {
        let Some(attempt) = self.attempt.take() else {
            return Ok(());
        };
        drop(self.input.take());
        let status = self.wait_for_checkout();
        let (stderr, truncated) = if let Some((stop, reader)) = self.stderr.take() {
            let _ = stop.send(());
            reader.join().unwrap_or_default()
        } else {
            (Vec::new(), false)
        };
        if self.wsl && status.is_ok() && self.child.try_wait().is_ok_and(|wait| wait.is_none()) {
            // The Linux command has exited. The launcher can only be forwarding output.
            let _ = self.child.kill();
        }
        match status {
            Ok((code, success)) => {
                attempt.finish(
                    GitOutcome::Exited {
                        code,
                        expected: success,
                    },
                    &[],
                    false,
                    &stderr,
                    truncated,
                );
                if success {
                    Ok(())
                } else {
                    Err(format!(
                        "Git could not finish the write. {}",
                        stderr_excerpt(&stderr, truncated).trim()
                    ))
                }
            }
            Err(error) => {
                let error = format!("Could not wait for Git. {error}");
                attempt.finish(
                    GitOutcome::Failed(error.clone()),
                    &[],
                    false,
                    &stderr,
                    truncated,
                );
                Err(error)
            }
        }
    }

    fn wait_for_checkout(&mut self) -> io::Result<(Option<i32>, bool)> {
        let status = loop {
            // Read the Linux command's status before waiting for the Windows launcher.
            if self.wsl {
                if let Some(code) = self.read_wsl_exit() {
                    break (Some(i32::from(code)), code == 0);
                }
            } else {
                self.reply.clear();
            }
            if let Some(status) = self.child.try_wait()? {
                break (status.code(), status.success());
            }
            if !self.drain_output() {
                thread::sleep(PIPE_POLL);
            }
        };
        if let Some((stop, _)) = &self.stderr {
            let _ = stop.send(());
        }
        // A descendant can keep either output pipe open after the actual write.
        let deadline = Instant::now() + EXIT_DRAIN;
        while self.output.is_some() && Instant::now() < deadline {
            self.reply.clear();
            if !self.drain_output() {
                thread::sleep(PIPE_POLL);
            }
        }
        self.output = None;
        Ok(status)
    }

    fn read_wsl_exit(&mut self) -> Option<u8> {
        let mut consumed = 0;
        for line in self.reply.split_inclusive(|byte| *byte == b'\n') {
            if !line.ends_with(b"\n") {
                break;
            }
            if let Some(code) = reply_line(line)
                .strip_prefix(WSL_EXIT_PREFIX)
                .and_then(|code| std::str::from_utf8(code).ok())
                .and_then(|code| code.parse().ok())
            {
                return Some(code);
            }
            consumed += line.len();
        }
        // Keep only enough of an incomplete line for the completion marker.
        consumed = consumed.max(self.reply.len().saturating_sub(REPLY_LIMIT));
        self.reply.drain(..consumed);
        None
    }

    fn drain_output(&mut self) -> bool {
        match drain_pipe(&mut self.output, &mut self.reply, PIPE_BUFFER_LIMIT) {
            Ok(progress) => progress,
            Err(_) => {
                self.output = None;
                false
            }
        }
    }
}

impl Drop for CheckoutProcess {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn reply_line(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r\n")
        .or_else(|| line.strip_suffix(b"\n"))
        .unwrap_or(line)
}

fn capture_diagnostics(stderr: ChildStderr, stopped: Receiver<()>) -> (Vec<u8>, bool) {
    let mut pipe = Some(stderr);
    let mut bytes = Vec::new();
    let mut deadline = None;
    let mut incomplete = false;
    while pipe.is_some() {
        if deadline.is_none() && !matches!(stopped.try_recv(), Err(TryRecvError::Empty)) {
            deadline = Some(Instant::now() + EXIT_DRAIN);
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            incomplete = true;
            break;
        }
        match drain_pipe(&mut pipe, &mut bytes, STDERR_LIMIT + 1) {
            Ok(true) => {}
            Ok(false) => thread::sleep(PIPE_POLL),
            Err(_) => {
                incomplete = true;
                break;
            }
        }
    }
    incomplete |= bytes.len() > STDERR_LIMIT;
    bytes.truncate(STDERR_LIMIT);
    (bytes, incomplete)
}

#[cfg(all(test, unix))]
mod process_tests {
    use super::*;

    fn spawn(script: &str, args: &[&str], wsl: bool) -> CheckoutProcess {
        let fixture = tempfile::tempdir().unwrap();
        assert!(
            Command::new("git")
                .args(["init", "--quiet", "--template="])
                .current_dir(fixture.path())
                .status()
                .unwrap()
                .success()
        );
        let (repo, _) = Repository::open(fixture.path().to_path_buf(), None).unwrap();
        let attempt = repo
            .git_history
            .action("Pull", false)
            .start(&repo, &[], false);
        let mut shell = Command::new("/bin/bash");
        shell
            .args(["--noprofile", "--norc", "-c", script, "--"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        CheckoutProcess::spawn(shell, wsl, attempt).unwrap()
    }

    #[test]
    fn checkout_reports_exit_without_waiting_for_inherited_pipes() {
        let started = Instant::now();
        let mut checkout = spawn(
            "printf 'diagnostic\nhttps://user:clipped-secret' >&2; sleep 4 & exit 1",
            &[],
            false,
        );
        let error = checkout.receive("prepared").unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(error.contains("diagnostic"));
        assert!(!error.contains("clipped-secret"));
    }

    #[test]
    fn checkout_keeps_waiting_for_the_write_after_the_last_reply() {
        let mut checkout = spawn(
            "printf 'committed\n'; sleep 0.4; printf 'finished\n' >&2; exit 23",
            &[],
            false,
        );
        checkout.receive("committed").unwrap();
        let error = checkout.finish().unwrap_err();
        assert!(error.contains("finished"));
    }

    #[test]
    fn wsl_completion_survives_a_launcher_forwarding_inherited_pipes() {
        let started = Instant::now();
        let mut checkout = spawn(
            "/bin/bash -c \"$1\" -- -c \"$2\" fixture; sleep 4",
            &[
                WSL_CHECKOUT,
                "alias.fixture=!printf 'committed\n'; sleep 4 & exit 0",
            ],
            true,
        );
        checkout.receive("committed").unwrap();
        checkout.finish().unwrap();
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}

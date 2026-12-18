use super::commit::{ConflictSources, IndexPatch};
use super::console::{GitAttempt, GitOutcome, STDERR_LIMIT, stderr_excerpt};
use super::{Change, ChangeKind, LineCounts, OUTPUT_LIMIT, Repository, Result, SOURCE_LIMIT};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read as _, Seek as _, Write as _};
#[cfg(unix)]
use std::os::fd::AsRawFd as PipeHandle;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle as PipeHandle;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub(super) const FETCH_TIMEOUT: Duration = Duration::from_secs(120);
const FETCH_POLL_INTERVAL: Duration = Duration::from_millis(10);

pub(super) const DIFF_OPTIONS: &[&str] = &["--no-ext-diff", "--no-textconv", "--no-color"];
const COMMIT_DIFF_OPTIONS: &[&str] = &["--ignore-submodules=none", "--submodule=short"];
pub(super) const GIT_OPTIONS: &[&str] = &[
    "--no-optional-locks",
    "--no-pager",
    "--literal-pathspecs",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "diff.autoRefreshIndex=false",
    "-c",
    "core.bigFileThreshold=2m",
];

#[derive(Default)]
pub(crate) struct CommitChanges {
    from: String,
    to: String,
    captured: Option<Box<CommitChanges>>,
    pub(crate) files: Vec<Change>,
    pub(crate) unavailable: Vec<String>,
    pub(crate) exact_moves: HashMap<String, String>,
    pub(crate) file_modes: HashMap<String, String>,
    pub(crate) stats_failure: Option<u64>,
}

impl CommitChanges {
    pub(super) fn include_captured(&mut self, mut captured: CommitChanges) {
        for file in &mut captured.files {
            file.untracked = true;
        }
        self.files.append(&mut captured.files);
        self.files.sort_by(|left, right| left.path.cmp(&right.path));
        self.unavailable.append(&mut captured.unavailable);
        self.stats_failure = self.stats_failure.or(captured.stats_failure);
        self.captured = Some(Box::new(captured));
    }

    pub(crate) fn file_mode(&self, file: &Change) -> Option<&str> {
        let changes = self.for_file(file)?;
        changes.file_modes.get(&file.path).map(String::as_str)
    }

    pub(crate) fn exact_move(&self, file: &Change) -> Option<&str> {
        let changes = self.for_file(file)?;
        changes.exact_moves.get(&file.path).map(String::as_str)
    }

    fn for_file(&self, file: &Change) -> Option<&Self> {
        if file.untracked {
            self.captured.as_deref()
        } else {
            Some(self)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GitOperation {
    Merge,
    Rebase,
}

impl Repository {
    pub(super) fn operation(&self) -> Result<Option<GitOperation>> {
        // git am also uses rebase-apply, but only rebase writes the rebasing marker.
        Ok(
            match self.operation_marker(&["rebase-merge", "rebase-apply/rebasing", "MERGE_HEAD"])? {
                Some("MERGE_HEAD") => Some(GitOperation::Merge),
                Some(_) => Some(GitOperation::Rebase),
                None => None,
            },
        )
    }

    pub(super) fn operation_marker(
        &self,
        markers: &[&'static str],
    ) -> Result<Option<&'static str>> {
        let git_dir = self.line(&["rev-parse", "--path-format=absolute", "--git-dir"])?;
        if let Some(wsl) = &self.wsl {
            let reply = wsl.run(self, "git_state", &[&[git_dir.as_str()], markers].concat())?;
            if reply.code == 44 {
                return Ok(None);
            }
            let output = reply.checked("check for a Git operation", &[0])?;
            return markers
                .iter()
                .copied()
                .find(|marker| marker.as_bytes() == output)
                .map(Some)
                .ok_or_else(|| "Unexpected Git operation marker from WSL.".into());
        }
        for &marker in markers {
            if Path::new(&git_dir)
                .join(marker)
                .try_exists()
                .map_err(|error| format!("Could not check for a Git operation. {error}"))?
            {
                return Ok(Some(marker));
            }
        }
        Ok(None)
    }

    pub fn baseline(&self) -> &str {
        &self.base
    }

    pub fn patch(&self, change: &Change) -> Result<String> {
        self.patch_between(change, &[&self.base])
    }

    pub(super) fn commit_changes(&self, from: Option<&str>, to: &str) -> Result<CommitChanges> {
        self.commit_changes_at_paths(from, to, &[])
    }

    pub(super) fn commit_changes_at_paths(
        &self,
        from: Option<&str>,
        to: &str,
        paths: &[&str],
    ) -> Result<CommitChanges> {
        let from = match from {
            Some(from) => from.to_owned(),
            None => self.diff_base("(initial)")?,
        };
        let list = |options: &[&str]| {
            let mut args = vec!["diff", "--raw", "-z"];
            args.extend_from_slice(DIFF_OPTIONS);
            args.extend_from_slice(COMMIT_DIFF_OPTIONS);
            args.extend_from_slice(options);
            args.extend_from_slice(&[&from, to, "--"]);
            args.extend_from_slice(paths);
            self.run(&args, &[0])
        };
        let renames = if paths.len() == 1 {
            "--no-renames"
        } else {
            "-M"
        };
        let mut stats_failure = None;
        let output = list(&["--no-abbrev", "--numstat", renames]).or_else(|_| {
            // Partial clones can enumerate tree entries without reading missing blobs.
            stats_failure = self
                .git_action
                .as_ref()
                .and_then(|action| action.failure_id());
            list(&["--no-renames"])
        })?;
        let mut comparison = CommitChanges {
            from,
            to: to.into(),
            stats_failure,
            ..Default::default()
        };
        comparison.files = parse_changes(&output, &[], &[], Some(&mut comparison))?;
        Ok(comparison)
    }

    pub(crate) fn comparison_patch(
        &self,
        changes: &CommitChanges,
        file: &Change,
    ) -> Result<String> {
        let changes = changes
            .for_file(file)
            .ok_or("The comparison does not contain captured untracked files.")?;
        let (from, to) = (changes.from.as_str(), changes.to.as_str());
        let mut args = COMMIT_DIFF_OPTIONS.to_vec();
        args.extend_from_slice(&["--src-prefix=a/", "--dst-prefix=b/"]);
        let (old, new);
        if let ChangeKind::Moved { from: source } = &file.kind {
            // Path-limited rename detection can pair a different source with the destination.
            old = format!("{from}:{source}");
            new = format!("{to}:{}", file.path);
            args.extend_from_slice(&[&old, &new, "--"]);
        } else {
            // A literal pathspec also matches descendants after a file/directory swap.
            args.push("--no-renames");
            match file.kind {
                ChangeKind::Added => args.push("--diff-filter=A"),
                ChangeKind::Removed => args.push("--diff-filter=D"),
                _ => {}
            }
            args.extend_from_slice(&[from, to, "--", &file.path]);
        }
        let patch = self.read_patch(&args, &[0])?;
        check_comparison_size(&patch)?;
        Ok(patch)
    }

    pub(super) fn patch_between(&self, change: &Change, comparison: &[&str]) -> Result<String> {
        if change.untracked {
            return self.read_patch(&["--no-index", "--", "/dev/null", &change.path], &[0, 1]);
        }
        let mut args = comparison.to_vec();
        args.extend_from_slice(&["--", change.baseline_path()]);
        if change.baseline_path() != change.path {
            args.push(&change.path);
        }
        self.read_patch(&args, &[0])
    }

    pub(super) fn conflict_patch(&self, path: &str) -> Result<IndexPatch> {
        let stages = || self.line(&["ls-files", "--unmerged", "-z", "--", path]);
        let before = stages()?;
        let mut regular = true;
        let mut ours = false;
        let mut theirs = false;
        for entry in before.split_terminator('\0') {
            let (metadata, file) = entry
                .split_once('\t')
                .ok_or("Unexpected Git index entry.")?;
            if file != path {
                continue;
            }
            if metadata.starts_with("160000 ") {
                return Err("Submodule conflicts have no text preview.".into());
            }
            regular &= metadata.starts_with("100");
            ours |= metadata.ends_with(" 2");
            theirs |= metadata.ends_with(" 3");
        }
        match (ours, theirs) {
            (false, false) if before.is_empty() => return Err(super::OUTDATED.into()),
            (false, false) => return Err("Neither side has a file at this path.".into()),
            (false, true) => return Err("File missing on the “Ours” side.".into()),
            (true, false) => return Err("File missing on the “Theirs” side.".into()),
            _ => {}
        }
        let ours = format!(":2:{path}");
        let theirs = format!(":3:{path}");
        let patch = self.read_patch(&[&ours, &theirs, "--"], &[0])?;
        let file = Path::new(path);
        let revision = self.file_revision(file)?;
        // A missing or unreadable working copy still permits the index comparison.
        let conflict = if regular {
            self.read_source(file)
                .ok()
                .filter(|text| text.contains("<<<<<<<"))
                .and_then(|working| {
                    let blob = |object: &str| {
                        String::from_utf8(
                            self.run_bounded(&["cat-file", "blob", object], &[0], SOURCE_LIMIT)
                                .ok()?,
                        )
                        .ok()
                    };
                    Some(ConflictSources {
                        working,
                        ours: blob(&ours)?,
                        theirs: blob(&theirs)?,
                    })
                })
        } else {
            None
        };
        if stages()? != before || self.file_revision(file)? != revision {
            return Err(super::OUTDATED.into());
        }
        if patch.is_empty() {
            return Err(
                "Both sides have identical content. Git still marks this path as unresolved."
                    .into(),
            );
        }
        Ok(IndexPatch {
            text: patch,
            conflict,
        })
    }

    fn read_patch(&self, comparison: &[&str], accepted: &[i32]) -> Result<String> {
        let mut args = vec!["diff", "--patch", "--unified=50000", "-M"];
        args.extend_from_slice(DIFF_OPTIONS);
        args.extend_from_slice(comparison);
        let output = self.run(&args, accepted)?;
        String::from_utf8(output).map_err(|_| "This diff is unavailable as UTF-8 text.".into())
    }

    pub(super) fn line(&self, args: &[&str]) -> Result<String> {
        let output = self.run(args, &[0])?;
        let line = String::from_utf8(output).map_err(|_| "Git returned a non-UTF-8 path.")?;
        let line = line.strip_suffix('\n').unwrap_or(&line);
        let line = if cfg!(windows) && self.distro.is_none() {
            line.strip_suffix('\r').unwrap_or(line)
        } else {
            line
        };
        Ok(line.into())
    }

    pub(super) fn commit_at(&self, reference: &str) -> Result<Option<String>> {
        self.revision_at(&format!("{reference}^{{commit}}"))
    }

    pub(super) fn revision_at(&self, revision: &str) -> Result<Option<String>> {
        let bytes = self.run(
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                revision,
            ],
            &[0, 1],
        )?;
        let oid = std::str::from_utf8(git_line(&bytes))
            .map_err(|_| "Git returned an invalid commit ID.")?;
        if !oid.is_empty() && !valid_oid(oid) {
            return Err("Git returned an invalid commit ID.".into());
        }
        Ok((!oid.is_empty()).then(|| oid.to_owned()))
    }

    pub(super) fn run(&self, args: &[&str], accepted_codes: &[i32]) -> Result<Vec<u8>> {
        self.run_bounded(args, accepted_codes, OUTPUT_LIMIT)
    }

    pub(super) fn run_bounded(
        &self,
        args: &[&str],
        accepted_codes: &[i32],
        limit: usize,
    ) -> Result<Vec<u8>> {
        self.execute_git(args, accepted_codes, limit, None)
    }

    pub(super) fn write_git(&self, args: &[&str]) -> Result<()> {
        self.write_git_input(args, "")
    }

    pub(super) fn git_input_output(&self, args: &[&str], input: &str) -> Result<Vec<u8>> {
        self.execute_git(args, &[0], OUTPUT_LIMIT, Some(input))
    }

    pub(super) fn write_git_input(&self, args: &[&str], input: &str) -> Result<()> {
        self.git_input_output(args, input).map(|_| ())
    }

    fn execute_git(
        &self,
        args: &[&str],
        accepted_codes: &[i32],
        limit: usize,
        input: Option<&str>,
    ) -> Result<Vec<u8>> {
        let description = format!("run Git {}", args[0]);
        let action = self.git_action.clone().unwrap_or_else(|| {
            let label = if args[0] == "diff" {
                "Read diff"
            } else {
                "Read baseline file"
            };
            self.git_history.action(label, true)
        });
        let arguments = [GIT_OPTIONS, args].concat();
        if let Some(wsl) = &self.wsl {
            return wsl.run_git(self, input, &arguments, accepted_codes, limit, &action);
        }

        let attempt = action.start(self, &arguments, false);
        let mut command = self.command("git");
        let fetch = args[0] == "fetch";
        command
            .args(arguments)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE");
        if input.is_none() && !fetch {
            command.env("GIT_ALLOW_PROTOCOL", "");
        }
        if input.is_some_and(|input| !input.is_empty()) {
            command.stdin(Stdio::piped());
        }
        capture(
            command,
            &description,
            accepted_codes,
            limit,
            input,
            attempt,
            fetch,
        )
    }
}

// Git's unified context option does not limit the number of changed lines.
pub(super) fn check_comparison_size(patch: &str) -> Result<()> {
    let mut in_hunk = false;
    let mut sides = [(0usize, 0usize); 2];
    let mut patch = patch.split_inclusive('\n').peekable();
    while let Some(line) = patch.next() {
        if line.starts_with("@@ ") {
            in_hunk = true;
        } else if line.starts_with("diff --git ") {
            in_hunk = false;
        } else if in_hunk {
            let affected = match line.as_bytes()[0] {
                b'-' => &mut sides[..1],
                b'+' => &mut sides[1..],
                // diff.suppressBlankEmpty omits the space on blank context lines.
                b' ' | b'\n' => &mut sides[..],
                _ => continue,
            };
            // Git adds a synthetic LF before the missing-newline marker.
            let synthetic = patch.peek().is_some_and(|next| next.starts_with("\\ "));
            let content = line.len() - usize::from(line != "\n") - usize::from(synthetic);
            for (lines, bytes) in affected {
                *lines += 1;
                *bytes += content;
                if *lines > 50_000 || *bytes > SOURCE_LIMIT {
                    return Err(
                        "This diff exceeds the limit of 50,000 lines or 2 MiB per side.".into(),
                    );
                }
            }
        }
    }
    Ok(())
}

pub(super) fn valid_oid(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn git_line(bytes: &[u8]) -> &[u8] {
    bytes
        .strip_suffix(b"\r\n")
        .or_else(|| bytes.strip_suffix(b"\n"))
        .unwrap_or(bytes)
}

fn capture(
    mut command: Command,
    action: &str,
    accepted_codes: &[i32],
    limit: usize,
    input: Option<&str>,
    attempt: GitAttempt,
    fetch: bool,
) -> Result<Vec<u8>> {
    let write = input.is_some();
    let captured = if fetch {
        capture_fetch(command, limit, input, FETCH_TIMEOUT)
    } else {
        command
            .spawn()
            .map(|child| capture_local(child, limit, input))
    };
    let Captured {
        mut stdout,
        mut stderr,
        stderr_incomplete,
        read,
        status,
    } = match captured {
        Ok(captured) => captured,
        Err(error) => {
            let error = format!("Could not {action}. {error}");
            attempt.finish(GitOutcome::Failed(error.clone()), &[], false, &[], false);
            return Err(error);
        }
    };
    let stderr_truncated = stderr_incomplete || stderr.len() > STDERR_LIMIT;
    stderr.truncate(STDERR_LIMIT);
    let limited = stdout.len() > limit;
    if write {
        stdout.truncate(limit);
    }
    let exit_status = status.as_ref().ok().map(ToString::to_string);
    let status = if limited && !write {
        Err("Command output exceeded the preview size limit.".into())
    } else {
        read.map_err(|error| format!("Could not read output. {error}"))
            .and_then(|_| {
                status.map_err(|error| {
                    if error.kind() == io::ErrorKind::TimedOut {
                        error.to_string()
                    } else {
                        format!("Could not wait for the command. {error}")
                    }
                })
            })
    };
    match status {
        Ok(status) => {
            let code = status.code();
            let expected = code.is_some_and(|code| accepted_codes.contains(&code));
            attempt.finish(
                GitOutcome::Exited { code, expected },
                &stdout,
                limited,
                &stderr,
                stderr_truncated,
            );
            if expected {
                Ok(stdout)
            } else {
                let error = stderr_excerpt(&stderr, stderr_truncated);
                Err(format!("Could not {action}. {}", error.trim()))
            }
        }
        Err(error) => {
            let detail = exit_status.map_or_else(
                || error.clone(),
                |status| format!("{error} Process ended with {status}."),
            );
            attempt.finish(
                GitOutcome::Failed(detail),
                &stdout,
                limited,
                &stderr,
                stderr_truncated,
            );
            Err(error)
        }
    }
}

struct Captured {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stderr_incomplete: bool,
    read: io::Result<()>,
    status: io::Result<ExitStatus>,
}

fn capture_local(mut child: Child, limit: usize, input: Option<&str>) -> Captured {
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    std::thread::scope(|scope| {
        if let Some((mut stdin, input)) = child.stdin.take().zip(input) {
            scope.spawn(move || {
                // Git can reject the command before reading its message.
                let _ = stdin.write_all(input.as_bytes());
            });
        }
        let stderr = scope.spawn(move || {
            let mut message = Vec::new();
            let _ = stderr
                .by_ref()
                .take((STDERR_LIMIT + 1) as u64)
                .read_to_end(&mut message);
            let _ = io::copy(&mut stderr, &mut io::sink());
            message
        });
        let mut bytes = Vec::new();
        let read = stdout
            .by_ref()
            .take((limit + 1) as u64)
            .read_to_end(&mut bytes);
        if input.is_some() {
            // Let Git finish a mutation even when its diagnostic output reaches the cap.
            let _ = io::copy(&mut stdout, &mut io::sink());
        } else if read.is_err() || bytes.len() > limit {
            let _ = child.kill();
        }
        drop(stdout);
        let status = child.wait();
        Captured {
            stdout: bytes,
            stderr: stderr.join().unwrap_or_default(),
            stderr_incomplete: false,
            read: read.map(|_| ()),
            status,
        }
    })
}

fn capture_fetch(
    mut command: Command,
    limit: usize,
    input: Option<&str>,
    timeout: Duration,
) -> io::Result<Captured> {
    if let Some(input) = input.filter(|input| !input.is_empty()) {
        // A descendant holding stdin open must not block a fetch input writer.
        let mut file = tempfile::tempfile()?;
        file.write_all(input.as_bytes())?;
        file.rewind()?;
        command.stdin(Stdio::from(file));
    }
    let deadline = Instant::now() + timeout;
    let mut process = FetchProcess::spawn(command)?;
    let mut out_pipe = process.child.stdout.take();
    let mut err_pipe = process.child.stderr.take();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut stderr_incomplete = false;
    let mut read = Ok(());
    let status = loop {
        let wait = deadline.saturating_duration_since(Instant::now());
        if wait.is_zero() {
            let _ = process.stop();
            break Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The Git fetch timed out.",
            ));
        }
        let out_progress = match drain_pipe(&mut out_pipe, &mut stdout, limit + 1) {
            Ok(progress) => progress,
            Err(error) => {
                read = Err(error);
                break process.stop();
            }
        };
        let err_progress = match drain_pipe(&mut err_pipe, &mut stderr, STDERR_LIMIT + 1) {
            Ok(progress) => progress,
            Err(_) => {
                stderr_incomplete = true;
                err_pipe = None;
                false
            }
        };
        if input.is_none() && stdout.len() > limit {
            break process.stop();
        }
        // Keep the leader unreaped until both streams close. On Unix its PID
        // reserves the process group ID while a descendant still holds a pipe.
        if out_pipe.is_none() && err_pipe.is_none() {
            match process.child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {}
                Err(error) => {
                    let _ = process.stop();
                    break Err(error);
                }
            }
        }
        if !out_progress && !err_progress {
            std::thread::sleep(wait.min(FETCH_POLL_INTERVAL));
        }
    };
    let timed_out = status
        .as_ref()
        .is_err_and(|error| error.kind() == io::ErrorKind::TimedOut);
    Ok(Captured {
        stdout,
        stderr,
        stderr_incomplete: stderr_incomplete || err_pipe.is_some() || timed_out,
        read,
        status,
    })
}

pub(super) fn drain_pipe(
    pipe: &mut Option<impl io::Read + PipeHandle>,
    bytes: &mut Vec<u8>,
    limit: usize,
) -> io::Result<bool> {
    let Some(reader) = pipe.as_mut() else {
        return Ok(false);
    };
    let mut buffer = [0; 16 * 1024];
    let Some(readable) = pipe_read_size(reader, buffer.len())? else {
        return Ok(false);
    };
    match reader.read(&mut buffer[..readable]) {
        Ok(0) => *pipe = None,
        Ok(size) => bytes.extend_from_slice(&buffer[..size.min(limit - bytes.len())]),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(false),
        Err(error) => return Err(error),
    }
    Ok(true)
}

#[cfg(unix)]
fn pipe_read_size(pipe: &impl PipeHandle, capacity: usize) -> io::Result<Option<usize>> {
    #[cfg(not(target_os = "linux"))]
    use std::ffi::c_uint as Nfds;
    #[cfg(target_os = "linux")]
    use std::ffi::c_ulong as Nfds;
    use std::ffi::{c_int, c_short};

    #[repr(C)]
    struct PollFd {
        fd: c_int,
        events: c_short,
        revents: c_short,
    }
    unsafe extern "C" {
        fn poll(fds: *mut PollFd, count: Nfds, timeout: c_int) -> c_int;
    }
    const POLLIN: c_short = 1;
    let mut fd = PollFd {
        fd: pipe.as_raw_fd(),
        events: POLLIN,
        revents: 0,
    };
    // The descriptor stays open and has one reader. A readable or hung-up pipe
    // can return available bytes or EOF without waiting for more data.
    match unsafe { poll(&mut fd, 1, 0) } {
        0 => Ok(None),
        -1 => {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                Ok(None)
            } else {
                Err(error)
            }
        }
        _ => Ok(Some(capacity)),
    }
}

#[cfg(windows)]
fn pipe_read_size(pipe: &impl PipeHandle, capacity: usize) -> io::Result<Option<usize>> {
    use std::os::windows::io::RawHandle;
    use std::ptr::null_mut;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn PeekNamedPipe(
            pipe: RawHandle,
            buffer: *mut u8,
            size: u32,
            read: *mut u32,
            available: *mut u32,
            left: *mut u32,
        ) -> i32;
    }
    const ERROR_BROKEN_PIPE: i32 = 109;
    let mut available = 0;
    // The pipe handle stays open and no other reader can consume its bytes.
    if unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut available,
            null_mut(),
        )
    } != 0
    {
        return Ok((available > 0).then(|| (available as usize).min(capacity)));
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_BROKEN_PIPE) {
        return Ok(Some(0));
    }
    Err(error)
}

struct FetchProcess {
    child: Child,
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
}

impl FetchProcess {
    #[cfg(unix)]
    fn spawn(mut command: Command) -> io::Result<Self> {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
        Ok(Self {
            child: command.spawn()?,
        })
    }

    #[cfg(windows)]
    fn spawn(mut command: Command) -> io::Result<Self> {
        use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle, RawHandle};
        use std::os::windows::process::{ChildExt as _, CommandExt as _};
        use std::ptr::null;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateJobObjectW(attributes: *const u8, name: *const u16) -> RawHandle;
            fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
            fn ResumeThread(thread: RawHandle) -> u32;
        }
        const CREATE_SUSPENDED: u32 = 0x0000_0004;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Create an unnamed job with default security and immediately own its handle.
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let mut child = command
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
            .spawn()?;
        // Attach the still-suspended child before Git can launch any helpers.
        let started = unsafe {
            AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) != 0
                && ResumeThread(child.main_thread_handle().as_raw_handle()) != u32::MAX
        };
        if !started {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok(Self { child, job })
    }

    fn stop(mut self) -> io::Result<ExitStatus> {
        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn kill(pid: i32, signal: i32) -> i32;
            }
            const SIGKILL: i32 = 9;
            // Going through the process group reaches helpers after Git exits.
            unsafe { kill(-(self.child.id() as i32), SIGKILL) };
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::{AsRawHandle as _, RawHandle};

            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn TerminateJobObject(job: RawHandle, exit_code: u32) -> i32;
            }
            // The owned job still tracks its processes after Git exits.
            unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) };
        }
        let _ = self.child.kill();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                std::thread::spawn(move || {
                    let _ = self.child.wait();
                });
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Git did not exit after termination.",
                ));
            }
            std::thread::sleep(wait.min(FETCH_POLL_INTERVAL));
        }
    }
}

#[cfg(all(test, unix))]
mod fetch_tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/bash");
        command
            .args(["-c", script])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    #[test]
    fn fetch_deadline_covers_inherited_output_after_git_exits() {
        let started = Instant::now();
        let capture = capture_fetch(
            shell("printf 'ref receipt'; printf 'diagnostic\nhttps://user:clipped-secret' >&2; sleep 10 & exit 0"),
            1024,
            Some(""),
            Duration::from_millis(250),
        )
        .unwrap();
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(capture.status.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(capture.stdout, b"ref receipt");
        assert!(capture.stderr_incomplete);
        let diagnostic = stderr_excerpt(&capture.stderr, capture.stderr_incomplete);
        assert!(diagnostic.contains("diagnostic"));
        assert!(!diagnostic.contains("clipped-secret"));
    }

    #[test]
    fn fetch_keeps_draining_writes_after_the_output_limit() {
        let capture = capture_fetch(
            shell("printf '%0200000d' 1; printf 'finished\n' >&2"),
            1024,
            Some(""),
            Duration::from_secs(3),
        )
        .unwrap();
        assert!(capture.status.unwrap().success());
        assert_eq!(capture.stdout.len(), 1025);
        assert_eq!(capture.stderr, b"finished\n");
        assert!(!capture.stderr_incomplete);
    }
}

type Status<'a> = (&'a str, &'a str, Vec<&'a str>, Vec<&'a str>);

pub(super) fn dirty(status: &[u8]) -> bool {
    status
        .split(|byte| *byte == 0)
        .any(|entry| !entry.is_empty() && !entry.starts_with(b"# "))
}

pub(super) fn status(output: &[u8]) -> Result<Status<'_>> {
    let output = std::str::from_utf8(output).map_err(|_| "Git returned a non-UTF-8 path.")?;
    let mut head = None;
    let mut branch = None;
    let mut untracked = Vec::new();
    let mut conflicts = Vec::new();
    for row in output.split_terminator('\0') {
        if let Some(value) = row.strip_prefix("# branch.oid ") {
            head = Some(value);
        } else if let Some(value) = row.strip_prefix("# branch.head ") {
            branch = Some(value);
        } else if let Some(path) = row.strip_prefix("? ") {
            untracked.push(path);
        } else if row.starts_with("u ") {
            conflicts.push(
                row.splitn(11, ' ')
                    .nth(10)
                    .ok_or("Unexpected Git status output.")?,
            );
        }
    }
    match (head, branch) {
        (Some(head), Some(branch)) => Ok((head, branch, untracked, conflicts)),
        _ => Err("Git did not identify this worktree's HEAD.".into()),
    }
}

pub(super) fn changes(
    tracked: &[u8],
    untracked: &[&str],
    conflicts: &[&str],
) -> Result<Vec<Change>> {
    parse_changes(tracked, untracked, conflicts, None)
}

fn comparison_mode(before: &str, after: &str) -> Option<String> {
    let mode = if after == "000000" { before } else { after };
    if before != after && before != "000000" && after != "000000" {
        let label = |value| match value {
            "120000" => "Symlink (120000)",
            "160000" => "Submodule (160000)",
            _ => value,
        };
        return Some(format!("Mode {} → {}", label(before), label(after)));
    }
    match mode {
        "120000" => Some("Symlink · 120000".into()),
        "160000" => Some("Submodule · 160000".into()),
        "100755" => Some("Executable · 100755".into()),
        _ => None,
    }
}

fn parse_changes(
    tracked: &[u8],
    untracked: &[&str],
    conflicts: &[&str],
    mut comparison: Option<&mut CommitChanges>,
) -> Result<Vec<Change>> {
    let mut rows = tracked.split(|&byte| byte == 0).peekable();
    let mut changes = Vec::new();
    let mut indices = HashMap::new();
    while rows.peek().is_some_and(|row| row.starts_with(b":")) {
        let row = rows.next().unwrap();
        let header = std::str::from_utf8(&row[1..]).map_err(|_| "Invalid Git diff header.")?;
        let mut fields = header.split(' ');
        let [
            Some(before),
            Some(after),
            Some(old_id),
            Some(new_id),
            Some(change),
        ] = std::array::from_fn(|_| fields.next())
        else {
            return Err("Incomplete Git diff header.".into());
        };
        let status = change.as_bytes().first();
        let old = rows.next().ok_or("Missing Git diff path.")?;
        let new = if status == Some(&b'R') {
            rows.next().ok_or("Missing Git move destination.")?
        } else {
            old
        };
        // Match numstat by raw destination so escaped display names never become Git arguments.
        let (Ok(source), Ok(path)) = (std::str::from_utf8(old), std::str::from_utf8(new)) else {
            let Some(details) = comparison.as_deref_mut() else {
                return Err("Git returned a non-UTF-8 path.".into());
            };
            details.unavailable.push(if new == old {
                old.escape_ascii().to_string()
            } else {
                format!("{} → {}", old.escape_ascii(), new.escape_ascii())
            });
            indices.insert(new, None);
            continue;
        };
        if let Some(details) = comparison.as_deref_mut() {
            // Git can report R100 for a file whose lines were reordered.
            if status == Some(&b'R') && old_id == new_id {
                details.exact_moves.insert(
                    path.to_owned(),
                    format!("Renamed from {source} without content changes."),
                );
            }
            if let Some(mode) = comparison_mode(before, after) {
                details.file_modes.insert(path.to_owned(), mode);
            }
        }
        let kind = match status {
            Some(b'R') => ChangeKind::Moved {
                from: source.into(),
            },
            Some(b'A') => ChangeKind::Added,
            Some(b'D') => ChangeKind::Removed,
            Some(b'U') => ChangeKind::Conflicted,
            Some(b'M' | b'T') => ChangeKind::Modified,
            _ => return Err("Unexpected Git change status.".into()),
        };
        indices.insert(new, Some(changes.len()));
        changes.push(Change {
            path: path.into(),
            untracked: false,
            kind,
            counts: None,
        });
    }
    let mut counted = HashSet::new();
    while let Some(row) = rows.next() {
        if row.is_empty() && rows.peek().is_none() {
            break;
        }
        let mut fields = row.splitn(3, |&b| b == b'\t');
        let added = fields.next().ok_or("Missing Git additions.")?;
        let removed = fields.next().ok_or("Missing Git deletions.")?;
        let mut path = fields.next().ok_or("Missing Git count path.")?;
        if path.is_empty() {
            rows.next().ok_or("Missing Git move source.")?;
            path = rows.next().ok_or("Missing Git move destination.")?;
        }
        let Some(index) = *indices
            .get(path)
            .ok_or("Git counts have no matching file.")?
        else {
            continue;
        };
        counted.insert(path);
        changes[index].counts = if added == b"-" || removed == b"-" {
            None
        } else {
            let count = |bytes| {
                std::str::from_utf8(bytes)
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .ok_or("Invalid Git line count.")
            };
            Some(LineCounts {
                added: count(added)?,
                removed: count(removed)?,
            })
        };
    }
    for path in conflicts {
        if let Some(Some(index)) = indices.get(path.as_bytes()) {
            changes[*index].kind = ChangeKind::Conflicted;
        } else {
            changes.push(Change {
                path: (*path).into(),
                untracked: false,
                kind: ChangeKind::Conflicted,
                counts: None,
            });
        }
    }
    // Only the worktree can include staged and unstaged edits that cancel out.
    if comparison.is_none() {
        changes.retain(|change| {
            counted.contains(change.path.as_bytes()) || change.kind == ChangeKind::Conflicted
        });
    }
    changes.extend(untracked.iter().map(|path| Change {
        path: (*path).into(),
        untracked: true,
        kind: ChangeKind::Added,
        counts: None,
    }));
    changes.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(changes)
}

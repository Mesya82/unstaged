use super::console::{GitAttempt, GitOutcome, STDERR_LIMIT, stderr_excerpt};
use super::{Change, ChangeKind, LineCounts, OUTPUT_LIMIT, Repository, Result};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read as _, Seek as _, Write as _};
#[cfg(unix)]
use std::os::fd::AsRawFd as PipeHandle;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle as PipeHandle;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub(super) const FETCH_TIMEOUT: Duration = Duration::from_secs(120);
const FETCH_POLL_INTERVAL: Duration = Duration::from_millis(10);

pub(super) const DIFF_OPTIONS: &[&str] = &["--no-ext-diff", "--no-textconv", "--no-color"];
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

impl Repository {
    pub fn baseline(&self) -> &str {
        &self.base
    }

    pub fn patch(&self, change: &Change) -> Result<String> {
        self.patch_between(change, &[&self.base])
    }

    pub(super) fn patch_between(&self, change: &Change, comparison: &[&str]) -> Result<String> {
        let mut args = vec!["diff", "--patch", "--unified=50000", "-M"];
        args.extend_from_slice(DIFF_OPTIONS);
        let output = if change.untracked {
            args.extend_from_slice(&["--no-index", "--", "/dev/null", &change.path]);
            self.run(&args, &[0, 1])?
        } else {
            args.extend_from_slice(comparison);
            args.extend_from_slice(&["--", change.baseline_path()]);
            if change.baseline_path() != change.path {
                args.push(&change.path);
            }
            self.run(&args, &[0])?
        };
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
    let tracked = std::str::from_utf8(tracked).map_err(|_| "Git returned a non-UTF-8 path.")?;
    let mut rows = tracked.split_terminator('\0').peekable();
    let mut changes = Vec::new();
    let mut indices = HashMap::new();
    while rows.peek().is_some_and(|row| row.starts_with(':')) {
        let row = rows.next().unwrap();
        let status = row
            .rsplit(' ')
            .next()
            .ok_or("Unexpected Git diff output.")?;
        let path = rows.next().ok_or("Missing Git diff path.")?;
        let (path, kind) = match status.as_bytes().first() {
            Some(b'R') => (
                rows.next().ok_or("Missing Git move destination.")?,
                ChangeKind::Moved { from: path.into() },
            ),
            Some(b'A') => (path, ChangeKind::Added),
            Some(b'D') => (path, ChangeKind::Removed),
            Some(b'U') => (path, ChangeKind::Conflicted),
            Some(b'M' | b'T') => (path, ChangeKind::Modified),
            _ => return Err("Unexpected Git change status.".into()),
        };
        indices.insert(path, changes.len());
        changes.push(Change {
            path: path.into(),
            untracked: false,
            kind,
            counts: None,
        });
    }
    let mut counted = HashSet::new();
    while let Some(row) = rows.next() {
        let mut fields = row.splitn(3, '\t');
        let added = fields.next().ok_or("Missing Git additions.")?;
        let removed = fields.next().ok_or("Missing Git deletions.")?;
        let mut path = fields.next().ok_or("Missing Git count path.")?;
        if path.is_empty() {
            rows.next().ok_or("Missing Git move source.")?;
            path = rows.next().ok_or("Missing Git move destination.")?;
        }
        let index = *indices
            .get(path)
            .ok_or("Git counts have no matching file.")?;
        counted.insert(path);
        changes[index].counts = if added == "-" || removed == "-" {
            None
        } else {
            Some(LineCounts {
                added: added.parse().map_err(|_| "Invalid Git additions.")?,
                removed: removed.parse().map_err(|_| "Invalid Git deletions.")?,
            })
        };
    }
    for path in conflicts {
        if let Some(index) = indices.get(path) {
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
    // Raw rows can include files whose staged and unstaged edits cancel out.
    changes.retain(|change| {
        counted.contains(change.path.as_str()) || change.kind == ChangeKind::Conflicted
    });
    changes.extend(untracked.iter().map(|path| Change {
        path: (*path).into(),
        untracked: true,
        kind: ChangeKind::Added,
        counts: None,
    }));
    changes.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(changes)
}

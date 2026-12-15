use super::console::{GitAction, GitOutcome, STDERR_LIMIT, stderr_excerpt};
use super::git::FETCH_TIMEOUT;
use super::{OUTPUT_LIMIT, Repository, Result};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const REPLY_TIMEOUT: Duration = Duration::from_secs(40);
const FETCH_TRANSPORT_GRACE: Duration = Duration::from_secs(5);
const BRIDGE_SCRIPT: &str = include_str!("wsl.sh");
const HELPER_READY: &[u8] = b"unstaged-wsl 1\n";
const HELPER_FAILURE: i32 = -1;

#[derive(Debug, Default)]
pub(super) struct Transport {
    connection: Mutex<Option<Connection>>,
}

enum AttemptEvent<'a> {
    Start { retry: bool },
    Finish(&'a Result<Reply>),
}

fn is_git_write(operation: &str) -> bool {
    matches!(operation, "git_write" | "git_fetch")
}

fn is_fetch(operation: &str) -> bool {
    matches!(operation, "git_fetch" | "git_fetch_read")
}

impl Transport {
    pub fn run_git(
        &self,
        repo: &Repository,
        input: Option<&str>,
        git_args: &[&str],
        accepted_codes: &[i32],
        limit: usize,
        action: &GitAction,
    ) -> Result<Vec<u8>> {
        let write = input.is_some();
        let fetch = git_args.get(super::git::GIT_OPTIONS.len()) == Some(&"fetch");
        let operation = match (write, fetch) {
            (true, true) => "git_fetch",
            (false, true) => "git_fetch_read",
            (true, false) => "git_write",
            _ => "git",
        };
        let blocks = (limit.div_ceil(1024) + 1).to_string();
        let fetch_timeout = FETCH_TIMEOUT.as_secs().to_string();
        let arguments: Vec<_> = fetch
            .then_some(fetch_timeout.as_str())
            .into_iter()
            .chain([blocks.as_str()])
            .chain(if fetch {
                Some(input.unwrap_or_default())
            } else {
                input
            })
            .chain(git_args.iter().copied())
            .collect();
        // A remote can take much longer to reply than a file read on the same worktree.
        let fetch_transport = fetch.then(Self::default);
        let transport = fetch_transport.as_ref().unwrap_or(self);
        let mut attempt = None;
        let mut reply = transport.run_recorded(repo, operation, &arguments, |event| match event {
            AttemptEvent::Start { retry } => attempt = Some(action.start(repo, git_args, retry)),
            AttemptEvent::Finish(result) => {
                let attempt = attempt.take().unwrap();
                match result {
                    Ok(reply) => {
                        let limited =
                            reply.stdout.len() > limit || reply.stdout.len() > OUTPUT_LIMIT;
                        let outcome = if limited && !write {
                            GitOutcome::Failed(format!(
                                "Command output exceeded the preview size limit (exit status {}).",
                                reply.code
                            ))
                        } else if (!write || fetch)
                            && reply.code == 124
                            && !accepted_codes.contains(&reply.code)
                        {
                            GitOutcome::Failed(
                                "The Git command timed out (exit status 124).".into(),
                            )
                        } else {
                            GitOutcome::Exited {
                                code: Some(reply.code),
                                expected: accepted_codes.contains(&reply.code),
                            }
                        };
                        attempt.finish(
                            outcome,
                            if write {
                                &reply.stdout[..reply.stdout.len().min(limit)]
                            } else {
                                &reply.stdout
                            },
                            limited,
                            &reply.stderr,
                            reply.stderr_truncated,
                        );
                    }
                    Err(error) => {
                        attempt.finish(GitOutcome::Failed(error.clone()), &[], false, &[], false)
                    }
                }
            }
        })?;
        if write {
            reply.stdout.truncate(limit);
        } else if reply.stdout.len() > limit {
            return Err("Command output exceeded the preview size limit.".into());
        }
        let description = format!(
            "run Git {}",
            git_args
                .get(super::git::GIT_OPTIONS.len())
                .unwrap_or(&"command")
        );
        if (!write || fetch) && reply.code == 124 && !accepted_codes.contains(&reply.code) {
            return Err(format!("Timed out while trying to {description}."));
        }
        reply.checked(&description, accepted_codes)
    }

    pub fn run(&self, repo: &Repository, operation: &str, args: &[&str]) -> Result<Reply> {
        self.run_recorded(repo, operation, args, |_| {})
    }

    fn run_recorded(
        &self,
        repo: &Repository,
        operation: &str,
        args: &[&str],
        mut observe: impl FnMut(AttemptEvent<'_>),
    ) -> Result<Reply> {
        observe(AttemptEvent::Start { retry: false });
        let setup = (|| {
            let directory = repo
                .directory
                .to_str()
                .ok_or("Invalid WSL worktree path.")?;
            let connection = self.connection.lock().map_err(|error| error.to_string())?;
            Ok((directory, connection))
        })();
        let (directory, mut connection) = match setup {
            Ok(setup) => setup,
            Err(error) => {
                let result = Err(error);
                observe(AttemptEvent::Finish(&result));
                return result;
            }
        };
        let mut retry = false;
        loop {
            let existing = connection.is_some();
            let mut retryable = false;
            let result = (|| {
                if !existing {
                    *connection = Some(Connection::start(bridge_command(repo))?);
                }
                let result = connection
                    .as_mut()
                    .unwrap()
                    .request(directory, operation, args);
                retryable = existing
                    && result.as_ref().is_err_and(|error| {
                        matches!(
                            error.kind(),
                            io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
                        )
                    });
                if result.is_err() {
                    *connection = None;
                }
                result
                    .map_err(|error| format!("The WSL worktree helper failed. {error}"))
                    .and_then(|reply| {
                        if reply.code == HELPER_FAILURE {
                            let error = stderr_excerpt(&reply.stderr, reply.stderr_truncated);
                            return Err(format!(
                                "The WSL worktree helper failed. {}",
                                error.trim()
                            ));
                        }
                        Ok(reply)
                    })
            })();
            observe(AttemptEvent::Finish(&result));
            // A lost write reply can mean Git already applied the mutation.
            if !is_git_write(operation) && !is_fetch(operation) && retryable && !retry {
                retry = true;
                observe(AttemptEvent::Start { retry: true });
                continue;
            }
            let reply = result?;
            if !is_git_write(operation) && reply.stdout.len() > OUTPUT_LIMIT {
                return Err("Command output exceeded the preview size limit.".into());
            }
            return Ok(reply);
        }
    }
}

fn bridge_command(repo: &Repository) -> Command {
    let mut command = repo.command("/usr/bin/env");
    command.args([
        "-u",
        "BASH_ENV",
        "-u",
        "ENV",
        "/bin/bash",
        "--noprofile",
        "--norc",
        "-c",
        BRIDGE_SCRIPT,
    ]);
    command
}

#[derive(Debug)]
struct Connection {
    child: Option<Child>,
    input: Option<ChildStdin>,
    startup: Option<mpsc::Receiver<io::Result<()>>>,
    replies: mpsc::Receiver<io::Result<Reply>>,
    launcher_stderr: Arc<Mutex<LauncherOutput>>,
    stderr_done: mpsc::Receiver<bool>,
    received_reply: bool,
}

#[derive(Debug, Default)]
struct LauncherOutput {
    bytes: Vec<u8>,
    truncated: bool,
}

impl LauncherOutput {
    fn append(&mut self, bytes: &[u8]) {
        let keep = bytes.len().min(STDERR_LIMIT - self.bytes.len());
        self.bytes.extend_from_slice(&bytes[..keep]);
        self.truncated |= keep < bytes.len();
    }

    fn excerpt(&self, complete: bool, stream: &str) -> String {
        if self.bytes.is_empty() {
            return String::new();
        }
        let high_zeroes = self
            .bytes
            .chunks_exact(2)
            .filter(|pair| pair[1] == 0)
            .count();
        let low_zeroes = self
            .bytes
            .chunks_exact(2)
            .filter(|pair| pair[0] == 0)
            .count();
        let utf16 = self.bytes.starts_with(&[0xff, 0xfe])
            || (high_zeroes >= 2 && high_zeroes > low_zeroes * 2);
        let decoded;
        let bytes = if utf16 {
            let units: Vec<_> = self
                .bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            decoded = String::from_utf16_lossy(&units);
            decoded.trim_start_matches('\u{feff}').as_bytes()
        } else {
            &self.bytes
        };
        let truncated = self.truncated || !complete;
        let mut excerpt = stderr_excerpt(bytes, truncated);
        if truncated {
            excerpt.push_str(&format!("\n[launcher {stream} truncated]"));
        }
        excerpt
    }
}

fn read_startup(reader: &mut impl BufRead) -> io::Result<()> {
    let mut reader = reader.take((STDERR_LIMIT + HELPER_READY.len()) as u64);
    let mut output = LauncherOutput::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            let exhausted = reader.limit() == 0;
            let (kind, message) = if exhausted {
                (
                    io::ErrorKind::InvalidData,
                    "The helper startup output exceeded its limit.",
                )
            } else {
                (
                    io::ErrorKind::UnexpectedEof,
                    "The helper closed its output before it was ready.",
                )
            };
            let diagnostic = output.excerpt(!exhausted, "stdout");
            return Err(io::Error::new(
                kind,
                format!("{message} {}", diagnostic.trim()).trim_end(),
            ));
        }
        // A launcher message can end without a newline or have a UTF-16LE newline.
        if line.ends_with(HELPER_READY) {
            return Ok(());
        }
        output.append(&line);
    }
}

fn receive<T>(
    receiver: &mpsc::Receiver<io::Result<T>>,
    wait: Option<Duration>,
    timeout: &'static str,
) -> io::Result<T> {
    let result = match wait {
        Some(wait) => receiver.recv_timeout(wait),
        None => receiver
            .recv()
            .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
    };
    result.map_err(|error| match error {
        mpsc::RecvTimeoutError::Timeout => io::Error::new(io::ErrorKind::TimedOut, timeout),
        mpsc::RecvTimeoutError::Disconnected => io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "The helper closed its output.",
        ),
    })?
}

impl Connection {
    fn start(mut command: Command) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("Could not start the WSL worktree helper. {error}"))?;
        let input = child.stdin.take().expect("piped helper input");
        let stdout = child.stdout.take().expect("piped helper output");
        let mut stderr = child.stderr.take().expect("piped launcher diagnostics");
        let launcher_stderr = Arc::new(Mutex::new(LauncherOutput::default()));
        let captured = launcher_stderr.clone();
        let (stderr_send, stderr_done) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            let complete = loop {
                let size = match stderr.read(&mut buffer) {
                    Ok(0) => break true,
                    Ok(size) => size,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break false,
                };
                captured.lock().unwrap().append(&buffer[..size]);
            };
            let _ = stderr_send.send(complete);
        });
        let (startup_send, startup) = mpsc::sync_channel(1);
        let (send, replies) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let result = read_startup(&mut reader);
            let ready = result.is_ok();
            if startup_send.send(result).is_err() || !ready {
                return;
            }
            loop {
                let reply = Reply::read_from(&mut reader);
                let done = reply.is_err();
                if send.send(reply).is_err() || done {
                    break;
                }
            }
        });
        Ok(Self {
            child: Some(child),
            input: Some(input),
            startup: Some(startup),
            replies,
            launcher_stderr,
            stderr_done,
            received_reply: false,
        })
    }

    fn request(&mut self, directory: &str, operation: &str, args: &[&str]) -> io::Result<Reply> {
        self.request_with_fetch_timeout(
            directory,
            operation,
            args,
            FETCH_TIMEOUT + FETCH_TRANSPORT_GRACE,
        )
    }

    fn request_with_fetch_timeout(
        &mut self,
        directory: &str,
        operation: &str,
        args: &[&str],
        fetch_wait: Duration,
    ) -> io::Result<Reply> {
        let mut frame = Vec::new();
        for field in [directory, operation, &args.len().to_string()]
            .into_iter()
            .chain(args.iter().copied())
        {
            if field.contains('\0') {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "An argument contains NUL.",
                ));
            }
            frame.extend_from_slice(field.as_bytes());
            frame.push(0);
        }
        let started = Instant::now();
        let write = is_git_write(operation);
        let mut fetch_deadline = None;
        let mut write_started = false;
        let result = (|| {
            if let Some(startup) = self.startup.take() {
                receive(&startup, Some(REPLY_TIMEOUT), "The helper did not start.")?;
            }
            write_started = write;
            if is_fetch(operation) {
                let send_wait = fetch_wait.min(FETCH_TRANSPORT_GRACE);
                // If delivery fails at the end of sending, Git could have
                // received the complete request and started its own deadline.
                fetch_deadline = Some(Instant::now() + send_wait + fetch_wait);
                let mut input = self.input.take().unwrap();
                let (send, sent) = mpsc::sync_channel(1);
                std::thread::spawn(move || {
                    let result = input.write_all(&frame).map(|()| input);
                    let _ = send.send(result);
                });
                self.input = Some(receive(
                    &sent,
                    Some(send_wait),
                    "The helper did not accept the Git fetch request.",
                )?);
                fetch_deadline = Some(Instant::now() + fetch_wait);
            } else {
                self.input.as_mut().unwrap().write_all(&frame)?;
            }
            receive(
                &self.replies,
                fetch_deadline
                    .map(|deadline| deadline.saturating_duration_since(Instant::now()))
                    .or_else(|| (!write).then(|| REPLY_TIMEOUT.saturating_sub(started.elapsed()))),
                "The helper did not return a reply.",
            )
        })();
        if write_started && result.is_err() {
            // Close the request stream and let Git finish before releasing the write lock.
            drop(self.input.take());
            if let Some(deadline) = fetch_deadline {
                // Allow the Linux watchdog to finish an in-flight fetch after
                // a lost reply. A stuck launcher cannot keep the lock forever.
                if let Some(child) = self.child.as_mut() {
                    while let Ok(None) = child.try_wait() {
                        let wait = deadline.saturating_duration_since(Instant::now());
                        if wait.is_zero() {
                            break;
                        }
                        std::thread::sleep(wait.min(Duration::from_millis(25)));
                    }
                }
            } else if let Some(mut child) = self.child.take() {
                let _ = child.wait();
            }
        }
        match result {
            Ok(reply) => {
                self.received_reply = true;
                Ok(reply)
            }
            Err(error) if !self.received_reply => {
                // A failed launcher can close stdout before its stderr reader finishes.
                let wait = REPLY_TIMEOUT
                    .saturating_sub(started.elapsed())
                    .min(Duration::from_millis(100));
                let complete = self.stderr_done.recv_timeout(wait) == Ok(true);
                let diagnostic = self
                    .launcher_stderr
                    .lock()
                    .unwrap()
                    .excerpt(complete, "stderr");
                if diagnostic.trim().is_empty() {
                    Err(error)
                } else {
                    Err(io::Error::new(
                        error.kind(),
                        format!("{error} {}", diagnostic.trim()),
                    ))
                }
            }
            Err(error) => Err(error),
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        drop(self.input.take());
        if let Some(mut child) = self.child.take() {
            std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline {
                    if child.try_wait().ok().flatten().is_some() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                let _ = child.kill();
                let _ = child.wait();
            });
        }
    }
}

pub(super) struct Reply {
    pub code: i32,
    pub stdout: Vec<u8>,
    stderr: Vec<u8>,
    stderr_truncated: bool,
}

impl Reply {
    fn read_from(reader: &mut impl BufRead) -> io::Result<Self> {
        let mut header = String::new();
        if reader.take(64).read_line(&mut header)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "The helper closed its output.",
            ));
        }
        let mut fields = header.split_whitespace();
        let code = fields.next().and_then(|field| field.parse::<i32>().ok());
        let out_size = fields.next().and_then(|field| field.parse::<usize>().ok());
        let err_size = fields.next().and_then(|field| field.parse::<usize>().ok());
        let stderr_truncated = fields.next().and_then(|field| match field {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        });
        let (Some(code), Some(out_size), Some(err_size), Some(stderr_truncated)) =
            (code, out_size, err_size, stderr_truncated)
        else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid helper reply.",
            ));
        };
        if !header.ends_with('\n')
            || fields.next().is_some()
            || err_size > 4096
            || out_size > OUTPUT_LIMIT + 1024
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid helper reply size.",
            ));
        }
        let mut stdout = vec![0; out_size];
        let mut stderr = vec![0; err_size];
        reader.read_exact(&mut stdout)?;
        reader.read_exact(&mut stderr)?;
        Ok(Self {
            code,
            stdout,
            stderr,
            stderr_truncated,
        })
    }

    pub fn checked(self, action: &str, accepted: &[i32]) -> Result<Vec<u8>> {
        if accepted.contains(&self.code) {
            return Ok(self.stdout);
        }
        let error = stderr_excerpt(&self.stderr, self.stderr_truncated);
        Err(format!("Could not {action}. {}", error.trim()))
    }
}

#[cfg(test)]
#[test]
fn embeds_a_bash_script_with_lf_line_endings() {
    assert!(!BRIDGE_SCRIPT.contains('\r'));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};

    fn failed_launcher(diagnostic: &[u8], stream: &str) -> Connection {
        let escaped: String = diagnostic
            .iter()
            .map(|byte| format!("\\x{byte:02x}"))
            .collect();
        let mut command = Command::new("/bin/bash");
        command.args([
            "-c",
            "printf '%b' \"$1\" >&\"$2\"; exit 1",
            "launcher",
            &escaped,
            stream,
        ]);
        Connection::start(command).unwrap()
    }

    #[test]
    fn reports_redacted_launcher_errors_in_utf8_and_windows_utf16() {
        let text = concat!(
            "Не удалось запустить дистрибутив. ",
            "No distribution with the supplied name exists.\n",
            "Error code: Wsl/Service/WSL_E_DISTRO_NOT_FOUND\n",
            "https://user:launcher-secret@example.test/?token=query-secret\n",
            "Authorization: Bearer header-secret\n",
        );
        let utf16: Vec<_> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let with_bom = [vec![0xff, 0xfe], utf16.clone()].concat();
        for bytes in [text.as_bytes(), utf16.as_slice(), with_bom.as_slice()] {
            for stream in ["1", "2"] {
                let mut connection = failed_launcher(bytes, stream);
                let error = connection
                    .request("/repo", "git", &["--version"])
                    .err()
                    .unwrap();
                assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
                let message = error.to_string();
                assert!(message.contains("No distribution with the supplied name exists."));
                assert!(message.contains("WSL_E_DISTRO_NOT_FOUND"));
                for secret in ["launcher-secret", "query-secret", "header-secret"] {
                    assert!(!message.contains(secret));
                }
            }
        }
    }

    #[test]
    fn separates_launcher_stdout_from_binary_replies() {
        let warning = "WSL startup message\r\n";
        let utf16: Vec<_> = warning.encode_utf16().flat_map(u16::to_le_bytes).collect();
        for prefix in [warning.as_bytes(), utf16.as_slice(), b"No newline"] {
            let bytes = [prefix, HELPER_READY, b"0 3 0 0\na\0b", b"extra output\n"].concat();
            let mut reader = BufReader::with_capacity(3, &bytes[..]);
            read_startup(&mut reader).unwrap();
            assert_eq!(Reply::read_from(&mut reader).unwrap().stdout, b"a\0b");
            assert_eq!(
                Reply::read_from(&mut reader).err().unwrap().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn bounds_launcher_stdout_before_the_startup_marker() {
        let mut bytes = b"WSL startup failed\nhttps://user:clipped-secret".to_vec();
        bytes.resize(STDERR_LIMIT + HELPER_READY.len() + 1, b'0');
        bytes.extend_from_slice(HELPER_READY);
        let error = read_startup(&mut &bytes[..]).unwrap_err();
        let message = error.to_string();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(message.contains("WSL startup failed"));
        assert!(message.contains("[launcher stdout truncated]"));
        assert!(!message.contains("clipped-secret"));
        assert!(message.len() < STDERR_LIMIT + 200);
    }

    #[test]
    fn drains_large_launcher_diagnostics_and_omits_clipped_credentials() {
        let mut command = Command::new("/bin/bash");
        command.args([
            "-c",
            concat!(
                "printf 'WSL launcher failed\\nhttps://user:clipped-secret' >&2; ",
                "printf '%0200000d' 0 >&2; exit 1",
            ),
        ]);
        let mut connection = Connection::start(command).unwrap();
        let started = Instant::now();
        let error = connection
            .request("/repo", "source", &["file", "20"])
            .err()
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        let message = error.to_string();
        assert!(message.contains("WSL launcher failed"));
        assert!(message.contains("[launcher stderr truncated]"));
        assert!(!message.contains("clipped-secret"));
        assert!(message.len() < super::super::console::STDERR_LIMIT + 200);
        assert_eq!(
            connection.launcher_stderr.lock().unwrap().bytes.len(),
            super::super::console::STDERR_LIMIT
        );
    }

    #[test]
    fn redacts_partial_launcher_diagnostics_before_stderr_closes() {
        let captured = LauncherOutput {
            bytes: b"https://user:unfinished-secret".to_vec(),
            truncated: false,
        };
        let excerpt = captured.excerpt(false, "stderr");
        assert!(excerpt.contains("[launcher stderr truncated]"));
        assert!(!excerpt.contains("unfinished-secret"));
    }

    #[test]
    fn keeps_launcher_stderr_out_of_valid_and_later_replies() {
        let mut command = Command::new("/bin/bash");
        command.args([
            "-c",
            concat!(
                "printf 'startup noise' >&2; ",
                "printf 'unstaged-wsl 1\\n'; ",
                "for field in 1 2 3; do IFS= read -r -d '' value; done; ",
                "printf '0 2 0 0\\nok'; exec 1>&-; cat >/dev/null",
            ),
        ]);
        let mut connection = Connection::start(command).unwrap();
        let reply = connection.request("/repo", "source", &[]).unwrap();
        assert_eq!(reply.stdout, b"ok");
        assert!(reply.stderr.is_empty());
        let error = connection.request("/repo", "source", &[]).err().unwrap();
        assert!(!error.to_string().contains("startup noise"));
    }

    #[test]
    fn waits_for_write_completion_after_losing_the_reply() {
        for operation in ["git_write", "git_fetch"] {
            let fixture = tempfile::tempdir().unwrap();
            let marker = fixture.path().join("write-completed");
            let mut command = Command::new("/bin/bash");
            command
                .args([
                    "-c",
                    concat!(
                        "printf 'unstaged-wsl 1\n'; ",
                        "for field in 1 2 3; do IFS= read -r -d '' value || exit 1; done; ",
                        "exec 1>&- 2>&-; sleep 0.1; : >\"$1\"",
                    ),
                    "helper",
                ])
                .arg(&marker);
            let mut connection = Connection::start(command).unwrap();
            assert!(connection.request("/repo", operation, &[]).is_err());
            assert!(marker.is_file());
        }
    }

    #[test]
    fn fetch_deadline_covers_inherited_output_and_keeps_reply_framing() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().to_str().unwrap();
        let mut command = Command::new("/bin/bash");
        command.args(["--noprofile", "--norc", "-c", BRIDGE_SCRIPT]);
        let mut connection = Connection::start(command).unwrap();
        let started = Instant::now();
        let reply = connection
            .request(
                root,
                "git_fetch",
                &[
                    "1s",
                    "2",
                    "",
                    "-c",
                    "alias.hold=!printf 'ref receipt'; printf 'diagnostic\nhttps://user:clipped-secret' >&2; sleep 10 & exit 0",
                    "hold",
                ],
            )
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(reply.code, 124);
        assert_eq!(reply.stdout, b"ref receipt");
        assert!(reply.stderr_truncated);
        let diagnostic = stderr_excerpt(&reply.stderr, reply.stderr_truncated);
        assert!(diagnostic.contains("diagnostic"));
        assert!(!diagnostic.contains("clipped-secret"));

        let follow_up = connection
            .request(root, "git_fetch_read", &["2s", "2", "", "--version"])
            .unwrap();
        assert_eq!(follow_up.code, 0);
        assert!(follow_up.stdout.starts_with(b"git version "));
    }

    #[test]
    fn fetch_reply_timeout_bounds_waiting_for_a_stuck_launcher() {
        let mut command = Command::new("/bin/bash");
        command.args([
            "-c",
            "printf 'unstaged-wsl 1\n'; IFS= read -r -d '' directory; exec sleep 10",
        ]);
        let mut connection = Connection::start(command).unwrap();
        let started = Instant::now();
        let error = connection
            .request_with_fetch_timeout("/repo", "git_fetch", &[], Duration::from_millis(250))
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn records_dead_connection_and_successful_retry() {
        let history = super::super::console::GitHistory::default();
        let repo = Repository {
            directory: std::env::temp_dir(),
            distro: None,
            wsl: None,
            git_history: history.clone(),
            git_action: None,
            language_roots: Default::default(),
            base: String::new(),
            head: Default::default(),
        };
        let dead = Connection::start(Command::new("/bin/true")).unwrap();
        let transport = Transport {
            connection: Mutex::new(Some(dead)),
        };
        let action = history.action("Refresh", false);
        let arguments = [super::super::git::GIT_OPTIONS, &["--version"]].concat();
        let output = transport
            .run_git(&repo, None, &arguments, &[0], 1024, &action)
            .unwrap();
        assert!(output.starts_with(b"git version "));
        let entries = history.entries();
        assert_eq!(entries.len(), 2);
        assert!(!entries[0].retry);
        assert!(entries[0].failed());
        assert!(entries[1].retry);
        assert_eq!(entries[1].status(), "Exit 0");
        assert_eq!(entries[0].action_id, entries[1].action_id);

        history.clear();
        let dead = Connection::start(Command::new("/bin/true")).unwrap();
        let no_retry = Transport {
            connection: Mutex::new(Some(dead)),
        };
        assert!(
            no_retry
                .run_git(&repo, Some(""), &arguments, &[0], 1024, &action)
                .is_err()
        );
        let entries = history.entries();
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].retry);
        assert!(entries[0].failed());

        let parent = tempfile::tempdir().unwrap();
        let missing = Repository {
            directory: parent.path().join("worktree"),
            ..repo
        };
        fs::create_dir(&missing.directory).unwrap();
        fs::rename(&missing.directory, parent.path().join("moved")).unwrap();
        history.clear();
        let error = transport
            .run_git(&missing, None, &arguments, &[0, 1], 1024, &action)
            .unwrap_err();
        assert!(error.contains("No such file or directory"));
        let entries = history.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].status(), "Failed");
        assert!(
            entries[0]
                .transcript()
                .contains("No such file or directory")
        );

        history.clear();
        let transport = Transport::default();
        assert!(
            transport
                .run_git(&missing, None, &arguments, &[0], 1024, &action)
                .is_err()
        );
        let entries = history.entries();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].failed());
        assert!(
            entries[0]
                .transcript()
                .contains("Could not start the WSL worktree helper")
        );
    }

    #[test]
    fn reports_missing_git_as_a_helper_failure() {
        let path = tempfile::tempdir().unwrap();
        let mut command = Command::new("/bin/bash");
        command
            .args([
                "-c",
                r#"
for tool in mktemp stat rm cat head; do
    ln -s "$(command -v "$tool")" "$1/$tool" || exit 1
done
PATH=$1
eval "$2""#,
                "helper",
            ])
            .arg(path.path())
            .arg(BRIDGE_SCRIPT);
        let connection = Connection::start(command).unwrap();
        let transport = Transport {
            connection: Mutex::new(Some(connection)),
        };
        let history = super::super::console::GitHistory::default();
        let action = history.action("Refresh", false);
        let repo = Repository {
            directory: path.path().into(),
            distro: None,
            wsl: None,
            git_history: history.clone(),
            git_action: None,
            language_roots: Default::default(),
            base: String::new(),
            head: Default::default(),
        };
        let error = transport
            .run_git(&repo, None, &["--version"], &[0, 127], 1024, &action)
            .unwrap_err();
        assert!(error.contains("Git is unavailable on the worktree host."));
        let entries = history.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].status(), "Failed");
        assert!(
            entries[0]
                .transcript()
                .contains("Install Git or add it to PATH.")
        );
    }

    #[test]
    fn omits_clipped_credential_line_from_failure_message() {
        let reply = Reply {
            code: 1,
            stdout: Vec::new(),
            stderr: b"Git failed\nhttps://user:private-token".to_vec(),
            stderr_truncated: true,
        };
        let error = reply.checked("run Git fetch", &[0]).unwrap_err();
        assert!(error.contains("Git failed"));
        assert!(!error.contains("private-token"));
    }

    #[test]
    fn rejects_invalid_stderr_truncation_flags() {
        for header in [b"0 0 0\n".as_slice(), b"0 0 0 2\n", b"0 0 4097 1\n"] {
            assert_eq!(
                Reply::read_from(&mut io::Cursor::new(header))
                    .err()
                    .unwrap()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
        assert!(
            Reply::read_from(&mut io::Cursor::new(b"0 0 0 1\n"))
                .unwrap()
                .stderr_truncated
        );
    }

    #[test]
    fn exchanges_framed_requests_in_one_process() {
        struct TestDirectory(PathBuf);
        impl Drop for TestDirectory {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let output = Command::new("mktemp")
            .args(["-d", "/tmp/unstaged-test-XXXXXXXX"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let temp = TestDirectory(String::from_utf8(output.stdout).unwrap().trim_end().into());
        let root = temp.0.join("worktree with spaces");
        fs::create_dir(&root).unwrap();
        let path = "line\n$(echo no) \"'\n";
        fs::write(root.join(path), b"first").unwrap();
        let mut command = Command::new("/bin/bash");
        command.args(["--noprofile", "--norc", "-c", BRIDGE_SCRIPT]);
        let mut connection = Connection::start(command).unwrap();
        let root_path = root.to_str().unwrap();
        let read = connection
            .request(root_path, "source", &[path, "3"])
            .unwrap();
        assert_eq!(read.checked("read", &[0]).unwrap(), b"fir");

        let untracked = connection
            .request(root_path, "untracked_source", &[path, "20"])
            .unwrap();
        assert_eq!(untracked.checked("read untracked", &[0]).unwrap(), b"first");
        let oversized = connection
            .request(root_path, "untracked_source", &[path, "3"])
            .unwrap();
        assert_ne!(oversized.code, 0);
        assert!(oversized.stdout.is_empty());

        let revision = connection
            .request(root_path, "revision", &[path])
            .unwrap()
            .stdout;
        let source_revision = connection
            .request(root_path, "source_revision", &[path])
            .unwrap()
            .stdout;
        assert_eq!(source_revision, revision);
        fs::write(root.join(path), b"updated").unwrap();
        let updated = connection
            .request(root_path, "revision", &[path])
            .unwrap()
            .stdout;
        assert_ne!(revision, updated);
        assert_eq!(
            connection
                .request(root_path, "revision", &["missing"])
                .unwrap()
                .code,
            44
        );

        let outside = temp.0.join("outside");
        fs::write(&outside, b"outside").unwrap();
        std::os::unix::fs::symlink(outside, root.join("link")).unwrap();
        let link = connection
            .request(root_path, "untracked_source", &["link", "20"])
            .unwrap();
        assert_eq!(
            link.checked("read untracked link", &[0]).unwrap(),
            temp.0.join("outside").to_str().unwrap().as_bytes()
        );
        let rejected = connection
            .request(root_path, "source", &["link", "20"])
            .unwrap();
        assert_ne!(rejected.code, 0);
        assert!(rejected.stdout.is_empty());
        let rejected = connection
            .request(root_path, "source_revision", &["link"])
            .unwrap();
        assert_ne!(rejected.code, 0);
        assert!(rejected.stdout.is_empty());
        let git = connection
            .request(root_path, "git", &["5121", "--version"])
            .unwrap();
        assert!(
            git.checked("report Git version", &[0])
                .unwrap()
                .starts_with(b"git version ")
        );

        connection
            .request(
                root_path,
                "git",
                &["5121", "init", "--quiet", "--template="],
            )
            .unwrap()
            .checked("initialize test worktree", &[0])
            .unwrap();
        fs::write(root.join("large"), vec![b'x'; 4096]).unwrap();
        let object = connection
            .request(root_path, "git", &["5121", "hash-object", "-w", "large"])
            .unwrap()
            .checked("write test blob", &[0])
            .unwrap();
        let object = std::str::from_utf8(&object).unwrap().trim_end();
        let capped = connection
            .request(root_path, "git", &["2", "cat-file", "blob", object])
            .unwrap();
        assert_eq!(capped.stdout, vec![b'x'; 2048]);
        assert!(!capped.stderr_truncated);

        connection
            .request(root_path, "git_write", &["2", "", "add", "--", "large"])
            .unwrap()
            .checked("stage test blob", &[0])
            .unwrap();
        connection
            .request(
                root_path,
                "git_write",
                &[
                    "2",
                    "",
                    "checkout-index",
                    "--prefix=restored/",
                    "--",
                    "large",
                ],
            )
            .unwrap()
            .checked("write test file", &[0])
            .unwrap();
        assert_eq!(
            fs::read(root.join("restored/large")).unwrap(),
            vec![b'x'; 4096]
        );

        for operation in ["git", "git_write"] {
            let mut args = vec!["5121"];
            if operation == "git_write" {
                args.push("");
            }
            args.extend_from_slice(&[
                "-c",
                "alias.verbose=!printf '%05000d' 0 >&2; exit 1",
                "verbose",
            ]);
            let verbose = connection.request(root_path, operation, &args).unwrap();
            assert_eq!(verbose.code, 1);
            assert_eq!(verbose.stderr.len(), 4096);
            assert!(verbose.stderr_truncated);
        }
        let short = connection
            .request(root_path, "git", &["5121", "not-a-real-git-command"])
            .unwrap();
        assert!(!short.stderr.is_empty());
        assert!(!short.stderr_truncated);

        let git_exit = connection
            .request(
                root_path,
                "git",
                &["5121", "-c", "alias.failed=!exit 127", "failed"],
            )
            .unwrap();
        assert_eq!(git_exit.code, 127);
    }
}

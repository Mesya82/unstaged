use super::{OUTPUT_LIMIT, Repository, Result};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

const REPLY_TIMEOUT: Duration = Duration::from_secs(40);
const BRIDGE_SCRIPT: &str = include_str!("wsl.sh");

#[derive(Debug, Default)]
pub(super) struct Transport {
    connection: Mutex<Option<Connection>>,
}

impl Transport {
    pub fn run(&self, repo: &Repository, operation: &str, args: &[&str]) -> Result<Reply> {
        let directory = repo
            .directory
            .to_str()
            .ok_or("Invalid WSL worktree path.")?;
        let mut connection = self.connection.lock().map_err(|error| error.to_string())?;
        let existing = connection.is_some();
        if !existing {
            *connection = Some(Connection::start(bridge_command(repo))?);
        }
        let mut result = connection
            .as_mut()
            .unwrap()
            .request(directory, operation, args);
        if existing
            && result.as_ref().is_err_and(|error| {
                matches!(
                    error.kind(),
                    io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
                )
            })
        {
            *connection = None;
            *connection = Some(Connection::start(bridge_command(repo))?);
            result = connection
                .as_mut()
                .unwrap()
                .request(directory, operation, args);
        }
        if result.is_err() {
            *connection = None;
        }
        let reply = result.map_err(|error| format!("The WSL worktree helper failed. {error}"))?;
        if reply.stdout.len() > OUTPUT_LIMIT {
            return Err("Command output exceeded the preview size limit.".into());
        }
        Ok(reply)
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
    replies: mpsc::Receiver<io::Result<Reply>>,
}

impl Connection {
    fn start(mut command: Command) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("Could not start the WSL worktree helper. {error}"))?;
        let input = child.stdin.take().expect("piped helper input");
        let stdout = child.stdout.take().expect("piped helper output");
        let (send, replies) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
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
            replies,
        })
    }

    fn request(&mut self, directory: &str, operation: &str, args: &[&str]) -> io::Result<Reply> {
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
        self.input.as_mut().unwrap().write_all(&frame)?;
        self.replies
            .recv_timeout(REPLY_TIMEOUT)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => io::Error::new(
                    io::ErrorKind::TimedOut,
                    "The helper did not return a reply.",
                ),
                mpsc::RecvTimeoutError::Disconnected => io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "The helper closed its output.",
                ),
            })?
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
        let (Some(code), Some(out_size), Some(err_size)) = (code, out_size, err_size) else {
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
        })
    }

    pub fn checked(self, action: &str, accepted: &[i32]) -> Result<Vec<u8>> {
        if accepted.contains(&self.code) {
            return Ok(self.stdout);
        }
        if self.code == 124 {
            return Err(format!("Timed out while trying to {action}."));
        }
        let error = String::from_utf8_lossy(&self.stderr);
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
    }
}

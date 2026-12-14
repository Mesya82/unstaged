use super::console::{GitAttempt, GitOutcome, STDERR_LIMIT, stderr_excerpt};
use super::{Change, ChangeKind, LineCounts, OUTPUT_LIMIT, Repository, Result};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read as _, Write as _};
use std::process::{Command, Stdio};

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

    pub(super) fn write_git_input(&self, args: &[&str], input: &str) -> Result<()> {
        self.execute_git(args, &[0], OUTPUT_LIMIT, Some(input))
            .map(|_| ())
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
        command
            .args(arguments)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE");
        if input.is_none() {
            command.env("GIT_ALLOW_PROTOCOL", "");
        }
        if input.is_some_and(|input| !input.is_empty()) {
            command.stdin(Stdio::piped());
        }
        capture(command, &description, accepted_codes, limit, input, attempt)
    }
}

fn capture(
    mut command: Command,
    action: &str,
    accepted_codes: &[i32],
    limit: usize,
    input: Option<&str>,
    attempt: GitAttempt,
) -> Result<Vec<u8>> {
    let write = input.is_some();
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let error = format!("Could not {action}. {error}");
            attempt.finish(GitOutcome::Failed(error.clone()), &[], false, &[], false);
            return Err(error);
        }
    };
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let (mut bytes, read, status, mut stderr) = std::thread::scope(|scope| {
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
        if write {
            // Let Git finish a mutation even when its diagnostic output reaches the cap.
            let _ = io::copy(&mut stdout, &mut io::sink());
        } else if read.is_err() || bytes.len() > limit {
            let _ = child.kill();
        }
        drop(stdout);
        (bytes, read, child.wait(), stderr.join().unwrap_or_default())
    });
    let stderr_truncated = stderr.len() > STDERR_LIMIT;
    stderr.truncate(STDERR_LIMIT);
    let limited = bytes.len() > limit;
    if write {
        bytes.truncate(limit);
    }
    let exit_status = status.as_ref().ok().map(ToString::to_string);
    let status = if limited && !write {
        Err("Command output exceeded the preview size limit.".into())
    } else {
        read.map_err(|error| format!("Could not read output. {error}"))
            .and_then(|_| {
                status.map_err(|error| format!("Could not wait for the command. {error}"))
            })
    };
    match status {
        Ok(status) => {
            let code = status.code();
            let expected = code.is_some_and(|code| accepted_codes.contains(&code));
            attempt.finish(
                GitOutcome::Exited { code, expected },
                &bytes,
                limited,
                &stderr,
                stderr_truncated,
            );
            if expected {
                Ok(bytes)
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
                &bytes,
                limited,
                &stderr,
                stderr_truncated,
            );
            Err(error)
        }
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

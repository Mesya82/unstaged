use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use super::Repository;

const HISTORY_ENTRIES: usize = 200;
const HISTORY_BYTES: usize = 4 * 1024 * 1024;
const FIELD_BYTES: usize = 16 * 1024;
pub(super) const STDERR_LIMIT: usize = 4096;

#[derive(Clone, Debug, Default)]
pub(crate) struct GitHistory(Arc<Mutex<History>>);

#[derive(Debug, Default)]
struct History {
    entries: VecDeque<Arc<GitEntry>>,
    next_id: u64,
    revision: u64,
}

impl History {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn changed(&mut self, retain: u64) {
        self.revision += 1;
        let mut bytes = self
            .entries
            .iter()
            .map(|entry| entry.bytes())
            .sum::<usize>();
        while self.entries.len() > HISTORY_ENTRIES || bytes > HISTORY_BYTES {
            let index = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.id != retain)
                .min_by_key(|(_, entry)| {
                    (
                        matches!(entry.outcome, GitOutcome::Running),
                        entry.failed(),
                        !entry.background,
                    )
                })
                .map_or(0, |(index, _)| index);
            let evicted = self.entries.remove(index).unwrap();
            bytes -= evicted.bytes();
        }
    }
}

impl GitHistory {
    pub(crate) fn action(&self, label: &'static str, background: bool) -> GitAction {
        let id = self.0.lock().unwrap().next_id();
        GitAction {
            history: self.clone(),
            id,
            label,
            background,
        }
    }

    pub(crate) fn entries(&self) -> Vec<Arc<GitEntry>> {
        self.0.lock().unwrap().entries.iter().cloned().collect()
    }

    pub(crate) fn revision(&self) -> u64 {
        self.0.lock().unwrap().revision
    }

    pub(crate) fn clear(&self) {
        let mut history = self.0.lock().unwrap();
        history.entries.clear();
        history.revision += 1;
    }
}

#[derive(Clone, Debug)]
pub(crate) struct GitAction {
    pub(super) history: GitHistory,
    id: u64,
    label: &'static str,
    background: bool,
}

impl GitAction {
    pub(crate) fn last_attempt_id(&self) -> Option<u64> {
        self.history
            .0
            .lock()
            .unwrap()
            .entries
            .iter()
            .rev()
            .find(|entry| entry.action_id == self.id)
            .map(|entry| entry.id)
    }

    pub(crate) fn failure_id(&self) -> Option<u64> {
        self.history
            .0
            .lock()
            .unwrap()
            .entries
            .iter()
            .rev()
            .find(|entry| entry.action_id == self.id && entry.failed())
            .map(|entry| entry.id)
    }

    pub(crate) fn record_failure(&self, error: &str, location: &str) -> u64 {
        let last_failure = self
            .history
            .0
            .lock()
            .unwrap()
            .entries
            .iter()
            .rev()
            .find(|entry| entry.action_id == self.id)
            .filter(|entry| entry.failed())
            .map(|entry| entry.id);
        last_failure.unwrap_or_else(|| {
            self.insert(location, None, false, GitOutcome::Failed(diagnostic(error)))
        })
    }

    pub(super) fn start(&self, repo: &Repository, args: &[&str], retry: bool) -> GitAttempt {
        let started = Instant::now();
        let subcommand = args.get(super::git::GIT_OPTIONS.len()).copied();
        let label =
            subcommand.map_or_else(|| "git".into(), |arg| format!("git {}", diagnostic(arg)));
        let mut argv = String::from("git");
        for arg in args {
            use std::fmt::Write as _;
            let arg = redact(arg, false);
            if !arg.is_empty()
                && arg
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.=/:@+%".contains(&byte))
            {
                let _ = write!(argv, " {arg}");
            } else {
                let _ = write!(argv, " {arg:?}");
            }
            if argv.len() > FIELD_BYTES {
                argv = bounded(argv);
                break;
            }
        }
        let command = CommandText { label, argv };
        let id = self.insert(&repo.label(), Some(command), retry, GitOutcome::Running);
        GitAttempt {
            history: self.history.clone(),
            id,
            started,
            show_stdout: matches!(subcommand, Some("commit" | "push")),
        }
    }

    fn insert(
        &self,
        location: &str,
        command: Option<CommandText>,
        retry: bool,
        outcome: GitOutcome,
    ) -> u64 {
        let location = diagnostic(location);
        let mut history = self.history.0.lock().unwrap();
        let id = history.next_id();
        history.entries.push_back(Arc::new(GitEntry {
            id,
            action_id: self.id,
            action: self.label,
            background: self.background,
            retry,
            command,
            location,
            started: SystemTime::now(),
            duration: None,
            outcome,
            stdout_bytes: 0,
            stdout_limited: false,
            stdout: None,
            stderr: String::new(),
            stderr_truncated: false,
        }));
        history.changed(id);
        id
    }
}

#[derive(Clone, Debug)]
pub(crate) struct GitEntry {
    pub(crate) id: u64,
    pub(crate) action_id: u64,
    pub(crate) action: &'static str,
    pub(crate) background: bool,
    pub(crate) retry: bool,
    command: Option<CommandText>,
    pub(crate) location: String,
    started: SystemTime,
    duration: Option<Duration>,
    outcome: GitOutcome,
    stdout_bytes: usize,
    stdout_limited: bool,
    stdout: Option<(String, bool)>,
    stderr: String,
    stderr_truncated: bool,
}

#[derive(Clone, Debug)]
struct CommandText {
    label: String,
    argv: String,
}

pub(crate) struct GitLogRanges {
    pub(crate) command: Range<usize>,
    pub(crate) status: Range<usize>,
    pub(crate) details_end: usize,
}

#[derive(Clone, Debug)]
pub(super) enum GitOutcome {
    Running,
    Exited { code: Option<i32>, expected: bool },
    Failed(String),
}

impl GitEntry {
    fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.command.as_ref().map_or(0, |command| {
                command.label.capacity() + command.argv.capacity()
            })
            + self.location.capacity()
            + self.stdout.as_ref().map_or(0, |(text, _)| text.capacity())
            + self.stderr.capacity()
            + match &self.outcome {
                GitOutcome::Failed(message) => message.capacity(),
                _ => 0,
            }
    }

    pub(crate) fn failed(&self) -> bool {
        matches!(
            self.outcome,
            GitOutcome::Failed(_)
                | GitOutcome::Exited {
                    expected: false,
                    ..
                }
        )
    }

    pub(crate) fn context(&self) -> String {
        format!("{} · {}", self.action, self.location)
    }

    pub(crate) fn status(&self) -> String {
        match self.outcome {
            GitOutcome::Running => "Running".into(),
            GitOutcome::Exited { code, expected } => {
                let status =
                    code.map_or_else(|| "Terminated".into(), |code| format!("Exit {code}"));
                if expected && code != Some(0) {
                    format!("{status} (expected)")
                } else {
                    status
                }
            }
            GitOutcome::Failed(_) => "Failed".into(),
        }
    }

    pub(crate) fn write_log(&self, text: &mut String) -> GitLogRanges {
        use std::fmt::Write as _;

        let time = time::OffsetDateTime::from(self.started);
        let _ = write!(
            text,
            "{:02}:{:02}:{:02}.{:03}Z  ",
            time.hour(),
            time.minute(),
            time.second(),
            time.millisecond(),
        );
        let command_start = text.len();
        if self.retry {
            text.push_str("[retry] ");
        }
        text.push_str(
            self.command
                .as_ref()
                .map_or("Git action", |command| &command.label),
        );
        let command = command_start..text.len();
        text.push_str(" · ");
        let status_start = text.len();
        text.push_str(&self.status());
        let status = status_start..text.len();
        if let Some(duration) = self.duration {
            let _ = write!(text, " · {} ms", duration.as_millis());
            if self.stdout_limited {
                let _ = write!(
                    text,
                    " · stdout limit exceeded ({} bytes captured)",
                    self.stdout_bytes
                );
            } else if self.stdout_bytes > 0 && self.stdout.is_none() {
                let _ = write!(
                    text,
                    " · stdout {} bytes (content omitted)",
                    self.stdout_bytes
                );
            }
        }
        if let Some(command) = &self.command {
            let _ = write!(text, "\n  $ {}", command.argv);
        }
        let details_end = text.len();
        if let GitOutcome::Failed(message) = &self.outcome {
            let _ = write!(text, "\n  {message}");
        }
        if let Some((stdout, truncated)) = &self.stdout {
            text.push_str("\n  stdout");
            for line in stdout.lines() {
                let _ = write!(text, "\n  {line}");
            }
            if *truncated {
                text.push_str("\n  [stdout truncated]");
            }
        }
        if self.stdout.is_some() && !self.stderr.is_empty() {
            text.push_str("\n  stderr");
        }
        for line in self.stderr.lines() {
            let _ = write!(text, "\n  {line}");
        }
        if self.stderr_truncated {
            text.push_str("\n  [stderr truncated]");
        }
        GitLogRanges {
            command,
            status,
            details_end,
        }
    }

    #[cfg(test)]
    pub(crate) fn transcript(&self) -> String {
        let mut text = self.context();
        text.push('\n');
        self.write_log(&mut text);
        text
    }
}

pub(super) struct GitAttempt {
    history: GitHistory,
    id: u64,
    started: Instant,
    show_stdout: bool,
}

impl GitAttempt {
    pub(super) fn finish(
        self,
        outcome: GitOutcome,
        stdout: &[u8],
        stdout_limited: bool,
        stderr: &[u8],
        stderr_truncated: bool,
    ) {
        let duration = self.started.elapsed();
        let outcome = match outcome {
            GitOutcome::Failed(message) => GitOutcome::Failed(diagnostic(&message)),
            outcome => outcome,
        };
        let stderr = stderr_excerpt(stderr, stderr_truncated);
        let stdout_excerpt = (self.show_stdout && !stdout.is_empty()).then(|| {
            let truncated = stdout_limited || stdout.len() > STDERR_LIMIT;
            (
                stderr_excerpt(&stdout[..stdout.len().min(STDERR_LIMIT)], truncated),
                truncated,
            )
        });
        let mut history = self.history.0.lock().unwrap();
        if let Some(entry) = history.entries.iter_mut().find(|entry| entry.id == self.id) {
            let entry = Arc::make_mut(entry);
            entry.duration = Some(duration);
            entry.outcome = outcome;
            entry.stdout_bytes = stdout.len();
            entry.stdout_limited = stdout_limited;
            entry.stdout = stdout_excerpt;
            entry.stderr = stderr;
            entry.stderr_truncated = stderr_truncated;
            history.changed(self.id);
        }
    }
}

pub(super) fn stderr_excerpt(stderr: &[u8], truncated: bool) -> String {
    bounded(redact(&String::from_utf8_lossy(stderr), truncated))
}

fn diagnostic(text: &str) -> String {
    bounded(redact(text, false))
}

fn bounded(mut text: String) -> String {
    if text.len() > FIELD_BYTES {
        text.truncate(text.floor_char_boundary(FIELD_BYTES));
        text.push_str("… [truncated]");
        text.shrink_to_fit();
    }
    text
}

fn redact(text: &str, truncated: bool) -> String {
    let mut redacted = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let clipped = truncated && !line.ends_with('\n');
        let lower = line.to_ascii_lowercase();
        let header = lower
            .find("authorization:")
            .map(|index| index + "authorization:".len());
        let mut remaining = header.map_or(line, |end| &line[..end]);
        while let Some((prefix, url)) = remaining.split_once("://") {
            redacted.push_str(prefix);
            redacted.push_str("://");
            let end = url
                .find(|ch: char| ch.is_whitespace() || matches!(ch, '<' | '>' | '"'))
                .unwrap_or(url.len());
            // A query is redacted in full, including any URLs inside it.
            let before_query = url[..end]
                .split_once('?')
                .map_or(&url[..end], |(base, _)| base);
            let end = before_query.find("://").map_or(end, |scheme_end| {
                before_query[..scheme_end]
                    .trim_end_matches(|ch: char| {
                        ch.is_ascii_alphanumeric() || matches!(ch, '.' | '+' | '-')
                    })
                    .len()
            });
            let (url, rest) = url.split_at(end);
            let (url, query) = url
                .split_once('?')
                .map_or((url, false), |(url, _)| (url, true));
            let authority_end = url.find(['/', '#']).unwrap_or(url.len());
            if (clipped || header.is_some())
                && rest.is_empty()
                && authority_end == url.len()
                && !query
            {
                // The missing suffix could contain the separator after the credentials.
                redacted.push_str("[redacted]");
            } else if let Some(userinfo) = url[..authority_end].rfind('@') {
                redacted.push_str("[redacted]@");
                redacted.push_str(&url[userinfo + 1..]);
            } else {
                redacted.push_str(url);
            }
            if query {
                redacted.push_str("?[redacted]");
            }
            remaining = rest;
        }
        redacted.push_str(remaining);
        if header.is_some() {
            redacted.push_str(" [redacted]");
            if line.ends_with('\n') {
                redacted.push('\n');
            }
        }
    }
    redacted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_credentials_from_multiline_and_clipped_diagnostics() {
        let output = diagnostic(concat!(
            "remote: see https://user:url-secret@example.test/project?token=query-secret\n",
            "remote: pRoXy-AuThOrIzAtIoN: Basic header-secret\n",
            "remote: next line\n",
        ));
        assert_eq!(
            output,
            concat!(
                "remote: see https://[redacted]@example.test/project?[redacted]\n",
                "remote: pRoXy-AuThOrIzAtIoN: [redacted]\n",
                "remote: next line\n",
            ),
        );
        assert_eq!(
            stderr_excerpt(b"remote: problem\nhttps://user:partial-secret", true),
            "remote: problem\nhttps://[redacted]",
        );
        assert_eq!(
            stderr_excerpt(
                b"fatal: a filter failed reading https://user:partial-secret",
                true
            ),
            "fatal: a filter failed reading https://[redacted]",
        );
        assert_eq!(
            stderr_excerpt(b"fatal: a filter failed reading the worktree", true),
            "fatal: a filter failed reading the worktree",
        );
    }

    #[test]
    fn redacts_apostrophes_in_credentials_and_all_urls_in_a_token() {
        assert_eq!(
            diagnostic(
                "mirrors: 'https://user:sec'ret@first.test/repo,https://user:second@second.test/repo#ssh://user:third@third.test/repo'"
            ),
            "mirrors: 'https://[redacted]@first.test/repo,https://[redacted]@second.test/repo#ssh://[redacted]@third.test/repo'"
        );
        assert_eq!(
            diagnostic("https://host.test/repo?next=https://host.test/personal-token"),
            "https://host.test/repo?[redacted]"
        );
    }

    #[test]
    fn limits_history_by_count_and_bytes_and_evicts_background_first() {
        let history = GitHistory::default();
        let foreground = history.action("Open folder", false);
        let first = foreground.insert("worktree", None, false, GitOutcome::Running);
        let background = history.action("Prefetch diff", true);
        for _ in 0..HISTORY_ENTRIES {
            background.insert("worktree", None, false, GitOutcome::Running);
        }
        let entries = history.entries();
        assert_eq!(entries.len(), HISTORY_ENTRIES);
        assert_eq!(entries[0].id, first);
        assert!(entries[1].id > first + 2);

        let large = "x".repeat(FIELD_BYTES);
        for _ in 0..HISTORY_ENTRIES {
            let command = CommandText {
                label: "git".into(),
                argv: large.clone(),
            };
            foreground.insert(&large, Some(command), false, GitOutcome::Running);
        }
        let entries = history.entries();
        assert!(entries.len() < HISTORY_ENTRIES);
        assert!(entries.iter().map(|entry| entry.bytes()).sum::<usize>() <= HISTORY_BYTES);
        assert!(entries.iter().all(|entry| !entry.background));
        history.clear();
        assert!(history.entries().is_empty());
    }

    #[test]
    fn retains_background_attempts_and_failures_when_foreground_history_is_full() {
        let history = GitHistory::default();
        let foreground = history.action("Refresh", false);
        for _ in 0..HISTORY_ENTRIES {
            foreground.insert(
                "worktree",
                None,
                false,
                GitOutcome::Exited {
                    code: Some(0),
                    expected: true,
                },
            );
        }
        let prefetch = history.action("Prefetch diff", true);
        let id = prefetch.insert("worktree", None, false, GitOutcome::Running);
        assert!(history.entries().iter().any(|entry| entry.id == id));
        GitAttempt {
            history: history.clone(),
            id,
            started: Instant::now(),
            show_stdout: false,
        }
        .finish(
            GitOutcome::Failed("Could not read the file.".into()),
            &[],
            false,
            &[],
            false,
        );
        assert_eq!(prefetch.failure_id(), Some(id));
        let next = prefetch.insert("worktree", None, false, GitOutcome::Running);
        let entries = history.entries();
        assert_eq!(entries.len(), HISTORY_ENTRIES);
        assert!(entries.iter().any(|entry| entry.id == id && entry.failed()));
        assert!(entries.iter().any(|entry| entry.id == next));
    }
}

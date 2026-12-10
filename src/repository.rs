use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

mod git;
mod host;
mod source;
mod wsl;

const OUTPUT_LIMIT: usize = 5 * 1024 * 1024;
const SOURCE_LIMIT: usize = 2 * 1024 * 1024;
pub(crate) const OUTDATED: &str = "The file changed on disk. Refresh changes to continue.";

pub type Result<T> = std::result::Result<T, String>;
type LanguageRoots = HashMap<(PathBuf, Vec<String>), Option<PathBuf>>;

#[derive(Clone, Debug)]
pub struct Change {
    pub path: String,
    pub untracked: bool,
    pub kind: ChangeKind,
    pub counts: Option<LineCounts>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChangeKind {
    Modified,
    Moved { from: String },
    Removed,
    Added,
    Conflicted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LineCounts {
    pub added: usize,
    pub removed: usize,
}

impl Change {
    pub fn baseline_path(&self) -> &str {
        match &self.kind {
            ChangeKind::Moved { from } => from,
            _ => &self.path,
        }
    }
}

pub use source::FileRevision;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct WorktreeLocation {
    pub(crate) directory: PathBuf,
    pub(crate) distro: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Repository {
    pub(crate) directory: PathBuf,
    pub(crate) distro: Option<String>,
    wsl: Option<Arc<wsl::Transport>>,
    language_roots: Arc<Mutex<LanguageRoots>>,
    base: String,
    pub branch: String,
}

impl Repository {
    pub fn open(directory: PathBuf) -> Result<(Self, Vec<Change>)> {
        let (directory, distro) = host::location(directory)?;
        Self::open_at(WorktreeLocation { directory, distro })
    }

    pub(crate) fn location(&self) -> WorktreeLocation {
        WorktreeLocation {
            directory: self.directory.clone(),
            distro: self.distro.clone(),
        }
    }

    pub(crate) fn open_at(location: WorktreeLocation) -> Result<(Self, Vec<Change>)> {
        let WorktreeLocation { directory, distro } = location;
        let wsl = distro.as_ref().map(|_| Arc::new(wsl::Transport::default()));
        let mut repo = Self {
            directory,
            distro,
            wsl,
            language_roots: Arc::default(),
            base: String::new(),
            branch: String::new(),
        };
        if repo.wsl.is_some() {
            repo.directory = PathBuf::from(repo.line(&["rev-parse", "--show-toplevel"])?);
            return repo.refresh();
        }

        // Porcelain status paths are relative to the worktree root even from a subdirectory.
        let (directory, output) = std::thread::scope(|scope| {
            let directory = scope.spawn(|| repo.line(&["rev-parse", "--show-toplevel"]));
            let output = repo.status_output();
            (directory.join().unwrap(), output)
        });
        repo.directory = PathBuf::from(directory?);
        repo.with_status(&output?)
    }

    pub fn refresh(&self) -> Result<(Self, Vec<Change>)> {
        self.with_status(&self.status_output()?)
    }

    fn status_output(&self) -> Result<Vec<u8>> {
        self.run(
            &[
                "status",
                "--porcelain=v2",
                "-z",
                "--branch",
                "--no-ahead-behind",
                "--no-renames",
                "--untracked-files=all",
            ],
            &[0],
        )
    }

    fn with_status(&self, output: &[u8]) -> Result<(Self, Vec<Change>)> {
        let (head, branch, untracked, conflicts) = git::status(output)?;
        let base = if head == "(initial)" {
            self.line(&["hash-object", "-t", "tree", "--stdin"])?
        } else {
            head.into()
        };

        let mut args = vec!["diff", "--raw", "--numstat", "-z", "-M"];
        args.extend_from_slice(git::DIFF_OPTIONS);
        args.extend_from_slice(&[&base, "--"]);
        let tracked = self.run(&args, &[0])?;
        let mut changes = git::changes(&tracked, &untracked, &conflicts)?;
        for change in changes.iter_mut().filter(|change| change.untracked) {
            change.counts = self.untracked_counts(&change.path);
        }
        Ok((
            Self {
                base,
                branch: branch.into(),
                language_roots: Arc::default(),
                ..self.clone()
            },
            changes,
        ))
    }
}

#[cfg(test)]
mod tests;

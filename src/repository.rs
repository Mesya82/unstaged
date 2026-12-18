use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

mod branches;
mod commit;
mod console;
mod git;
mod history;
mod host;
mod push;
mod remotes;
mod source;
mod stash;
mod stash_write;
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

pub(crate) use branches::{BranchCatalog, BranchHead, BranchOperation, LocalBranch};
pub(crate) use commit::{CommitIndex, ConflictSources, IndexEdit, IndexSide};
pub(crate) use console::{GitAction, GitHistory};
pub(crate) use git::{CommitChanges, GitOperation};
pub(crate) use history::{HISTORY_PAGE_SIZE, HistoryCommit};
pub(crate) use push::{OutgoingCommit, PushPreview};
pub(crate) use remotes::{
    CommitSide, FetchObservation, PullOutcome, PullStage, REMOTE_COMMIT_PAGE_SIZE, RemoteCommit,
    RemoteStatus, UpstreamComparison,
};
pub use source::FileRevision;
pub(crate) use stash::Stash;
pub(crate) use stash_write::StashEdit;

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
    git_history: GitHistory,
    git_action: Option<GitAction>,
    language_roots: Arc<Mutex<LanguageRoots>>,
    base: String,
    pub(crate) head: BranchHead,
}

impl Repository {
    pub fn open(directory: PathBuf, action: Option<GitAction>) -> Result<(Self, Vec<Change>)> {
        let (directory, distro) = host::location(&directory).inspect_err(|error| {
            if let Some(action) = &action {
                action.record_failure(error, &directory.display().to_string());
            }
        })?;
        Self::open_at(WorktreeLocation { directory, distro }, action)
    }

    pub(crate) fn location(&self) -> WorktreeLocation {
        WorktreeLocation {
            directory: self.directory.clone(),
            distro: self.distro.clone(),
        }
    }

    pub(crate) fn open_at(
        location: WorktreeLocation,
        action: Option<GitAction>,
    ) -> Result<(Self, Vec<Change>)> {
        let WorktreeLocation { directory, distro } = location;
        let wsl = distro.as_ref().map(|_| Arc::new(wsl::Transport::default()));
        let git_history = action
            .as_ref()
            .map(|action| action.history.clone())
            .unwrap_or_default();
        let action = action.unwrap_or_else(|| git_history.action("Open folder", false));
        let mut repo = Self {
            directory,
            distro,
            wsl,
            git_history,
            git_action: Some(action.clone()),
            language_roots: Arc::default(),
            base: String::new(),
            head: BranchHead::default(),
        };
        repo.scan_open().inspect_err(|error| {
            action.record_failure(error, &repo.label());
        })
    }

    fn scan_open(&mut self) -> Result<(Self, Vec<Change>)> {
        self.directory = PathBuf::from(self.line(&["rev-parse", "--show-toplevel"])?);
        self.with_status(&self.status_output()?)
    }

    pub fn refresh(&self) -> Result<(Self, Vec<Change>)> {
        let action = self
            .git_action
            .clone()
            .unwrap_or_else(|| self.git_history.action("Refresh", false));
        let repo = self.with_git_action(action.clone());
        repo.status_output()
            .and_then(|output| repo.with_status(&output))
            .inspect_err(|error| {
                action.record_failure(error, &repo.label());
            })
    }

    pub(crate) fn with_git_action(&self, action: GitAction) -> Self {
        Self {
            git_history: action.history.clone(),
            git_action: Some(action),
            ..self.clone()
        }
    }

    fn status_output(&self) -> Result<Vec<u8>> {
        self.status_with_options(&[])
    }

    fn stash_status(&self) -> Result<Vec<u8>> {
        self.status_with_options(&["--ignore-submodules=none"])
    }

    fn status_with_options(&self, options: &[&str]) -> Result<Vec<u8>> {
        let mut args = vec![
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--no-ahead-behind",
            "--no-renames",
            "--untracked-files=all",
        ];
        args.extend_from_slice(options);
        self.run(&args, &[0])
    }

    fn with_status(&self, output: &[u8]) -> Result<(Self, Vec<Change>)> {
        let (head, branch, untracked, conflicts) = git::status(output)?;
        let branch_head = self.branch_head(head, branch)?;
        let base = self.diff_base(head)?;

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
                head: branch_head,
                git_action: None,
                language_roots: Arc::default(),
                ..self.clone()
            },
            changes,
        ))
    }

    fn diff_base(&self, oid: &str) -> Result<String> {
        if oid == "(initial)" {
            self.line(&["hash-object", "-t", "tree", "--stdin"])
        } else {
            Ok(oid.into())
        }
    }
}

#[cfg(test)]
mod tests;

use std::{collections::BTreeSet, path::Path};

use sha2::{Digest as _, Sha256};

use super::{BranchHead, Change, ChangeKind, GitOperation, OUTDATED, Repository, Result, git};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexSide {
    Staged,
    Unstaged,
}

#[derive(Debug)]
pub(crate) struct IndexPatch {
    pub(crate) text: String,
    pub(crate) conflict: Option<ConflictSources>,
}

#[derive(Debug)]
pub(crate) struct ConflictSources {
    pub(crate) working: String,
    pub(crate) ours: String,
    pub(crate) theirs: String,
}

pub(crate) struct CommitIndex {
    pub(crate) head: BranchHead,
    pub(crate) conflicts: usize,
    pub(crate) operation: Option<GitOperation>,
    base: String,
    staged_digest: [u8; 32],
    staged: Vec<Change>,
    unstaged: Vec<Change>,
}

impl CommitIndex {
    pub(crate) fn changes(&self, side: IndexSide) -> &[Change] {
        match side {
            IndexSide::Staged => &self.staged,
            IndexSide::Unstaged => &self.unstaged,
        }
    }
}

pub(crate) enum IndexEdit {
    Files(IndexSide, Vec<Change>),
    Commit(String),
}

impl IndexEdit {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Files(IndexSide::Unstaged, _) => "Stage files",
            Self::Files(IndexSide::Staged, _) => "Unstage files",
            Self::Commit(_) => "Commit",
        }
    }

    pub(crate) fn progress(&self) -> &'static str {
        match self {
            Self::Files(IndexSide::Unstaged, _) => "Staging files…",
            Self::Files(IndexSide::Staged, _) => "Unstaging files…",
            Self::Commit(_) => "Committing…",
        }
    }
}

impl Repository {
    pub(crate) fn commit_index(&self) -> Result<CommitIndex> {
        let status = self.status_output()?;
        let (oid, branch, untracked, conflicts) = git::status(&status)?;
        let head = self.branch_head(oid, branch)?;
        let base = self.diff_base(oid)?;
        let staged = self.index_diff(IndexSide::Staged, &base)?;
        let staged_digest = Sha256::digest(&staged).into();
        let staged = git::changes(&staged, &[], &[])?;
        let unstaged = self.index_diff(IndexSide::Unstaged, &base)?;
        let mut unstaged = git::changes(&unstaged, &untracked, &conflicts)?;
        for change in unstaged.iter_mut().filter(|change| change.untracked) {
            change.counts = self.untracked_counts(&change.path);
        }
        Ok(CommitIndex {
            head,
            conflicts: conflicts.len(),
            operation: self.operation()?,
            base,
            staged_digest,
            staged,
            unstaged,
        })
    }

    fn index_diff(&self, side: IndexSide, base: &str) -> Result<Vec<u8>> {
        let mut args = vec![
            "diff",
            "--raw",
            "--numstat",
            "--no-abbrev",
            "-z",
            "-M",
            "--ita-invisible-in-index",
            "--diff-filter=ADMRT",
        ];
        args.extend_from_slice(git::DIFF_OPTIONS);
        if side == IndexSide::Staged {
            args.extend_from_slice(&["--cached", base]);
        }
        args.push("--");
        self.run(&args, &[0])
    }

    pub(crate) fn index_patch(
        &self,
        index: &CommitIndex,
        side: IndexSide,
        change: &Change,
    ) -> Result<IndexPatch> {
        if change.kind == ChangeKind::Conflicted {
            return self.conflict_patch(&change.path);
        }
        let verify_index = || -> Result<()> {
            let actual: [u8; 32] =
                Sha256::digest(self.index_diff(IndexSide::Staged, &index.base)?).into();
            if actual != index.staged_digest {
                return Err(OUTDATED.into());
            }
            Ok(())
        };
        let revisions = || -> Result<_> {
            if side == IndexSide::Staged {
                return Ok(None);
            }
            let revision = self.file_revision(Path::new(&change.path))?;
            let from = (change.path != change.baseline_path())
                .then(|| self.file_revision(Path::new(change.baseline_path())))
                .transpose()?;
            Ok(Some((revision, from)))
        };
        verify_index()?;
        let revision = revisions()?;
        let staged = ["--ita-invisible-in-index", "--cached", &index.base];
        let comparison = if side == IndexSide::Staged {
            &staged[..]
        } else {
            &staged[..1]
        };
        let patch = self.patch_between(change, comparison)?;
        if revisions()? != revision {
            return Err(OUTDATED.into());
        }
        verify_index()?;
        Ok(IndexPatch {
            text: patch,
            conflict: None,
        })
    }

    pub(crate) fn edit_index(
        &self,
        expected: &CommitIndex,
        edit: IndexEdit,
    ) -> Result<Option<String>> {
        let directory = crate::app_data::data_directory("git")?;
        self.edit_index_with_lock_directory(expected, edit, &directory)
    }

    pub(super) fn edit_index_with_lock_directory(
        &self,
        expected: &CommitIndex,
        edit: IndexEdit,
        directory: &Path,
    ) -> Result<Option<String>> {
        let _lock = self.lock_git_writes(directory)?;
        let actual = self.commit_index()?;
        if expected.head != actual.head || expected.staged_digest != actual.staged_digest {
            return Err(
                "HEAD or the index changed. Review the refreshed changes and try again.".into(),
            );
        }

        let (side, changes) = match edit {
            IndexEdit::Files(side, changes) => (side, changes),
            IndexEdit::Commit(message) => {
                if actual.operation.is_some() {
                    return Err("Finish the merge or rebase in Git before committing.".into());
                }
                if actual.conflicts != 0 || actual.staged.is_empty() {
                    return Err("Resolve all conflicts and stage the files to commit first.".into());
                }
                if message.trim().is_empty() || message.contains('\0') {
                    return Err("Enter a valid commit message.".into());
                }
                self.write_git_input(&["commit", "--file=-"], &message)?;
                return Ok(self.line(&["rev-parse", "--verify", "HEAD"]).ok());
            }
        };
        let current = actual.changes(side);
        let mut paths = BTreeSet::new();
        let mut removes = BTreeSet::new();
        for change in &changes {
            let valid = current
                .binary_search_by(|actual| actual.path.cmp(&change.path))
                .is_ok_and(|row| {
                    current[row].kind == change.kind && current[row].untracked == change.untracked
                });
            if !valid || change.kind == ChangeKind::Conflicted {
                return Err("A selected change is no longer available. Review the refreshed file list and try again.".into());
            }
            if matches!(
                (side, &change.kind),
                (IndexSide::Unstaged, ChangeKind::Removed) | (IndexSide::Staged, ChangeKind::Added)
            ) {
                // A directory can now occupy this path. Remove the exact index entry.
                removes.insert(change.path.as_str());
            } else {
                paths.insert(change.path.as_str());
                paths.insert(change.baseline_path());
            }
        }
        if !removes.is_empty() {
            self.write_git_input(
                &["update-index", "--force-remove", "--stdin"],
                &path_list(removes),
            )?;
        }
        if !paths.is_empty() {
            let input = path_list(paths);
            match side {
                IndexSide::Unstaged => {
                    self.write_git_input(&["add", "-A", "--pathspec-from-file=-"], &input)?
                }
                IndexSide::Staged => self.write_git_input(
                    &[
                        "restore",
                        "--staged",
                        "--source",
                        &actual.base,
                        "--pathspec-from-file=-",
                    ],
                    &input,
                )?,
            }
        }
        Ok(None)
    }
}

fn path_list(paths: BTreeSet<&str>) -> String {
    let mut list = String::new();
    for path in paths {
        list.push('"');
        for character in path.chars() {
            match character {
                '"' => list.push_str("\\\""),
                '\\' => list.push_str("\\\\"),
                '\n' => list.push_str("\\n"),
                '\r' => list.push_str("\\r"),
                _ => list.push(character),
            }
        }
        list.push_str("\"\n");
    }
    list
}

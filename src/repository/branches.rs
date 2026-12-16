use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
};

use sha2::{Digest as _, Sha256};

use super::{GitAction, Repository, Result, WorktreeLocation, git};

const LOCAL: &str = "refs/heads/";
const REMOTE: &str = "refs/remotes/";
const SWITCH: &[&str] = &[
    "switch",
    "--no-guess",
    "--no-overwrite-ignore",
    "--no-recurse-submodules",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BranchHead {
    oid: String,
    name: Option<String>,
}

impl BranchHead {
    pub(crate) fn label(&self) -> String {
        match &self.name {
            Some(name) if self.is_unborn() => format!("{name} · Unborn"),
            Some(name) => name.clone(),
            None => format!(
                "Detached HEAD · {}",
                self.oid.get(..12).unwrap_or(&self.oid)
            ),
        }
    }

    pub(crate) fn is_current(&self, branch: &LocalBranch) -> bool {
        self.name.as_deref() == Some(branch.name.as_str())
    }

    pub(crate) fn is_unborn(&self) -> bool {
        self.oid == "(initial)"
    }

    pub(super) fn matches(&self, branch: Option<&str>, tip: Option<&str>) -> bool {
        self.name.as_deref() == branch && tip.unwrap_or("(initial)") == self.oid
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalBranch {
    pub(crate) name: String,
    pub(crate) tip: String,
    pub(crate) upstream: Option<String>,
    pub(crate) other_worktrees: Vec<WorktreeLocation>,
}

#[derive(Debug)]
pub(crate) struct BranchCatalog {
    pub(crate) switch_blocked: bool,
    pub(crate) head: BranchHead,
    pub(crate) locals: Vec<LocalBranch>,
    pub(crate) remotes: Vec<RemoteBranch>,
    refs: BTreeMap<String, String>,
    symbolic_refs: HashSet<String>,
}

#[derive(Debug)]
pub(crate) struct RemoteBranch {
    pub(crate) reference: String,
    pub(crate) local_name: String,
}

impl RemoteBranch {
    pub(crate) fn label(&self) -> &str {
        self.reference
            .strip_prefix(REMOTE)
            .unwrap_or(&self.reference)
    }
}

impl BranchCatalog {
    pub(crate) fn starting_refs(&self) -> impl Iterator<Item = &str> {
        self.refs
            .keys()
            .filter(|name| !self.symbolic_refs.contains(*name))
            .map(String::as_str)
    }

    fn starting_tip(&self, reference: &str) -> Option<&String> {
        self.refs
            .get(reference)
            .filter(|_| !self.symbolic_refs.contains(reference))
    }

    pub(crate) fn delete_comparison<'a>(&self, branch: &'a LocalBranch) -> &'a str {
        branch
            .upstream
            .as_deref()
            .filter(|name| self.refs.contains_key(*name))
            .unwrap_or("HEAD")
    }
}

pub(crate) enum BranchOperation {
    Switch(LocalBranch),
    Create {
        name: String,
        start: String,
        switch: bool,
    },
    Delete(LocalBranch),
}

impl BranchOperation {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Switch(_) => "Switch branch",
            Self::Create { switch: false, .. } => "Create branch",
            Self::Create { switch: true, .. } => "Create and switch",
            Self::Delete(_) => "Delete branch",
        }
    }

    pub(crate) fn progress(&self) -> &'static str {
        match self {
            Self::Switch(_) => "Switching branch…",
            Self::Create { switch: false, .. } => "Creating branch…",
            Self::Create { switch: true, .. } => "Creating and switching branch…",
            Self::Delete(_) => "Deleting branch…",
        }
    }
}

impl Repository {
    pub(super) fn branch_head(&self, oid: &str, name: &str) -> Result<BranchHead> {
        let detached = name == "(detached)"
            && self
                .run(&["symbolic-ref", "--quiet", "HEAD"], &[0, 1])?
                .is_empty();
        Ok(BranchHead {
            oid: oid.into(),
            name: (!detached).then(|| name.to_owned()),
        })
    }

    pub(crate) fn branches(&self, action: GitAction) -> Result<BranchCatalog> {
        let repo = self.with_git_action(action.clone());
        repo.branch_catalog().inspect_err(|error| {
            action.record_failure(error, &repo.label());
        })
    }

    fn branch_catalog(&self) -> Result<BranchCatalog> {
        let status = self.run(
            &[
                "status",
                "--porcelain=v2",
                "-z",
                "--branch",
                "--no-ahead-behind",
                "--no-renames",
                "--untracked-files=no",
            ],
            &[0],
        )?;
        let (oid, name, _, conflicts) = git::status(&status)?;
        let head = self.branch_head(oid, name)?;
        let worktrees = self.run(&["worktree", "list", "--porcelain", "-z"], &[0])?;
        let mut elsewhere = self.linked_branches(&worktrees)?;
        let output = self.run(
            &[
                "for-each-ref",
                "--sort=refname",
                "--format=%(refname)%00%(objectname)%00%(upstream)%00%(symref)",
            ],
            &[0],
        )?;
        let output =
            std::str::from_utf8(&output).map_err(|_| "Git returned a non-UTF-8 ref name.")?;
        let mut refs = BTreeMap::new();
        let mut symbolic_refs = HashSet::new();
        let mut locals = Vec::new();
        let mut remotes = Vec::new();
        let remote_names = self.line(&["remote"])?;
        for row in output.lines() {
            let mut fields = row.split('\0');
            let name = fields.next().ok_or("Missing Git ref name.")?;
            let tip = fields.next().ok_or("Missing Git ref tip.")?;
            let upstream = fields.next().ok_or("Missing Git upstream.")?;
            let symbolic = fields.next().ok_or("Missing Git symbolic ref target.")?;
            refs.insert(name.to_owned(), tip.to_owned());
            if !symbolic.is_empty() {
                symbolic_refs.insert(name.to_owned());
            }
            if let Some(name) = name.strip_prefix(LOCAL) {
                locals.push(LocalBranch {
                    name: name.into(),
                    tip: tip.into(),
                    upstream: (!upstream.is_empty()).then(|| upstream.into()),
                    other_worktrees: elsewhere.remove(name).unwrap_or_default(),
                });
            }
            if let Some(path) = name.strip_prefix(REMOTE).filter(|_| symbolic.is_empty()) {
                let local_name = remote_names
                    .lines()
                    .filter_map(|remote| path.strip_prefix(remote)?.strip_prefix('/'))
                    .min_by_key(|suffix| suffix.len())
                    .or_else(|| path.split_once('/').map(|(_, suffix)| suffix));
                if let Some(local_name) = local_name {
                    remotes.push(RemoteBranch {
                        reference: name.into(),
                        local_name: local_name.into(),
                    });
                }
            }
        }
        Ok(BranchCatalog {
            switch_blocked: !conflicts.is_empty() || self.operation()?.is_some(),
            head,
            locals,
            remotes,
            refs,
            symbolic_refs,
        })
    }

    fn linked_branches(&self, bytes: &[u8]) -> Result<HashMap<String, Vec<WorktreeLocation>>> {
        let text =
            std::str::from_utf8(bytes).map_err(|_| "Git returned a non-UTF-8 worktree path.")?;
        let mut branches = HashMap::<_, Vec<_>>::new();
        for fields in text.split("\0\0") {
            let mut fields = fields.split('\0');
            let Some(path) = fields
                .next()
                .and_then(|field| field.strip_prefix("worktree "))
            else {
                continue;
            };
            let directory = PathBuf::from(path);
            if directory == self.directory {
                continue;
            }
            if let Some(branch) = fields.find_map(|field| field.strip_prefix("branch refs/heads/"))
            {
                branches
                    .entry(branch.into())
                    .or_default()
                    .push(WorktreeLocation {
                        directory,
                        distro: self.distro.clone(),
                    });
            }
        }
        Ok(branches)
    }

    pub(crate) fn change_branch(
        &self,
        expected: &BranchCatalog,
        operation: BranchOperation,
    ) -> Result<()> {
        let directory = crate::app_data::data_directory("git")?;
        self.change_branch_with_lock_directory(expected, operation, &directory)
    }

    pub(super) fn change_branch_with_lock_directory(
        &self,
        expected: &BranchCatalog,
        operation: BranchOperation,
        directory: &Path,
    ) -> Result<()> {
        let _lock = self.lock_git_writes(directory)?;
        let actual = self.branch_catalog()?;
        if expected.head != actual.head {
            return Err(
                "HEAD changed since the branch picker opened. Reopen it and try again.".into(),
            );
        }

        if actual.switch_blocked
            && matches!(
                operation,
                BranchOperation::Switch(_) | BranchOperation::Create { switch: true, .. }
            )
        {
            return Err(
                "Resolve conflicts and finish the current Git operation before switching branches."
                    .into(),
            );
        }

        match operation {
            BranchOperation::Switch(branch) => {
                if !actual
                    .locals
                    .iter()
                    .any(|current| current.name == branch.name && current.tip == branch.tip)
                {
                    return Err(
                        "The branch changed since the picker opened. Reopen it and try again."
                            .into(),
                    );
                }
                self.write_git(&[SWITCH, &["--", &branch.name]].concat())
            }
            BranchOperation::Create {
                name,
                start,
                switch,
            } => {
                if self.line(&["check-ref-format", "--branch", &name])? != name {
                    return Err("Enter a literal branch name.".into());
                }
                if start != "HEAD"
                    && !expected
                        .starting_tip(&start)
                        .is_some_and(|tip| actual.starting_tip(&start) == Some(tip))
                {
                    return Err("The starting ref changed since the picker opened. Reopen it and try again.".into());
                }
                let tracking = if start.starts_with(REMOTE) {
                    "--track=direct"
                } else {
                    "--no-track"
                };
                if switch {
                    self.write_git(&[SWITCH, &[tracking, "-c", &name, "--", &start]].concat())
                } else {
                    self.write_git(&["branch", tracking, "--", &name, &start])
                }
            }
            BranchOperation::Delete(branch) => {
                if !actual.locals.iter().any(|current| {
                    current.name == branch.name
                        && current.tip == branch.tip
                        && current.upstream == branch.upstream
                        && actual.delete_comparison(current) == expected.delete_comparison(&branch)
                }) {
                    return Err("The branch changed since deletion was requested. Reopen the picker and confirm again.".into());
                }
                self.write_git(&["branch", "-d", "--", &branch.name])
            }
        }
    }

    pub(super) fn lock_git_writes(&self, directory: &Path) -> Result<File> {
        let common = self.line(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        let common = if cfg!(windows) && self.distro.is_none() {
            common.to_lowercase()
        } else {
            common
        };
        let key = format!(
            "{:x}",
            Sha256::digest(format!("{:?}\0{common}", self.distro))
        );
        let lock = (|| {
            fs::create_dir_all(directory)?;
            let lock = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(directory.join(key))?;
            lock.lock()?;
            Ok::<_, std::io::Error>(lock)
        })();
        lock.map_err(|error| format!("Could not lock Git writes. {error}"))
    }
}

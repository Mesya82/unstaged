use std::{collections::BTreeSet, fmt::Write as _, path::Path};

use sha2::{Digest as _, Sha256};

use super::{Repository, Result, git::DIFF_OPTIONS};

mod checkout;
#[cfg(test)]
mod tests;

const HEADS: &str = "refs/heads/";
const TRACKING: &str = "refs/remotes/";
const FETCH: &[&str] = &[
    "fetch",
    "--no-tags",
    "--no-prune",
    "--no-prune-tags",
    "--no-recurse-submodules",
    "--no-auto-maintenance",
    "--no-write-commit-graph",
    "--no-write-fetch-head",
    "--refmap=",
];
const OPERATION_MARKERS: &[&str] = &[
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "rebase-apply",
    "rebase-merge",
    "sequencer",
    "BISECT_LOG",
];
const BRANCH_CHANGED: &str = "The current branch or upstream changed. Reopen Pull and try again.";
pub(crate) const REMOTE_COMMIT_PAGE_SIZE: usize = 50;

#[derive(Clone, Debug)]
pub(crate) struct RemoteStatus {
    pub(crate) branch: Option<String>,
    pub(crate) remotes: Vec<String>,
    pub(crate) upstream: Option<Upstream>,
    pub(crate) comparison: Option<UpstreamComparison>,
    pub(crate) push_ahead: Option<usize>,
    pub(crate) pull_blocked: Option<String>,
    pub(crate) dirty: bool,
    pub(crate) head_changed: bool,
    tip: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Upstream {
    pub(crate) label: String,
    pub(crate) remote: Option<String>,
    source: String,
    reference: Option<String>,
    endpoint: Option<[u8; 32]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct UpstreamComparison {
    pub(crate) branch: String,
    pub(crate) upstream: String,
    pub(crate) ahead: usize,
    pub(crate) behind: usize,
    local_tip: String,
    upstream_tip: String,
}

#[derive(Clone, Debug)]
pub(crate) struct RemoteCommit {
    pub(crate) id: String,
    pub(crate) subject: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CommitSide {
    Outgoing,
    Incoming,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PullStage {
    Fetching,
    FastForwarding,
}

#[derive(Debug)]
pub(crate) enum PullOutcome {
    Updated { commits: usize },
    UpToDate,
    Ahead { commits: usize },
    Diverged(UpstreamComparison),
}

pub(crate) struct PullReport {
    pub(crate) fetched: Option<FetchObservation>,
    pub(crate) refresh: bool,
    pub(crate) result: Result<PullOutcome>,
}

struct WorktreeBlock {
    reason: String,
    dirty: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct FetchObservation {
    remote: String,
    endpoint: [u8; 32],
    scope: FetchScope,
}

#[derive(Clone, Debug)]
enum FetchScope {
    Tracking {
        specs: Vec<String>,
        refs: Vec<FetchedRef>,
    },
    Upstream {
        source: Upstream,
        tip: String,
    },
}

#[derive(Clone, Debug)]
struct FetchedRef {
    destination: String,
    old: String,
    new: String,
}

impl RemoteStatus {
    pub(crate) fn matches_fetch(&self, observation: &FetchObservation) -> bool {
        let Some(upstream) = &self.upstream else {
            return false;
        };
        if self.head_changed
            || upstream.remote.as_deref() != Some(&observation.remote)
            || upstream.endpoint != Some(observation.endpoint)
        {
            return false;
        }
        let tip = self
            .comparison
            .as_ref()
            .map(|counts| counts.upstream_tip.as_str());
        match &observation.scope {
            FetchScope::Tracking { specs, refs } => {
                let (Some(reference), Some(tip)) = (&upstream.reference, tip) else {
                    return false;
                };
                refspec_observes(specs, &upstream.source, reference)
                    && refs
                        .iter()
                        .any(|row| row.destination == *reference && row.new == tip)
            }
            FetchScope::Upstream {
                source,
                tip: fetched_tip,
            } => source == upstream && (source.reference.is_none() || tip == Some(fetched_tip)),
        }
    }
}

impl Repository {
    pub(crate) fn remote_status(&self) -> Result<RemoteStatus> {
        let remotes = self.remote_names()?;
        let (branch, tip, upstream) = self.sync_source(&remotes)?;
        let head_changed = !self.head.matches(branch.as_deref(), tip.as_deref());
        let mut dirty = false;
        let (comparison, pull_blocked) = match (&branch, &tip, &upstream) {
            (None, _, _) => (None, Some("Switch to a local branch to pull.".into())),
            (Some(_), None, _) => (
                None,
                Some("Create a commit on this branch before pulling.".into()),
            ),
            (Some(branch), Some(_), None) => (
                None,
                Some(format!(
                    "{branch} has no upstream. Configure tracking in Git, then refresh."
                )),
            ),
            (Some(branch), Some(tip), Some(upstream)) => {
                let comparison = match upstream.reference.as_deref() {
                    Some(reference) => self
                        .commit_at(reference)?
                        .map(|target| self.compare_tips(branch, &upstream.label, tip, &target))
                        .transpose()?,
                    None => None,
                };
                let reason = match upstream.unavailable() {
                    Some(reason) => Some(reason),
                    None => self.pull_worktree_block()?.map(|block| {
                        dirty = block.dirty;
                        block.reason
                    }),
                };
                (comparison, reason)
            }
        };
        let push_ahead = comparison.as_ref().and_then(|counts| {
            let upstream = upstream.as_ref()?;
            let remote = upstream.remote.as_deref()?;
            let index = self
                .push_remote_index(&counts.branch, &remotes, remote)
                .ok()?;
            if remotes.get(index)? != remote || !upstream.source.starts_with(HEADS) {
                return None;
            }
            let specs = self.config_values(&format!("remote.{remote}.fetch")).ok()?;
            let reference = super::push::tracking_ref(&specs, &upstream.source)?;
            if upstream.reference.as_ref()? != &reference {
                return None;
            }
            let url = self.push_url(remote).ok()?;
            (upstream.endpoint == Some(Sha256::digest(url.as_bytes()).into()))
                .then_some(counts.ahead)
        });
        Ok(RemoteStatus {
            push_ahead,
            branch,
            remotes,
            upstream,
            comparison,
            pull_blocked,
            dirty,
            head_changed,
            tip,
        })
    }

    pub(crate) fn fetch_remote(&self, remote: &str) -> Result<FetchObservation> {
        self.fetch_with_lock_directory(remote, &crate::app_data::data_directory("git")?)
    }

    fn fetch_with_lock_directory(&self, remote: &str, locks: &Path) -> Result<FetchObservation> {
        let _lock = self.lock_git_writes(locks)?;
        if !self.remote_names()?.iter().any(|name| name == remote) {
            return Err("Choose a configured remote to fetch.".into());
        }
        let specs = self.run(
            &[
                "config",
                "--null",
                "--get-all",
                &format!("remote.{remote}.fetch"),
            ],
            &[0, 1],
        )?;
        let specs =
            std::str::from_utf8(&specs).map_err(|_| "Git returned a non-UTF-8 fetch refspec.")?;
        let mut specs = specs.split_terminator('\0').collect::<Vec<_>>();
        if specs.is_empty() {
            specs.push("HEAD");
        }
        if specs
            .iter()
            .filter_map(|spec| spec.split_once(':'))
            .any(|(_, target)| !target.is_empty() && !target.starts_with(TRACKING))
        {
            return Err("This remote’s fetch refspec can update refs outside remote-tracking branches. Review its Git configuration before fetching.".into());
        }
        let endpoint = self.remote_endpoint(remote)?;
        let receipt = self.fetch_receipt(remote, &endpoint, &specs)?;
        self.install_tracking_refs(&receipt)?;
        Ok(FetchObservation {
            remote: remote.to_owned(),
            endpoint,
            scope: FetchScope::Tracking {
                specs: specs.into_iter().map(str::to_owned).collect(),
                refs: receipt,
            },
        })
    }

    pub(crate) fn pull_upstream(
        &self,
        expected: &RemoteStatus,
        on_progress: impl FnMut(PullStage),
    ) -> PullReport {
        match crate::app_data::data_directory("git") {
            Ok(locks) => self.pull_with_lock_directory(expected, &locks, on_progress),
            Err(error) => PullReport {
                fetched: None,
                refresh: false,
                result: Err(error),
            },
        }
    }

    fn pull_with_lock_directory(
        &self,
        expected: &RemoteStatus,
        locks: &Path,
        mut on_progress: impl FnMut(PullStage),
    ) -> PullReport {
        let mut fetched = None;
        let mut refresh = false;
        let result = (|| {
            let _lock = self.lock_git_writes(locks)?;
            let branch = expected
                .branch
                .as_deref()
                .ok_or("Switch to a local branch to pull.")?;
            let tip = expected
                .tip
                .as_deref()
                .ok_or("Create a commit on this branch before pulling.")?;
            let upstream = expected.upstream.as_ref().ok_or_else(|| {
                format!("{branch} has no upstream. Configure tracking in Git, then refresh.")
            })?;
            if expected.head_changed || !self.head.matches(Some(branch), Some(tip)) {
                return Err("The current branch changed. Refresh Changes before pulling.".into());
            }
            self.require_pull_source(branch, tip, upstream)?;
            if let Some(reason) = upstream.unavailable() {
                return Err(reason);
            }
            self.require_clean_worktree(&mut refresh)?;

            let target = if let Some(remote) = &upstream.remote {
                let endpoint = upstream.endpoint.as_ref().expect("available remote");
                self.run(
                    &["check-ref-format", "--allow-onelevel", &upstream.source],
                    &[0],
                )?;
                let spec = match &upstream.reference {
                    Some(reference) => format!("+{}:{reference}", upstream.source),
                    None => upstream.source.clone(),
                };
                on_progress(PullStage::Fetching);
                let receipt = self.fetch_receipt(remote, endpoint, &[&spec])?;
                let id = fetched_tip(
                    &receipt,
                    upstream.reference.as_deref().unwrap_or("FETCH_HEAD"),
                )?;
                let target = self.commit_at(id)?.ok_or_else(|| {
                    format!(
                        "Upstream {} does not point to an available commit.",
                        upstream.label
                    )
                })?;
                self.install_tracking_refs(&receipt)?;
                fetched = Some(FetchObservation {
                    remote: remote.clone(),
                    endpoint: *endpoint,
                    scope: FetchScope::Upstream {
                        source: upstream.clone(),
                        tip: target.clone(),
                    },
                });
                target
            } else {
                let reference = upstream
                    .reference
                    .as_deref()
                    .ok_or("The upstream ref is unavailable.")?;
                self.commit_at(reference)?
                    .ok_or_else(|| format!("Upstream {} is unavailable.", upstream.label))?
            };

            let comparison = self.compare_tips(branch, &upstream.label, tip, &target)?;
            if comparison.ahead == 0 && comparison.behind > 0 {
                on_progress(PullStage::FastForwarding);
                self.require_checkout_objects(tip, &target)?;
            }
            self.require_pull_target(branch, tip, upstream, &target)?;
            self.require_clean_worktree(&mut refresh)?;
            match (comparison.ahead, comparison.behind) {
                (0, 0) => Ok(PullOutcome::UpToDate),
                (commits, 0) => Ok(PullOutcome::Ahead { commits }),
                (0, commits) => {
                    refresh = true;
                    self.fast_forward_checked_out(branch, tip, &target, upstream)?;
                    Ok(PullOutcome::Updated { commits })
                }
                _ => Ok(PullOutcome::Diverged(comparison)),
            }
        })();
        PullReport {
            fetched,
            refresh,
            result,
        }
    }

    pub(crate) fn remote_commits(
        &self,
        comparison: &UpstreamComparison,
        side: CommitSide,
        offset: usize,
    ) -> Result<Vec<RemoteCommit>> {
        let (from, to) = match side {
            CommitSide::Outgoing => (&comparison.upstream_tip, &comparison.local_tip),
            CommitSide::Incoming => (&comparison.local_tip, &comparison.upstream_tip),
        };
        let range = format!("{from}..{to}");
        let skip = format!("--skip={offset}");
        let limit = format!("--max-count={REMOTE_COMMIT_PAGE_SIZE}");
        let output = self.run(
            &[
                "log",
                "-z",
                "--no-show-signature",
                "--format=%H%x00%s",
                &skip,
                &limit,
                &range,
                "--",
            ],
            &[0],
        )?;
        let text = String::from_utf8_lossy(&output);
        let mut fields = text.split_terminator('\0');
        let mut commits = Vec::new();
        while let Some(id) = fields.next() {
            if !valid_oid(id) {
                return Err("Git returned an invalid commit ID.".into());
            }
            let subject = fields.next().ok_or("Git returned an incomplete commit.")?;
            commits.push(RemoteCommit {
                id: id.into(),
                subject: subject.into(),
            });
        }
        Ok(commits)
    }

    pub(crate) fn remote_names(&self) -> Result<Vec<String>> {
        Ok(self.line(&["remote"])?.lines().map(str::to_owned).collect())
    }

    fn sync_source(
        &self,
        remotes: &[String],
    ) -> Result<(Option<String>, Option<String>, Option<Upstream>)> {
        let reference = self.run(&["symbolic-ref", "--quiet", "HEAD"], &[0, 1])?;
        let reference = std::str::from_utf8(git_line(&reference))
            .map_err(|_| "The current branch name is not UTF-8.")?;
        let Some(branch) = reference.strip_prefix(HEADS) else {
            return Ok((None, self.commit_at("HEAD")?, None));
        };
        let tip = self.commit_at(reference)?;
        let upstream = self.read_upstream(branch, reference, remotes)?;
        Ok((Some(branch.to_owned()), tip, upstream))
    }

    fn read_upstream(
        &self,
        branch: &str,
        branch_ref: &str,
        remotes: &[String],
    ) -> Result<Option<Upstream>> {
        let config = format!("branch.{branch}");
        let remote = self.config_values(&format!("{config}.remote"))?.pop();
        let source = self
            .config_values(&format!("{config}.merge"))?
            .into_iter()
            .next();
        let (Some(remote), Some(source)) = (
            remote.filter(|value| !value.is_empty()),
            source.filter(|value| !value.is_empty()),
        ) else {
            return Ok(None);
        };
        let source_label = source.strip_prefix(HEADS).unwrap_or(&source);
        let label = if remote == "." {
            source_label.to_owned()
        } else {
            format!("{remote}/{source_label}")
        };
        let endpoint = if remote != "." && remotes.contains(&remote) {
            Some(self.remote_endpoint(&remote)?)
        } else {
            None
        };
        let fields = self.line(&[
            "for-each-ref",
            "--format=%(refname)%00%(upstream)",
            "--",
            branch_ref,
        ])?;
        let reference = fields
            .lines()
            .filter_map(|row| row.split_once('\0'))
            .find_map(|(name, reference)| {
                (name == branch_ref && !reference.is_empty()).then(|| reference.to_owned())
            });
        Ok(Some(Upstream {
            label,
            reference: reference.or_else(|| (remote == ".").then(|| source.clone())),
            remote: (remote != ".").then_some(remote),
            source,
            endpoint,
        }))
    }

    fn config_values(&self, key: &str) -> Result<Vec<String>> {
        let output = self.run(&["config", "--null", "--get-all", key], &[0, 1])?;
        let output = std::str::from_utf8(&output)
            .map_err(|_| "Git returned non-UTF-8 tracking configuration.")?;
        Ok(output.split_terminator('\0').map(str::to_owned).collect())
    }

    fn remote_endpoint(&self, remote: &str) -> Result<[u8; 32]> {
        let url = self.run(&["remote", "get-url", "--", remote], &[0])?;
        let url = url.strip_suffix(b"\n").unwrap_or(&url);
        Ok(Sha256::digest(url).into())
    }

    fn fetch_receipt(
        &self,
        remote: &str,
        endpoint: &[u8; 32],
        specs: &[&str],
    ) -> Result<Vec<FetchedRef>> {
        let require_endpoint = || {
            if &self.remote_endpoint(remote)? != endpoint {
                return Err(format!(
                    "The {remote} remote URL changed. Try fetching again."
                ));
            }
            Ok(())
        };
        require_endpoint()?;
        // Let Git resolve the refspecs and apply its force rules without writing any refs.
        let output = self.run(
            &[
                FETCH,
                &["--dry-run", "--porcelain", "--verbose", "--", remote],
                specs,
            ]
            .concat(),
            &[0],
        )?;
        let receipt = parse_fetch_receipt(&output)?;
        let missing = self.missing_fetched_objects(&receipt)?;
        require_endpoint()?;
        if !missing.is_empty() {
            // Some transports may leave object transfer to a fetch with no destination refs.
            self.write_git_input(&[FETCH, &["--stdin", "--", remote]].concat(), &missing)?;
            require_endpoint()?;
        }
        Ok(receipt)
    }

    fn missing_fetched_objects(&self, receipt: &[FetchedRef]) -> Result<String> {
        let objects = receipt
            .iter()
            .map(|row| row.new.as_str())
            .collect::<BTreeSet<_>>();
        if objects.is_empty() {
            return Ok(String::new());
        }
        let mut input = String::new();
        for id in &objects {
            writeln!(input, "{id}").unwrap();
        }
        let checked =
            self.git_input_output(&["cat-file", "--batch-check=%(objecttype)"], &input)?;
        let checked = std::str::from_utf8(&checked)
            .map_err(|_| "Git returned invalid fetched object types.")?;
        let mut missing = String::new();
        let mut lines = checked.lines();
        for id in objects {
            match lines.next() {
                Some("commit" | "tag" | "tree" | "blob") => {}
                Some(line) if line.strip_suffix(" missing") == Some(id) => {
                    writeln!(missing, "{id}").unwrap();
                }
                _ => return Err("Git did not identify all fetched objects.".into()),
            }
        }
        if lines.next().is_some() {
            return Err("Git returned unexpected fetched objects.".into());
        }
        Ok(missing)
    }

    fn install_tracking_refs(&self, receipt: &[FetchedRef]) -> Result<()> {
        let mut transaction = String::new();
        for row in receipt.iter().filter(|row| row.destination != "FETCH_HEAD") {
            // A tracking ref can become a symbolic ref after Git reads its previous OID.
            transaction.push_str("option no-deref\n");
            if row.old == row.new {
                writeln!(transaction, "verify {} {}", row.destination, row.old).unwrap();
            } else {
                writeln!(
                    transaction,
                    "update {} {} {}",
                    row.destination, row.new, row.old
                )
                .unwrap();
            }
        }
        if !transaction.is_empty() {
            self.write_fetch_transaction(
                &[
                    "update-ref",
                    "-m",
                    "fetch: update remote-tracking refs",
                    "--stdin",
                ],
                &transaction,
            )?;
        }
        Ok(())
    }

    fn require_pull_source(&self, branch: &str, tip: &str, upstream: &Upstream) -> Result<()> {
        let (actual_branch, actual_tip, actual_upstream) =
            self.sync_source(&self.remote_names()?)?;
        if actual_branch.as_deref() != Some(branch)
            || actual_tip.as_deref() != Some(tip)
            || actual_upstream.as_ref() != Some(upstream)
        {
            return Err(BRANCH_CHANGED.into());
        }
        Ok(())
    }

    fn require_pull_target(
        &self,
        branch: &str,
        tip: &str,
        upstream: &Upstream,
        target: &str,
    ) -> Result<()> {
        self.require_pull_source(branch, tip, upstream)?;
        if let Some(reference) = &upstream.reference
            && self.commit_at(reference)?.as_deref() != Some(target)
        {
            return Err(BRANCH_CHANGED.into());
        }
        Ok(())
    }

    fn commit_at(&self, reference: &str) -> Result<Option<String>> {
        self.revision_at(&format!("{reference}^{{commit}}"))
    }

    fn revision_at(&self, revision: &str) -> Result<Option<String>> {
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

    fn compare_tips(
        &self,
        branch: &str,
        upstream: &str,
        tip: &str,
        target: &str,
    ) -> Result<UpstreamComparison> {
        let range = format!("{tip}...{target}");
        let counts = self.line(&["rev-list", "--left-right", "--count", &range, "--"])?;
        let (ahead, behind) = counts
            .split_once('\t')
            .ok_or("Git did not return ahead/behind counts.")?;
        Ok(UpstreamComparison {
            branch: branch.to_owned(),
            upstream: upstream.to_owned(),
            local_tip: tip.to_owned(),
            upstream_tip: target.to_owned(),
            ahead: ahead
                .parse()
                .map_err(|_| "Git returned an invalid ahead count.")?,
            behind: behind
                .parse()
                .map_err(|_| "Git returned an invalid behind count.")?,
        })
    }

    fn require_clean_worktree(&self, refresh: &mut bool) -> Result<()> {
        match self.pull_worktree_block()? {
            Some(block) => {
                *refresh |= block.dirty;
                Err(block.reason)
            }
            None => Ok(()),
        }
    }

    fn require_checkout_objects(&self, before: &str, after: &str) -> Result<()> {
        let output = self.run(
            &[
                &[
                    "diff-tree",
                    "--no-commit-id",
                    "--raw",
                    "--no-abbrev",
                    "--no-renames",
                    "--diff-filter=AMT",
                    "-r",
                    "-z",
                ],
                DIFF_OPTIONS,
                &[before, after, "--"],
            ]
            .concat(),
            &[0],
        )?;
        if output.is_empty() {
            return Ok(());
        }
        let output = output
            .strip_suffix(&[0])
            .ok_or("Git returned an incomplete checkout change.")?;
        let mut fields = output.split(|byte| *byte == 0);
        let mut objects = BTreeSet::new();
        while let Some(header) = fields.next() {
            fields
                .next()
                .ok_or("Git returned an incomplete checkout path.")?;
            let header = std::str::from_utf8(header)
                .map_err(|_| "Git returned invalid checkout metadata.")?;
            let mut metadata = header.split_whitespace();
            let mode = metadata
                .nth(1)
                .ok_or("Git did not identify a checkout file mode.")?;
            let id = metadata
                .nth(1)
                .ok_or("Git did not identify a checkout object.")?;
            if mode != "160000" {
                objects.insert(id);
            }
        }
        if objects.is_empty() {
            return Ok(());
        }

        // A fast-forward can remove files before discovering a missing target blob.
        let count = objects.len();
        let mut input = String::new();
        for id in objects {
            writeln!(input, "{id}").unwrap();
        }
        let checked = self
            .git_input_output(&["cat-file", "--batch-check=%(objecttype)"], &input)
            .map_err(|error| {
                format!("Some incoming file contents are unavailable locally. {error}")
            })?;
        let checked = std::str::from_utf8(&checked)
            .map_err(|_| "Git returned invalid checkout object types.")?;
        if checked.lines().count() != count || checked.lines().any(|line| line != "blob") {
            return Err("Some incoming file contents are unavailable locally. Git could not prepare the fast-forward.".into());
        }
        Ok(())
    }

    fn pull_worktree_block(&self) -> Result<Option<WorktreeBlock>> {
        let git_dir = self.line(&["rev-parse", "--path-format=absolute", "--git-dir"])?;
        let in_progress = if let Some(wsl) = &self.wsl {
            let reply = wsl.run(
                self,
                "git_state",
                &[&[git_dir.as_str()], OPERATION_MARKERS].concat(),
            )?;
            let present = reply.code != 44;
            reply.checked("check for a Git operation", &[0, 44])?;
            present
        } else {
            let mut present = false;
            for state in OPERATION_MARKERS {
                if Path::new(&git_dir)
                    .join(state)
                    .try_exists()
                    .map_err(|error| format!("Could not check for a Git operation. {error}"))?
                {
                    present = true;
                    break;
                }
            }
            present
        };
        if in_progress {
            return Ok(Some(WorktreeBlock {
                reason: "Finish the current Git operation before pulling.".into(),
                dirty: false,
            }));
        }
        let status = self.run(
            &[
                "status",
                "--porcelain=v2",
                "-z",
                "--no-renames",
                "--no-show-stash",
                "--untracked-files=normal",
                "--ignore-submodules=none",
            ],
            &[0],
        )?;
        let mut staged = false;
        let mut unstaged = false;
        let mut untracked = false;
        for row in status
            .split(|byte| *byte == 0)
            .filter(|row| !row.is_empty())
        {
            match row {
                [b'1', b' ', index, worktree, ..] => {
                    staged |= *index != b'.';
                    unstaged |= *worktree != b'.';
                }
                [b'?', b' ', ..] => untracked = true,
                [b'u', b' ', ..] => {
                    return Ok(Some(WorktreeBlock {
                        reason: "Resolve the unmerged files before pulling.".into(),
                        dirty: true,
                    }));
                }
                _ => return Err("Git returned an unexpected worktree status.".into()),
            }
        }
        let reasons = [
            (staged, "staged edits"),
            (unstaged, "unstaged edits"),
            (untracked, "untracked files"),
        ]
        .into_iter()
        .filter_map(|(present, reason)| present.then_some(reason))
        .collect::<Vec<_>>();
        Ok((!reasons.is_empty()).then(|| WorktreeBlock {
            reason: format!(
                "Pull needs a clean worktree. Review {} in Changes.",
                reasons.join(", ")
            ),
            dirty: true,
        }))
    }
}

fn refspec_observes(specs: &[String], source: &str, destination: &str) -> bool {
    if specs
        .iter()
        .filter_map(|spec| spec.strip_prefix('^'))
        .any(|spec| refspec_pattern(spec, source).is_some())
    {
        return false;
    }
    specs.iter().any(|spec| {
        let spec = spec.strip_prefix('+').unwrap_or(spec);
        let Some((from, to)) = spec.split_once(':') else {
            return false;
        };
        refspec_pattern(from, source)
            .zip(refspec_pattern(to, destination))
            .is_some_and(|(from, to)| from == to)
    })
}

fn refspec_pattern<'a>(pattern: &str, reference: &'a str) -> Option<&'a str> {
    match pattern.split_once('*') {
        Some((prefix, suffix)) => reference.strip_prefix(prefix)?.strip_suffix(suffix),
        None => (pattern == reference).then_some(""),
    }
}

impl Upstream {
    fn unavailable(&self) -> Option<String> {
        let remote = self.remote.as_ref()?;
        if self.endpoint.is_none() {
            Some(format!("Configure the {remote} remote before pulling."))
        } else if self
            .reference
            .as_deref()
            .is_some_and(|reference| !reference.starts_with(TRACKING))
        {
            Some(format!(
                "The fetch refspec for {} must update a remote-tracking ref before pulling.",
                self.label
            ))
        } else {
            None
        }
    }
}

fn parse_fetch_receipt(output: &[u8]) -> Result<Vec<FetchedRef>> {
    let output =
        std::str::from_utf8(output).map_err(|_| "Git returned a non-UTF-8 fetch result.")?;
    if !output.is_empty() && !output.ends_with('\n') {
        return Err("Git returned an incomplete fetch result.".into());
    }
    output
        .lines()
        .map(|line| {
            if !matches!(
                line.as_bytes(),
                [b' ' | b'+' | b't' | b'*' | b'=', b' ', ..]
            ) {
                return Err("Git returned an unexpected fetch status.".into());
            }
            let (old, rest) = line[2..]
                .split_once(' ')
                .ok_or("Git returned an incomplete fetch result.")?;
            let (new, destination) = rest
                .split_once(' ')
                .ok_or("Git returned an incomplete fetch result.")?;
            if !valid_oid(old)
                || !valid_oid(new)
                || old.len() != new.len()
                || new.bytes().all(|b| b == b'0')
            {
                return Err("Git returned an invalid object ID for a fetched ref.".into());
            }
            if destination != "FETCH_HEAD"
                && (!destination.starts_with(TRACKING)
                    || destination
                        .bytes()
                        .any(|byte| byte.is_ascii_control() || byte == b' '))
            {
                return Err(
                    "Git reported a fetch destination outside remote-tracking branches.".into(),
                );
            }
            Ok(FetchedRef {
                destination: destination.to_owned(),
                old: old.to_owned(),
                new: new.to_owned(),
            })
        })
        .collect()
}

fn fetched_tip<'a>(receipt: &'a [FetchedRef], reference: &str) -> Result<&'a str> {
    let mut tips = receipt.iter().filter(|row| row.destination == reference);
    let first = tips
        .next()
        .ok_or_else(|| format!("Git did not confirm the fetched tip for {reference}."))?;
    if tips.any(|row| row.new != first.new) {
        return Err(format!(
            "Git reported different fetched tips for {reference}."
        ));
    }
    Ok(&first.new)
}

fn valid_oid(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn git_line(bytes: &[u8]) -> &[u8] {
    bytes
        .strip_suffix(b"\r\n")
        .or_else(|| bytes.strip_suffix(b"\n"))
        .unwrap_or(bytes)
}

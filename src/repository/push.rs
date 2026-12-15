use std::path::Path;

use super::{Change, Repository, Result, console::stderr_excerpt, git};

const PAGE: usize = 100;
const HEADS: &str = "refs/heads/";

pub(crate) struct PushSetup {
    pub(crate) branch: String,
    pub(crate) remotes: Vec<String>,
    pub(crate) remote: usize,
    pub(crate) destination: String,
    pub(crate) set_upstream: bool,
}

pub(crate) struct OutgoingCommit {
    pub(crate) id: String,
    parent: String,
    pub(crate) subject: String,
    pub(crate) author: String,
    pub(crate) date: String,
}

#[derive(PartialEq, Eq)]
struct Destination {
    url: String,
    tip: Option<String>,
    fetched_refs: bool,
}

pub(crate) struct PushPreview {
    pub(crate) branch: String,
    pub(crate) remote: String,
    pub(crate) destination: String,
    pub(crate) endpoint: String,
    pub(crate) behind: usize,
    pub(crate) count: usize,
    tip: String,
    target: Destination,
}

impl PushPreview {
    pub(crate) fn destination_known(&self) -> bool {
        self.target.tip.is_some()
    }

    pub(crate) fn compares_fetched_refs(&self) -> bool {
        self.target.fetched_refs
    }

    pub(crate) fn can_push(&self, set_upstream: bool) -> bool {
        self.behind == 0 && (self.count > 0 || set_upstream || !self.destination_known())
    }

    fn revisions(&self) -> Vec<String> {
        if let Some(base) = &self.target.tip {
            vec![format!("{base}..{}", self.tip)]
        } else if self.target.fetched_refs {
            vec![
                self.tip.clone(),
                "--not".into(),
                format!("--remotes={}", self.remote),
            ]
        } else {
            vec![self.tip.clone()]
        }
    }
}

pub(crate) struct PushChanges {
    from: String,
    to: String,
    pub(crate) files: Vec<Change>,
}

impl Repository {
    pub(crate) fn push_setup(&self) -> Result<PushSetup> {
        let (reference, _) = self.push_source()?;
        let branch = reference.strip_prefix(HEADS).unwrap().to_owned();
        let remotes = self
            .line(&["remote"])?
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if remotes.is_empty() {
            return Err("Configure a Git remote in this worktree before pushing.".into());
        }
        let upstream = self.line(&[
            "for-each-ref",
            "--format=%(upstream:remotename)%00%(upstream:remoteref)",
            &reference,
        ])?;
        let (upstream_remote, upstream_branch) = upstream.split_once('\0').unwrap_or_default();
        let remote = self.push_remote_index(&branch, &remotes, upstream_remote)?;
        let destination = if remotes[remote] == upstream_remote {
            upstream_branch.strip_prefix(HEADS).unwrap_or(&branch)
        } else {
            &branch
        }
        .to_owned();
        Ok(PushSetup {
            branch,
            remotes,
            remote,
            destination,
            set_upstream: upstream_branch.is_empty(),
        })
    }

    pub(super) fn push_remote_index(
        &self,
        branch: &str,
        remotes: &[String],
        upstream_remote: &str,
    ) -> Result<usize> {
        let preferred = [
            self.push_config(&format!("branch.{branch}.pushRemote"))?,
            self.push_config("remote.pushDefault")?,
            vec![upstream_remote.to_owned()],
            vec!["origin".into()],
        ];
        Ok(preferred
            .iter()
            .flat_map(|names| names.last())
            .find_map(|name| remotes.iter().position(|remote| remote == name))
            .unwrap_or(0))
    }

    pub(super) fn push_url(&self, remote: &str) -> Result<String> {
        let urls = self.line(&["remote", "get-url", "--push", "--all", "--", remote])?;
        if urls.is_empty() || urls.lines().count() != 1 {
            return Err("Select a remote with a single push URL.".into());
        }
        let mirror = self.run(
            &[
                "config",
                "--type=bool",
                "--get",
                &format!("remote.{remote}.mirror"),
            ],
            &[0, 1],
        )?;
        if mirror.starts_with(b"true") {
            return Err("Select a remote configured to push individual branches.".into());
        }
        Ok(urls)
    }

    pub(crate) fn push_preview(
        &self,
        branch: &str,
        remote: &str,
        destination: &str,
    ) -> Result<PushPreview> {
        let (reference, tip) = self.push_source()?;
        if reference.strip_prefix(HEADS) != Some(branch) {
            return Err("The active branch changed. Reopen Push for the current branch.".into());
        }
        let target = self.push_destination(remote, destination)?;
        let endpoint = stderr_excerpt(target.url.as_bytes(), false);
        let mut preview = PushPreview {
            branch: branch.into(),
            remote: remote.into(),
            destination: destination.into(),
            endpoint,
            behind: 0,
            count: 0,
            tip,
            target,
        };
        if let Some(base) = &preview.target.tip {
            let range = format!("{base}...{}", preview.tip);
            let counts = self.line(&["rev-list", "--left-right", "--count", &range])?;
            let (behind, ahead) = counts
                .split_once('\t')
                .ok_or("Git did not return push counts.")?;
            preview.behind = behind
                .parse()
                .map_err(|_| "Git returned an invalid behind count.")?;
            preview.count = ahead
                .parse()
                .map_err(|_| "Git returned an invalid outgoing count.")?;
        } else {
            let revisions = preview.revisions();
            let mut args = vec!["rev-list", "--count"];
            args.extend(revisions.iter().map(String::as_str));
            preview.count = self
                .line(&args)?
                .parse()
                .map_err(|_| "Git returned an invalid outgoing count.")?;
        }
        Ok(preview)
    }

    pub(crate) fn outgoing_commits(
        &self,
        preview: &PushPreview,
        skip: usize,
    ) -> Result<Vec<OutgoingCommit>> {
        let limit = format!("--max-count={PAGE}");
        let skip = format!("--skip={skip}");
        let revisions = preview.revisions();
        let mut args = vec![
            "log",
            "-z",
            "--format=%H%x00%P%x00%s%x00%an%x00%as",
            &limit,
            &skip,
        ];
        args.extend(revisions.iter().map(String::as_str));
        let output = self.run(&args, &[0])?;
        let text = String::from_utf8_lossy(&output);
        let fields = text.split_terminator('\0').collect::<Vec<_>>();
        fields
            .chunks(5)
            .map(|row| match row {
                [id, parents, subject, author, date] => Ok(OutgoingCommit {
                    id: (*id).into(),
                    parent: parents.split_whitespace().next().unwrap_or("").into(),
                    subject: (*subject).into(),
                    author: (*author).into(),
                    date: (*date).into(),
                }),
                _ => Err("Git returned an incomplete outgoing commit.".into()),
            })
            .collect()
    }

    pub(crate) fn push_changes(
        &self,
        preview: &PushPreview,
        commit: Option<&OutgoingCommit>,
    ) -> Result<PushChanges> {
        let (from, to) = match commit {
            Some(commit) => (commit.parent.as_str(), commit.id.as_str()),
            None => (
                preview
                    .target
                    .tip
                    .as_deref()
                    .ok_or("Choose a commit to review.")?,
                preview.tip.as_str(),
            ),
        };
        let from = if from.is_empty() {
            self.diff_base("(initial)")?
        } else {
            from.to_owned()
        };
        let mut args = vec!["diff", "--raw", "--numstat", "-z", "-M"];
        args.extend_from_slice(git::DIFF_OPTIONS);
        args.extend_from_slice(&[&from, to, "--"]);
        let files = git::changes(&self.run(&args, &[0])?, &[], &[])?;
        Ok(PushChanges {
            from,
            to: to.into(),
            files,
        })
    }

    pub(crate) fn push_patch(&self, changes: &PushChanges, file: &Change) -> Result<String> {
        self.patch_between(file, &[&changes.from, &changes.to])
    }

    pub(crate) fn push_branch(&self, preview: &PushPreview, set_upstream: bool) -> Result<()> {
        self.push_with_lock_directory(
            preview,
            set_upstream,
            &crate::app_data::data_directory("git")?,
        )
    }

    pub(super) fn push_with_lock_directory(
        &self,
        preview: &PushPreview,
        set_upstream: bool,
        directory: &Path,
    ) -> Result<()> {
        let _lock = self.lock_git_writes(directory)?;
        let (reference, tip) = self.push_source()?;
        if reference.strip_prefix(HEADS) != Some(&preview.branch)
            || tip != preview.tip
            || self.push_destination(&preview.remote, &preview.destination)? != preview.target
        {
            return Err(
                "The branch or destination changed. Refresh the push preview and review it again."
                    .into(),
            );
        }
        if !preview.can_push(set_upstream) {
            return Err("The selected branch has no fast-forward update to push.".into());
        }
        let refspec = format!("{reference}:{HEADS}{}", preview.destination);
        let mut args = vec![
            "push",
            "--porcelain",
            "--no-follow-tags",
            "--recurse-submodules=no",
        ];
        if set_upstream {
            args.push("--set-upstream");
        }
        args.extend_from_slice(&["--", &preview.remote, &refspec]);
        self.write_git(&args)
    }

    fn push_source(&self) -> Result<(String, String)> {
        let reference = self.run(&["symbolic-ref", "--quiet", "HEAD"], &[0, 1])?;
        let reference = std::str::from_utf8(&reference)
            .map_err(|_| "The active branch name is not UTF-8.")?
            .trim_end();
        if !reference.starts_with(HEADS) {
            return Err("Switch to a local branch to push.".into());
        }
        let tip = self
            .push_oid(reference)?
            .ok_or("Commit to this branch before pushing.")?;
        Ok((reference.into(), tip))
    }

    fn push_oid(&self, reference: &str) -> Result<Option<String>> {
        let revision = format!("{reference}^{{commit}}");
        let output = self.run(
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &revision,
            ],
            &[0, 1],
        )?;
        let id = String::from_utf8(output).map_err(|_| "Git returned an invalid commit ID.")?;
        Ok((!id.is_empty()).then(|| id.trim_end().to_owned()))
    }

    fn push_config(&self, key: &str) -> Result<Vec<String>> {
        let output = self.run(&["config", "--null", "--get-all", key], &[0, 1])?;
        let text =
            std::str::from_utf8(&output).map_err(|_| "Git returned a non-UTF-8 push setting.")?;
        Ok(text.split_terminator('\0').map(str::to_owned).collect())
    }

    fn push_destination(&self, remote: &str, branch: &str) -> Result<Destination> {
        if !self.line(&["remote"])?.lines().any(|name| name == remote) {
            return Err("Choose a configured remote.".into());
        }
        let dest = format!("{HEADS}{branch}");
        if branch.starts_with('-')
            || String::from_utf8_lossy(
                &self.run(&["check-ref-format", "--branch", branch], &[0, 128])?,
            )
            .trim_end()
                != branch
        {
            return Err("Enter a valid branch name like feature/review.".into());
        }
        let urls = self.push_url(remote)?;
        let fetch_url = self.line(&["remote", "get-url", "--", remote])?;
        let specs = self.push_config(&format!("remote.{remote}.fetch"))?;
        let tip = if fetch_url == urls {
            match tracking_ref(&specs, &dest) {
                Some(reference) => self.push_oid(&reference)?,
                None => None,
            }
        } else {
            None
        };
        let default_mapping = format!("refs/heads/*:refs/remotes/{remote}/*");
        let fetched_refs = fetch_url == urls
            && specs.len() == 1
            && specs[0].trim_start_matches('+') == default_mapping;
        Ok(Destination {
            url: urls,
            tip,
            fetched_refs,
        })
    }
}

pub(super) fn tracking_ref(specs: &[String], destination: &str) -> Option<String> {
    let matches = |pattern: &str| {
        if let Some((prefix, suffix)) = pattern.split_once('*') {
            destination.strip_prefix(prefix)?.strip_suffix(suffix)
        } else {
            (pattern == destination).then_some("")
        }
    };
    if specs
        .iter()
        .filter_map(|spec| spec.strip_prefix('^'))
        .any(|pattern| matches(pattern).is_some())
    {
        return None;
    }
    let mut mappings = specs.iter().filter_map(|spec| {
        let (source, target) = spec.trim_start_matches('+').split_once(':')?;
        Some(target.replacen('*', matches(source)?, 1))
    });
    let reference = mappings.next()?;
    mappings
        .all(|other| other == reference)
        .then_some(reference)
}

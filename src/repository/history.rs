use super::{ChangeKind, CommitChanges, Repository, Result, git::valid_oid};

const BRANCHES: &str = "refs/heads/";
const TAGS: &str = "refs/tags/";
const FILE_LOG_FORMAT: &str = "--format=%x00%H%x00%P%x00%s%x00%an%x00%aI%x00%D";
const LOG_OPTIONS: &[&str] = &[
    "log",
    "-z",
    "--encoding=UTF-8",
    "--no-show-signature",
    "--no-notes",
];
pub(crate) const HISTORY_PAGE_SIZE: usize = 100;

#[derive(Clone, Debug)]
pub(crate) struct HistoryRef {
    pub(crate) reference: String,
    pub(crate) label: String,
}

#[derive(Clone, Debug)]
pub(crate) struct HistoryCommit {
    pub(crate) id: String,
    pub(crate) parents: Vec<String>,
    pub(crate) subject: String,
    pub(crate) author: String,
    pub(crate) date: String,
    pub(crate) labels: Vec<String>,
    pub(crate) file_path: Option<String>,
    rename_source: Option<String>,
    pub(crate) preview_parent: usize,
}

pub(crate) struct HistoryPage {
    pub(crate) commits: Vec<HistoryCommit>,
    pub(crate) has_more: bool,
}

impl Repository {
    pub(crate) fn history_refs(&self) -> Result<Vec<HistoryRef>> {
        let output = self.run(
            &[
                "for-each-ref",
                "--sort=refname",
                "--format=%(refname)%00%(objecttype)%00%(*objecttype)",
                BRANCHES,
                TAGS,
            ],
            &[0],
        )?;
        let mut refs = Vec::new();
        for row in output
            .split(|&byte| byte == b'\n')
            .filter(|row| !row.is_empty())
        {
            // A lossy ref name could resolve to a different branch or tag.
            let Ok(row) = std::str::from_utf8(row) else {
                continue;
            };
            let mut fields = row.trim_end().split('\0');
            let (Some(reference), Some(kind), Some(peeled)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err("Git returned an incomplete history ref.".into());
            };
            // for-each-ref peels once. history_tip resolves nested tags to commits.
            if (kind == "commit" || matches!(peeled, "commit" | "tag"))
                && let Some(label) = ref_label(reference)
            {
                refs.push(HistoryRef {
                    reference: reference.into(),
                    label,
                });
            }
        }
        Ok(refs)
    }

    pub(crate) fn history_tip(&self, reference: Option<&str>) -> Result<Option<String>> {
        let Some(reference) = reference else {
            return self.commit_at("HEAD");
        };
        if !reference.starts_with(BRANCHES) && !reference.starts_with(TAGS) {
            return Err("Choose a local branch or tag.".into());
        }
        self.run(&["check-ref-format", reference], &[0])?;
        self.commit_at(reference)?
            .map(Some)
            .ok_or_else(|| "The selected ref no longer points to a commit.".into())
    }

    pub(crate) fn history_commits(&self, tip: &str, skip: usize) -> Result<HistoryPage> {
        self.history_page(tip, skip, None)
    }

    pub(crate) fn file_history_commits(
        &self,
        tip: &str,
        path: &str,
        skip: usize,
    ) -> Result<HistoryPage> {
        self.history_page(tip, skip, Some(path))
    }

    fn history_page(&self, tip: &str, skip: usize, path: Option<&str>) -> Result<HistoryPage> {
        if !valid_oid(tip) {
            return Err("Git returned an invalid commit ID.".into());
        }
        let mut args = LOG_OPTIONS.to_vec();
        args.extend_from_slice(&[
            "--decorate=full",
            "--decorate-refs=refs/heads/*",
            "--decorate-refs=refs/tags/*",
        ]);
        let mut commits = if let Some(path) = path {
            args.splice(..0, ["-c", "diff.ignoreSubmodules=none"]);
            args.extend_from_slice(&[
                "--root",
                "--follow",
                "-M",
                "--topo-order",
                "--diff-merges=separate",
                "--name-status",
                FILE_LOG_FORMAT,
            ]);
            self.file_revisions(&args, tip, path, skip)?
        } else {
            let limit = format!("--max-count={}", HISTORY_PAGE_SIZE + 1);
            let skip = format!("--skip={skip}");
            args.extend_from_slice(&[
                "--format=%H%x00%P%x00%s%x00%an%x00%aI%x00%D",
                &limit,
                &skip,
                tip,
                "--",
            ]);
            parse_history(&self.run(&args, &[0])?, None)?.0
        };
        let has_more = commits.len() > HISTORY_PAGE_SIZE;
        commits.truncate(HISTORY_PAGE_SIZE);
        if commits.iter().any(|commit| commit.parents.is_empty())
            && self.line(&["rev-parse", "--is-shallow-repository"])? == "true"
        {
            for commit in commits
                .iter_mut()
                .filter(|commit| commit.parents.is_empty())
            {
                // Git's revision walk omits stored parents at shallow boundaries.
                let raw = self.run(&["cat-file", "commit", &commit.id], &[0])?;
                let raw = String::from_utf8_lossy(&raw);
                for parent in raw
                    .lines()
                    .skip(1)
                    .map_while(|line| line.strip_prefix("parent "))
                {
                    if !valid_oid(parent) {
                        return Err("Git returned an invalid parent commit ID.".into());
                    }
                    commit.parents.push(parent.into());
                }
            }
        }
        Ok(HistoryPage { commits, has_more })
    }

    fn file_revisions(
        &self,
        args: &[&str],
        tip: &str,
        path: &str,
        mut skip: usize,
    ) -> Result<Vec<HistoryCommit>> {
        let mut pending = vec![(tip.to_owned(), path.to_owned(), Vec::<String>::new())];
        let mut page = Vec::new();
        while let Some((tip, path, mut exclude)) = pending.pop() {
            // Git skips rename detection for commits removed by --skip.
            let remaining = skip + HISTORY_PAGE_SIZE + 1 - page.len();
            let mut count = remaining;
            let commits = loop {
                let limit = format!("--max-count={count}");
                let mut log = args.to_vec();
                log.extend_from_slice(&[&limit, &tip]);
                log.extend(exclude.iter().map(String::as_str));
                log.extend_from_slice(&["--", &path]);
                let (mut commits, rows) = parse_history(&self.run(&log, &[0])?, Some(&path))?;
                if let Some((merge, name)) = self.hidden_merge(&tip, &commits, &exclude)? {
                    // Path simplification rewrites parent IDs. Read the actual commit.
                    let parents = self.line(&["rev-list", "--parents", "-1", &merge])?;
                    let mut above = exclude.clone();
                    above.push(format!("^{merge}"));
                    for id in parents.split_whitespace().skip(1) {
                        if !valid_oid(id) {
                            return Err("Git returned an invalid parent commit ID.".into());
                        }
                        pending.push((id.to_owned(), name.to_owned(), exclude.clone()));
                        exclude.push(format!("^{id}"));
                    }
                    if merge != tip {
                        pending.push((tip, path, above));
                    }
                    break Vec::new();
                }
                if commits.len() >= remaining {
                    page.extend(commits.into_iter().skip(skip).take(remaining - skip));
                    return Ok(page);
                }
                if let Some(merge) = commits.last_mut()
                    && merge.parents.len() > 1
                    && let Some(destination) = &merge.file_path
                {
                    // Git omits unchanged parent comparisons from --diff-merges=separate.
                    // Resolve each path independently before walking the parents.
                    let mut paths = Vec::new();
                    let mut preview = None;
                    for index in 0..merge.parents.len() {
                        let changes = self.history_changes(merge, index)?;
                        let path = match changes.files.first() {
                            Some(file) => {
                                preview.get_or_insert(index);
                                (file.kind != ChangeKind::Added)
                                    .then_some(file.baseline_path().to_owned())
                            }
                            None => Some(destination.clone()),
                        };
                        paths.push(path);
                    }
                    let known = merge
                        .parents
                        .iter()
                        .zip(&paths)
                        .find_map(|(parent, path)| path.as_ref().map(|path| (parent, path)));
                    for (parent, path) in merge.parents.iter().zip(&paths) {
                        let path = match (path, known) {
                            (Some(path), _) => path.clone(),
                            (None, Some((other, name))) => {
                                let Some(old) = self.path_before_topic(parent, other, name)? else {
                                    continue;
                                };
                                old
                            }
                            (None, None) => continue,
                        };
                        pending.push((parent.clone(), path, exclude.clone()));
                        exclude.push(format!("^{parent}"));
                    }
                    merge.preview_parent = preview.unwrap_or(0);
                    break commits;
                }
                if rows < count {
                    break commits;
                }
                // A literal pathspec also matches descendants after a file/directory swap.
                count *= 2;
            };
            let skipped = skip.min(commits.len());
            skip -= skipped;
            page.extend(commits.into_iter().skip(skipped));
        }
        Ok(page)
    }

    fn hidden_merge<'a>(
        &self,
        tip: &str,
        commits: &'a [HistoryCommit],
        exclude: &[String],
    ) -> Result<Option<(String, &'a str)>> {
        // --follow can switch names on one branch before visiting the other
        // when both parents have identical content. Split at that hidden merge.
        let mut start = tip;
        for commit in commits {
            if commit.rename_source.is_none() {
                continue;
            }
            let ([parent], Some(name)) = (commit.parents.as_slice(), commit.file_path.as_deref())
            else {
                continue;
            };
            let end = format!("^{parent}");
            let mut graph = vec![
                "rev-list",
                "--simplify-merges",
                "--merges",
                "-1",
                start,
                &end,
            ];
            graph.extend(exclude.iter().map(String::as_str));
            graph.extend_from_slice(&["--", name]);
            let merge = self.line(&graph)?;
            start = parent;
            if merge.is_empty() {
                continue;
            }
            if !valid_oid(&merge) {
                return Err("Git returned an invalid merge ID.".into());
            }
            return Ok(Some((merge, name)));
        }
        Ok(None)
    }

    // A rewrite after a rename can look like an addition at the merge. Find
    // the name at the fork before excluding the other parent's history.
    fn path_before_topic(&self, first: &str, topic: &str, path: &str) -> Result<Option<String>> {
        let mut args = LOG_OPTIONS.to_vec();
        let range = format!("{first}..{topic}");
        args.extend_from_slice(&[
            "--follow",
            "-M",
            "--topo-order",
            "--no-merges",
            "--diff-filter=AR",
            "--name-status",
            FILE_LOG_FORMAT,
            &range,
            "--",
            path,
        ]);
        let (mut steps, _) = parse_history(&self.run(&args, &[0])?, Some(path))?;
        // Without an addition or rename the other branch could have deleted this path.
        Ok(match steps.pop() {
            Some(commit) => commit.rename_source,
            None => Some(path.to_owned()),
        })
    }

    pub(crate) fn history_message(&self, commit: &HistoryCommit) -> Result<String> {
        let mut args = LOG_OPTIONS.to_vec();
        args.extend_from_slice(&["--max-count=1", "--format=%B", &commit.id, "--"]);
        let output = self.run(&args, &[0])?;
        let message = output
            .strip_suffix(b"\0")
            .ok_or("Git returned an incomplete commit message.")?;
        Ok(String::from_utf8_lossy(message).into_owned())
    }

    pub(crate) fn history_changes(
        &self,
        commit: &HistoryCommit,
        parent: usize,
    ) -> Result<CommitChanges> {
        let from = match commit.parents.get(parent) {
            Some(id) => Some(id.as_str()),
            None if parent == 0 && commit.parents.is_empty() => None,
            None => return Err("Choose a parent of the selected commit.".into()),
        };
        let Some(path) = commit.file_path.as_deref() else {
            return self.commit_changes(from, &commit.id);
        };
        let mut paths = vec![path];
        if commit.parents.len() <= 1 {
            paths.extend(commit.rename_source.as_deref());
        }
        let mut comparison = self.commit_changes_at_paths(from, &commit.id, &paths)?;
        // An apparent addition may have a source outside the pathspec.
        if commit.parents.len() > 1
            && comparison
                .files
                .iter()
                .any(|file| file.path == path && file.kind == ChangeKind::Added)
        {
            comparison = self.commit_changes(from, &commit.id)?;
        }
        comparison.unavailable.clear();
        comparison.files.retain(|file| file.path == path);
        Ok(comparison)
    }
}

fn parse_history(output: &[u8], path: Option<&str>) -> Result<(Vec<HistoryCommit>, usize)> {
    let mut fields = output.split(|&byte| byte == 0).peekable();
    let mut commits = Vec::new();
    let mut rows = 0;
    let mut followed = path.map(str::as_bytes);
    while let Some(mut id) = fields.next() {
        if id.is_empty() && fields.peek().is_none() {
            break;
        }
        rows += 1;
        if path.is_some() {
            if !id.is_empty() {
                return Err("Git returned a malformed file history commit.".into());
            }
            id = fields
                .next()
                .ok_or("Git returned no file history commit ID.")?;
        }
        let (Some(parents), Some(subject), Some(author), Some(date), Some(labels)) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            return Err("Git returned an incomplete history commit.".into());
        };
        let id = std::str::from_utf8(id).map_err(|_| "Invalid Git commit ID.")?;
        let parents: Vec<_> = String::from_utf8_lossy(parents)
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        if !valid_oid(id) || parents.iter().any(|id| !valid_oid(id)) {
            return Err("Git returned an invalid commit ID.".into());
        }
        let mut file_path = None;
        let mut rename_source = None;
        if path.is_some() {
            let mut source_path = None;
            while let Some(status) = fields.next_if(|field| !field.is_empty()) {
                let status = status.strip_prefix(b"\n").unwrap_or(status);
                let source = fields.next().ok_or("Git returned no file history path.")?;
                let destination = if matches!(status.first(), Some(b'R' | b'C')) {
                    fields
                        .next()
                        .ok_or("Git returned no file history move destination.")?
                } else {
                    source
                };
                if Some(destination) == followed {
                    file_path = Some(history_path(destination)?);
                    if status.starts_with(b"R") {
                        rename_source = Some(history_path(source)?);
                        source_path = Some(source);
                    }
                }
            }
            if file_path.is_none() {
                continue;
            }
            if let Some(source) = source_path {
                followed = Some(source);
            }
        }
        let file_merge = file_path.is_some() && parents.len() > 1;
        commits.push(HistoryCommit {
            id: id.into(),
            parents,
            subject: String::from_utf8_lossy(subject).into_owned(),
            author: String::from_utf8_lossy(author).into_owned(),
            date: String::from_utf8_lossy(date).into_owned(),
            labels: ref_labels(labels),
            file_path,
            rename_source,
            preview_parent: 0,
        });
        if file_merge {
            break;
        }
    }
    Ok((commits, rows))
}

fn history_path(path: &[u8]) -> Result<String> {
    std::str::from_utf8(path)
        .map(str::to_owned)
        .map_err(|_| "Git returned a non-UTF-8 file history path.".into())
}

fn ref_labels(mut names: &[u8]) -> Vec<String> {
    let mut labels = Vec::new();
    // A comma alone is valid in a ref. Git separates decorations with comma-space.
    while !names.is_empty() {
        let end = names
            .windows(2)
            .position(|pair| pair == b", ")
            .unwrap_or(names.len());
        if let Ok(name) = std::str::from_utf8(&names[..end])
            && let Some(label) = ref_label(name)
        {
            labels.push(label);
        }
        names = names.get(end + 2..).unwrap_or_default();
    }
    labels
}

fn ref_label(reference: &str) -> Option<String> {
    if let Some(name) = reference.strip_prefix(BRANCHES) {
        Some(format!("Branch · {name}"))
    } else {
        let name = reference
            .strip_prefix("tag: ")
            .unwrap_or(reference)
            .strip_prefix(TAGS)?;
        Some(format!("Tag · {name}"))
    }
}

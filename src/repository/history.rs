use super::{CommitChanges, Repository, Result, git::valid_oid};

const BRANCHES: &str = "refs/heads/";
const TAGS: &str = "refs/tags/";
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
        if !valid_oid(tip) {
            return Err("Git returned an invalid commit ID.".into());
        }
        let limit = format!("--max-count={}", HISTORY_PAGE_SIZE + 1);
        let skip = format!("--skip={skip}");
        let mut args = LOG_OPTIONS.to_vec();
        args.extend_from_slice(&[
            "--decorate=full",
            "--decorate-refs=refs/heads/*",
            "--decorate-refs=refs/tags/*",
            "--format=%H%x00%P%x00%s%x00%an%x00%aI%x00%D",
            &limit,
            &skip,
            tip,
            "--",
        ]);
        let output = self.run(&args, &[0])?;
        let mut fields = output.split(|&byte| byte == 0).peekable();
        let mut commits = Vec::new();
        while let Some(id) = fields.next() {
            if id.is_empty() && fields.peek().is_none() {
                break;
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
            commits.push(HistoryCommit {
                id: id.into(),
                parents,
                subject: String::from_utf8_lossy(subject).into_owned(),
                author: String::from_utf8_lossy(author).into_owned(),
                date: String::from_utf8_lossy(date).into_owned(),
                labels: ref_labels(labels),
            });
        }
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
        self.commit_changes(from, &commit.id)
    }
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

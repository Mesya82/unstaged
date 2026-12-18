use super::{CommitChanges, Repository, Result, git::valid_oid};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stash {
    pub(crate) id: String,
    pub(crate) base: String,
    pub(crate) message: String,
    pub(crate) branch: Option<String>,
    pub(crate) date: String,
    captured: Option<String>,
    reflog_date: String,
    reflog_subject: String,
}

impl Repository {
    pub(crate) fn stashes(&self) -> Result<Vec<Stash>> {
        let output = self.run(
            &[
                "stash",
                "list",
                "-z",
                "--encoding=UTF-8",
                "--no-show-signature",
                "--no-notes",
                "--no-patch",
                "--no-decorate",
                "--date=iso-strict",
                "--format=%H%x00%P%x00%s%x00%gs%x00%cI%x00%gD",
            ],
            &[0],
        )?;
        parse_stashes(&output)
    }

    pub(crate) fn stash_changes(&self, stash: &Stash) -> Result<CommitChanges> {
        if !valid_oid(&stash.id) || !valid_oid(&stash.base) {
            return Err("Git returned an invalid stash commit ID.".into());
        }
        let mut changes = self.commit_changes(Some(&stash.base), &stash.id)?;
        if let Some(captured) = &stash.captured {
            changes.include_captured(self.commit_changes(None, captured)?);
        }
        Ok(changes)
    }
}

fn parse_stashes(output: &[u8]) -> Result<Vec<Stash>> {
    if output.is_empty() {
        return Ok(Vec::new());
    }
    let output = output
        .strip_suffix(b"\0")
        .ok_or("Git returned an incomplete stash entry.")?;
    let output = String::from_utf8_lossy(output);
    let mut fields = output.split('\0');
    let mut stashes = Vec::new();
    while let Some(id) = fields.next() {
        let [
            Some(parents),
            Some(subject),
            Some(reflog_subject),
            Some(date),
            Some(reflog_date),
        ] = std::array::from_fn(|_| fields.next())
        else {
            return Err("Git returned an incomplete stash entry.".into());
        };
        let mut parents = parents.split_whitespace();
        let (Some(base), Some(index), captured) = (parents.next(), parents.next(), parents.next())
        else {
            return Err("Git returned a stash without its base and index commits.".into());
        };
        if ![id, base, index].into_iter().all(valid_oid)
            || captured.is_some_and(|id| !valid_oid(id))
            || parents.next().is_some()
        {
            return Err("Git returned invalid stash commit IDs.".into());
        }

        let mut branch = None;
        let mut message = reflog_subject;
        if let Some((prefix, _)) = subject.split_once(':')
            && let Some(name) = prefix
                .strip_prefix("On ")
                .or_else(|| prefix.strip_prefix("WIP on "))
            && !name.is_empty()
        {
            if name != "(no branch)" {
                branch = Some(name.to_owned());
            }
            if let Some(rest) = reflog_subject.strip_prefix(prefix)
                && let Some(rest) = rest.strip_prefix(':')
            {
                message = rest.strip_prefix(' ').unwrap_or(rest);
            }
        }
        stashes.push(Stash {
            id: id.into(),
            base: base.into(),
            message: message.into(),
            branch,
            date: date.into(),
            captured: captured.map(str::to_owned),
            reflog_date: reflog_date.into(),
            reflog_subject: reflog_subject.into(),
        });
    }
    Ok(stashes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn stash_preview_reads_saved_objects_and_captured_files() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(root)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "Git {args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "--template=", "--initial-branch=topic"]);
        git(&["config", "user.name", "Fixture"]);
        git(&["config", "user.email", "stash@example.test"]);
        git(&["config", "commit.gpgSign", "false"]);
        let tracked = root.join("story");
        fs::write(&tracked, "base\n").unwrap();
        git(&["add", "story"]);
        git(&["update-index", "--chmod=+x", "story"]);
        git(&["commit", "-m", "Start"]);
        let base = git(&["rev-parse", "HEAD"]);
        let (repo, _) = Repository::open(root.to_owned(), None).unwrap();
        assert!(repo.stashes().unwrap().is_empty());

        git(&["rm", "-f", "story"]);
        fs::write(&tracked, "captured replacement\n").unwrap();
        fs::write(root.join("note"), "captured note\n").unwrap();
        git(&["stash", "push", "--include-untracked", "-m", "Save: one"]);
        let saved = repo.stashes().unwrap().remove(0);
        assert_eq!(saved.message, "Save: one");
        assert_eq!(saved.branch.as_deref(), Some("topic"));
        assert_eq!(saved.base, base);
        assert!(!saved.date.is_empty());

        git(&["switch", "--detach"]);
        fs::write(&tracked, "second stash\n").unwrap();
        git(&["stash", "push"]);
        let list = repo.stashes().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[1], saved);
        assert_eq!(list[0].branch, None);
        fs::write(&tracked, "live worktree\n").unwrap();
        let index = fs::read(root.join(".git/index")).unwrap();

        let preview = repo.stash_changes(&saved).unwrap();
        let captured = preview.files.iter().find(|f| f.path == "note").unwrap();
        assert!(captured.untracked);
        assert_eq!(captured.counts.unwrap().added, 1);
        let patch = repo.comparison_patch(&preview, captured).unwrap();
        assert!(patch.contains("+captured note"));

        let tracked_story = preview
            .files
            .iter()
            .find(|f| f.path == "story" && !f.untracked)
            .unwrap();
        let captured_story = preview
            .files
            .iter()
            .find(|f| f.path == "story" && f.untracked)
            .unwrap();
        let patch = repo.comparison_patch(&preview, tracked_story).unwrap();
        assert!(patch.contains("-base"));
        let patch = repo.comparison_patch(&preview, captured_story).unwrap();
        assert!(patch.contains("+captured replacement"));
        assert!(!patch.contains("-base"));
        assert_eq!(preview.file_mode(captured_story), None);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
        assert_eq!(fs::read_to_string(tracked).unwrap(), "live worktree\n");
    }
}

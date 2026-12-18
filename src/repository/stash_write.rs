use std::{collections::BTreeSet, path::Path, sync::Arc};

use super::{BranchHead, CommitIndex, IndexSide, Repository, Result, Stash, git};

pub(crate) enum StashEdit {
    Save {
        expected: Arc<CommitIndex>,
        message: String,
        include_untracked: bool,
    },
    Apply {
        expected: BranchHead,
        id: String,
        restore_index: bool,
    },
    Drop {
        entries: Vec<Stash>,
        row: usize,
    },
}

impl Repository {
    pub(crate) fn edit_stash(&self, edit: StashEdit) -> Result<()> {
        let directory = crate::app_data::data_directory("git")?;
        self.edit_stash_with_lock_directory(edit, &directory)
    }

    fn edit_stash_with_lock_directory(&self, edit: StashEdit, directory: &Path) -> Result<()> {
        let _lock = self.lock_git_writes(directory)?;
        if !matches!(edit, StashEdit::Drop { .. })
            && self
                .operation_marker(&["CHERRY_PICK_HEAD", "REVERT_HEAD"])?
                .is_some()
        {
            return Err(
                "Finish the cherry-pick or revert before saving or applying a stash.".into(),
            );
        }
        match edit {
            StashEdit::Save {
                expected,
                message,
                include_untracked,
            } => {
                if message.contains('\0') {
                    return Err("Enter a valid stash message.".into());
                }
                let status = self.stash_status()?;
                let actual = self.stash_index_for(&status)?;
                if !expected.matches_stash_save(&actual, include_untracked) {
                    return Err(
                        "HEAD, the index, or the file list differs from the stash preview. Review the refreshed changes and try again."
                            .into(),
                    );
                }
                if actual.head.is_unborn() {
                    return Err("Create an initial commit before saving a stash.".into());
                }
                if actual.conflicts != 0 || actual.operation.is_some() {
                    return Err("Finish the current Git operation and resolve conflicts before saving a stash.".into());
                }
                if actual.changes(IndexSide::Staged).is_empty()
                    && !actual
                        .changes(IndexSide::Unstaged)
                        .iter()
                        .any(|change| include_untracked || !change.untracked)
                {
                    return Err("There are no changes to stash with the selected options.".into());
                }
                // Git can reset assume-unchanged files without saving their local edits.
                let flags = self.run(&["ls-files", "-v", "-z"], &[0])?;
                if nul_paths(&flags).any(|row| row[0].is_ascii_lowercase()) {
                    return Err("Cannot save safely while files are marked assume-unchanged. Review them with git ls-files -v.".into());
                }
                // ls-files --others omits nested repositories, even when reset would erase them.
                for row in nul_paths(&status).filter(|row| row.starts_with(b"1 ")) {
                    let mut fields = row.split(|byte| *byte == b' ').skip(3);
                    if let [Some(head), Some(_), Some(b"160000")] =
                        std::array::from_fn(|_| fields.next())
                        && !matches!(head, b"000000" | b"160000")
                    {
                        return Err("Saving would overwrite a nested Git repository.".into());
                    }
                }
                let tracked = actual
                    .changes(IndexSide::Staged)
                    .iter()
                    .chain(actual.changes(IndexSide::Unstaged))
                    .filter(|change| !change.untracked)
                    .map(|change| change.baseline_path().as_bytes());
                let captured = actual
                    .changes(IndexSide::Unstaged)
                    .iter()
                    .filter(|change| include_untracked && change.untracked)
                    .map(|change| change.path.as_bytes())
                    .collect();
                self.preserve_local_stash_files(tracked, captured)?;
                // Git uses a magic pathspec internally to clean captured untracked files.
                let mut args = vec!["--no-literal-pathspecs", "stash", "push"];
                if include_untracked {
                    args.push("--include-untracked");
                }
                if !message.trim().is_empty() {
                    args.extend(["--message", &message]);
                }
                // Git can exit successfully without creating a stash for a gitlink-only change.
                let before = self.commit_at("refs/stash")?;
                self.write_git(&args)?;
                if self.commit_at("refs/stash")? == before {
                    return Err(
                        "Git did not create a new stash. Review the remaining changes.".into(),
                    );
                }
                Ok(())
            }
            StashEdit::Apply {
                expected,
                id,
                restore_index,
            } => {
                let stash = self.stashes()?.into_iter().find(|entry| entry.id == id);
                let Some(stash) = stash else {
                    return Err(
                        "The stash is no longer available. Refresh Stashes and select it again."
                            .into(),
                    );
                };
                let status = self.stash_status()?;
                let (oid, branch, _, _) = git::status(&status)?;
                let head = self.branch_head(oid, branch)?;
                if head != expected {
                    return Err("HEAD changed. Refresh Stashes before applying the stash.".into());
                }
                if head.is_unborn() {
                    return Err("Create an initial commit before applying a stash.".into());
                }
                if self.operation()?.is_some() || git::dirty(&status) {
                    return Err("Applying a stash requires a clean index and worktree.".into());
                }
                let changed = self.run(
                    &[
                        "diff",
                        "--name-only",
                        "--no-renames",
                        "--no-ext-diff",
                        "--ignore-submodules=none",
                        "-z",
                        &stash.base,
                        &id,
                        "--",
                    ],
                    &[0],
                )?;
                self.preserve_local_stash_files(nul_paths(&changed), BTreeSet::new())?;
                let index = if restore_index {
                    "--index"
                } else {
                    "--no-index"
                };
                // Relocating additions can overwrite ignored files outside the checked paths.
                self.write_git(&["-c", "merge.directoryRenames=false", "stash", "apply", index, "--", &id])
                    .map_err(|error| {
                        if self.status_output().is_ok_and(|status| {
                            status.split(|byte| *byte == 0).any(|line| line.starts_with(b"u "))
                        }) {
                            "The stash remains saved. Resolve the conflicts and review any changes Git applied.".into()
                        } else {
                            format!("The stash remains saved. Git may have applied some changes. {error}")
                        }
                    })
            }
            StashEdit::Drop { entries, row } => {
                if row >= entries.len() || self.stashes()? != entries {
                    return Err(
                        "The stash list changed. Nothing was dropped. Please select an entry again.".into(),
                    );
                }
                self.write_git(&["stash", "drop", "--", &format!("stash@{{{row}}}")])
            }
        }
    }

    fn preserve_local_stash_files<'a>(
        &self,
        paths: impl Iterator<Item = &'a [u8]>,
        captured: BTreeSet<&[u8]>,
    ) -> Result<()> {
        let mut paths = paths.peekable();
        if paths.peek().is_none() {
            return Ok(());
        }
        // --directory can hide files under a directory replacing a tracked file.
        let output = self.run(&["ls-files", "--others", "-z"], &[0])?;
        let key = |path: &[u8]| {
            if cfg!(windows) && self.distro.is_none() {
                String::from_utf8_lossy(path).to_lowercase().into_bytes()
            } else {
                path.to_vec()
            }
        };
        let protected: BTreeSet<_> = nul_paths(&output)
            .filter(|path| !captured.contains(path))
            .map(|path| key(path.strip_suffix(b"/").unwrap_or(path)))
            .collect();
        for path in paths {
            let mut path = key(path);
            let exact = protected.contains(&path);
            let ancestor = path
                .iter()
                .enumerate()
                .filter(|(_, byte)| **byte == b'/')
                .any(|(index, _)| protected.contains(&path[..index]));
            path.push(b'/');
            let descendant = protected
                .range(path.clone()..)
                .next()
                .is_some_and(|candidate| candidate.starts_with(&path));
            if exact || ancestor || descendant {
                return Err(
                    "This stash operation could replace an ignored or untracked file.".into(),
                );
            }
        }
        Ok(())
    }
}

fn nul_paths(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::repository::{tests::branch_fixture_git, wsl};

    #[test]
    fn stash_edits_preserve_unselected_files_and_guard_apply_and_drop() {
        for bridged in [false, true] {
            if bridged && !cfg!(unix) {
                continue;
            }
            let fixture = tempfile::tempdir().unwrap();
            branch_fixture_git(
                fixture.path(),
                &["init", "--initial-branch=main", "--template="],
            );
            verify_stash_edits(fixture.path(), bridged);
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a Windows host with Git in a WSL distro"]
    fn stash_edits_through_wsl() {
        let fixture = crate::repository::tests::wsl_worktree();
        verify_stash_edits(fixture.path(), false);
    }

    fn verify_stash_edits(root: &Path, bridged: bool) {
        let locks = tempfile::tempdir().unwrap();
        let (mut repo, _) = Repository::open(root.to_owned(), None).unwrap();
        if bridged {
            repo.wsl = Some(Arc::new(wsl::Transport::default()));
        }
        let git = |args: &[&str]| repo.line(args).unwrap();
        let write = |path, text| fs::write(root.join(path), text).unwrap();
        let read = |path| fs::read_to_string(root.join(path)).unwrap();
        let set_stage = |text| {
            write("tracked", text);
            git(&["add", "--", "tracked"]);
        };
        git(&["config", "user.name", "Unstaged Test"]);
        git(&["config", "user.email", "fixture@example.invalid"]);
        git(&["config", "commit.gpgSign", "false"]);
        git(&["config", "core.autocrlf", "false"]);
        write(".gitignore", "ignored\n");
        write("other", "base\n");
        write("tracked", "base\n");
        git(&["add", "."]);
        git(&["commit", "-m", "Base"]);
        let (repo, _) = repo.refresh().unwrap();
        let edit = |edit| repo.edit_stash_with_lock_directory(edit, locks.path());
        let save = |message: &str, include_untracked| StashEdit::Save {
            expected: Arc::new(repo.stash_index().unwrap().0),
            message: message.to_owned(),
            include_untracked,
        };

        set_stage("old stage\n");
        let head = git(&["rev-parse", "HEAD"]);
        for marker in [".git/CHERRY_PICK_HEAD", ".git/REVERT_HEAD"] {
            write(marker, &head);
            assert!(
                edit(save("", false))
                    .unwrap_err()
                    .contains("cherry-pick or revert")
            );
            assert_eq!(read(marker), head);
            assert_eq!(git(&["show", ":tracked"]), "old stage");
            fs::remove_file(root.join(marker)).unwrap();
        }
        git(&["update-index", "--assume-unchanged", "other"]);
        write("other", "private\n");
        assert!(
            edit(save("", false))
                .unwrap_err()
                .contains("assume-unchanged")
        );
        assert_eq!(read("other"), "private\n");
        git(&["update-index", "--no-assume-unchanged", "other"]);
        write("other", "stash side file\n");
        let stale_save = save("tracked only", false);
        set_stage("new stage\n");
        assert!(edit(stale_save).unwrap_err().contains("index"));
        assert!(repo.stashes().unwrap().is_empty());
        write("tracked", "stash final\n");
        write("loose", "untracked\n");
        write("ignored", "ignored\n");
        edit(save("--tracked only", false)).unwrap();
        assert_eq!(read("tracked"), "base\n");
        assert_eq!(read("other"), "base\n");
        assert_eq!(read("loose"), "untracked\n");
        assert_eq!(read("ignored"), "ignored\n");
        assert_eq!(git(&["diff", "--cached", "--name-only"]), "");
        let entries = repo.stashes().unwrap();
        let id = entries[0].id.clone();
        let apply = |restore_index| StashEdit::Apply {
            expected: repo.head.clone(),
            id: id.clone(),
            restore_index,
        };
        assert!(edit(apply(false)).unwrap_err().contains("clean index"));
        assert!(edit(save("", false)).unwrap_err().contains("no changes"));

        // A terminal starts a newer stash between opening and confirming Drop.
        git(&[
            "--no-literal-pathspecs",
            "stash",
            "push",
            "--include-untracked",
            "--message",
            "external",
        ]);
        let error = edit(StashEdit::Drop { entries, row: 0 }).unwrap_err();
        assert!(error.contains("select an entry again"));
        let entries = repo.stashes().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].id, id);

        let confirmed = apply(true);
        git(&["switch", "-c", "external"]);
        assert!(edit(confirmed).unwrap_err().contains("HEAD changed"));
        let target = repo.stash_index().unwrap().0.head;
        edit(StashEdit::Apply {
            expected: target,
            id: id.clone(),
            restore_index: true,
        })
        .unwrap();
        assert_eq!(git(&["show", ":tracked"]), "new stage");
        assert_eq!(read("tracked"), "stash final\n");
        assert_eq!(read("other"), "stash side file\n");
        assert!(!root.join("loose").exists());
        assert_eq!(repo.stashes().unwrap(), entries);
        git(&["reset", "--hard", "HEAD"]);
        git(&["switch", "-"]);
        git(&["config", "stash.index", "true"]);
        edit(apply(false)).unwrap();
        assert_eq!(git(&["show", ":tracked"]), "base");
        assert_eq!(read("tracked"), "stash final\n");
        git(&["reset", "--hard", "HEAD"]);

        edit(StashEdit::Apply {
            expected: repo.head.clone(),
            id: entries[0].id.clone(),
            restore_index: false,
        })
        .unwrap();
        assert_eq!(read("loose"), "untracked\n");
        edit(save("include loose", true)).unwrap();
        assert!(!root.join("loose").exists());
        assert_eq!(read("ignored"), "ignored\n");
        let entries = repo.stashes().unwrap();
        assert_eq!(entries[2].id, id);

        set_stage("committed edit\n");
        git(&["commit", "-m", "Conflicting edit"]);
        assert!(edit(apply(false)).unwrap_err().contains("HEAD changed"));
        // A fresh Stashes preview is authoritative even when Changes still has the old HEAD.
        let target = repo.stash_index().unwrap().0.head;
        let error = edit(StashEdit::Apply {
            expected: target.clone(),
            id: id.clone(),
            restore_index: false,
        })
        .unwrap_err();
        assert!(error.contains("stash remains saved"));
        assert_eq!(repo.stashes().unwrap(), entries);
        assert_eq!(repo.commit_index().unwrap().conflicts, 1);
        assert_eq!(read("other"), "stash side file\n");

        edit(StashEdit::Drop {
            entries: entries.clone(),
            row: 2,
        })
        .unwrap();
        assert_eq!(repo.stashes().unwrap(), entries[..2]);

        git(&["reset", "--hard", "HEAD"]);
        fs::remove_file(root.join("tracked")).unwrap();
        fs::create_dir(root.join("tracked")).unwrap();
        write("tracked/ignored", "private\n");
        write("tracked/loose", "local\n");
        for include in [false, true] {
            assert!(edit(save("", include)).unwrap_err().contains("replace"));
            assert_eq!(read("tracked/ignored"), "private\n");
            assert_eq!(read("tracked/loose"), "local\n");
        }
        fs::remove_dir_all(root.join("tracked")).unwrap();
        git(&["restore", "tracked"]);

        fs::create_dir(root.join("dir")).unwrap();
        write("dir/ignored", "private\n");
        write("dir/file", "saved\n");
        git(&["add", "dir/file"]);
        edit(save("", false)).unwrap();
        let id = repo.stashes().unwrap()[0].id.clone();
        edit(StashEdit::Apply {
            expected: target.clone(),
            id,
            restore_index: false,
        })
        .unwrap();
        assert_eq!(read("dir/ignored"), "private\n");
        assert_eq!(read("dir/file"), "saved\n");
        git(&["reset", "--hard", "HEAD"]);
        let entries = repo.stashes().unwrap();

        fs::create_dir_all(root.join(".git/info")).unwrap();
        write(".git/info/exclude", "tracked\nadded\n");
        git(&["rm", "--cached", "--", "tracked"]);
        write("tracked", "ignored replacement\n");
        for include_untracked in [false, true] {
            let error = edit(save("blocked", include_untracked)).unwrap_err();
            assert!(error.contains("replace an ignored or untracked file"));
            assert_eq!(read("tracked"), "ignored replacement\n");
            assert_eq!(repo.stashes().unwrap(), entries);
        }
        git(&["reset", "--hard", "HEAD"]);

        write("added", "stash side addition\n");
        git(&["add", "-f", "--", "added"]);
        edit(save("add an ignored path", false)).unwrap();
        write("added", "ignored replacement\n");
        let entries = repo.stashes().unwrap();
        let error = edit(StashEdit::Apply {
            expected: target.clone(),
            id: entries[0].id.clone(),
            restore_index: false,
        })
        .unwrap_err();
        assert!(error.contains("replace an ignored or untracked file"));
        assert_eq!(read("added"), "ignored replacement\n");
        assert_eq!(repo.stashes().unwrap(), entries);

        fs::create_dir(root.join("backend")).unwrap();
        write("backend/source", "source\n");
        git(&["add", "backend"]);
        git(&["commit", "-m", "Backend"]);
        write("backend/ignored", "example\n");
        git(&["add", "-f", "backend/ignored"]);
        edit(save("config", false)).unwrap();
        let id = repo.stashes().unwrap()[0].id.clone();
        git(&["mv", "backend", "api"]);
        git(&["commit", "-m", "Rename backend"]);
        write("api/ignored", "private\n");
        edit(StashEdit::Apply {
            expected: repo.stash_index().unwrap().0.head,
            id,
            restore_index: false,
        })
        .unwrap();
        assert_eq!(read("api/ignored"), "private\n");
        assert_eq!(read("backend/ignored"), "example\n");
        git(&["reset", "--hard", "HEAD"]);

        git(&["init", "--template=", "nested"]);
        let nested = |args: &[&str]| git(&[&["-C", "nested"][..], args].concat());
        nested(&["config", "user.name", "Unstaged Test"]);
        nested(&["config", "user.email", "fixture@example.invalid"]);
        write("nested/file", "original\n");
        nested(&["add", "file"]);
        nested(&["commit", "--no-gpg-sign", "-m", "Nested"]);
        fs::remove_file(root.join("other")).unwrap();
        fs::rename(root.join("nested"), root.join("other")).unwrap();
        write("tracked", "another edit\n");
        for include in [false, true] {
            assert!(edit(save("", include)).unwrap_err().contains("nested Git"));
            assert!(root.join("other/.git/HEAD").exists());
        }
        git(&["rm", "--cached", "other"]);
        for include in [false, true] {
            assert!(edit(save("", include)).unwrap_err().contains("replace"));
            assert!(root.join("other/.git/HEAD").exists());
            assert_eq!(read("other/file"), "original\n");
        }
        fs::rename(root.join("other"), root.join("nested")).unwrap();
        git(&["restore", "--staged", "other"]);
        git(&["restore", "other", "tracked"]);
        assert!(edit(save("", true)).unwrap_err().contains("no changes"));
        write(
            ".gitmodules",
            "[submodule \"nested\"]\n\tpath = nested\n\turl = ./nested\n",
        );
        git(&["add", ".gitmodules", "nested"]);
        assert!(
            repo.stash_index()
                .unwrap()
                .0
                .changes(IndexSide::Staged)
                .iter()
                .any(|change| change.path == "nested")
        );
        git(&["commit", "-m", "Add gitlink"]);
        git(&["config", "submodule.nested.ignore", "dirty"]);
        write("nested/file", "local edit\n");
        let (index, dirty) = repo.stash_index().unwrap();
        assert!(dirty);
        assert!(index.changes(IndexSide::Unstaged).is_empty());
        assert!(edit(save("", false)).unwrap_err().contains("no changes"));
        assert_eq!(read("nested/file"), "local edit\n");
        let (current, _) = repo.refresh().unwrap();
        assert!(
            current
                .edit_stash_with_lock_directory(
                    StashEdit::Apply {
                        expected: current.head.clone(),
                        id: entries[0].id.clone(),
                        restore_index: false
                    },
                    locks.path()
                )
                .unwrap_err()
                .contains("clean index")
        );
        nested(&["commit", "-am", "Advance", "--no-gpg-sign"]);
        assert!(edit(save("", false)).unwrap_err().contains("no changes"));
        git(&["add", "nested"]);
        let before = repo.stashes().unwrap();
        // Git versions and submodule settings differ on saving a staged gitlink alone.
        match edit(save("", false)) {
            Ok(()) => assert_eq!(repo.stashes().unwrap().len(), before.len() + 1),
            Err(error) => {
                assert!(error.contains("did not create"));
                assert_eq!(repo.stashes().unwrap(), before);
            }
        }
        git(&["add", "nested"]);
        git(&["config", "submodule.nested.ignore", "all"]);
        write("other", "mixed\n");
        let (preview, _) = repo.stash_index().unwrap();
        assert_eq!(preview.changes(IndexSide::Staged)[0].path, "nested");
        git(&["restore", "--staged", "nested"]);
        assert!(!preview.matches_stash_save(&repo.stash_index().unwrap().0, false));
        git(&["add", "-f", "nested"]);
        edit(save("", false)).unwrap();
        assert_eq!(
            git(&["rev-parse", "stash^2:nested"]),
            nested(&["rev-parse", "HEAD"])
        );
    }
}

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use gpui_kit::*;

use crate::repository::{Change, OUTDATED, Repository, Result};

use super::Review;

pub(super) type WorktreeScan = Result<(Repository, Vec<Change>)>;

#[derive(Default)]
pub(super) struct Worktree {
    pub(super) repo: Option<Repository>,
    pub(super) changes: Arc<[Change]>,
    scan: Option<Task<()>>,
    pub(super) stale: bool,
    pub(super) message: Option<String>,
}

impl Worktree {
    pub(super) fn is_scanning(&self) -> bool {
        self.scan.is_some()
    }
}

impl Review {
    pub(super) fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open a Git worktree".into()),
        });
        cx.spawn(async move |view, cx| match picker.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    let _ = view.update(cx, |view, cx| view.open(path, cx));
                }
            }
            Ok(Err(error)) => {
                let _ = view.update(cx, |view, cx| {
                    view.worktree.message =
                        Some(format!("Could not open the folder picker. {error}"));
                    cx.notify();
                });
            }
            _ => {}
        })
        .detach();
    }

    fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.reset_notes(cx) {
            return;
        }
        self.revoke_navigation();
        self.worktree.repo = None;
        self.diff.current = None;
        self.worktree.changes = Arc::default();
        self.scan(Some(path), cx);
    }

    pub(super) fn scan(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.notes.saving() {
            return;
        }
        let repo = self.worktree.repo.clone();
        let previous_path = self
            .diff
            .current
            .as_ref()
            .and_then(|current| self.worktree.changes.get(current.index))
            .map(|change| change.path.clone());
        self.diff.cancel_file_load();
        self.worktree.message = None;
        self.navigation.clear_destination();
        self.load_worktree(
            move || {
                if let Some(path) = path {
                    Repository::open(path)
                } else {
                    repo.ok_or("Open a worktree first.")?.refresh()
                }
            },
            previous_path,
            cx,
        );
    }

    pub(super) fn load_worktree(
        &mut self,
        scan: impl FnOnce() -> WorktreeScan + Send + 'static,
        previous_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.worktree.scan = Some(cx.spawn(async move |view, cx| {
            let result = cx.background_executor().spawn(async move { scan() }).await;
            let _ = view.update(cx, |view, cx| {
                view.worktree.scan = None;
                match result {
                    Ok((repo, changes)) => {
                        let selected = previous_path
                            .and_then(|path| changes.iter().position(|change| change.path == path))
                            .or_else(|| changes.iter().position(|change| !change.untracked))
                            .unwrap_or(0);
                        view.revoke_for_worktree(&repo);
                        let new_worktree = view.worktree.repo.as_ref().is_none_or(|previous| {
                            previous.directory != repo.directory || previous.distro != repo.distro
                        });
                        view.worktree.repo = Some(repo);
                        view.worktree.changes = changes.into();
                        view.sidebar
                            .set_changes(&view.worktree.changes, new_worktree);
                        view.diff.current = None;
                        view.diff.cache.clear();
                        view.worktree.stale = false;
                        view.select(selected, cx);
                        view.reload_notes(cx);
                    }
                    Err(error) => view.show_error(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn show_error(&mut self, error: String) {
        self.worktree.stale |= error == OUTDATED;
        if self.diff.current.is_some() {
            self.navigation.message = Some(error);
        } else {
            self.worktree.message = Some(error);
        }
    }

    pub(super) fn watch_displayed_file(cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let current = view.update(cx, |view, _| {
                    let file = view.diff.current.as_ref()?;
                    if view.worktree.is_scanning()
                        || view.worktree.stale
                        || view.diff.pending.is_some()
                    {
                        return None;
                    }
                    Some((
                        view.worktree.repo.clone()?,
                        view.worktree.changes.get(file.index)?.path.clone(),
                        file.snapshot.revision.clone(),
                        file.view.entity_id(),
                    ))
                });
                let Ok(current) = current else { break };
                let Some((repo, path, revision, entity)) = current else {
                    continue;
                };
                let changed = cx
                    .background_executor()
                    .spawn(async move {
                        repo.file_revision(Path::new(&path))
                            .is_ok_and(|actual| actual != revision)
                    })
                    .await;
                if changed {
                    let _ = view.update(cx, |view, cx| {
                        if view
                            .diff
                            .current
                            .as_ref()
                            .is_some_and(|current| current.view.entity_id() == entity)
                        {
                            view.worktree.stale = true;
                            cx.notify();
                        }
                    });
                }
            }
        })
        .detach();
    }
}

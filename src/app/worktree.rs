use std::{path::Path, sync::Arc, time::Duration};

use gpui_kit::*;

use crate::repository::{
    BranchCatalog, BranchOperation, Change, GitAction, OUTDATED, Repository, Result,
};

use super::{Review, recent_folders};

pub(super) type WorktreeScan = Result<(Repository, Vec<Change>)>;
type BranchFailure = Option<(String, u64)>;

#[derive(Default)]
pub(super) struct Worktree {
    pub(super) repo: Option<Repository>,
    pub(super) changes: Arc<[Change]>,
    scan: Option<Task<()>>,
    pub(super) switching: bool,
    pub(super) open_error: Option<(String, Option<u64>)>,
    pub(super) sidebar_width: Option<Pixels>,
    pub(super) width_save: Option<Task<()>>,
    pub(super) stale: bool,
    pub(super) message: Option<String>,
    pub(super) git_failure: Option<u64>,
    pub(super) branch_progress: Option<&'static str>,
}

impl Worktree {
    pub(super) fn is_scanning(&self) -> bool {
        self.scan.is_some()
    }
}

impl Review {
    pub(super) fn can_open_folder(&self) -> bool {
        !self.worktree.is_scanning()
            && !self.commit.is_writing()
            && !self.push.is_writing()
            && !self.dropping_stash()
            && !self.remote_sync.is_running()
            && !self.recent.is_removing()
            && !self.notes.saving()
    }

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
                    let _ = view.update(cx, |view, cx| {
                        view.open_worktree(move |action| Repository::open(path, Some(action)), cx);
                    });
                }
            }
            Ok(Err(error)) => {
                let _ = view.update(cx, |view, cx| {
                    view.show_changes();
                    view.show_error(format!("Could not open the folder picker. {error}"));
                    cx.notify();
                });
            }
            _ => {}
        })
        .detach();
    }

    pub(super) fn open_worktree(
        &mut self,
        scan: impl FnOnce(GitAction) -> WorktreeScan + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open_folder() {
            return;
        }
        if !self.can_leave_notes(cx) {
            self.show_changes();
            return;
        }
        self.worktree.switching = self.worktree.repo.is_some();
        self.worktree.open_error = None;
        let action = self.git_console.history.action("Open folder", false);
        let worker_action = action.clone();
        self.load_worktree(move || scan(worker_action), action, None, true, cx);
    }

    pub(super) fn refresh_worktree(&mut self, cx: &mut Context<Self>) {
        if self.notes.saving()
            || self.worktree.is_scanning()
            || self.commit.is_writing()
            || self.push.is_writing()
            || self.dropping_stash()
            || self.remote_sync.is_running()
        {
            return;
        }
        let action = self.git_console.history.action("Refresh", false);
        self.remote_sync.clear_result();
        self.rescan_worktree(action, cx);
    }

    pub(super) fn rescan_after_pull(&mut self, action: GitAction, cx: &mut Context<Self>) {
        self.worktree.stale = true;
        self.worktree.branch_progress = Some("Refreshing after Pull…");
        self.rescan_worktree(action, cx);
    }

    fn rescan_worktree(&mut self, action: GitAction, cx: &mut Context<Self>) {
        let Some(repo) = self.worktree.repo.clone() else {
            return;
        };
        let previous_path = self.displayed_path();
        self.prepare_scan();
        let repo = repo.with_git_action(action.clone());
        self.load_worktree(move || repo.refresh(), action, previous_path, false, cx);
    }

    pub(super) fn write_branch(
        &mut self,
        catalog: Arc<BranchCatalog>,
        operation: BranchOperation,
        cx: &mut Context<Self>,
    ) {
        self.write_and_refresh(
            operation.label(),
            operation.progress(),
            move |repo| repo.change_branch(&catalog, operation),
            cx,
        );
    }

    pub(super) fn write_and_refresh(
        &mut self,
        label: &'static str,
        progress: &'static str,
        edit: impl FnOnce(&Repository) -> Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.worktree.repo.clone() else {
            return;
        };
        let previous_path = self.displayed_path();
        self.remote_sync.clear_result();
        self.prepare_scan();
        self.worktree.branch_progress = Some(progress);
        let action = self.git_console.history.action(label, false);
        let repo = repo.with_git_action(action.clone());
        let write = action.clone();
        self.scan_worktree(
            move || {
                let failure = edit(&repo).err().map(|error| {
                    let id = write.record_failure(&error, &repo.label());
                    (error, id)
                });
                (repo.refresh(), failure)
            },
            action,
            previous_path,
            false,
            cx,
        );
    }

    fn displayed_path(&self) -> Option<String> {
        self.diff
            .current
            .as_ref()
            .and_then(|current| self.worktree.changes.get(current.index))
            .map(|change| change.path.clone())
    }

    fn prepare_scan(&mut self) {
        self.show_changes();
        self.branches = Default::default();
        self.remote_sync.cancel_status_read();
        self.commit.cancel_reads();
        self.diff.cancel_file_load();
        self.worktree.open_error = None;
        self.worktree.message = None;
        self.worktree.git_failure = None;
        self.navigation.clear_destination();
    }

    pub(super) fn load_worktree(
        &mut self,
        scan: impl FnOnce() -> WorktreeScan + Send + 'static,
        action: GitAction,
        previous_path: Option<String>,
        remember: bool,
        cx: &mut Context<Self>,
    ) {
        self.scan_worktree(move || (scan(), None), action, previous_path, remember, cx);
    }

    fn scan_worktree(
        &mut self,
        scan: impl FnOnce() -> (WorktreeScan, BranchFailure) + Send + 'static,
        action: GitAction,
        previous_path: Option<String>,
        remember: bool,
        cx: &mut Context<Self>,
    ) {
        self.worktree.scan = Some(cx.spawn(async move |view, cx| {
            let (result, recent, failure, branch_failure) = cx
                .background_executor()
                .spawn(async move {
                    let (result, branch_failure) = scan();
                    let recent = result.as_ref().ok().filter(|_| remember).map(|(repo, _)| {
                        (
                            recent_folders::remember(repo.location()),
                            super::sidebar_width::load(&repo.label()),
                        )
                    });
                    let failure = result.is_err().then(|| action.failure_id()).flatten();
                    (result, recent, failure, branch_failure)
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.worktree.scan = None;
                let switching = std::mem::take(&mut view.worktree.switching);
                let branch_write = view.worktree.branch_progress.take().is_some();
                if let Some((recent, width)) = recent {
                    view.revoke_navigation();
                    view.notes = Default::default();
                    view.commit = Default::default();
                    view.dismiss_remote_dialogs(cx);
                    view.remote_sync = Default::default();
                    view.prepare_scan();
                    view.worktree.sidebar_width = width;
                    view.recent.apply(recent);
                }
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
                        if view.commit.reviewing && !view.worktree.changes.is_empty() {
                            view.select(selected, cx);
                        } else {
                            view.commit.reviewing = false;
                        }
                        view.reload_notes(cx);
                        view.reload_remote_status(cx);
                    }
                    Err(error) if switching => {
                        view.worktree.open_error = Some((error, failure));
                        view.reload_remote_status(cx);
                        cx.notify();
                        return;
                    }
                    Err(error) => {
                        if branch_write {
                            view.diff.current = None;
                            view.diff.cache.clear();
                            view.worktree.changes = Arc::default();
                            view.sidebar.set_changes(&[], false);
                            view.worktree.stale = true;
                        }
                        view.show_git_error(error, failure);
                    }
                }
                if let Some((error, id)) = branch_failure {
                    let error = view
                        .worktree
                        .message
                        .as_ref()
                        .map_or_else(|| error.clone(), |scan| format!("{error}\n{scan}"));
                    view.show_git_error(error, Some(id));
                }
                view.reload_commit_index(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn show_error(&mut self, error: String) {
        self.show_git_error(error, None);
    }

    pub(super) fn show_git_error(&mut self, error: String, failure: Option<u64>) {
        self.worktree.git_failure = failure;
        self.worktree.stale |= error == OUTDATED;
        if self.commit.reviewing && self.diff.current.is_some() {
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

use std::{sync::Arc, time::Duration};

use gpui_kit::{
    base::Disableable as _,
    component::{
        IndexPath, Sizable as _, WindowExt,
        button::Button,
        dialog::{DialogEntrance, DialogId},
        diff::{DiffFile, DiffMode, DiffState},
        input::{InputEvent, InputState},
        searchable_list::SearchableVec,
        select::{SelectEvent, SelectState},
    },
    *,
};

use crate::repository::{OutgoingCommit, PushChanges, PushPreview};

use super::{Review, diff::highlight};

mod view;

#[derive(Clone)]
struct Inputs {
    remote: Entity<SelectState<SearchableVec<SharedString>>>,
    destination: Entity<InputState>,
}

#[derive(Default)]
pub(super) struct PushView {
    pub(super) dialog: Option<DialogId>,
    inputs: Option<Inputs>,
    branch: String,
    set_upstream: bool,
    preview: Option<Arc<PushPreview>>,
    commits: Vec<Arc<OutgoingCommit>>,
    commit: Option<usize>,
    changes: Option<Arc<PushChanges>>,
    file: usize,
    diff: Option<Entity<DiffState>>,
    mode: Option<DiffMode>,
    loading: Option<Task<()>>,
    more: Option<Task<()>>,
    loading_files: Option<Task<()>>,
    loading_diff: Option<Task<()>>,
    writing: Option<Task<()>>,
    error: Option<String>,
    destination_error: Option<String>,
    preview_error: Option<String>,
    attempt: Option<u64>,
    success: bool,
}

impl PushView {
    pub(super) fn is_writing(&self) -> bool {
        self.writing.is_some()
    }

    fn has_net_diff(&self) -> bool {
        self.preview.as_ref().is_some_and(|preview| {
            preview.destination_known() && preview.behind == 0 && preview.count > 0
        })
    }

    fn clear_diff(&mut self) {
        self.loading_diff = None;
        self.diff = None;
        self.preview_error = None;
    }

    fn clear_files(&mut self) {
        self.loading_files = None;
        self.changes = None;
        self.clear_diff();
    }
}

impl Review {
    pub(super) fn push_button(&self, cx: &Context<Self>) -> Button {
        Button::new("open-push")
            .label("Push…")
            .small()
            .disabled(!self.can_open_folder())
            .on_click(cx.listener(|view, _, window, cx| view.open_push(window, cx)))
    }

    fn open_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self
            .worktree
            .repo
            .clone()
            .filter(|_| self.can_open_folder())
        else {
            return;
        };
        let inputs = Inputs {
            remote: cx.new(|cx| SelectState::new(SearchableVec::new(Vec::new()), None, window, cx)),
            destination: cx.new(|cx| InputState::new(window, cx).placeholder("Branch name")),
        };
        self.push = PushView {
            inputs: Some(inputs.clone()),
            mode: Some(DiffMode::Unified),
            ..Default::default()
        };
        cx.subscribe(&inputs.remote, |view, _, SelectEvent::Confirm(_), cx| {
            view.load_push_preview(false, cx);
        })
        .detach();
        cx.subscribe(&inputs.destination, |view, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                view.load_push_preview(true, cx);
            }
        })
        .detach();

        let view = cx.weak_entity();
        self.push.dialog = Some(window.open_dialog(cx, move |dialog, window, cx| {
            let (content, max_width) = view
                .update(cx, |review, cx| {
                    let width = if review.push.branch.is_empty() {
                        440.
                    } else {
                        1080.
                    };
                    (Some(review.push_content(window, cx)), px(width))
                })
                .unwrap_or((None, px(440.)));
            let cancel = view.clone();
            let close = view.clone();
            dialog
                .title("Push commits")
                .width((window.viewport_size().width - px(36.)).min(max_width))
                .margin_top(px(16.))
                .entrance(DialogEntrance::None)
                .overlay_closable(false)
                .close_button(false)
                .children(content)
                .on_ok(|_, _, cx| {
                    // Enter belongs to the focused control in this review dialog.
                    cx.propagate();
                    false
                })
                .on_cancel(move |_, _, cx| {
                    cancel
                        .read_with(cx, |review, _| !review.push.is_writing())
                        .unwrap_or(true)
                })
                .on_close(move |_, _, cx| {
                    let _ = close.update(cx, |review, cx| {
                        review.push = PushView::default();
                        cx.notify();
                    });
                })
        }));
        let repo = repo.with_git_action(
            self.git_console
                .history
                .action("Read push destination", true),
        );
        self.push.loading = Some(cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { repo.push_setup() })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.push.loading = None;
                match result {
                    Ok(setup) => {
                        view.push.branch = setup.branch;
                        view.push.set_upstream = setup.set_upstream;
                        inputs.remote.update(cx, |select, cx| {
                            select.set_items(
                                SearchableVec::new(
                                    setup
                                        .remotes
                                        .into_iter()
                                        .map(SharedString::from)
                                        .collect::<Vec<_>>(),
                                ),
                                window,
                                cx,
                            );
                            select.set_selected_index(
                                Some(IndexPath::new(setup.remote)),
                                window,
                                cx,
                            );
                        });
                        inputs.destination.update(cx, |input, cx| {
                            input.set_value(setup.destination, window, cx)
                        });
                        view.load_push_preview(false, cx);
                    }
                    Err(error) => view.push.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn load_push_preview(&mut self, debounce: bool, cx: &mut Context<Self>) {
        let (Some(repo), Some(inputs)) = (self.worktree.repo.clone(), &self.push.inputs) else {
            return;
        };
        if self.push.is_writing() || self.push.success || self.push.branch.is_empty() {
            return;
        }
        let Some(remote) = inputs.remote.read(cx).selected_value().cloned() else {
            return;
        };
        let destination = inputs.destination.read(cx).value().to_string();
        let branch = self.push.branch.clone();
        self.push.loading = None;
        self.push.more = None;
        self.push.preview = None;
        self.push.commits.clear();
        self.push.commit = None;
        self.push.clear_files();
        self.push.error = None;
        self.push.destination_error = None;
        self.push.attempt = None;
        if destination.is_empty() {
            cx.notify();
            return;
        }
        let repo = repo.with_git_action(self.git_console.history.action("Preview push", true));
        self.push.loading = Some(cx.spawn(async move |view, cx| {
            if debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
            }
            let result = cx
                .background_executor()
                .spawn(async move {
                    let preview = repo.push_preview(&branch, &remote, &destination)?;
                    let commits = repo.outgoing_commits(&preview, 0)?;
                    Ok::<_, String>((preview, commits))
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.push.loading = None;
                match result {
                    Ok((preview, commits)) => {
                        view.push.preview = Some(Arc::new(preview));
                        view.push.commits = commits.into_iter().map(Arc::new).collect();
                        let initial = (!view.push.has_net_diff() && !view.push.commits.is_empty())
                            .then_some(0);
                        view.select_push_commit(initial, cx);
                    }
                    Err(error) => view.push.destination_error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn load_more_commits(&mut self, cx: &mut Context<Self>) {
        let (Some(repo), Some(preview)) = (self.worktree.repo.clone(), self.push.preview.clone())
        else {
            return;
        };
        let skip = self.push.commits.len();
        if skip >= preview.count || self.push.more.is_some() {
            return;
        }
        let repo = repo.with_git_action(
            self.git_console
                .history
                .action("Read outgoing commits", true),
        );
        self.push.more = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { repo.outgoing_commits(&preview, skip) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.push.more = None;
                match result {
                    Ok(commits) => view.push.commits.extend(commits.into_iter().map(Arc::new)),
                    Err(error) => view.push.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn select_push_commit(&mut self, commit: Option<usize>, cx: &mut Context<Self>) {
        let (Some(repo), Some(preview)) = (self.worktree.repo.clone(), self.push.preview.clone())
        else {
            return;
        };
        if commit.is_none() && !self.push.has_net_diff() {
            return;
        }
        let selected = commit.and_then(|row| self.push.commits.get(row).cloned());
        self.push.commit = commit;
        self.push.clear_files();
        let repo =
            repo.with_git_action(self.git_console.history.action("Read outgoing files", true));
        self.push.loading_files = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { repo.push_changes(&preview, selected.as_deref()) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.push.loading_files = None;
                match result {
                    Ok(changes) => {
                        view.push.changes = Some(Arc::new(changes));
                        view.select_push_file(0, cx);
                    }
                    Err(error) => view.push.preview_error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn select_push_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let (Some(repo), Some(changes)) = (self.worktree.repo.clone(), self.push.changes.clone())
        else {
            return;
        };
        let Some(file) = changes.files.get(index).cloned() else {
            return;
        };
        self.push.file = index;
        self.push.clear_diff();
        let repo =
            repo.with_git_action(self.git_console.history.action("Read outgoing diff", true));
        let catalog = self.languages.catalog.clone();
        self.push.loading_diff = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let patch = repo.push_patch(&changes, &file)?;
                    let files = DiffFile::parse(&patch).map_err(|error| error.to_string())?;
                    Ok::<_, String>(
                        files
                            .into_iter()
                            .map(|file| highlight(file, &repo, &catalog))
                            .collect::<Vec<_>>(),
                    )
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.push.loading_diff = None;
                match result {
                    Ok(files) => {
                        let mode = view.push.mode.unwrap_or(view.diff.mode);
                        let diff = cx.new(|cx| DiffState::new(files, cx).with_mode(mode));
                        cx.observe(&diff, |_, _, cx| cx.notify()).detach();
                        view.push.diff = Some(diff);
                    }
                    Err(error) => view.push.preview_error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn confirm_push(&mut self, cx: &mut Context<Self>) {
        let (Some(repo), Some(preview)) = (self.worktree.repo.clone(), self.push.preview.clone())
        else {
            return;
        };
        let upstream = self.push.set_upstream;
        if !self.can_open_folder() || self.push.success || !preview.can_push(upstream) {
            return;
        }
        self.push.error = None;
        self.push.attempt = None;
        let action = self.git_console.history.action("Push branch", false);
        let repo = repo.with_git_action(action.clone());
        self.push.writing = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let result = repo.push_branch(&preview, upstream);
                    let attempt = match &result {
                        Ok(()) => action.last_attempt_id(),
                        Err(error) => Some(action.record_failure(error, &repo.label())),
                    };
                    (result, attempt)
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.push.writing = None;
                let (result, attempt) = result;
                view.push.attempt = attempt;
                match result {
                    Ok(()) => {
                        view.push.success = true;
                        if let Some(id) = attempt.filter(|_| view.git_console.open) {
                            view.show_git_attempt(id, cx);
                        }
                    }
                    Err(error) => {
                        view.push.error = Some(error);
                        if let Some(id) = attempt {
                            view.show_git_attempt(id, cx);
                        }
                    }
                }
                view.refresh_worktree(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }
}

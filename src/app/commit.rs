mod conflicts;

use std::{collections::BTreeSet, ops::Range, sync::Arc};

use gpui_kit::{
    base::{Disableable as _, Selectable as _, StyledExt as _},
    component::{
        Icon, IconName, Sizable as _,
        button::{Button, ButtonVariants as _},
        diff::{Diff, DiffFile, DiffMode, DiffState},
        input::{Textarea, TextareaState},
        theme::ActiveTheme as _,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::repository::{
    Change, ChangeKind, CommitIndex, GitOperation, IndexEdit, IndexSide, OUTDATED,
};

use super::{
    Review,
    changes_view::{Row, file_parts},
    diff::highlight,
};

#[derive(Default)]
pub(super) struct CommitView {
    pub(super) reviewing: bool,
    composing: bool,
    message: Option<Entity<TextareaState>>,
    pub(super) index: Option<Arc<CommitIndex>>,
    selected: Option<(IndexSide, usize)>,
    anchor: Option<(IndexSide, usize)>,
    selection: BTreeSet<usize>,
    scroll: UniformListScrollHandle,
    scan: Option<Task<()>>,
    index_error: Option<String>,
    pub(super) diff: Option<Entity<DiffState>>,
    conflicts: conflicts::Conflicts,
    diff_task: Option<Task<()>>,
    diff_error: Option<String>,
    write: Option<Task<()>>,
    terminal: Option<Task<()>>,
    terminal_error: Option<String>,
    progress: Option<&'static str>,
    write_error: Option<String>,
    success: Option<String>,
}

impl CommitView {
    pub(super) fn is_writing(&self) -> bool {
        self.write.is_some()
    }

    pub(super) fn cancel_reads(&mut self) {
        self.scan = None;
        self.diff_task = None;
        self.diff = None;
        self.conflicts = Default::default();
        self.diff_error = None;
    }

    fn count(&self, side: IndexSide) -> usize {
        self.index
            .as_ref()
            .map_or(0, |index| index.changes(side).len())
    }

    pub(super) fn selected_staged_move(&self) -> Option<&Change> {
        let index = self.index.as_ref()?;
        let (side, row) = find_staging_path(index, IndexSide::Staged, self.selected_path()?)?;
        let change = &index.changes(side)[row];
        (side == IndexSide::Staged && matches!(change.kind, ChangeKind::Moved { .. }))
            .then_some(change)
    }

    pub(super) fn selected_change(&self) -> Option<&Change> {
        let (side, row) = self.selected?;
        self.index.as_ref()?.changes(side).get(row)
    }

    fn selected_path(&self) -> Option<&str> {
        Some(&self.selected_change()?.path)
    }

    fn select_one(&mut self, selected: Option<(IndexSide, usize)>) {
        self.selected = selected;
        self.anchor = selected;
        self.selection.clear();
        if let Some((_, row)) = selected {
            self.selection.insert(row);
        }
    }

    fn is_selected(&self, side: IndexSide, row: usize) -> bool {
        self.anchor.is_some_and(|(section, _)| side == section) && self.selection.contains(&row)
    }
}

impl Review {
    fn select_staging_row(
        &mut self,
        side: IndexSide,
        row: usize,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        if self.commit_busy() {
            return;
        }
        let anchor = self.commit.anchor.filter(|(section, _)| *section == side);
        if anchor.is_none() || (!modifiers.control && !modifiers.shift) {
            self.commit.select_one(Some((side, row)));
        } else if modifiers.shift {
            let rows = self.sidebar.index_rows(side);
            let position = |index| rows.iter().position(|row| row.file_index() == Some(index));
            let Some(end) = position(row) else { return };
            let start = anchor.and_then(|(_, row)| position(row)).unwrap_or(end);
            if !modifiers.control {
                self.commit.selection.clear();
            }
            self.commit.selection.extend(
                rows[start.min(end)..=start.max(end)]
                    .iter()
                    .filter_map(Row::file_index),
            );
            self.commit.selected = Some((side, row));
        } else {
            if !self.commit.selection.insert(row) {
                self.commit.selection.remove(&row);
            }
            self.commit.anchor = Some((side, row));
            self.commit.selected = self
                .commit
                .selection
                .get(&row)
                .or(self.commit.selection.first())
                .map(|row| (side, *row));
        }
        if self.commit.reviewing
            && let Some(index) = self.staging_review_index()
        {
            self.select(index, cx);
        } else {
            self.show_index_diff(cx);
        }
    }

    pub(super) fn reveal_staging_selection(&mut self) {
        let (Some((side, row)), Some(index)) = (self.commit.selected, &self.commit.index) else {
            return;
        };
        self.sidebar
            .reveal_path(&index.changes(side)[row].path, index);
        if let Some(position) = self
            .sidebar
            .index_rows(side)
            .iter()
            .position(|item| item.file_index() == Some(row))
        {
            let row = index_row_position(
                (side, position),
                self.sidebar.index_rows(IndexSide::Staged).len(),
            );
            self.commit
                .scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    pub(super) fn reveal_review_file(&mut self, row: usize) {
        let Some(index) = &self.commit.index else {
            return;
        };
        let path = &self.worktree.changes[row].path;
        if self.commit.selected_path() != Some(path) {
            let side = self
                .commit
                .selected
                .map_or(IndexSide::Staged, |(side, _)| side);
            let selected = find_staging_path(index, side, path);
            self.commit.select_one(selected);
        }
        self.reveal_staging_selection();
    }

    pub(super) fn staging_review_index(&self) -> Option<usize> {
        let path = self.commit.selected_path()?;
        self.worktree
            .changes
            .binary_search_by(|change| change.path.as_str().cmp(path))
            .ok()
    }

    pub(super) fn show_index_diff(&mut self, cx: &mut Context<Self>) {
        self.commit.reviewing = false;
        self.navigation.clear_destination();
        self.reload_commit_diff(cx);
        cx.notify();
    }

    fn edit_staging_rows(
        &mut self,
        side: IndexSide,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.commit_write_blocked() {
            return;
        }
        let Some(index) = &self.commit.index else {
            return;
        };
        let changes: Vec<_> = index
            .changes(side)
            .iter()
            .enumerate()
            .filter(|(index, change)| {
                change.kind != ChangeKind::Conflicted
                    && row.is_none_or(|clicked| {
                        clicked == *index
                            || (self.commit.is_selected(side, clicked)
                                && self.commit.is_selected(side, *index))
                    })
            })
            .map(|(_, change)| change.clone())
            .collect();
        if changes.is_empty() {
            return;
        }
        if let Some(row) = row {
            self.commit.selected = Some((side, row));
        }
        self.commit.reviewing = false;
        self.edit_commit_index(IndexEdit::Files(side, changes), window, cx);
    }

    fn open_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.commit.message.get_or_insert_with(|| {
            let input =
                cx.new(|cx| TextareaState::new(window, cx).placeholder("Describe your changes"));
            cx.observe(&input, |_, _, cx| cx.notify()).detach();
            input
        });
        self.commit.composing = true;
        input.update(cx, |input, cx| input.focus(window, cx));
        self.reveal_staging_selection();
        cx.notify();
    }

    pub(super) fn reload_commit_index(&mut self, cx: &mut Context<Self>) {
        if self.worktree.is_scanning() || self.commit.is_writing() {
            return;
        }
        let Some(repo) = self.worktree.repo.clone() else {
            return;
        };
        self.commit.cancel_reads();
        self.commit.index_error = None;
        self.commit.terminal_error = None;
        let action = self.git_console.history.action("Read commit index", false);
        let repo = repo.with_git_action(action.clone());
        self.commit.scan = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    repo.commit_index().inspect_err(|error| {
                        action.record_failure(error, &repo.label());
                    })
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.commit.scan = None;
                match result {
                    Ok(index) => {
                        view.sidebar.rebuild_index(&index);
                        let path = if view.commit.reviewing {
                            view.diff
                                .pending
                                .or_else(|| view.diff.current.as_ref().map(|file| file.index))
                                .and_then(|row| view.worktree.changes.get(row))
                                .map(|change| change.path.as_str())
                        } else {
                            view.commit.selected_path()
                        };
                        let side = view
                            .commit
                            .selected
                            .map_or(IndexSide::Staged, |(side, _)| side);
                        let selected = path
                            .and_then(|path| find_staging_path(&index, side, path))
                            .or_else(|| {
                                index
                                    .changes(IndexSide::Unstaged)
                                    .iter()
                                    .position(|change| change.kind == ChangeKind::Conflicted)
                                    .map(|row| (IndexSide::Unstaged, row))
                            })
                            .or_else(|| {
                                [IndexSide::Staged, IndexSide::Unstaged]
                                    .into_iter()
                                    .find_map(|side| {
                                        view.sidebar
                                            .index_rows(side)
                                            .iter()
                                            .find_map(Row::file_index)
                                            .map(|row| (side, row))
                                    })
                            });
                        view.commit.select_one(selected);
                        view.commit.index = Some(Arc::new(index));
                        view.reveal_staging_selection();
                        view.reload_commit_diff(cx);
                    }
                    Err(error) => {
                        view.commit.index = None;
                        view.commit.select_one(None);
                        view.commit.index_error = Some(error);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn commit_busy(&self) -> bool {
        self.worktree.is_scanning() || self.commit.scan.is_some() || self.commit.is_writing()
    }

    fn commit_write_blocked(&self) -> bool {
        self.commit_busy()
            || self.notes.saving()
            || self.push.is_writing()
            || self.remote_sync.is_running()
    }

    pub(super) fn reload_commit_diff(&mut self, cx: &mut Context<Self>) {
        if self.commit.reviewing || self.commit_busy() {
            return;
        }
        self.commit.diff = None;
        self.commit.conflicts = Default::default();
        self.commit.diff_task = None;
        self.commit.diff_error = None;
        let (Some((side, row)), Some(index), Some(repo)) = (
            self.commit.selected,
            self.commit.index.clone(),
            self.worktree.repo.clone(),
        ) else {
            return;
        };
        let Some(change) = index.changes(side).get(row).cloned() else {
            return;
        };
        let action = self.git_console.history.action("Open index diff", false);
        let repo = repo.with_git_action(action.clone());
        let catalog = self.languages.catalog.clone();
        self.commit.diff_task = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    repo.index_patch(&index, side, &change)
                        .and_then(|patch| {
                            if patch.text.is_empty() {
                                return Err(OUTDATED.into());
                            }
                            DiffFile::parse(&patch.text)
                                .map_err(|error| error.to_string())
                                .map(|files| {
                                    let blocks = files
                                        .first()
                                        .zip(patch.conflict)
                                        .map(|(file, source)| {
                                            conflicts::Conflicts::load(file, source)
                                        })
                                        .unwrap_or_default();
                                    let files = files
                                        .into_iter()
                                        .map(|file| highlight(file, &repo, &catalog))
                                        .collect::<Vec<_>>();
                                    (files, blocks)
                                })
                        })
                        .inspect_err(|error| {
                            if error != OUTDATED {
                                action.record_failure(error, &repo.label());
                            }
                        })
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.commit.diff_task = None;
                match result {
                    Ok((files, blocks)) => {
                        let mode = view.diff.mode;
                        let diff = cx.new(|cx| {
                            let mut diff = DiffState::new([], cx).with_mode(mode);
                            diff.set_files(files, cx);
                            blocks.reveal(&mut diff, cx);
                            diff
                        });
                        cx.observe(&diff, |_, _, cx| cx.notify()).detach();
                        view.commit.diff = Some(diff);
                        view.commit.conflicts = blocks;
                    }
                    Err(error) => view.commit.diff_error = Some(error),
                }
                cx.notify();
            });
        }));
    }

    fn edit_commit_index(&mut self, edit: IndexEdit, window: &mut Window, cx: &mut Context<Self>) {
        if self.commit_write_blocked() {
            return;
        }
        let (Some(index), Some(repo)) = (self.commit.index.clone(), self.worktree.repo.clone())
        else {
            return;
        };
        let committing = matches!(edit, IndexEdit::Commit(_));
        self.commit.cancel_reads();
        self.commit.write_error = None;
        self.commit.success = None;
        self.commit.progress = Some(edit.progress());
        let action = self.git_console.history.action(edit.label(), false);
        let repo = repo.with_git_action(action.clone());
        self.commit.write = Some(cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    repo.edit_index(&index, edit).map_err(|error| {
                        let id = action.record_failure(&error, &repo.label());
                        (error, id)
                    })
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.commit.write = None;
                view.commit.progress = None;
                match result {
                    Ok(oid) if committing => {
                        if let Some(input) = &view.commit.message {
                            input.update(cx, |input, cx| input.set_value("", window, cx));
                        }
                        view.commit.composing = false;
                        view.commit.success = Some(oid.map_or_else(
                            || "Commit created".into(),
                            |oid| format!("Committed {}", oid.get(..12).unwrap_or(&oid)),
                        ));
                    }
                    Ok(_) => {}
                    Err((error, id)) => {
                        view.commit.write_error = Some(error);
                        view.show_git_attempt(id, cx);
                    }
                }
                view.worktree.stale = true;
                view.refresh_worktree(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn staging_files(&self, cx: &Context<Self>) -> impl IntoElement {
        let staged = self.sidebar.index_rows(IndexSide::Staged).len();
        let unstaged = self.sidebar.index_rows(IndexSide::Unstaged).len();
        uniform_list(
            "staging-files",
            2 + staged.max(1) + unstaged.max(1),
            cx.processor(|review, range: Range<usize>, _, cx| {
                range
                    .map(|row| review.commit_row(row, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.commit.scroll)
        .flex_1()
        .min_h_0()
    }

    fn open_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.worktree.repo.clone() else {
            return;
        };
        self.commit.terminal_error = None;
        self.commit.terminal = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { repo.open_terminal() })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.commit.terminal = None;
                view.commit.terminal_error = result.err();
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn resolution_banner(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let index = self.commit.index.as_ref()?;
        let title = resolution_title(index.operation, index.conflicts)?;
        let guidance = match (index.conflicts, index.operation) {
            (0, Some(GitOperation::Merge)) => "Finish the merge in Git, then refresh.",
            (0, Some(GitOperation::Rebase)) => "Continue the rebase in Git, then refresh.",
            _ => "Resolve and stage the files in Git, then refresh.",
        };
        let message = self.commit.terminal_error.as_deref().unwrap_or(guidance);
        let theme = cx.theme();
        Some(
            div()
                .id("git-resolution")
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .bg(if self.commit.terminal_error.is_some() {
                    theme.danger.opacity(0.06)
                } else {
                    theme.warning.opacity(0.1)
                })
                .text_sm()
                .child(
                    Icon::new(gpui_kit::assets::IconName::CircleAlert)
                        .size(px(16.))
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .gap_x_3()
                        .child(div().font_semibold().child(title))
                        .child(div().min_w_0().max_w_full().child(message.to_owned())),
                )
                .child(
                    Button::new("open-terminal")
                        .small()
                        .label("Open terminal")
                        .tooltip("Open a terminal in this worktree")
                        .disabled(self.commit_busy() || self.commit.terminal.is_some())
                        .on_click(cx.listener(|view, _, _, cx| view.open_terminal(cx))),
                ),
        )
    }

    pub(super) fn commit_footer(&self, window: &Window, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let staged = self.commit.count(IndexSide::Staged);
        let busy = self.commit_busy();
        let resolving = self
            .commit
            .index
            .as_ref()
            .is_some_and(|index| index.conflicts > 0 || index.operation.is_some());
        let mut footer = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_1p5()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(theme.border);
        let action = if let Some(input) = self
            .commit
            .message
            .as_ref()
            .filter(|_| self.commit.composing)
        {
            footer = footer
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .child(div().text_sm().font_semibold().child("Commit message"))
                        .child(
                            Button::new("toggle-commit-message")
                                .ghost()
                                .small()
                                .icon(IconName::ChevronDown)
                                .tooltip("Collapse commit message")
                                .accessibility_label("Collapse commit message")
                                .aria_expanded(true)
                                .disabled(self.commit.is_writing())
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.commit.composing = false;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    Textarea::new(input)
                        .w_full()
                        .h(px(64.))
                        .bordered(false)
                        .border_1()
                        .border_color(if input.read(cx).focus_handle(cx).is_focused(window) {
                            theme.muted_foreground
                        } else {
                            theme.input
                        })
                        .aria_label("Commit message")
                        .readonly(self.commit.is_writing()),
                );
            let has_message = !input.read(cx).text().to_string().trim().is_empty();
            let input = input.clone();
            Button::new("commit-index")
                .label(if self.commit.progress == Some("Committing…") {
                    "Committing…"
                } else {
                    "Commit"
                })
                .disabled(self.commit_write_blocked() || resolving || staged == 0 || !has_message)
                .on_click(cx.listener(move |view, _, window, cx| {
                    let message = input.read(cx).text().to_string();
                    if !message.trim().is_empty() {
                        view.edit_commit_index(IndexEdit::Commit(message), window, cx);
                    }
                }))
        } else {
            Button::new("toggle-commit-message")
                .label("Commit…")
                .aria_expanded(false)
                .disabled(busy || staged == 0 || resolving)
                .on_click(cx.listener(|view, _, window, cx| view.open_commit_message(window, cx)))
        };
        let status = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(format!("{staged} staged"))
            .children(
                self.commit
                    .success
                    .iter()
                    .map(|message| div().truncate().child(message.clone())),
            );
        footer.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(status)
                .child(action.primary().small()),
        )
    }

    pub(super) fn staging_diff(&mut self, window: &mut Window, cx: &Context<Self>) -> Div {
        // The pinned header's height is only known after the first layout.
        if std::mem::take(&mut self.commit.conflicts.initial_scroll) {
            cx.on_next_frame(window, |view, _, cx| {
                if let Some(diff) = &view.commit.diff {
                    diff.update(cx, |state, cx| view.commit.conflicts.reveal(state, cx));
                }
            });
        }
        let theme = cx.theme();
        let conflict = self
            .commit
            .selected_change()
            .filter(|change| change.kind == ChangeKind::Conflicted);
        let compact_conflict = conflict.is_some() && window.viewport_size().width < px(760.);
        let comparison = div().flex_1().min_w_0().truncate().text_sm();
        let comparison = if let Some(index) =
            self.commit.index.as_ref().filter(|_| conflict.is_some())
        {
            let (ours, theirs) = self.commit.conflicts.labels(index);
            let side = |id: &'static str, color: Hsla, label: String| {
                div()
                    .id(id)
                    .min_w_0()
                    .truncate()
                    .text_color(color.blend(theme.foreground.opacity(0.45)))
                    .child(label.clone())
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(window, cx)
                    })
            };
            comparison
                .flex()
                .gap_3()
                .when(compact_conflict, |row| row.gap_1())
                .child(side("ours", theme.danger, format!("− {ours}")))
                .child(side("theirs", theme.success, format!("+ {theirs}")))
        } else {
            comparison
                .text_color(theme.muted_foreground)
                .child(match self.commit.selected {
                    Some((IndexSide::Staged, _)) => "HEAD → Index",
                    Some((IndexSide::Unstaged, _)) => "Index → Working tree",
                    None => "Staging",
                })
        };
        let hint = self
            .commit
            .progress
            .or(self.worktree.branch_progress)
            .or_else(|| self.commit_busy().then_some("Refreshing index…"))
            .or_else(|| self.commit.diff_task.is_some().then_some("Loading diff…"));
        let empty = if self.commit.index.as_ref().is_some_and(|index| {
            index.changes(IndexSide::Staged).is_empty()
                && index.changes(IndexSide::Unstaged).is_empty()
        }) {
            "No staged or unstaged changes."
        } else {
            "Select a file to preview its changes."
        };
        let error = self
            .commit
            .write_error
            .as_deref()
            .or(self.commit.index_error.as_deref())
            .or(self.worktree.message.as_deref());
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(40.))
                    .px_3()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .when(compact_conflict, |row| row.px_2().gap_1())
                    .child(comparison)
                    .when(conflict.is_some() && self.commit.diff.is_some(), |row| {
                        row.child(self.commit.conflicts.controls(cx))
                    })
                    .children(self.staging_review_index().map(|index| {
                        Button::new("review-file")
                            .ghost()
                            .small()
                            .label(if compact_conflict {
                                "Review"
                            } else {
                                "Review file"
                            })
                            .tooltip("Compare HEAD to the working tree")
                            .disabled(self.commit_busy())
                            .on_click(cx.listener(move |view, _, _, cx| view.select(index, cx)))
                    }))
                    .child(
                        Button::new("staging-diff-mode")
                            .ghost()
                            .small()
                            .label(if self.diff.mode == DiffMode::Unified {
                                "Split"
                            } else {
                                "Inline"
                            })
                            .disabled(self.commit.diff.is_none())
                            .on_click(cx.listener(|view, _, _, cx| view.toggle_diff_mode(cx))),
                    ),
            )
            .children(error.map(|error| {
                div()
                    .id("staging-error")
                    .max_h(px(68.))
                    .flex_shrink_0()
                    .overflow_y_scroll()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .bg(theme.danger.opacity(0.07))
                    .child(error.to_owned())
                    .children(self.git_failure_link(cx))
            }))
            .child(div().flex_1().min_h_0().min_w_0().child(
                if let Some(diff) = &self.commit.diff {
                    self.commit
                        .conflicts
                        .decorate(Diff::new(diff), cx)
                        .size_full()
                        .into_any_element()
                } else {
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .items_center()
                        .justify_center()
                        .px_4()
                        .text_sm()
                        .text_center()
                        .text_color(theme.muted_foreground)
                        .children(conflict.filter(|_| hint.is_none()).map(|change| {
                            let path = change.path.clone();
                            div()
                                .id("conflicted-path")
                                .max_w_full()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_middle()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.foreground)
                                .child(path.clone())
                                .tooltip(move |window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(path.clone())
                                        .build(window, cx)
                                })
                        }))
                        .child(
                            hint.or(self.commit.diff_error.as_deref())
                                .unwrap_or(empty)
                                .to_owned(),
                        )
                        .into_any_element()
                },
            ))
    }

    fn commit_row(&self, row: usize, cx: &Context<Self>) -> Div {
        let staged = self.sidebar.index_rows(IndexSide::Staged).len().max(1);
        let (side, offset, label, action, bulk_action, icon) = if row <= staged {
            (
                IndexSide::Staged,
                row,
                "Staged",
                "Unstage",
                "Unstage all",
                IconName::Minus,
            )
        } else {
            (
                IndexSide::Unstaged,
                row - staged - 1,
                "Unstaged",
                "Stage",
                "Stage all",
                IconName::Plus,
            )
        };
        let theme = cx.theme();
        let line = div()
            .w_full()
            .h(px(28.))
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .text_sm();
        let changes = self
            .commit
            .index
            .as_ref()
            .map_or(&[][..], |index| index.changes(side));
        if offset == 0 {
            let heading = line
                .pl_3()
                .font_semibold()
                .when(side == IndexSide::Unstaged, |heading| {
                    heading.border_t_1().border_color(theme.border)
                });
            return heading
                .child(label)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(changes.len().to_string()),
                )
                .child(div().flex_1())
                .child(
                    Button::new(bulk_action)
                        .ghost()
                        .compact()
                        .small()
                        .label(bulk_action)
                        .disabled(
                            self.commit_write_blocked()
                                || !changes
                                    .iter()
                                    .any(|change| change.kind != ChangeKind::Conflicted),
                        )
                        .when(
                            changes
                                .iter()
                                .any(|change| change.kind == ChangeKind::Conflicted),
                            |button| button.tooltip("Conflicted files are skipped"),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.edit_staging_rows(side, None, window, cx)
                        })),
                );
        }
        let Some(item) = self.sidebar.index_rows(side).get(offset - 1) else {
            return line
                .px_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if self.commit_busy() {
                    "Reading files…"
                } else {
                    "No files"
                });
        };
        let (index, depth) =
            match item {
                Row::File { index, depth } => (*index, *depth),
                Row::Folder { path, depth } => {
                    let expanded = !self.sidebar.is_collapsed(path);
                    let path = path.clone();
                    return line.child(
                        Button::new(("index-folder", row))
                            .ghost()
                            .small()
                            .w_full()
                            .h(px(26.))
                            .aria_expanded(expanded)
                            .tooltip(path.clone())
                            .disabled(self.commit_busy())
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .pl(px((*depth).min(8) as f32 * 12.))
                                    .child(
                                        Icon::new(if expanded {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        })
                                        .with_size(px(12.)),
                                    )
                                    .child(
                                        Icon::new(if expanded {
                                            IconName::FolderOpen
                                        } else {
                                            IconName::Folder
                                        })
                                        .with_size(px(14.)),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .child(file_parts(&path).1.to_owned()),
                                    ),
                            )
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.toggle_staging_folder(&path, cx)
                            })),
                    );
                }
            };
        let Some(change) = changes.get(index) else {
            return line;
        };
        let (status, color) = match &change.kind {
            ChangeKind::Added => (
                if change.untracked {
                    "Untracked"
                } else {
                    "Added"
                },
                theme.success,
            ),
            ChangeKind::Removed => ("Deleted", theme.danger),
            ChangeKind::Modified => ("Modified", theme.muted_foreground),
            ChangeKind::Moved { .. } => ("Renamed", theme.info),
            ChangeKind::Conflicted => ("Conflict", theme.warning),
        };
        let path_label = if let ChangeKind::Moved { from } = &change.kind {
            format!("{status} · {from} → {}", change.path)
        } else {
            format!("{status} · {}", change.path)
        };
        let counts = div()
            .flex_shrink_0()
            .flex()
            .gap_1()
            .text_xs()
            .font_family(theme.mono_font_family.clone());
        let count_value = |prefix, count, color: Hsla| {
            div()
                .text_color(if count == 0 {
                    theme.muted_foreground
                } else {
                    color.blend(theme.foreground.opacity(0.45))
                })
                .child(format!("{prefix}{count}"))
        };
        let (counts, tooltip) = if change.kind == ChangeKind::Conflicted {
            (counts, path_label)
        } else if let Some(lines) = change.counts {
            (
                counts
                    .child(count_value('+', lines.added, theme.success))
                    .child(count_value('−', lines.removed, theme.danger)),
                format!(
                    "{path_label} · {} added, {} removed",
                    lines.added, lines.removed
                ),
            )
        } else {
            (
                counts.text_color(theme.muted_foreground).child("—"),
                format!("{path_label} · Line counts unavailable"),
            )
        };
        let selected = self.commit.is_selected(side, index);
        let (directory, name) = file_parts(&change.path);
        let action_label = if selected && self.commit.selection.len() > 1 {
            format!("{action} selected files")
        } else {
            action.to_owned()
        };
        line.child(
            div()
                .w_full()
                .min_w_0()
                .h(px(26.))
                .flex()
                .items_center()
                .gap_1()
                .rounded(theme.radius)
                .when(change.kind == ChangeKind::Conflicted, |row| row.pr_1())
                .when(selected, |row| row.bg(theme.muted_foreground.opacity(0.23)))
                .child(
                    div().flex_1().min_w_0().child(
                        Button::new(("index-file", row))
                            .ghost()
                            .small()
                            .w_full()
                            .h(px(26.))
                            .pl(px(4. + depth.min(8) as f32 * 12.))
                            .pr_0()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div().min_w_0().truncate().child(name.to_owned()),
                                            )
                                            .children((depth == 0 && !directory.is_empty()).then(
                                                || {
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(directory.to_owned())
                                                },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(color.blend(theme.foreground.opacity(0.45)))
                                            .child(status),
                                    )
                                    .child(counts),
                            )
                            .accessibility_label(tooltip.clone())
                            .tooltip(tooltip)
                            .selected(selected)
                            .when(selected, |button| button.bg(transparent_black()))
                            .disabled(self.commit_busy())
                            .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                                view.select_staging_row(side, index, event.modifiers(), cx);
                            })),
                    ),
                )
                .children((change.kind != ChangeKind::Conflicted).then(|| {
                    Button::new(("index-edit", row))
                        .ghost()
                        .small()
                        .size(px(26.))
                        .icon(icon)
                        .tooltip(action_label.clone())
                        .accessibility_label(if selected && self.commit.selection.len() > 1 {
                            action_label
                        } else {
                            format!("{action} {}", change.path)
                        })
                        .disabled(self.commit_write_blocked())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.edit_staging_rows(side, Some(index), window, cx)
                        }))
                })),
        )
    }
}

fn resolution_title(operation: Option<GitOperation>, conflicts: usize) -> Option<String> {
    let operation = operation.map(|op| match op {
        GitOperation::Merge => "Merge in progress",
        GitOperation::Rebase => "Rebase in progress",
    });
    let count = match conflicts {
        0 => return operation.map(str::to_owned),
        1 => "1 conflicted file".to_owned(),
        n => format!("{n} conflicted files"),
    };
    Some(match operation {
        Some(title) => format!("{title} · {count}"),
        None => count,
    })
}

fn find_staging_path(
    index: &CommitIndex,
    side: IndexSide,
    path: &str,
) -> Option<(IndexSide, usize)> {
    [side, IndexSide::Staged, IndexSide::Unstaged]
        .into_iter()
        .find_map(|side| {
            index
                .changes(side)
                .binary_search_by(|change| change.path.as_str().cmp(path))
                .ok()
                .map(|row| (side, row))
        })
}

fn index_row_position((side, row): (IndexSide, usize), staged: usize) -> usize {
    match side {
        IndexSide::Staged => row + 1,
        IndexSide::Unstaged => row + staged.max(1) + 2,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::{fs, process::Command, time::Duration};

    use gpui_kit::{Modifiers, assets, init, platform, px, size};

    use crate::app::open_review_window;
    use crate::repository::{GitHistory, IndexSide, Repository};

    #[test]
    fn resolution_notice_survives_staging_until_git_finishes() {
        use super::{GitOperation::*, resolution_title};
        assert_eq!(
            resolution_title(Some(Merge), 2).as_deref(),
            Some("Merge in progress · 2 conflicted files")
        );
        assert_eq!(
            resolution_title(Some(Rebase), 0).as_deref(),
            Some("Rebase in progress")
        );
        assert_eq!(
            resolution_title(None, 1).as_deref(),
            Some("1 conflicted file")
        );
        assert_eq!(resolution_title(None, 0), None);
    }

    #[test]
    fn staged_selection_and_whole_file_review_share_the_workspace() {
        let fixture = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let result = Command::new("git")
                .current_dir(fixture.path())
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        };
        git(&["init", "--quiet", "--template=", "--initial-branch=main"]);
        fs::write(fixture.path().join("alpha.txt"), "base\n").unwrap();
        fs::write(fixture.path().join("original.txt"), "staged\n").unwrap();
        fs::write(fixture.path().join("previous.txt"), "removed\n").unwrap();
        git(&["add", "--", "alpha.txt", "original.txt", "previous.txt"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-m",
            "Base",
        ]);
        git(&["mv", "original.txt", "file.txt"]);
        git(&["mv", "previous.txt", "removed.txt"]);
        fs::remove_file(fixture.path().join("removed.txt")).unwrap();
        fs::write(fixture.path().join("alpha.txt"), "staged\n").unwrap();
        git(&["add", "--", "alpha.txt", "file.txt"]);
        fs::write(fixture.path().join("alpha.txt"), b"caf\xe9\n").unwrap();
        fs::write(fixture.path().join("file.txt"), "working\n").unwrap();
        let (repo, changes) = Repository::open(fixture.path().to_owned(), None).unwrap();

        platform::headless()
            .with_assets(assets::Assets)
            .run(move |cx| {
                init(cx);
                let opened = open_review_window(GitHistory::default(), None, cx);
                cx.spawn(async move |cx| {
                    let (window, review) = opened.await.unwrap();
                    window
                        .update(cx, |_, window, cx| {
                            window.resize(size(px(760.), px(600.)));
                            window.bounds_changed(cx);
                            review.update(cx, |view, cx| {
                                view.worktree.repo = Some(repo);
                                view.worktree.changes = changes.into();
                                view.sidebar.set_changes(&view.worktree.changes, true);
                                view.reload_commit_index(cx);
                                assert!(!view.commit.composing);
                                view.open_commit_message(window, cx);
                                view.commit
                                    .message
                                    .as_ref()
                                    .unwrap()
                                    .update(cx, |input, cx| {
                                        input.set_value("Keep this draft", window, cx);
                                    });
                            });
                        })
                        .unwrap();
                    for side in [IndexSide::Staged, IndexSide::Unstaged] {
                        for _ in 0..200 {
                            if review.read_with(cx, |view, _| {
                                !view.commit_busy() && view.commit.diff_task.is_none()
                            }) {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_millis(10))
                                .await;
                        }
                        window
                            .update(cx, |_, window, cx| {
                                window.draw(cx).clear(cx);
                                let view = review.read(cx);
                                assert_eq!(view.commit.count(IndexSide::Staged), 3);
                                assert_eq!(view.commit.count(IndexSide::Unstaged), 3);
                                let row = usize::from(side == IndexSide::Unstaged);
                                assert!(view.commit.selected == Some((side, row)));
                                assert_eq!(
                                    view.commit.diff.as_ref().unwrap().read(cx).files().len(),
                                    1
                                );
                                let input = view.commit.message.as_ref().unwrap().read(cx);
                                assert_eq!(input.value(), "Keep this draft");
                                let bounds = input.text_bounds().unwrap();
                                assert!(
                                    bounds.top() > px(44.)
                                        && bounds.bottom() < window.viewport_size().height
                                );
                            })
                            .unwrap();
                        if side == IndexSide::Staged {
                            review.update(cx, |view, cx| {
                                view.select_staging_row(
                                    IndexSide::Staged,
                                    1,
                                    Modifiers {
                                        control: true,
                                        ..Default::default()
                                    },
                                    cx,
                                );
                                assert!(view.commit.is_selected(IndexSide::Staged, 0));
                                assert!(view.commit.is_selected(IndexSide::Staged, 1));
                                view.select_staging_row(
                                    IndexSide::Unstaged,
                                    0,
                                    Modifiers::default(),
                                    cx,
                                );
                                view.select_staging_row(
                                    IndexSide::Unstaged,
                                    1,
                                    Modifiers {
                                        shift: true,
                                        ..Default::default()
                                    },
                                    cx,
                                );
                                assert!(view.commit.is_selected(IndexSide::Unstaged, 0));
                                assert!(view.commit.is_selected(IndexSide::Unstaged, 1));
                                assert!(!view.commit.is_selected(IndexSide::Staged, 0));
                            });
                        }
                    }
                    window
                        .update(cx, |_, window, cx| {
                            use gpui_kit::{
                                MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point,
                            };
                            // File history is right-aligned below the workspace tabs at 760 × 600.
                            let position = point(px(218.), px(94.));
                            window.dispatch_event(
                                PlatformInput::MouseDown(MouseDownEvent {
                                    button: MouseButton::Left,
                                    position,
                                    click_count: 1,
                                    ..Default::default()
                                }),
                                cx,
                            );
                            window.dispatch_event(
                                PlatformInput::MouseUp(MouseUpEvent {
                                    button: MouseButton::Left,
                                    position,
                                    click_count: 1,
                                    ..Default::default()
                                }),
                                cx,
                            );
                            assert!(review.read(cx).history.is_some());
                        })
                        .unwrap();
                    for _ in 0..200 {
                        if review.read_with(cx, |view, _| view.comparison.selected_file().is_some())
                        {
                            break;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                    }
                    window
                        .update(cx, |_, window, cx| {
                            window.draw(cx).clear(cx);
                            review.update(cx, |view, cx| {
                                assert_eq!(
                                    view.comparison.selected_file().unwrap().path,
                                    "original.txt"
                                );
                                view.leave_file_history(cx);
                                assert!(view.showing_changes());
                                assert_eq!(view.staging_review_index(), Some(1));
                                assert_eq!(view.commit.selected_path(), Some("file.txt"));
                            });
                        })
                        .unwrap();
                    for row in [1, 0] {
                        review.update(cx, |view, cx| view.select(row, cx));
                        for _ in 0..200 {
                            if review.read_with(cx, |view, _| view.diff.pending.is_none()) {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_millis(10))
                                .await;
                        }
                    }
                    review.update(cx, |view, cx| {
                        assert!(view.commit.reviewing);
                        assert!(
                            view.navigation
                                .message
                                .as_deref()
                                .unwrap()
                                .contains("UTF-8")
                        );
                        assert_eq!(view.diff.current.as_ref().unwrap().index, 1);
                        assert_eq!(view.file_history_target().unwrap().path, "alpha.txt");
                        view.show_index_diff(cx);
                        assert!(!view.commit.reviewing);
                        view.select_staging_row(IndexSide::Unstaged, 2, Modifiers::default(), cx);
                        assert_eq!(view.commit.selected_path(), Some("removed.txt"));
                        assert_eq!(view.staging_review_index(), None);
                        assert_eq!(
                            view.file_history_target().unwrap().baseline_path(),
                            "previous.txt"
                        );
                        assert_eq!(
                            view.commit.message.as_ref().unwrap().read(cx).value(),
                            "Keep this draft"
                        );
                    });
                    cx.update(|cx| cx.quit());
                    drop(fixture);
                })
                .detach();
            });
    }
}

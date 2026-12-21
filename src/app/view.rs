use gpui_kit::{
    base::{Disableable as _, Selectable as _, StyledExt as _},
    component::{
        IconName, ResizableState, Sizable as _,
        button::{Button, ButtonVariants as _},
        diff::{Diff, DiffDecoration, DiffLinePosition, DiffLineRange, DiffMode, DiffSide},
        h_resizable, resizable_panel,
        theme::ActiveTheme as _,
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::languages::{Origin, has_navigation};

use super::{Review, diff::HunkDirection};

fn line_decoration(position: &DiffLinePosition, color: Hsla) -> DiffDecoration {
    DiffDecoration::new(DiffLineRange::new(
        position.path().clone(),
        position.side(),
        position.line(),
        position.line(),
    ))
    .with_background(color)
}

impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(history) = &mut self.history {
            history.resize(window.viewport_size());
        }
        let theme = cx.theme();
        let window_width = window.viewport_size().width;
        let narrow_review = window_width < px(1000.);
        let compact_toolbar =
            narrow_review || (self.show_review_panel() && window_width < px(1240.));
        let worktree = if self.worktree.switching {
            div()
                .size_full()
                .flex()
                .justify_center()
                .items_center()
                .child("Opening worktree…")
                .into_any_element()
        } else {
            self.worktree_view(window, narrow_review, compact_toolbar, cx)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.header(window, cx))
            .when(!self.worktree.switching && self.showing_changes(), |root| {
                root.children(self.resolution_banner(cx))
            })
            .children(self.worktree.open_error.as_ref().map(|(error, failure)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.danger.opacity(0.06))
                    .text_sm()
                    .child(div().flex_1().min_w_0().child(error.clone()))
                    .children(failure.map(|id| self.git_attempt_link(id, cx)))
                    .child(
                        Button::new("dismiss-folder-error")
                            .ghost()
                            .small()
                            .icon(IconName::Close)
                            .accessibility_label("Dismiss folder error")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.worktree.open_error = None;
                                cx.notify();
                            })),
                    )
            }))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(worktree)
                    .children(
                        (!self.worktree.switching
                            && self.showing_changes()
                            && self.show_review_panel())
                        .then(|| self.review_panel(narrow_review, cx)),
                    ),
            )
            .children(
                self.push
                    .dialog
                    .is_none()
                    .then(|| self.git_console_view(window, cx)),
            )
    }
}

impl Review {
    fn header(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let compact = window.viewport_size().width < px(760.);
        let stale = self.showing_changes() && self.worktree.stale;
        let refresh = if self.history.is_some() {
            "Refresh history"
        } else if self.stashes.is_some() {
            "Refresh stashes"
        } else if stale {
            "Changes available · Refresh"
        } else {
            "Refresh"
        };
        let left = div()
            .flex()
            .items_center()
            .gap_1()
            .occlude()
            .children(
                self.worktree
                    .repo
                    .is_some()
                    .then(|| self.folder_actions(cx).small()),
            )
            .children(self.worktree.repo.is_some().then(|| {
                Button::new("refresh-changes")
                    .small()
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .tooltip(refresh)
                    .accessibility_label(refresh)
                    .when(stale && !compact, |button| button.label(refresh))
                    .when(stale && compact, |button| {
                        button.icon(assets::IconName::CircleDot)
                    })
                    .disabled(
                        self.worktree.is_scanning()
                            || self.notes.saving()
                            || self.commit.is_writing()
                            || self.push.is_writing()
                            || self.dropping_stash()
                            || self.remote_sync.is_running(),
                    )
                    .on_click(cx.listener(|view, _, window, cx| {
                        if view.history.is_some() {
                            view.open_history(window, cx)
                        } else if view.stashes.is_some() {
                            view.open_stashes(true, cx)
                        } else {
                            view.refresh_worktree(cx)
                        }
                    }))
            }));
        let title = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .justify_center()
            .gap_2()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_sm();
        let title = if let Some(repo) = &self.worktree.repo {
            let label = repo.label();
            title
                .id("worktree-environment")
                .child(
                    div()
                        .min_w_0()
                        .text_ellipsis_middle()
                        .font_semibold()
                        .child(super::recent_folders::folder_name(&repo.directory)),
                )
                .when(window.viewport_size().width >= px(580.), |title| {
                    title.child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .child(repo.environment_label()),
                    )
                })
                .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                .into_any_element()
        } else {
            title
                .font_semibold()
                .child(super::APP_TITLE)
                .into_any_element()
        };
        let right = div()
            .flex()
            .items_center()
            .gap_1()
            .occlude()
            .child(
                Button::new("new-window")
                    .small()
                    .ghost()
                    .icon(assets::IconName::AppWindow)
                    .tooltip("New window")
                    .accessibility_label("New window")
                    .on_click(cx.listener(|view, _, _, cx| view.open_new_window(cx))),
            )
            .child(
                self.language_button(cx)
                    .small()
                    .icon(assets::IconName::CodeXml)
                    .when(!compact, |button| button.label("Languages"))
                    .tooltip("Languages")
                    .accessibility_label("Languages"),
            )
            .children(
                (self.showing_changes() && self.worktree.repo.is_some()).then(|| {
                    self.review_button(compact, cx)
                        .small()
                        .icon(assets::IconName::MessageSquareText)
                        .selected(self.show_review_panel())
                }),
            );
        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .pr_3()
            .child(left)
            .child(title)
            .child(right);
        if cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Server) {
            return actions
                .flex_shrink_0()
                .h(px(44.))
                .pl_3()
                .border_b_1()
                .border_color(cx.theme().border)
                .into_any_element();
        }
        component::TitleBar::new()
            .h(px(44.))
            .bg(cx.theme().title_bar)
            // Keep the title's intrinsic width out of the caption buttons' layout.
            .child(actions.absolute().inset_0())
            .into_any_element()
    }

    fn worktree_view(
        &mut self,
        window: &mut Window,
        narrow_review: bool,
        compact_toolbar: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let diff = if let Some(history) = &self.history {
            self.history_detail(history, cx).into_any_element()
        } else if let Some(stashes) = &self.stashes {
            self.stash_detail(stashes, cx).into_any_element()
        } else if self.worktree.repo.is_none() {
            self.recent_folders_view(cx).into_any_element()
        } else if !self.commit.reviewing {
            self.staging_diff(window, cx).into_any_element()
        } else if let Some(source) = &self.navigation.source {
            let location = format!(
                "{} · Line {}",
                source.position.path(),
                source.position.line()
            );
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .items_center()
                        .px_3()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            Button::new("back-to-diff")
                                .ghost()
                                .label("Back to diff")
                                .on_click(
                                    cx.listener(|view, _, _, cx| view.back_from_definition(cx)),
                                ),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(location))
                        .children(self.git_failure_link(cx)),
                )
                .child(
                    div().min_h_0().flex_1().child(
                        Diff::new(&source.view)
                            .size_full()
                            .header_visible(false)
                            .decorations([line_decoration(&source.position, theme.selection)]),
                    ),
                )
                .into_any_element()
        } else if let Some(current) = &self.diff.current {
            let mode = self.diff.mode;
            let review = cx.weak_entity();
            let jump_marker = self
                .navigation
                .jump
                .as_ref()
                .map(|jump| line_decoration(&jump.position, theme.selection.opacity(0.45)));
            let hunk_marker = self
                .diff
                .hunk_position()
                .map(|position| line_decoration(&position, theme.selection.opacity(0.45)));
            let hunk_notice = self.diff.hunk_notice();
            let can_step_hunk = self.can_step_hunk();
            let navigation_available = self
                .worktree
                .changes
                .get(current.index)
                .zip(self.worktree.repo.as_ref())
                .is_some_and(|(change, repo)| {
                    has_navigation(&self.languages.catalog, repo, &change.path)
                });
            let hint = if self.worktree.is_scanning() {
                Some(
                    self.worktree
                        .branch_progress
                        .unwrap_or("Refreshing changes…"),
                )
            } else if self.diff.pending.is_some() {
                Some("Loading diff…")
            } else if self.navigation.is_looking_up() {
                Some("Finding definition…")
            } else {
                self.worktree
                    .message
                    .as_deref()
                    .or(hunk_notice)
                    .or(self.navigation.message.as_deref())
                    .or(navigation_available.then_some("Ctrl-click a symbol"))
            };
            let document = Diff::new(&current.view)
                .size_full()
                .decorations(jump_marker.into_iter().chain(hunk_marker))
                .on_text_click(move |hit, event, window, cx| {
                    let position = hit.position();
                    if !event.modifiers().control
                        || position.side() != DiffSide::Modified
                        || !navigation_available
                    {
                        return false;
                    }
                    let origin = Origin {
                        path: position.path().to_string(),
                        line: position.line(),
                        offset: hit.offset(),
                        text: hit.text().to_string(),
                    };
                    let _ = review.update(cx, |view, cx| view.go_to_definition(origin, window, cx));
                    true
                });
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .items_center()
                        .px_3()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .children(self.navigation.jump.is_some().then(|| {
                            Button::new("back-from-definition")
                                .ghost()
                                .label("Back")
                                .disabled(self.navigation.is_looking_up())
                                .on_click(
                                    cx.listener(|view, _, _, cx| view.back_from_definition(cx)),
                                )
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("HEAD → Working tree"),
                        )
                        .child(self.index_diff_button(cx))
                        .child(self.file_comment_button(current, compact_toolbar, cx))
                        .child(
                            Button::new("previous-hunk")
                                .ghost()
                                .icon(IconName::ArrowUp)
                                .accessibility_label("Previous hunk")
                                .tooltip("Previous hunk")
                                .disabled(!can_step_hunk)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.step_hunk(HunkDirection::Previous, cx);
                                })),
                        )
                        .child(
                            Button::new("next-hunk")
                                .ghost()
                                .icon(IconName::ArrowDown)
                                .accessibility_label("Next hunk")
                                .tooltip("Next hunk")
                                .disabled(!can_step_hunk)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.step_hunk(HunkDirection::Next, cx);
                                })),
                        )
                        .child(
                            Button::new("diff-mode")
                                .ghost()
                                .label(if mode == DiffMode::Split {
                                    if compact_toolbar {
                                        "Inline"
                                    } else {
                                        "Inline view"
                                    }
                                } else {
                                    if compact_toolbar {
                                        "Split"
                                    } else {
                                        "Split view"
                                    }
                                })
                                .on_click(cx.listener(|view, _, _, cx| view.toggle_diff_mode(cx))),
                        ),
                )
                .children(hint.map(|hint| {
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x_2()
                        .px_3()
                        .py_1()
                        .text_sm()
                        .when(self.worktree.git_failure.is_some(), |banner| {
                            banner
                                .bg(theme.danger.opacity(0.07))
                                .border_b_1()
                                .border_color(theme.border)
                        })
                        .text_color(
                            if hunk_notice == Some(hint) || self.worktree.git_failure.is_some() {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            },
                        )
                        .child(div().max_w_full().child(hint.to_owned()))
                        .children(self.git_failure_link(cx))
                }))
                .child(
                    div()
                        .min_h_0()
                        .flex_1()
                        .capture_any_mouse_down(
                            cx.listener(|view, _, _, cx| view.reset_hunk_position(cx)),
                        )
                        .capture_key_down(
                            cx.listener(|view, _, _, cx| view.reset_hunk_position(cx)),
                        )
                        .child(self.annotate_diff(document, current, cx)),
                )
                .into_any_element()
        } else {
            let message = if self.worktree.is_scanning() {
                self.worktree.branch_progress.unwrap_or("Reading worktree…")
            } else if self.diff.pending.is_some() {
                "Loading diff…"
            } else if let Some(message) = &self.worktree.message {
                message
            } else {
                "No uncommitted changes."
            };
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .px_6()
                .text_color(theme.muted_foreground)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(message.to_owned())
                        .children(self.commit.reviewing.then(|| self.index_diff_button(cx)))
                        .children(self.git_failure_link(cx)),
                )
                .into_any_element()
        };

        let diff = div().size_full().min_w_0().min_h_0().child(diff);
        if let Some(sidebar) = self
            .history
            .as_ref()
            .map(|history| self.history_sidebar(history, cx))
            .or_else(|| {
                self.stashes
                    .as_ref()
                    .map(|stashes| self.stash_sidebar(stashes, cx))
            })
            .or_else(|| self.changes_sidebar(window, cx))
        {
            let sidebar = div()
                .size_full()
                .flex()
                .flex_col()
                .child(self.workspace_tabs(cx))
                .children(self.file_history_action(cx))
                .child(div().min_h_0().flex_1().child(sidebar));
            let window_width = window.viewport_size().width;
            let available = if self.showing_changes() && self.show_review_panel() && !narrow_review
            {
                window_width - px(332.)
            } else {
                window_width
            };
            let (width, range) =
                super::sidebar_width::layout(self.worktree.sidebar_width, available);
            // GPUI caches the first measured size, even if the window temporarily limits it.
            let panes = h_resizable(("worktree-panes", f32::from(width).to_bits() as usize))
                .on_resize(
                    cx.listener(move |view, state: &Entity<ResizableState>, window, cx| {
                        let resized = state.read(cx).sizes()[0];
                        if super::sidebar_width::divider_moved(
                            width,
                            resized,
                            window.scale_factor(),
                        ) {
                            view.remember_sidebar_width(resized, cx);
                        }
                    }),
                )
                .child(
                    resizable_panel()
                        .size(width)
                        .fixed()
                        .size_range(range)
                        .child(sidebar),
                )
                .child(resizable_panel().child(diff));
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(panes)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(diff)
                .into_any_element()
        }
    }

    fn index_diff_button(&self, cx: &Context<Self>) -> Button {
        Button::new("back-to-index-diff")
            .ghost()
            .small()
            .label("Index diff")
            .tooltip("Show staged or unstaged changes")
            .on_click(cx.listener(|view, _, _, cx| view.show_index_diff(cx)))
    }
}

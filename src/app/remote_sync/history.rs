use std::sync::Arc;

use gpui_kit::{
    base::{Disableable as _, StyledExt as _},
    component::{
        Sizable as _, WindowExt,
        button::{Button, ButtonVariants as _},
        dialog::{DialogEntrance, DialogId},
        scroll::ScrollableElement as _,
        theme::ActiveTheme as _,
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::repository::{CommitSide, REMOTE_COMMIT_PAGE_SIZE, RemoteCommit, UpstreamComparison};

use super::Review;

const COMMIT_ROW_HEIGHT: Pixels = px(28.);
const SECTION_HEADER_HEIGHT: Pixels = px(32.);
const PAGE_FOOTER_HEIGHT: Pixels = px(32.);
const SECTION_GAP: Pixels = px(8.);

#[derive(Default)]
pub(super) struct HistoryView {
    comparison: Option<Arc<UpstreamComparison>>,
    dialog: Option<DialogId>,
    outgoing: CommitPage,
    incoming: CommitPage,
}

#[derive(Default)]
struct CommitPage {
    offset: usize,
    commits: Vec<RemoteCommit>,
    task: Option<Task<()>>,
    failure: Option<(String, u64)>,
}

impl HistoryView {
    pub(super) fn take_dialog(&mut self) -> Option<DialogId> {
        std::mem::take(self).dialog
    }

    fn page_mut(&mut self, side: CommitSide) -> &mut CommitPage {
        match side {
            CommitSide::Outgoing => &mut self.outgoing,
            CommitSide::Incoming => &mut self.incoming,
        }
    }

    fn is_current(&self, comparison: &Arc<UpstreamComparison>) -> bool {
        self.comparison
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, comparison))
    }
}

impl Review {
    pub(super) fn open_sync_history(
        &mut self,
        comparison: UpstreamComparison,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.worktree.repo.is_none()
            || self.remote_sync.history.dialog.is_some()
            || self.remote_sync.divergence() != Some(&comparison)
            || self.remote_sync.status_task.is_some()
            || self.worktree.is_scanning()
            || self.remote_sync.is_running()
        {
            return;
        }
        let comparison = Arc::new(comparison);
        self.remote_sync.history = HistoryView {
            comparison: Some(comparison.clone()),
            ..HistoryView::default()
        };
        let view = cx.weak_entity();
        let dialog = window.open_dialog(cx, move |dialog, window, cx| {
            let viewport = window.viewport_size();
            let content = view
                .update(cx, |review, cx| {
                    review.remote_sync.history.is_current(&comparison).then(|| {
                        (
                            review.sync_history_content(&comparison, viewport, cx),
                            review.sync_history_footer(cx),
                        )
                    })
                })
                .ok()
                .flatten();
            let view = view.clone();
            let comparison = comparison.clone();
            let dialog = dialog
                .title("Compare branch history")
                .width((viewport.width - px(32.)).clamp(px(1.), px(720.)))
                .margin_top(px(16.))
                .entrance(DialogEntrance::None)
                .on_ok(|_, _, cx| {
                    cx.propagate();
                    false
                })
                .on_close(move |_, _, cx| {
                    let _ = view.update(cx, |review, cx| {
                        if review.remote_sync.history.is_current(&comparison) {
                            review.remote_sync.history = HistoryView::default();
                            cx.notify();
                        }
                    });
                });
            if let Some((body, footer)) = content {
                dialog.child(body).footer(footer)
            } else {
                dialog
            }
        });
        self.remote_sync.history.dialog = Some(dialog);
        self.read_sync_history(CommitSide::Outgoing, 0, window, cx);
        self.read_sync_history(CommitSide::Incoming, 0, window, cx);
    }

    pub(super) fn close_sync_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.remote_sync.history.take_dialog() {
            window.close_dialog_by_id(dialog, cx);
            cx.notify();
        }
    }

    fn read_sync_history(
        &mut self,
        side: CommitSide,
        offset: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let history = &mut self.remote_sync.history;
        let Some(comparison) = history.comparison.clone() else {
            return;
        };
        let page = history.page_mut(side);
        if page.task.is_some() {
            return;
        }
        let Some(repo) = self.worktree.repo.clone() else {
            return;
        };
        let location = repo.location();
        let label = match side {
            CommitSide::Outgoing => "Inspect outgoing commits",
            CommitSide::Incoming => "Inspect incoming commits",
        };
        let action = self.git_console.history.action(label, false);
        let repo = repo.with_git_action(action.clone());
        page.failure = None;
        page.task = Some(cx.spawn_in(window, async move |view, cx| {
            let requested = comparison.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    repo.remote_commits(&requested, side, offset)
                        .map_err(|error| {
                            let id = action.record_failure(&error, &repo.label());
                            (error, id)
                        })
                })
                .await;
            let _ = view.update_in(cx, |review, _, cx| {
                let history = &mut review.remote_sync.history;
                if !history.is_current(&comparison)
                    || review
                        .worktree
                        .repo
                        .as_ref()
                        .is_none_or(|repo| repo.location() != location)
                {
                    return;
                }
                let page = history.page_mut(side);
                page.task = None;
                match result {
                    Ok(commits) => {
                        page.offset = offset;
                        page.commits = commits;
                    }
                    Err(failure) => page.failure = Some(failure),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn sync_history_content(
        &self,
        comparison: &UpstreamComparison,
        viewport: Size<Pixels>,
        cx: &Context<Self>,
    ) -> Div {
        let history = &self.remote_sync.history;
        let compact = viewport.width < px(580.);
        let outgoing = history.outgoing.pane_height(comparison.ahead);
        let incoming = history.incoming.pane_height(comparison.behind);
        // Leave room for the dialog title, pinned Close button, and native margins.
        let limit = (viewport.height - px(138.)).clamp(px(0.), px(460.));
        let (outgoing_height, incoming_height) = if compact {
            let outgoing_room = outgoing.preferred - outgoing.minimum;
            let incoming_room = incoming.preferred - incoming.minimum;
            let extra = (limit - SECTION_GAP - outgoing.minimum - incoming.minimum)
                .clamp(px(0.), outgoing_room + incoming_room);
            let outgoing_extra = (extra / 2.).max(extra - incoming_room).min(outgoing_room);
            (
                outgoing.minimum + outgoing_extra,
                incoming.minimum + extra - outgoing_extra,
            )
        } else {
            let height = limit
                .min(outgoing.preferred.max(incoming.preferred))
                .max(outgoing.minimum.max(incoming.minimum));
            (height, height)
        };

        div()
            .flex_shrink_0()
            .flex()
            .gap(SECTION_GAP)
            .when(compact, |layout| layout.flex_col())
            .child(history.outgoing.render(
                CommitSide::Outgoing,
                &comparison.branch,
                comparison.ahead,
                outgoing_height,
                compact,
                cx,
            ))
            .child(history.incoming.render(
                CommitSide::Incoming,
                &comparison.upstream,
                comparison.behind,
                incoming_height,
                compact,
                cx,
            ))
    }

    fn sync_history_footer(&self, cx: &Context<Self>) -> Div {
        div().flex().justify_end().child(
            Button::new("close-sync-history")
                .small()
                .label("Close")
                .on_click(cx.listener(|review, _, window, cx| {
                    review.close_sync_history(window, cx);
                })),
        )
    }
}

struct PaneHeight {
    minimum: Pixels,
    preferred: Pixels,
}

impl CommitPage {
    fn pane_height(&self, count: usize) -> PaneHeight {
        let chrome = SECTION_HEADER_HEIGHT
            + px(2.)
            + if count > REMOTE_COMMIT_PAGE_SIZE {
                PAGE_FOOTER_HEIGHT
            } else {
                px(0.)
            };
        let minimum_rows = if self.failure.is_some() { 2 } else { 1 };
        let preferred_rows = count.clamp(minimum_rows, REMOTE_COMMIT_PAGE_SIZE);
        PaneHeight {
            minimum: chrome + COMMIT_ROW_HEIGHT * minimum_rows as f32,
            preferred: chrome + COMMIT_ROW_HEIGHT * preferred_rows as f32,
        }
    }

    fn render(
        &self,
        side: CommitSide,
        branch: &str,
        count: usize,
        height: Pixels,
        compact: bool,
        cx: &Context<Review>,
    ) -> impl IntoElement {
        let (id, direction) = match side {
            CommitSide::Outgoing => ("sync-outgoing", "Outgoing"),
            CommitSide::Incoming => ("sync-incoming", "Incoming"),
        };
        let count_label = format!("{count} {}", if count == 1 { "commit" } else { "commits" });
        let heading = format!("{direction} · {branch} · {count_label}");
        let theme = cx.theme();
        let end = self.offset + self.commits.len();
        let loading = self.task.is_some();
        let next = !self.commits.is_empty() && end < count;
        div()
            .id(id)
            .min_w_0()
            .h(height)
            .when(compact, |pane| pane.flex_shrink_0())
            .when(!compact, |pane| pane.flex_1())
            .flex()
            .flex_col()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .child(
                div()
                    .id("heading")
                    .h(SECTION_HEADER_HEIGHT)
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(theme.muted.opacity(0.45))
                    .border_b_1()
                    .border_color(theme.border)
                    .px_3()
                    .text_sm()
                    .child(div().flex_shrink_0().font_semibold().child(direction))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(branch.to_owned()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(count_label),
                    )
                    .tooltip(move |window, cx| Tooltip::new(heading.clone()).build(window, cx)),
            )
            .child(
                div()
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scrollbar()
                    .id((id, self.offset))
                    .children(self.failure.as_ref().map(|(message, attempt)| {
                        let attempt = *attempt;
                        div().px_3().py_2().text_sm().child(message.clone()).child(
                            Button::new("sync-history-console")
                                .link()
                                .small()
                                .label("View in Git Console")
                                .on_click(cx.listener(move |review, _, window, cx| {
                                    review.close_sync_history(window, cx);
                                    review.show_git_attempt(attempt, cx);
                                })),
                        )
                    }))
                    .when(self.commits.is_empty() && self.failure.is_none(), |body| {
                        body.child(
                            div()
                                .px_3()
                                .h(COMMIT_ROW_HEIGHT)
                                .flex()
                                .items_center()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(if loading {
                                    "Reading commits…"
                                } else {
                                    "No commits to show."
                                }),
                        )
                    })
                    .children(self.commits.iter().enumerate().map(|(index, commit)| {
                        let subject = if commit.subject.is_empty() {
                            "(No subject)".to_owned()
                        } else {
                            commit.subject.clone()
                        };
                        let short_id = commit.id.get(..8).unwrap_or(commit.id.as_str());
                        let details = format!("{subject}\n{}", commit.id);
                        div()
                            .id(("commit", index))
                            .h(COMMIT_ROW_HEIGHT)
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .text_sm()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(60.))
                                    .font_family(theme.mono_font_family.clone())
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(short_id.to_owned()),
                            )
                            .child(div().min_w_0().flex_1().truncate().child(subject))
                            .tooltip(move |window, cx| {
                                Tooltip::new(details.clone()).build(window, cx)
                            })
                    })),
            )
            .children((self.offset > 0 || next).then(|| {
                let previous_offset = self.offset.saturating_sub(REMOTE_COMMIT_PAGE_SIZE);
                div()
                    .h(PAGE_FOOTER_HEIGHT)
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .justify_between()
                    .border_t_1()
                    .border_color(theme.border)
                    .px_2()
                    .child(
                        Button::new("history-previous")
                            .small()
                            .ghost()
                            .min_w(px(64.))
                            .label("Previous")
                            .accessibility_label(format!("Previous {direction} commits"))
                            .disabled(loading || self.offset == 0)
                            .on_click(cx.listener(move |review, _, window, cx| {
                                review.read_sync_history(side, previous_offset, window, cx);
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if loading {
                                "Loading…".to_owned()
                            } else if !self.commits.is_empty() {
                                format!("{}–{end}", self.offset + 1)
                            } else {
                                String::new()
                            }),
                    )
                    .child(
                        Button::new("history-next")
                            .small()
                            .ghost()
                            .min_w(px(64.))
                            .label("Next")
                            .accessibility_label(format!("Next {direction} commits"))
                            .disabled(loading || !next)
                            .on_click(cx.listener(move |review, _, window, cx| {
                                review.read_sync_history(side, end, window, cx);
                            })),
                    )
            }))
    }
}

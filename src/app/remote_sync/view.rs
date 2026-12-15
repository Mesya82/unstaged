use std::time::Duration;

use gpui_kit::{
    assets::IconName,
    base::{Disableable as _, StyledExt as _},
    component::{
        ActiveTheme as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        select::Select,
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::repository::{RemoteStatus, UpstreamComparison};

use super::{Notice, RemotePicker, Review};

impl Review {
    pub(in crate::app) fn remote_controls(&self, cx: &Context<Self>) -> Div {
        let sync = &self.remote_sync;
        let theme = cx.theme();
        let status = sync.status.as_ref();
        let current = status.filter(|status| !status.head_changed);
        let reading = sync.status_task.is_some() || self.worktree.is_scanning();
        let can_fetch = self.can_open_folder() && !sync.remotes.is_empty();
        let can_preview_pull = !reading && sync.status_error.is_none() && self.can_open_folder();
        let fetch_label = match sync.remotes.as_slice() {
            [remote] => format!("Fetch {remote}"),
            _ => "Fetch…".into(),
        };
        let can_fast_forward = can_preview_pull
            && current.is_some_and(|status| {
                status.pull_blocked.is_none()
                    && status
                        .comparison
                        .as_ref()
                        .is_some_and(|counts| counts.ahead == 0 && counts.behind > 0)
            });
        let divergence = current.and_then(|_| sync.divergence());
        let notice = sync
            .notice
            .as_ref()
            .filter(|notice| notice.comparison.is_none() || divergence.is_none());

        let summary = current.and_then(|status| self.upstream_summary(status, cx));
        let fallback = if status.is_some_and(|status| status.head_changed) {
            "Branch changed · Refresh"
        } else if reading {
            "Reading upstream status…"
        } else if sync.status_error.is_some() {
            "Upstream status unavailable"
        } else if status.is_some() && sync.remotes.is_empty() {
            "No Git remotes configured"
        } else if status.is_some_and(|status| status.branch.is_some()) {
            "No upstream configured"
        } else {
            "Pull needs a local branch"
        };

        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap_2()
            .text_xs()
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(summary.unwrap_or_else(|| {
                        div()
                            .px_2()
                            .py_2()
                            .text_color(theme.muted_foreground)
                            .child(fallback)
                    }))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .p_1()
                            .border_t_1()
                            .border_color(theme.border)
                            .child(
                                Button::new("fetch-remote")
                                    .ghost()
                                    .small()
                                    .min_w_0()
                                    .flex_1()
                                    .icon(IconName::CloudDownload)
                                    .accessibility_label(fetch_label.clone())
                                    .tooltip(fetch_label.clone())
                                    .child(div().min_w_0().truncate().child(fetch_label))
                                    .disabled(!can_fetch)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.choose_fetch_remote(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("pull-upstream-preview")
                                    .small()
                                    .min_w_0()
                                    .flex_1()
                                    .outline()
                                    .when(can_fast_forward, |button| button.primary())
                                    .icon(IconName::ArrowDownToLine)
                                    .label("Pull…")
                                    .disabled(!can_preview_pull || status.is_none())
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.open_pull_dialog(window, cx)
                                    })),
                            ),
                    ),
            )
            .children(sync.progress.as_ref().map(|progress| {
                div()
                    .text_color(theme.muted_foreground)
                    .child(progress.clone())
            }))
            .children(notice.map(|notice| self.sync_notice(notice, cx)))
            .children(
                sync.status_error
                    .as_ref()
                    .map(|error| self.sync_notice(error, cx)),
            )
            .children(
                sync.remotes_error
                    .as_ref()
                    .map(|error| self.sync_notice(error, cx)),
            )
            .children(
                divergence
                    .cloned()
                    .map(|comparison| self.divergence_notice(comparison, cx)),
            )
    }

    fn upstream_summary(&self, status: &RemoteStatus, cx: &Context<Self>) -> Option<Div> {
        let theme = cx.theme();
        let upstream = status.upstream.as_ref()?;
        let reference = upstream.label.clone();
        let source = match &upstream.remote {
            Some(_) => self.remote_sync.last_fetched_at.map_or_else(
                || "Last known remote state".into(),
                |at| fetched_ago(at.elapsed()),
            ),
            None if self.remote_sync.remotes.is_empty() => "Local upstream · no Git remotes".into(),
            None => "Local upstream".into(),
        };
        Some(
            div()
                .min_w_0()
                .px_2()
                .py_2()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child("Upstream"),
                        )
                        .child(
                            div()
                                .id("pull-upstream")
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .font_family(theme.mono_font_family.clone())
                                .child(reference.clone())
                                .tooltip(move |window, cx| {
                                    Tooltip::new(reference.clone()).build(window, cx)
                                }),
                        ),
                )
                .child(comparison_line(status.comparison.as_ref(), cx))
                .child(div().text_color(theme.muted_foreground).child(source)),
        )
    }

    fn divergence_notice(&self, comparison: UpstreamComparison, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let from_pull = self
            .remote_sync
            .notice
            .as_ref()
            .is_some_and(|notice| notice.comparison.is_some());
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_x_2()
            .gap_y_1()
            .px_2()
            .py_1()
            .rounded(theme.radius)
            .bg(theme.warning.opacity(0.13))
            .child(div().font_semibold().child(if from_pull {
                "Pull stopped · Diverged"
            } else {
                "Branches diverged"
            }))
            .child(
                Button::new("inspect-upstream-history")
                    .link()
                    .small()
                    .label("Inspect history")
                    .disabled(
                        self.remote_sync.is_running()
                            || self.worktree.is_scanning()
                            || self.remote_sync.status_task.is_some(),
                    )
                    .on_click(cx.listener(move |review, _, window, cx| {
                        review.open_sync_history(comparison.clone(), window, cx);
                    })),
            )
    }

    fn sync_notice(&self, notice: &Notice, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .when(notice.failure.is_some(), |panel| {
                panel
                    .px_2()
                    .py_1p5()
                    .rounded(theme.radius)
                    .bg(theme.danger.opacity(0.08))
            })
            .child(notice.text.clone())
            .children(notice.failure.map(|id| {
                Button::new(("sync-console", id))
                    .small()
                    .link()
                    .label("View in Git Console")
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.close_remote_dialog(window, cx);
                        view.show_git_attempt(id, cx);
                    }))
            }))
    }

    pub(super) fn fetch_form(&self, picker: &RemotePicker, cx: &Context<Self>) -> (Div, Div) {
        let selected = picker.read(cx).selected_value().cloned();
        let label = selected
            .as_ref()
            .map_or_else(|| "Fetch".into(), |remote| format!("Fetch {remote}"));
        let available = selected
            .as_ref()
            .is_some_and(|selected| self.can_fetch(selected));
        let body = div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1p5()
            .pt_1()
            .child(div().text_sm().font_semibold().child("Remote"))
            .child(
                Select::new(picker)
                    .placeholder("Select remote")
                    .accessibility_label("Fetch remote"),
            );
        let footer = dialog_actions(cx)
            .child(self.dismiss_remote_dialog("Cancel", cx))
            .child(
                Button::new("confirm-fetch")
                    .primary()
                    .label(label)
                    .disabled(!available)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if let Some(selected) = &selected
                            && view.can_fetch(selected)
                            && view.remote_sync.fetch_picker.is_some()
                        {
                            let remote = selected.to_string();
                            view.remote_sync.last_remote = Some(remote.clone());
                            view.close_remote_dialog(window, cx);
                            view.fetch_remote(remote, window, cx);
                        }
                    })),
            );
        (body, footer)
    }

    pub(super) fn pull_form(&self, cx: &Context<Self>) -> (Div, Div) {
        let sync = &self.remote_sync;
        let theme = cx.theme();
        let status = sync.status.as_ref().filter(|_| sync.status_error.is_none());
        let details = status
            .filter(|status| !status.head_changed)
            .and_then(|status| {
                Some((
                    status.upstream.as_ref()?,
                    status.branch.as_ref()?,
                    status.comparison.as_ref(),
                ))
            });
        let blocker = status.and_then(|status| {
            if status.head_changed {
                Some("The current branch changed. Refresh Changes before pulling.")
            } else {
                status.pull_blocked.as_deref()
            }
        });
        let loading = sync.status_task.is_some();
        let available = details.is_some()
            && blocker.is_none()
            && !loading
            && sync.status_error.is_none()
            && self.can_open_folder();
        let show_pull = loading || available;
        let message = if loading {
            Some("Checking branch and worktree…")
        } else {
            blocker
        };
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .min_w_0()
            .children(details.map(|(upstream, branch, counts)| {
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(pull_route(&upstream.label, branch, cx))
                    .child(pull_comparison(counts, upstream.remote.is_some(), cx))
            }))
            .children(message.map(|message| {
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius)
                    .bg(if loading {
                        theme.muted.opacity(0.45)
                    } else {
                        theme.warning.opacity(0.12)
                    })
                    .children((!loading).then(|| {
                        Icon::new(IconName::CircleAlert)
                            .size(px(16.))
                            .mt_0p5()
                            .flex_shrink_0()
                    }))
                    .child(div().min_w_0().child(message.to_owned()))
            }))
            .children(
                sync.status_error
                    .as_ref()
                    .map(|notice| self.sync_notice(notice, cx)),
            );

        let actions = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .child(self.dismiss_remote_dialog(if show_pull { "Cancel" } else { "Close" }, cx))
            .children(
                (!loading && status.is_some_and(|status| status.dirty && !status.head_changed))
                    .then(|| {
                        Button::new("review-before-pull")
                            .primary()
                            .label("Review changes")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.close_remote_dialog(window, cx);
                                view.show_index_diff(cx);
                                view.refresh_worktree(cx);
                            }))
                    }),
            )
            .children(
                (!loading && status.is_some_and(|status| status.head_changed)).then(|| {
                    Button::new("refresh-before-pull")
                        .primary()
                        .label("Refresh changes")
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.close_remote_dialog(window, cx);
                            view.refresh_worktree(cx);
                        }))
                }),
            )
            .children(show_pull.then(|| {
                Button::new("confirm-pull")
                    .primary()
                    .icon(IconName::ArrowDownToLine)
                    .label("Pull")
                    .disabled(!available)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.close_remote_dialog(window, cx);
                        view.pull_upstream(window, cx);
                    }))
            }));
        let footer = dialog_actions(cx)
            .items_center()
            .children(show_pull.then(|| {
                div()
                    .mr_auto()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Fast-forward only")
            }))
            .child(actions);
        (body, footer)
    }

    fn dismiss_remote_dialog(&self, label: &'static str, cx: &Context<Self>) -> Button {
        Button::new("dismiss-remote-dialog")
            .ghost()
            .label(label)
            .on_click(cx.listener(|view, _, window, cx| view.close_remote_dialog(window, cx)))
    }
}

fn dialog_actions(cx: &App) -> Div {
    div()
        .flex()
        .flex_wrap()
        .justify_end()
        .gap_2()
        .mt_2()
        .pt_3()
        .border_t_1()
        .border_color(cx.theme().border)
}

fn pull_route(upstream: &str, branch: &str, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .min_w_0()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted.opacity(0.4))
        .child(pull_ref(
            "From upstream",
            upstream,
            IconName::CloudDownload,
            true,
            cx,
        ))
        .child(pull_ref(
            "Into local branch",
            branch,
            IconName::GitBranch,
            false,
            cx,
        ))
}

fn pull_ref(label: &'static str, reference: &str, icon: IconName, connects: bool, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .gap_3()
        .min_w_0()
        .child(
            div()
                .relative()
                .w(px(30.))
                .flex_shrink_0()
                .children(connects.then(|| {
                    div()
                        .absolute()
                        .top(px(30.))
                        .bottom(px(-12.))
                        .left(px(14.5))
                        .w(px(1.))
                        .bg(theme.border)
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(30.))
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .child(
                            Icon::new(icon)
                                .size(px(16.))
                                .text_color(theme.muted_foreground),
                        ),
                ),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .font_semibold()
                        .child(reference.to_owned()),
                ),
        )
}

fn pull_comparison(counts: Option<&UpstreamComparison>, remote: bool, cx: &App) -> Div {
    let label = if remote {
        "Last known remote state"
    } else {
        "Local comparison"
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .px_1()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_x_3()
                .gap_y_1()
                .child(div().font_semibold().child(label))
                .child(comparison_line(counts, cx).text_xs()),
        )
        .children(remote.then(|| {
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("Pull checks for new commits before updating.")
        }))
}

fn comparison_line(counts: Option<&UpstreamComparison>, cx: &App) -> Div {
    let theme = cx.theme();
    let line = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .gap_y_1()
        .text_color(theme.muted_foreground);
    match counts {
        None => line.child("Counts unavailable"),
        Some(counts) => line
            .child(comparison_count(
                IconName::ArrowUp,
                counts.ahead,
                "ahead",
                cx,
            ))
            .child(comparison_count(
                IconName::ArrowDown,
                counts.behind,
                "behind",
                cx,
            )),
    }
}

fn comparison_count(icon: IconName, count: usize, direction: &'static str, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(Icon::new(icon).size(px(12.)))
        .child(
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_color(cx.theme().foreground)
                .child(count.to_string()),
        )
        .child(direction)
}

fn fetched_ago(elapsed: Duration) -> String {
    match elapsed.as_secs() / 60 {
        0 => "Fetched just now".into(),
        minutes @ 1..60 => format!("Fetched {minutes} min ago"),
        minutes @ 60..1440 => format!("Fetched {} h ago", minutes / 60),
        minutes => format!("Fetched {} d ago", minutes / 1440),
    }
}

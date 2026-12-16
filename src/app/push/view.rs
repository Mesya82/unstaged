use std::ops::Range;

use gpui_kit::{
    base::{Disableable as _, Selectable as _, StyledExt as _},
    component::{
        ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        input::Input,
        select::Select,
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
    *,
};

use super::super::{
    Review,
    comparison::{empty, pane_header},
};

impl Review {
    pub(super) fn push_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.push.branch.is_empty() {
            return self.push_setup_status(cx);
        }
        let viewport = window.viewport_size();
        if self.push.viewport != viewport {
            self.push.viewport = viewport;
            let row = self
                .push
                .commit
                .map_or(0, |index| index + usize::from(self.push.has_net_diff()));
            self.push
                .commit_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
        let compact = viewport.width < px(760.);
        let show_console = self.git_console.open && self.push.attempt.is_some();
        let console_in_workspace = show_console && viewport.height < px(550.);
        let theme = cx.theme();
        let frame = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border);
        let empty_workspace = match self.push.preview.as_ref() {
            None if self.push.loading.is_some() => Some("Reading outgoing commits…"),
            None => Some("Choose a destination to preview commits."),
            Some(preview) if preview.count == 0 && preview.behind > 0 => {
                Some("No outgoing commits.")
            }
            Some(preview) if preview.count == 0 && preview.destination_known() => {
                Some("No outgoing commits. The fetched destination is up to date.")
            }
            Some(preview) if preview.count == 0 => Some(
                "The fetched refs already contain this branch’s commits. You can still publish the branch.",
            ),
            Some(_) => None,
        };
        let workspace = if console_in_workspace {
            frame.child(self.git_console_panel(window, cx, None))
        } else if let Some(message) = empty_workspace {
            frame.flex().child(empty(message, cx))
        } else {
            frame
                .flex()
                .when(compact, |layout| layout.flex_col())
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .min_h_0()
                        .when(compact, |sidebar| sidebar.h(relative(0.48)).max_h(px(220.)))
                        .when(!compact, |sidebar| sidebar.w(relative(0.37)).flex_col())
                        .child(self.push_commits(compact, cx))
                        .child(self.comparison_files(cx)),
                )
                .child(self.comparison_diff(compact, cx))
        };

        let theme = cx.theme();
        let preview = self.push.preview.as_ref();
        let behind = preview.map_or(0, |preview| preview.behind);
        let height =
            if !show_console && preview.is_some_and(|p| p.count == 0 && p.destination_known()) {
                px(200.)
            } else {
                (viewport.height - px(102.)).clamp(px(230.), px(790.))
            };
        let mut content = div()
            .flex()
            .flex_col()
            .gap_2()
            .h(height)
            .min_w_0()
            .child(self.push_destination(cx))
            .when(behind > 0, |panel| {
                panel.child(
                    div()
                        .flex_shrink_0()
                        .rounded(theme.radius)
                        .bg(theme.warning.opacity(0.14))
                        .px_2()
                        .py_1()
                        .text_xs()
                        .font_semibold()
                        .child(format!(
                            "Push blocked · Integrate {behind} remote commit{} before pushing.",
                            if behind == 1 { "" } else { "s" }
                        )),
                )
            })
            .child(workspace);
        if show_console && !console_in_workspace {
            content = content.child(self.git_console_panel(window, cx, Some(px(110.))));
        }
        content.child(self.push_footer(cx))
    }

    fn push_setup_status(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let error = self.push.error.as_deref();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div().text_sm().text_color(theme.foreground).child(
                    error
                        .unwrap_or("Reading the current branch and remotes…")
                        .to_owned(),
                ),
            )
            .child(div().flex().justify_end().child(
                self.close_push_button(if error.is_some() { "Close" } else { "Cancel" }, cx),
            ))
    }

    fn push_destination(&self, cx: &Context<Self>) -> Div {
        let push = &self.push;
        let theme = cx.theme();
        let Some(inputs) = &push.inputs else {
            return div();
        };
        let locked = push.is_writing() || push.success;
        let (detail, color) = if let Some(error) = &push.destination_error {
            (
                error.clone(),
                theme.danger.blend(theme.foreground.opacity(0.36)),
            )
        } else if let Some(preview) = &push.preview {
            (preview.endpoint.clone(), theme.muted_foreground)
        } else {
            (String::new(), theme.muted_foreground)
        };
        let tooltip = detail.clone();
        let source = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .child(Icon::new(gpui_kit::assets::IconName::GitBranch).small())
            .child(
                div()
                    .id("push-source")
                    .min_w_0()
                    .h(px(24.))
                    .content_center()
                    .truncate()
                    .text_sm()
                    .font_semibold()
                    .tooltip({
                        let branch = format!("Local branch · {}", push.branch);
                        move |window, cx| Tooltip::new(branch.clone()).build(window, cx)
                    })
                    .child(push.branch.clone()),
            );
        let remote = div().flex_1().min_w_0().child(
            Select::new(&inputs.remote)
                .small()
                .disabled(locked)
                .placeholder("Select remote")
                .accessibility_label("Push remote"),
        );
        let destination = div().flex_1().flex_grow(1.7).min_w_0().child(
            Input::new(&inputs.destination)
                .small()
                .disabled(locked)
                .aria_label("Push destination branch"),
        );
        div()
            .flex_shrink_0()
            .flex()
            .items_start()
            .gap_2()
            .child(source)
            .child(
                Icon::new(IconName::ArrowRight)
                    .small()
                    .mt_1()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .flex_grow(2.7)
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().flex().gap_2().child(remote).child(destination))
                    .child(
                        div()
                            .id("push-destination-detail")
                            .min_h(px(16.))
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(color)
                            .when(!tooltip.is_empty(), |detail| {
                                detail.tooltip(move |window, cx| {
                                    Tooltip::new(tooltip.clone()).build(window, cx)
                                })
                            })
                            .child(detail),
                    ),
            )
    }

    fn push_commits(&self, compact: bool, cx: &Context<Self>) -> Div {
        let push = &self.push;
        let theme = cx.theme();
        let scope = match &push.preview {
            Some(preview) if preview.destination_known() => {
                format!("Outgoing commits · {}", preview.count)
            }
            Some(preview) if preview.compares_fetched_refs() => {
                format!("Commits beyond fetched refs · {}", preview.count)
            }
            Some(preview) => format!("Local branch history · {}", preview.count),
            None => "Outgoing commits".to_owned(),
        };
        let net = usize::from(push.has_net_diff());
        let more = push
            .preview
            .as_ref()
            .is_some_and(|preview| push.commits.len() < preview.count);
        let rows = net + push.commits.len() + usize::from(more);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .border_color(theme.border)
            .when(compact, |pane| pane.border_r_1())
            .when(!compact, |pane| pane.border_b_1())
            .child(pane_header(scope, cx))
            .child(if rows == 0 {
                empty("No commits to show.", cx).into_any_element()
            } else {
                uniform_list(
                    "push-commits",
                    rows,
                    cx.processor(move |review, range: Range<usize>, _, cx| {
                        range
                            .map(|row| review.push_commit_row(row, net, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&push.commit_scroll)
                .flex_1()
                .min_h_0()
                .into_any_element()
            })
    }

    fn push_commit_row(&self, row: usize, net: usize, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let button = Button::new(("push-commit", row))
            .ghost()
            .small()
            .w_full()
            .h_full()
            .px_2();
        let button = if row < net {
            button
                .accessibility_label("Combined changes")
                .child(div().w_full().child("Combined changes"))
                .selected(self.push.commit.is_none())
                .tooltip("Compare the fetched destination with the local branch")
                .on_click(cx.listener(|review, _, _, cx| review.select_push_commit(None, cx)))
        } else if let Some(commit) = self.push.commits.get(row - net) {
            let index = row - net;
            let hash = commit.id.get(..8).unwrap_or(&commit.id);
            let subject = if commit.subject.is_empty() {
                "(No subject)"
            } else {
                &commit.subject
            };
            let details = format!("{hash} · {} · {}", commit.author, commit.date);
            button
                .selected(self.push.commit == Some(index))
                .accessibility_label(format!("{subject} · {details}"))
                .tooltip(format!("{subject}\n{details}"))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(div().w_full().truncate().child(subject.to_owned()))
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(details),
                        ),
                )
                .on_click(
                    cx.listener(move |review, _, _, cx| review.select_push_commit(Some(index), cx)),
                )
        } else {
            button
                .label(if self.push.more.is_some() {
                    "Loading…"
                } else {
                    "Load more commits"
                })
                .disabled(self.push.more.is_some())
                .on_click(cx.listener(|review, _, _, cx| review.load_more_commits(cx)))
        };
        div().h(px(38.)).px_1().py_px().child(button)
    }

    fn push_footer(&self, cx: &Context<Self>) -> Div {
        let push = &self.push;
        let theme = cx.theme();
        let busy = push.is_writing();
        let action = match push.preview.as_deref() {
            _ if busy => "Pushing…".to_owned(),
            Some(preview) if preview.destination_known() && preview.count > 0 => {
                format!(
                    "Push {} commit{}",
                    preview.count,
                    if preview.count == 1 { "" } else { "s" }
                )
            }
            _ => "Push".to_owned(),
        };
        let mut footer = div().flex_shrink_0().flex().flex_col().gap_1p5().min_w_0();
        let status = if let Some(error) = &push.error {
            let summary = error.lines().next().unwrap_or(error);
            Some((
                if summary.contains("failed to push some refs") {
                    "Push failed. See Git Console for details.".to_owned()
                } else {
                    summary.to_owned()
                },
                theme.danger,
            ))
        } else if busy {
            Some((
                "Waiting for Git and the remote…".into(),
                theme.muted_foreground,
            ))
        } else if let Some(preview) = &push.preview {
            if push.success {
                Some((
                    format!(
                        "Pushed {} to {}/{}.",
                        preview.branch, preview.remote, preview.destination
                    ),
                    theme.success,
                ))
            } else if !preview.destination_known() {
                Some(("Destination history is unavailable locally. Git will check the remote before updating it.".into(), theme.muted_foreground))
            } else {
                None
            }
        } else {
            None
        };
        footer = footer.children(status.map(|(message, color)| {
            div()
                .id("push-status")
                .max_h(px(68.))
                .overflow_y_scroll()
                .text_xs()
                .text_color(color.blend(theme.foreground.opacity(0.36)))
                .child(message)
        }));
        footer.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children((!push.branch.is_empty() && !push.success).then(|| {
                    Checkbox::new("push-upstream")
                        .small()
                        .label("Set as upstream")
                        .tooltip("Track the selected remote branch after pushing")
                        .checked(push.set_upstream)
                        .disabled(busy)
                        .on_change(cx.listener(|review, checked: &bool, _, cx| {
                            review.push.set_upstream = *checked;
                            cx.notify();
                        }))
                }))
                .children((!push.branch.is_empty() && !push.success).then(|| {
                    Button::new("refresh-push")
                        .small()
                        .ghost()
                        .label("Refresh preview")
                        .tooltip("Refresh from the last fetch. This does not contact the remote.")
                        .disabled(busy || push.loading.is_some())
                        .on_click(
                            cx.listener(|review, _, _, cx| review.load_push_preview(false, cx)),
                        )
                }))
                .children(push.attempt.filter(|_| !self.git_console.open).map(|id| {
                    Button::new("show-push-console")
                        .small()
                        .ghost()
                        .label("Git Console")
                        .on_click(
                            cx.listener(move |review, _, _, cx| review.show_git_attempt(id, cx)),
                        )
                }))
                .child(
                    div()
                        .ml_auto()
                        .flex()
                        .gap_2()
                        .child(
                            self.close_push_button(
                                if push.success { "Done" } else { "Cancel" },
                                cx,
                            ),
                        )
                        .children((!push.success).then(|| {
                            Button::new("confirm-push")
                                .primary()
                                .small()
                                .label(action)
                                .disabled(
                                    busy || !push
                                        .preview
                                        .as_ref()
                                        .is_some_and(|preview| preview.can_push(push.set_upstream)),
                                )
                                .on_click(cx.listener(|review, _, _, cx| review.confirm_push(cx)))
                        })),
                ),
        )
    }

    fn close_push_button(&self, label: &'static str, cx: &Context<Self>) -> Button {
        Button::new("close-push")
            .small()
            .label(label)
            .disabled(self.push.is_writing())
            .on_click(cx.listener(|review, _, window, cx| {
                if !review.push.is_writing() {
                    if let Some(dialog) = review.push.dialog {
                        window.close_dialog_by_id(dialog, cx);
                        review.reset_push(cx);
                    }
                }
            }))
    }
}

use std::{cell::Cell, collections::BTreeSet, ops::Range, rc::Rc};

use gpui_kit::{
    base::{Disableable as _, Selectable as _, StyledExt as _},
    component::{
        ActiveTheme as _, Sizable as _, WindowExt,
        button::{Button, ButtonVariant, ButtonVariants as _},
        checkbox::Checkbox,
        dialog::DialogFooter,
        input::{Input, InputState},
        scroll::{Scrollbar, ScrollbarMode},
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
    *,
};

use super::{IndexSide, Review, Stash, StashEdit, Stashes, comparison};

fn title(entry: &Stash) -> &str {
    if entry.message.is_empty() {
        "Untitled stash"
    } else {
        &entry.message
    }
}

fn identity(entry: &Stash) -> String {
    format!("{} · Base {}", title(entry), &entry.base[..8])
}

impl Review {
    pub(in crate::app) fn stash_sidebar(&self, stashes: &Stashes, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let save_hint = stashes
            .blocked()
            .or_else(|| (!stashes.has_stashable_changes()).then_some("No changes to save."));
        let sidebar = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .child(
                comparison::pane_header(format!("Saved · {}", stashes.entries.len()), cx).child(
                    Button::new("save-stash")
                        .small()
                        .outline()
                        .label("Save stash…")
                        .disabled(!self.can_open_folder() || save_hint.is_some())
                        .tooltip(save_hint.unwrap_or("Save changes in this worktree"))
                        .on_click(cx.listener(|view, _, window, cx| view.save_dialog(window, cx))),
                ),
            )
            .children(stashes.error.as_ref().map(|error| {
                div()
                    .p_2()
                    .text_sm()
                    .child(error.message.clone())
                    .child(error.link(cx))
            }));
        if stashes.entries.is_empty() {
            return sidebar.child(comparison::empty(
                if stashes.loading.is_some() {
                    "Reading stashes…"
                } else if stashes.error.is_some() {
                    "Refresh to try again."
                } else {
                    "No saved stashes."
                },
                cx,
            ));
        }
        let list = uniform_list(
            "stash-list",
            stashes.entries.len(),
            cx.processor(|view, range: Range<usize>, _, cx| {
                range.map(|row| view.stash_row(row, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&stashes.scroll);
        sidebar
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        comparison::navigable_list(
                            list,
                            &stashes.focus,
                            stashes.selected.unwrap_or(0),
                            Self::select_stash,
                            cx,
                        )
                        .size_full(),
                    )
                    .child(Scrollbar::vertical(&stashes.scroll).mode(ScrollbarMode::Always)),
            )
            .child(
                self.comparison_files(cx)
                    .border_t_1()
                    .border_color(theme.border),
            )
    }

    fn stash_row(&self, row: usize, cx: &Context<Self>) -> Div {
        let Some(stashes) = &self.stashes else {
            return div();
        };
        let Some(entry) = stashes.entries.get(row) else {
            return div();
        };
        let branch = entry.branch.as_deref().unwrap_or("Unknown branch");
        let time = entry
            .date
            .get(..16)
            .unwrap_or(&entry.date)
            .replace('T', " ");
        let detail = format!("{}\n{branch} · {}", identity(entry), entry.date);
        div().h(px(50.)).px_1().py_px().child(
            Button::new(("stash", row))
                .tab_stop(false)
                .small()
                .ghost()
                .w_full()
                .h_full()
                .px_2()
                .selected(stashes.selected == Some(row))
                .disabled(self.dropping_stash())
                .accessibility_label(detail.clone())
                .tooltip(detail)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_semibold()
                                .child(title(entry).to_owned()),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(div().min_w_0().flex_1().truncate().child(branch.to_owned()))
                                .child(div().flex_shrink_0().child(time)),
                        ),
                )
                .on_click(cx.listener(move |view, _, _, cx| view.select_stash(row, cx))),
        )
    }

    pub(in crate::app) fn stash_detail(&self, stashes: &Stashes, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let pane = div().size_full().flex().flex_col().min_w_0();
        let Some(entry) = stashes.selected() else {
            let hint = if stashes.loading.is_some() {
                "Reading stashes…"
            } else if !stashes.entries.is_empty() {
                "Select a stash to preview its changes."
            } else if let Some(reason) = stashes.blocked() {
                reason
            } else if stashes.has_stashable_changes() {
                "Use Save stash to set aside your changes."
            } else {
                "Stashes are shared across this repository’s worktrees."
            };
            return pane.child(comparison::empty(hint, cx));
        };
        let blocked = stashes.blocked().or_else(|| {
            stashes
                .dirty
                .then_some("Applying requires a clean worktree, including submodules.")
        });
        let detail = format!(
            "Base {} · {} · {}",
            &entry.base[..8],
            entry.date.replace('T', " "),
            entry.branch.as_deref().unwrap_or("Unknown branch")
        );
        let tooltip = format!("{}\n{detail}\n{}", title(entry), entry.id);
        pane.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2()
                .text_sm()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("stash-title")
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_semibold()
                                .child(title(entry).to_owned())
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tooltip.clone()).build(window, cx)
                                }),
                        )
                        .child(
                            Button::new("drop-stash")
                                .ghost()
                                .small()
                                .label(if self.dropping_stash() {
                                    "Dropping…"
                                } else {
                                    "Drop…"
                                })
                                .disabled(!self.can_open_folder())
                                .on_click(
                                    cx.listener(|view, _, window, cx| view.drop_dialog(window, cx)),
                                ),
                        )
                        .child(
                            Button::new("apply-stash")
                                .small()
                                .primary()
                                .label("Apply…")
                                .disabled(!self.can_open_folder() || blocked.is_some())
                                .tooltip(blocked.unwrap_or("Apply changes and keep this stash"))
                                .on_click(
                                    cx.listener(|view, _, window, cx| {
                                        view.apply_dialog(window, cx)
                                    }),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(detail),
                )
                .children(blocked.map(|reason| div().text_xs().child(reason))),
        )
        .child(self.comparison_diff(true, cx))
    }

    fn drop_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stashes) = &self.stashes else { return };
        let (Some(row), Some(entry)) = (stashes.selected, stashes.selected()) else {
            return;
        };
        let detail = identity(entry);
        let entries = Rc::new(stashes.entries.clone());
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            let entries = entries.clone();
            alert
                .confirm()
                .title("Drop stash?")
                .description(format!(
                    "{detail}\n\nThe preview shows net changes. Dropping also removes any saved staged edits from all linked worktrees."
                ))
                .ok_text("Drop stash")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = view.update(cx, |view, cx| {
                        let edit = StashEdit::Drop {
                            entries: (*entries).clone(),
                            row,
                        };
                        view.change_stash(edit, cx);
                    });
                    true
                })
        });
    }

    fn apply_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stashes) = &self.stashes else { return };
        let (Some(entry), Some(index)) = (stashes.selected(), &stashes.index) else {
            return;
        };
        let target = index.head.clone();
        let detail = identity(entry);
        let id = entry.id.clone();
        let restore = Rc::new(Cell::new(false));
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (view, id, restore) = (view.clone(), id.clone(), restore.clone());
            let expected = target.clone();
            let content = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .font_medium()
                        .text_color(cx.theme().foreground)
                        .child(detail.clone()),
                )
                .child(
                    "The stash stays saved. Applying it to a different commit can cause conflicts.",
                )
                .child(option("Restore staged changes", &restore));
            alert
                .confirm()
                .title(format!("Apply stash to {}?", target.label()))
                .description(content)
                .ok_text("Apply stash")
                .on_ok(move |_, _, cx| {
                    let _ = view.update(cx, |view, cx| {
                        let edit = StashEdit::Apply {
                            expected: expected.clone(),
                            id: id.clone(),
                            restore_index: restore.get(),
                        };
                        view.change_stash(edit, cx);
                    });
                    true
                })
        });
    }

    fn save_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.stashes.as_ref().and_then(|s| s.index.clone()) else {
            return;
        };
        let files = index
            .changes(IndexSide::Staged)
            .iter()
            .chain(index.changes(IndexSide::Unstaged))
            .map(|change| (change.path.clone(), change.untracked))
            .collect::<BTreeSet<_>>();
        let has_untracked = files.iter().any(|(_, untracked)| *untracked);
        let include = Rc::new(Cell::new(false));
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Message (optional)"));
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, window, cx| {
            let (view, index, include, input) =
                (view.clone(), index.clone(), include.clone(), input.clone());
            let shown = files
                .iter()
                .filter(|(_, untracked)| !untracked || include.get())
                .collect::<Vec<_>>();
            let count = shown.len();
            let paths = div()
                .id("stash-paths")
                .max_h((window.viewport_size().height * 0.30).min(px(210.)))
                .overflow_y_scroll()
                .bg(cx.theme().muted.opacity(0.5))
                .rounded(cx.theme().radius)
                .p_2()
                .text_xs()
                .text_color(cx.theme().foreground)
                .children(shown.into_iter().map(|(name, untracked)| {
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_ellipsis_middle()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(name.clone()),
                        )
                        .children(untracked.then(|| {
                            div()
                                .text_color(cx.theme().muted_foreground)
                                .child("Untracked")
                        }))
                }))
                .when(count == 0, |list| {
                    list.child("Only untracked files are present. Include them to continue.")
                });
            alert
                .confirm()
                .title("Save stash")
                .description(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(div().mt_1().child(Input::new(&input).small()))
                        .children(
                            has_untracked.then(|| option("Include untracked files", &include)),
                        )
                        .child(format!(
                            "Files to set aside on {} · {}",
                            index.head.label(),
                            count
                        ))
                        .child(paths)
                        .child("Ignored files and edits inside submodules stay in place."),
                )
                .ok_text("Save stash")
                .when(count == 0, |alert| {
                    alert.footer(
                        DialogFooter::new()
                            .child(
                                Button::new("cancel-save-stash")
                                    .label("Cancel")
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("empty-save-stash")
                                    .label("Save stash")
                                    .primary()
                                    .disabled(true),
                            ),
                    )
                })
                .on_ok(move |_, _, cx| {
                    if count == 0 {
                        return false;
                    }
                    let message = input.read(cx).value().to_string();
                    let _ = view.update(cx, |view, cx| {
                        view.change_stash(
                            StashEdit::Save {
                                expected: index.clone(),
                                message,
                                include_untracked: include.get(),
                            },
                            cx,
                        )
                    });
                    true
                })
        });
    }
}

fn option(label: &'static str, checked: &Rc<Cell<bool>>) -> Checkbox {
    let checked = checked.clone();
    Checkbox::new(label)
        .small()
        .label(label)
        .checked(checked.get())
        .on_change(move |value, window, _| {
            checked.set(*value);
            window.refresh();
        })
}

use super::*;

use crate::app::diff::FileDiff;
use crate::review_notes::Note;

#[derive(Clone)]
struct EditorView {
    input: Entity<TextareaState>,
    caption: String,
    saving: bool,
    can_save: bool,
    reattach: bool,
    error: Option<String>,
}

impl EditorView {
    fn render(self, review: WeakEntity<Review>, cx: &App) -> impl IntoElement {
        let save_review = review.clone();
        let theme = cx.theme();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .min_w_0()
            .p_3()
            .w_full()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .bg(theme.background)
            .child(div().text_sm().font_semibold().child(self.caption))
            .child(
                Textarea::new(&self.input)
                    .w_full()
                    .h(px(78.))
                    .aria_label("Review comment")
                    .disabled(self.saving),
            )
            .children(
                self.error
                    .map(|error| div().text_sm().text_color(theme.danger).child(error)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_1()
                    .child(
                        Button::new("cancel-note")
                            .ghost()
                            .label("Cancel")
                            .disabled(self.saving)
                            .on_click(move |_, _, cx| {
                                let _ = review.update(cx, |view, cx| {
                                    view.notes.composer = None;
                                    view.notes.error = None;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new("save-note")
                            .primary()
                            .label(if self.saving {
                                "Saving…"
                            } else if self.reattach {
                                "Reattach"
                            } else {
                                "Save comment"
                            })
                            .disabled(self.saving || !self.can_save)
                            .on_click(move |_, _, cx| {
                                let _ = save_review.update(cx, |view, cx| view.save_comment(cx));
                            }),
                    ),
            )
    }
}

struct InlineCard {
    item: DiffAnnotation,
    content: CardContent,
}

enum CardContent {
    Editor(EditorView),
    Note {
        id: u64,
        caption: String,
        body: String,
    },
}

impl Review {
    pub(in crate::app) fn review_button(&self, compact: bool, cx: &Context<Self>) -> Button {
        let label = format!("Review ({})", self.notes.draft.notes.len());
        Button::new("review-comments")
            .when(!compact, |button| button.label(label.clone()))
            .when(compact, |button| {
                button.tooltip(label.clone()).accessibility_label(label)
            })
            .disabled(self.worktree.repo.is_none())
            .on_click(cx.listener(|view, _, _, cx| {
                view.notes.open = !view.notes.open;
                cx.notify();
            }))
    }

    pub(in crate::app) fn file_comment_button(
        &self,
        current: &FileDiff,
        compact: bool,
        cx: &Context<Self>,
    ) -> Button {
        let path = self.worktree.changes[current.index].path.clone();
        Button::new("comment-file")
            .ghost()
            .label(if self.notes.reattach.is_some() {
                "Attach to file"
            } else if compact {
                "File note"
            } else {
                "Comment on file"
            })
            .disabled(
                !self.notes.ready() || self.worktree.is_scanning() || self.diff.pending.is_some(),
            )
            .on_click(cx.listener(move |view, _, window, cx| {
                view.begin_comment(Placement::File(path.clone()), window, cx);
            }))
    }

    fn inline_editor(&self, current: &FileDiff, cx: &App) -> Option<&Composer> {
        let editor = self.notes.composer.as_ref()?;
        let place = editor.placement.as_ref()?;
        if editor.generation != self.notes.generation
            || self.worktree.changes.get(current.index)?.path != place.path()
            || self.navigation.source.is_some()
        {
            return None;
        }
        if let Placement::Lines(range) = place {
            let position = DiffLinePosition::new(range.path().clone(), range.side(), range.end());
            if !current.view.read(cx).has_line(&position) {
                return None;
            }
        }
        Some(editor)
    }

    fn editor_view(&self, editor: &Composer) -> EditorView {
        let location = editor.placement.as_ref().map(Placement::caption);
        let title = match editor.action {
            ComposeAction::Add => "New comment",
            ComposeAction::Edit(_) => "Edit comment",
            ComposeAction::Reattach(_) => "Reattach comment",
        };
        EditorView {
            input: editor.input.clone(),
            caption: location.map_or(title.to_owned(), |location| format!("{title} · {location}")),
            saving: self.notes.saving,
            can_save: self.notes.ready()
                && !self.worktree.is_scanning()
                && !editor.capturing
                && (editor.anchor.is_some() || matches!(editor.action, ComposeAction::Edit(_))),
            reattach: matches!(editor.action, ComposeAction::Reattach(_)),
            error: self.notes.error.clone(),
        }
    }

    pub(in crate::app) fn annotate_diff(
        &self,
        diff: Diff,
        current: &FileDiff,
        cx: &Context<Self>,
    ) -> Diff {
        let path = &self.worktree.changes[current.index].path;
        let inline = self.inline_editor(current, cx);
        let mut cards = Vec::new();
        if !self.notes.draft.notes.is_empty() {
            for note in self
                .notes
                .draft
                .notes
                .iter()
                .filter(|note| &note.anchor.path == path)
            {
                if inline.is_some_and(|editor| editor.action == ComposeAction::Edit(note.id)) {
                    continue;
                }
                if let Some(place) = placement_for(&note.anchor, self.notes.status(note.id)) {
                    cards.push(InlineCard {
                        item: place.annotation(("review-note", note.id).into()),
                        content: CardContent::Note {
                            id: note.id,
                            caption: place.caption(),
                            body: note.body.clone(),
                        },
                    });
                }
            }
        }
        if let Some(editor) =
            inline.and_then(|editor| editor.placement.as_ref().map(|place| (editor, place)))
        {
            let (editor, place) = editor;
            cards.push(InlineCard {
                item: place.annotation("review-composer".into()),
                content: CardContent::Editor(self.editor_view(editor)),
            });
        }
        let review = cx.weak_entity();
        let mut diff = diff
            .annotations(cards.iter().map(|card| card.item.clone()))
            .render_annotation(move |annotation, _, cx| {
                let content = cards.iter().find(|card| card.item.id() == annotation.id());
                let theme = cx.theme();
                let card = match content.map(|card| &card.content) {
                    Some(CardContent::Editor(editor)) => {
                        editor.clone().render(review.clone(), cx).into_any_element()
                    }
                    Some(CardContent::Note { id, caption, body }) => {
                        let id = *id;
                        let entity = review.clone();
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .px_3()
                            .py_2()
                            .bg(theme.sidebar)
                            .border_1()
                            .border_color(theme.border)
                            .rounded(theme.radius)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .font_semibold()
                                            .text_sm()
                                            .child(format!("Comment · {caption}")),
                                    )
                                    .child(
                                        Button::new(("edit-inline-note", id))
                                            .ghost()
                                            .label("Edit")
                                            .on_click(move |_, window, cx| {
                                                let _ = entity.update(cx, |view, cx| {
                                                    view.edit_note(id, window, cx)
                                                });
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .max_h(px(64.))
                                    .overflow_hidden()
                                    .child(body.clone()),
                            )
                            .into_any_element()
                    }
                    None => div().into_any_element(),
                };
                div().px_3().py_1().w_full().child(card)
            });
        if self.notes.ready() && !self.worktree.is_scanning() && self.diff.pending.is_none() {
            let review = cx.weak_entity();
            let hover_review = review.clone();
            diff = diff
                .on_text_hover(move |hit, _, _, cx| {
                    let _ =
                        hover_review.update(cx, |view, cx| view.remember_selected_text(hit, cx));
                })
                .on_add_annotation(move |range, window, cx| {
                    let _ = review.update(cx, |view, cx| {
                        view.begin_comment(Placement::Lines(range.clone()), window, cx)
                    });
                });
        }
        diff
    }

    pub(in crate::app) fn show_review_panel(&self) -> bool {
        self.notes.open
    }

    pub(in crate::app) fn review_panel(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let editor = self.notes.composer.as_ref().filter(|_| {
            self.diff
                .current
                .as_ref()
                .and_then(|current| self.inline_editor(current, cx))
                .is_none()
        });
        let title = if self.notes.preview.is_some() {
            "Markdown preview"
        } else {
            "Review comments"
        };
        let view = cx.weak_entity();
        let mut panel = div()
            .flex()
            .flex_col()
            .min_h_0()
            .h_full()
            .w(px(332.))
            .max_w_full()
            .flex_shrink_0()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.background)
            .when(narrow, |this| this.absolute().top_0().right_0().bottom_0())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().font_semibold().child(title))
                    .child(Button::new("close-review").ghost().label("Close").on_click(
                        cx.listener(|view, _, _, cx| {
                            view.notes.open = false;
                            cx.notify();
                        }),
                    )),
            );
        if let Some(preview) = &self.notes.preview {
            return panel
                .child(
                    div().flex_1().min_h_0().p_3().child(
                        Textarea::new(preview)
                            .h(relative(1.))
                            .w_full()
                            .readonly(true)
                            .aria_label("Markdown preview"),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .px_3()
                        .py_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .child(
                            Button::new("review-note-list")
                                .ghost()
                                .label("Back to notes")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.notes.preview = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("copy-review")
                                .primary()
                                .label(if self.notes.copied {
                                    "Copied"
                                } else {
                                    "Copy Markdown"
                                })
                                .disabled(
                                    self.worktree.is_scanning() || self.notes.loading.is_some(),
                                )
                                .on_click(cx.listener(|view, _, _, cx| {
                                    if let Some(preview) = &view.notes.preview {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            preview.read(cx).value().to_string(),
                                        ));
                                        view.notes.copied = true;
                                        cx.notify();
                                    }
                                })),
                        ),
                );
        }
        if let Some(editor) = editor {
            panel = panel.child(div().p_3().child(self.editor_view(editor).render(view, cx)));
        } else if let Some(error) = &self.notes.error {
            panel = panel.child(
                div()
                    .px_3()
                    .pt_2()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(error.clone()),
            );
        }
        if self.notes.reattach.is_some() {
            panel = panel.child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .px_3()
                    .pt_2()
                    .text_sm()
                    .child("Choose a file or range to reattach the comment.")
                    .child(
                        Button::new("cancel-reattach")
                            .ghost()
                            .label("Cancel")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.notes.reattach = None;
                                cx.notify();
                            })),
                    ),
            );
        }
        panel
            .child(
                div()
                    .id("review-note-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .children(self.notes.draft.notes.is_empty().then(|| {
                        div().text_sm().text_color(theme.muted_foreground).child(
                            if self.notes.loading.is_some() {
                                "Loading comments…"
                            } else {
                                "Select text or line numbers, then click + beside the selection."
                            },
                        )
                    }))
                    .children(
                        self.notes
                            .draft
                            .notes
                            .iter()
                            .map(|note| self.note_row(note, cx)),
                    ),
            )
            .children((!self.notes.draft.notes.is_empty()).then(|| {
                div()
                    .flex()
                    .justify_end()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        Button::new("preview-review")
                            .primary()
                            .label("Preview Markdown")
                            .disabled(!self.notes.ready() || self.worktree.is_scanning())
                            .on_click(
                                cx.listener(|view, _, window, cx| {
                                    view.preview_markdown(window, cx)
                                }),
                            ),
                    )
            }))
    }

    fn note_row(&self, note: &Note, cx: &Context<Self>) -> Div {
        let id = note.id;
        let status = self.notes.status(id);
        let outdated = status == Status::Outdated;
        let disabled = !self.notes.ready() || self.worktree.is_scanning();
        let theme = cx.theme();
        let caption = match status {
            Status::AtFile => "File".into(),
            Status::AtLines { start, end } => line_caption(
                note.anchor
                    .span
                    .as_ref()
                    .map_or(Side::Worktree, |span| span.side),
                start,
                end,
            ),
            Status::Outdated => note.original.span.as_ref().map_or_else(
                || "Outdated · File".into(),
                |span| {
                    format!(
                        "Outdated · {}",
                        line_caption(span.side, span.start, span.end)
                    )
                },
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .min_w_0()
            .p_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_semibold()
                    .child(note.anchor.path.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(if outdated {
                        theme.warning
                    } else {
                        theme.muted_foreground
                    })
                    .child(caption),
            )
            .child(div().text_sm().child(note.body.clone()))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(if outdated {
                        Button::new(("reattach-note", id))
                            .ghost()
                            .label("Reattach")
                            .disabled(disabled || self.notes.composer.is_some())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.notes.reattach = Some(id);
                                cx.notify();
                            }))
                    } else {
                        Button::new(("jump-to-note", id))
                            .ghost()
                            .label("Jump")
                            .disabled(disabled)
                            .on_click(cx.listener(move |view, _, _, cx| view.jump_to_note(id, cx)))
                    })
                    .child(
                        Button::new(("edit-note", id))
                            .ghost()
                            .label("Edit")
                            .disabled(disabled || self.notes.composer.is_some())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.edit_note(id, window, cx)
                            })),
                    )
                    .child(
                        Button::new(("delete-note", id))
                            .ghost()
                            .label("Delete")
                            .disabled(disabled || self.notes.composer.is_some())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.confirm_delete(id, window, cx)
                            })),
                    ),
            )
    }
}

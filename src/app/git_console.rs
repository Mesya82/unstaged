use std::{ops::Range, time::Duration};

use gpui_kit::{
    base::{Disableable as _, Selectable as _, StyledExt as _},
    component::{
        IconName, Sizable as _,
        button::{Button, ButtonVariants as _},
        input::{TextDecoration, Textarea, TextareaState},
        theme::{ActiveTheme as _, Colorize as _},
    },
    prelude::FluentBuilder as _,
    *,
};

use super::Review;
use crate::repository::GitHistory;

const LOG_LINE_HEIGHT: f32 = 18.;

struct LogSpan {
    id: u64,
    start: usize,
    body: Range<usize>,
}

#[derive(Default)]
pub(super) struct GitConsole {
    pub(super) history: GitHistory,
    pub(super) open: bool,
    show_background: bool,
    reveal: Option<u64>,
    revision: Option<(u64, Hsla, Hsla)>,
    input: Option<Entity<TextareaState>>,
    poll: Option<Task<()>>,
    spans: Vec<LogSpan>,
}

impl GitConsole {
    fn update_log(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Review>,
    ) -> Entity<TextareaState> {
        let input = self
            .input
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .soft_wrap(false)
                        .placeholder("No Git commands to show.")
                })
            })
            .clone();
        let theme = cx.theme();
        let muted_color = theme.muted_foreground;
        let failure_color = if theme.is_dark() {
            theme.danger
        } else {
            theme.danger.darken(0.18)
        };
        let revision = (self.history.revision(), muted_color, failure_color);
        let reveal = self.reveal.take();
        if self.revision == Some(revision) && reveal.is_none() {
            return input;
        }
        self.revision = Some(revision);

        let mut text = String::new();
        let mut styles = Vec::new();
        let heading = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let command = HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let muted = HighlightStyle {
            color: Some(muted_color),
            ..Default::default()
        };
        let failure = HighlightStyle {
            color: Some(failure_color),
            ..command
        };
        let mut target = None;
        let mut previous = None;
        let mut spans = Vec::new();
        let entries = self.history.entries();
        for entry in &entries {
            if entry.background
                && !entry.failed()
                && !self.show_background
                && reveal != Some(entry.id)
            {
                continue;
            }
            let span_start = text.len();
            if !text.is_empty() {
                text.push('\n');
            }
            let group = (entry.action_id, entry.location.as_str());
            if previous != Some(group) {
                if previous.replace(group).is_some() {
                    text.push('\n');
                }
                let start = text.len();
                text.push_str(&entry.context());
                let action_end = start + entry.action.len();
                styles.push(TextDecoration::new(start..action_end, heading));
                styles.push(TextDecoration::new(action_end..text.len(), muted));
                text.push('\n');
            }
            let start = text.len();
            let ranges = entry.write_log(&mut text);
            styles.push(TextDecoration::new(start..ranges.command.start, muted));
            let command_end = ranges.command.end;
            styles.push(TextDecoration::new(ranges.command, command));
            if entry.failed() {
                styles.extend([
                    TextDecoration::new(command_end..ranges.status.start, muted),
                    TextDecoration::new(ranges.status.clone(), failure),
                    TextDecoration::new(ranges.status.end..ranges.details_end, muted),
                ]);
            } else {
                styles.push(TextDecoration::new(command_end..ranges.details_end, muted));
            }
            if reveal == Some(entry.id) {
                target = Some(start..text.len());
            }
            spans.push(LogSpan {
                id: entry.id,
                start: span_start,
                body: start..text.len(),
            });
        }
        let revealed = input.update(cx, |state, cx| {
            let changed = !state.text().chars().eq(text.chars());
            let offset = state.scroll_offset();
            let selection = state.selected_range();
            let reversed = state.is_selection_reversed();
            let viewport_height = f64::from(f32::from(state.input_bounds().size.height));
            let at_bottom =
                state.scroll_y_f64() + state.content_height_f64() <= viewport_height + 2.;
            let restored = if changed && !selection.is_empty() {
                remap_selection(
                    &self.spans,
                    &spans,
                    selection.clone(),
                    &text,
                    &state.selected_text().to_string(),
                )
            } else {
                None
            };
            let target = target.map(|range| {
                let lines = text[..range.start]
                    .bytes()
                    .filter(|byte| *byte == b'\n')
                    .count();
                (range, lines)
            });
            if changed {
                state.set_value(text, window, cx);
            }
            state.set_decorations(styles, cx);
            if let Some((range, lines)) = target {
                let height = state.line_height().unwrap_or(px(LOG_LINE_HEIGHT));
                state.set_selected_range_with_direction(range, true, cx);
                state.set_scroll_offset(point(px(0.), -(height * lines as f32)), cx);
                true
            } else if changed {
                let follow = at_bottom && selection.is_empty();
                if let Some(range) = restored {
                    state.set_selected_range_with_direction(range, reversed, cx);
                }
                // The input clamps this offset after laying out the new text.
                let y = if follow { px(-f32::MAX) } else { offset.y };
                state.set_scroll_offset(point(offset.x, y), cx);
                false
            } else {
                false
            }
        });
        self.spans = spans;
        if revealed {
            let input = input.clone();
            window.defer(cx, move |window, cx| {
                input.update(cx, |state, cx| state.focus(window, cx));
            });
        }
        input
    }
}

fn log_to_copy(state: &TextareaState) -> String {
    if state.selected_range().is_empty() {
        state.value().to_string()
    } else {
        state.selected_value().to_string()
    }
}

fn remap_selection(
    old: &[LogSpan],
    new: &[LogSpan],
    selection: Range<usize>,
    text: &str,
    selected: &str,
) -> Option<Range<usize>> {
    let map = |offset: usize, end: bool| {
        let span = old.iter().find(|span| {
            if end {
                span.start < offset && offset <= span.body.end
            } else {
                span.start <= offset && offset < span.body.end
            }
        })?;
        let new_span = new.iter().find(|new_span| new_span.id == span.id)?;
        let (old_start, new_region) =
            if offset > span.body.start || (!end && offset == span.body.start) {
                (span.body.start, new_span.body.clone())
            } else {
                (span.start, new_span.start..new_span.body.start)
            };
        let relative = offset - old_start;
        (relative < new_region.len() || (end && relative == new_region.len()))
            .then_some(new_region.start + relative)
    };
    let start = map(selection.start, false)?;
    let end = map(selection.end, true)?;
    let range = start..end;
    (start <= end && text.get(range.clone()) == Some(selected)).then_some(range)
}

impl Review {
    pub(super) fn set_git_console_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.git_console.open != open {
            self.git_console.open = open;
            self.git_console.poll = None;
            if open {
                let history = self.git_console.history.clone();
                let mut revision = history.revision();
                self.git_console.poll = Some(cx.spawn(async move |view, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(250))
                            .await;
                        let next = history.revision();
                        if next != revision {
                            revision = next;
                            if view.update(cx, |_, cx| cx.notify()).is_err() {
                                break;
                            }
                        }
                    }
                }));
            }
        }
        cx.notify();
    }

    pub(super) fn git_failure_link(&self, cx: &Context<Self>) -> Option<Button> {
        self.worktree
            .git_failure
            .map(|id| self.git_attempt_link(id, cx))
    }

    pub(super) fn git_attempt_link(&self, id: u64, cx: &Context<Self>) -> Button {
        Button::new(("view-git-failure", id))
            .link()
            .small()
            .label("View in Git Console")
            .on_click(cx.listener(move |view, _, _, cx| {
                view.show_git_attempt(id, cx);
            }))
    }

    pub(super) fn show_git_attempt(&mut self, id: u64, cx: &mut Context<Self>) {
        self.git_console.reveal = Some(id);
        self.set_git_console_open(true, cx);
    }

    pub(super) fn git_console_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.git_console_panel(window, cx, Some(px(230.)))
    }

    pub(super) fn git_console_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        max_height: Option<Pixels>,
    ) -> Div {
        let open = self.git_console.open;
        let fills_pane = max_height.is_none();
        let toolbar = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .children(
                fills_pane.then(|| div().px_1().text_xs().font_semibold().child("Git Console")),
            )
            .child(
                Button::new("toggle-git-console")
                    .ghost()
                    .small()
                    .icon(if fills_pane {
                        IconName::ArrowLeft
                    } else if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronUp
                    })
                    .label(if fills_pane {
                        "Back to diff"
                    } else {
                        "Git Console"
                    })
                    .when(!fills_pane, |button| button.font_semibold())
                    .toggled(open && !fills_pane)
                    .on_click(
                        cx.listener(move |view, _, _, cx| view.set_git_console_open(!open, cx)),
                    ),
            );
        let theme = cx.theme();
        let panel = div()
            .when(fills_pane, |panel| {
                panel.size_full().min_h_0().flex().flex_col()
            })
            .when(!fills_pane, |panel| {
                panel
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(theme.border)
            });
        if !open {
            return panel.child(toolbar);
        }

        let input = self.git_console.update_log(window, cx);
        let copy = input.clone();
        let show_background = self.git_console.show_background;
        let log_height = max_height.map(|height| height.min(window.viewport_size().height * 0.38));
        let theme = cx.theme();
        let toolbar = toolbar
            .child(div().flex_1())
            .child(
                Button::new("toggle-git-background")
                    .ghost()
                    .small()
                    .label("Background")
                    .tooltip(if show_background {
                        "Hide background Git commands"
                    } else {
                        "Show background Git commands"
                    })
                    .selected(show_background)
                    .toggled(show_background)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.git_console.show_background = !view.git_console.show_background;
                        view.git_console.revision = None;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("copy-git-transcript")
                    .ghost()
                    .small()
                    .label("Copy")
                    .tooltip("Copy selected text or the visible log")
                    .disabled(input.read(cx).text().len() == 0)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let text = log_to_copy(copy.read(cx));
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    })),
            )
            .child(
                Button::new("clear-git-console")
                    .ghost()
                    .small()
                    .label("Clear")
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.git_console.history.clear();
                        view.git_console.reveal = None;
                        if let Some(input) = &view.git_console.input {
                            input.update(cx, |state, cx| state.set_value("", window, cx));
                        }
                        view.worktree.git_failure = None;
                        cx.notify();
                    })),
            );
        panel.child(toolbar).child(
            div()
                .when(fills_pane, |log| log.flex_1().min_h_0().min_w_0())
                .border_t_1()
                .border_color(theme.border)
                .bg(theme.sidebar)
                .child(
                    Textarea::new(&input)
                        .appearance(false)
                        .bordered(false)
                        .readonly(true)
                        .accessibility_id("git-console-log")
                        .aria_label("Git Console output")
                        .w_full()
                        .when_some(log_height, |log, height| log.h(height))
                        .when(fills_pane, |log| log.h_full())
                        .font_family(theme.mono_font_family.clone())
                        .text_size(px(13.))
                        .line_height(px(LOG_LINE_HEIGHT)),
                ),
        )
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{GitConsole, GitHistory, LogSpan, Review, log_to_copy, remap_selection};
    use crate::repository::Repository;
    use gpui_kit::{
        AppContext as _, Bounds, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent,
        MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, WindowBounds, WindowOptions, assets,
        init, open_window, platform, point, px, size,
    };

    #[test]
    fn selection_tracks_entries_after_earlier_output_grows() {
        let body_span = |id, start, end| LogSpan {
            id,
            start,
            body: start..end,
        };
        let old = [
            body_span(1, 0, 5),
            body_span(2, 5, 10),
            body_span(3, 10, 15),
        ];
        let new = [
            body_span(1, 0, 8),
            body_span(2, 8, 13),
            body_span(3, 13, 18),
        ];
        let text = "abcdefgh1234567890";
        assert_eq!(
            remap_selection(&old, &new, 6..14, text, "23456789"),
            Some(9..17)
        );
        assert_eq!(
            remap_selection(&old, &new, 5..10, text, "12345"),
            Some(8..13)
        );
        assert_eq!(remap_selection(&old, &new, 6..14, text, "changed!"), None);
        assert_eq!(
            remap_selection(&old, &new[2..], 6..14, text, "23456789"),
            None
        );
    }

    #[test]
    fn selection_tracks_command_when_its_group_heading_moves() {
        let old = [
            LogSpan {
                id: 1,
                start: 0,
                body: 8..13,
            },
            LogSpan {
                id: 2,
                start: 13,
                body: 14..19,
            },
        ];
        let new = [LogSpan {
            id: 2,
            start: 0,
            body: 8..13,
        }];
        assert_eq!(
            remap_selection(&old, &new, 14..19, "Heading\nentry", "entry"),
            Some(8..13)
        );
    }

    #[test]
    fn console_scrolls_and_selects_text_with_pointer_input() {
        let history = GitHistory::default();
        let folder = tempfile::tempdir().unwrap();
        for i in 0..15 {
            let path = folder.path().join(format!("missing worktree {i}"));
            let action = history.action("Open folder", false);
            assert!(Repository::open(path, Some(action)).is_err());
        }
        let first = history.entries()[0].id;
        platform::headless()
            .with_assets(assets::Assets)
            .run(move |cx| {
                init(cx);
                let opened = open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(1000.), px(680.)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_, cx| {
                        cx.new(|_| Review {
                            git_console: GitConsole {
                                history,
                                open: true,
                                ..Default::default()
                            },
                            ..Default::default()
                        })
                    },
                );
                cx.spawn(async move |cx| {
                    let (window, view) = opened.await.unwrap();
                    window
                        .update(cx, |_, window, cx| {
                            window.draw(cx).clear(cx);
                            let input = view.read(cx).git_console.input.clone().unwrap();
                            let state = input.read(cx);
                            let text = state.value();
                            for (label, weight) in [
                                ("Open folder", FontWeight::BOLD),
                                ("git rev-parse", FontWeight::SEMIBOLD),
                                ("Failed", FontWeight::SEMIBOLD),
                            ] {
                                assert!(state.decorations().iter().any(|decoration| {
                                    &text[decoration.range.clone()] == label
                                        && decoration.style.font_weight == Some(weight)
                                        && (label != "Failed" || decoration.style.color.is_some())
                                }));
                            }
                            let initial_scroll = input.read(cx).scroll_y_f64();
                            assert!(initial_scroll < -200.);
                            let bounds = input.read(cx).text_bounds().unwrap();
                            let start = bounds.origin + point(px(8.), px(30.));
                            let end = start + point(px(150.), px(20.));
                            window.dispatch_event(
                                PlatformInput::Scroll(ScrollEvent {
                                    position: start,
                                    delta: ScrollDelta::Pixels(point(px(0.), px(100.))),
                                    ..Default::default()
                                }),
                                cx,
                            );
                            window.draw(cx).clear(cx);
                            assert!(input.read(cx).scroll_y_f64() > initial_scroll);

                            window.dispatch_event(
                                PlatformInput::MouseDown(MouseDownEvent {
                                    button: MouseButton::Left,
                                    position: start,
                                    click_count: 1,
                                    ..Default::default()
                                }),
                                cx,
                            );
                            window.dispatch_event(
                                PlatformInput::MouseMove(MouseMoveEvent {
                                    position: end,
                                    pressed_button: Some(MouseButton::Left),
                                    ..Default::default()
                                }),
                                cx,
                            );
                            window.dispatch_event(
                                PlatformInput::MouseUp(MouseUpEvent {
                                    button: MouseButton::Left,
                                    position: end,
                                    click_count: 1,
                                    ..Default::default()
                                }),
                                cx,
                            );
                            assert!(input.read(cx).selected_value().contains('\n'));

                            view.update(cx, |view, cx| {
                                view.git_console.reveal = Some(first);
                                cx.notify();
                            });
                            window.draw(cx).clear(cx);
                            assert!(input.read(cx).selected_value().contains("git"));
                            assert!(input.read(cx).scroll_y_f64() > -100.);
                            let selected = input.read(cx).selected_value().to_string();
                            assert_eq!(log_to_copy(input.read(cx)), selected);

                            view.update(cx, |view, cx| {
                                let history = &view.git_console.history;
                                for _ in 0..200 {
                                    history
                                        .action("Open folder", false)
                                        .record_failure("Worktree unavailable", "missing worktree");
                                }
                                assert!(history.entries().iter().all(|entry| entry.id != first));
                                cx.notify();
                            });
                            window.draw(cx).clear(cx);
                            let state = input.read(cx);
                            assert!(state.selected_range().is_empty());
                            assert_eq!(log_to_copy(state), state.value().to_string());
                            assert_ne!(log_to_copy(state), selected);
                        })
                        .unwrap();
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
    }
}

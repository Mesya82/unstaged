use std::{cell::OnceCell, ops::Range};

use gpui_kit::{
    base::{Disableable as _, Selectable as _, StyledExt as _},
    component::{
        ActiveTheme as _, IconName, IndexPath, Sizable as _,
        button::{Button, ButtonVariants as _},
        scroll::{Scrollbar, ScrollbarMode},
        searchable_list::SearchableVec,
        select::{Select, SelectEvent, SelectState},
    },
    *,
};

use super::{
    Review,
    changes_view::file_parts,
    comparison::{self, ReadFailure, empty},
};
use crate::repository::{Change, HISTORY_PAGE_SIZE, HistoryCommit};

const HEAD: &str = "HEAD · Current checkout";

struct FileHistory {
    path: String,
    tip: String,
    previous: Option<Box<(History, comparison::Comparison)>>,
}

#[derive(Default)]
pub(super) struct History {
    file: Option<FileHistory>,
    reference: Option<String>,
    picker: Option<Entity<SelectState<SearchableVec<SharedString>>>>,
    tip: Option<String>,
    page: usize,
    more: bool,
    commits: Vec<HistoryCommit>,
    selected: usize,
    parent: usize,
    subject: SharedString,
    body: SharedString,
    scroll: UniformListScrollHandle,
    focus: OnceCell<FocusHandle>,
    message_scroll: ScrollHandle,
    viewport: Size<Pixels>,
    loading: Option<Task<()>>,
    reading_message: Option<Task<()>>,
    error: Option<ReadFailure>,
    refs_error: Option<ReadFailure>,
    message_error: Option<ReadFailure>,
}

impl History {
    pub(super) fn resize(&mut self, viewport: Size<Pixels>) {
        if viewport != self.viewport {
            self.viewport = viewport;
            self.scroll
                .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        }
    }
}

impl Review {
    pub(super) fn workspace_tabs(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("changes-tab")
                    .ghost()
                    .small()
                    .px_1()
                    .flex_1()
                    .label("Changes")
                    .selected(self.showing_changes())
                    .disabled(self.dropping_stash())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.show_changes();
                        cx.notify();
                    })),
            )
            .child(
                Button::new("history-tab")
                    .ghost()
                    .small()
                    .px_1()
                    .flex_1()
                    .label("History")
                    .selected(self.history.is_some())
                    .disabled(!self.can_open_folder())
                    .on_click(cx.listener(|view, _, window, cx| {
                        if view.showing_file_history() {
                            view.leave_file_history(cx);
                        }
                        if view.history.is_none() {
                            view.open_history(window, cx);
                        }
                    })),
            )
            .child(
                Button::new("stashes-tab")
                    .ghost()
                    .small()
                    .px_1()
                    .flex_1()
                    .label("Stashes")
                    .selected(self.stashes.is_some())
                    .disabled(!self.can_open_folder())
                    .on_click(cx.listener(|view, _, _, cx| {
                        if view.stashes.is_none() {
                            view.open_stashes(true, cx);
                        }
                    })),
            )
    }

    pub(super) fn showing_changes(&self) -> bool {
        self.history.is_none() && self.stashes.is_none()
    }

    pub(super) fn show_changes(&mut self) {
        if !self.showing_changes() {
            self.history = None;
            self.stashes = None;
            self.comparison = Default::default();
        }
    }

    fn showing_file_history(&self) -> bool {
        self.history
            .as_ref()
            .is_some_and(|history| history.file.is_some())
    }

    pub(super) fn file_history_target(&self) -> Option<&Change> {
        if self.history.is_some() {
            self.comparison.selected_file()
        } else if let Some(moved) = self.commit.selected_staged_move() {
            Some(moved)
        } else if let Some(index) = self.staging_review_index() {
            self.worktree.changes.get(index)
        } else if self.commit.reviewing {
            let index = self
                .diff
                .pending
                .or_else(|| self.diff.current.as_ref().map(|file| file.index))?;
            self.worktree.changes.get(index)
        } else {
            self.commit.selected_change()
        }
    }

    pub(super) fn file_history_action(&self, cx: &Context<Self>) -> Option<Div> {
        if self.stashes.is_some() || self.showing_file_history() {
            return None;
        }
        let target = self.file_history_target();
        let name = target.map_or("", |file| file_parts(&file.path).1);
        let busy = self.worktree.repo.as_ref()?.head.is_unborn() && self.history.is_none()
            || self
                .history
                .as_ref()
                .is_some_and(|h| h.loading.is_some() || h.reading_message.is_some());
        Some(
            comparison::pane_header(name.to_owned(), cx).child(
                Button::new("file-history")
                    .small()
                    .outline()
                    .label("File history")
                    .tooltip(if let Some(file) = target {
                        format!("Show history for {}", file.path)
                    } else {
                        "Select a file with a commit to browse".into()
                    })
                    .disabled(target.is_none() || busy || !self.can_open_folder())
                    .on_click(cx.listener(|view, _, _, cx| view.open_file_history(cx))),
            ),
        )
    }

    pub(super) fn open_file_history(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.file_history_target() else {
            return;
        };
        let (path, tip) = if let Some(history) = &self.history {
            (
                file.path.clone(),
                history.commits[history.selected].id.clone(),
            )
        } else {
            let Some(repo) = &self.worktree.repo else {
                return;
            };
            (file.baseline_path().to_owned(), repo.baseline().to_owned())
        };
        // Cancel the previous patch read before reusing the comparison pane.
        self.comparison.clear_diff();
        let previous = self
            .history
            .take()
            .map(|history| Box::new((history, std::mem::take(&mut self.comparison))));
        self.history = Some(History {
            file: Some(FileHistory {
                path,
                tip,
                previous,
            }),
            ..Default::default()
        });
        self.read_history_page(None, cx);
    }

    pub(super) fn leave_file_history(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self
            .history
            .as_mut()
            .and_then(|history| history.file.take())
        else {
            return;
        };
        if let Some(previous) = file.previous {
            let (history, comparison) = *previous;
            self.history = Some(history);
            self.comparison = comparison;
            self.reload_comparison(cx);
        } else {
            self.show_changes();
        }
        cx.notify();
    }

    pub(super) fn open_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = &self.worktree.repo else {
            return;
        };
        if self.showing_file_history() {
            self.read_history_page(None, cx);
            return;
        }
        self.stashes = None;
        let action = self.git_console.history.action("List history refs", false);
        let refs = comparison::read(repo, action, cx, |repo| repo.history_refs());
        let reference = self.history.as_ref().and_then(|h| h.reference.clone());
        self.comparison.clear_files();
        self.history = Some(History {
            reference,
            loading: Some(cx.spawn_in(window, async move |view, cx| {
                let result = refs.await;
                let _ = view.update_in(cx, |view, window, cx| {
                    let Some(history) = &mut view.history else {
                        return;
                    };
                    history.loading = None;
                    match result {
                        Ok(refs) => {
                            let items: Vec<SharedString> = std::iter::once(HEAD.into())
                                .chain(refs.iter().map(|r| r.label.clone().into()))
                                .collect();
                            let selected = match &history.reference {
                                None => Some(0),
                                Some(name) => refs
                                    .iter()
                                    .position(|r| &r.reference == name)
                                    .map(|i| i + 1),
                            };
                            let picker = cx.new(|cx| {
                                SelectState::new(
                                    SearchableVec::new(items),
                                    selected.map(IndexPath::new),
                                    window,
                                    cx,
                                )
                            });
                            cx.subscribe(
                                &picker,
                                move |view, _, SelectEvent::Confirm(label), cx| {
                                    if let Some(history) = &mut view.history {
                                        history.reference = refs
                                            .iter()
                                            .find(|r| Some(r.label.as_str()) == label.as_deref())
                                            .map(|r| r.reference.clone());
                                        view.read_history_page(None, cx);
                                    }
                                },
                            )
                            .detach();
                            history.picker = Some(picker);
                        }
                        Err(error) => history.refs_error = Some(error),
                    }
                    view.read_history_page(None, cx);
                });
            })),
            ..Default::default()
        });
        cx.notify();
    }

    // A new selection resolves the ref once. Paging keeps the original tip.
    fn read_history_page(&mut self, page: Option<usize>, cx: &mut Context<Self>) {
        let (Some(repo), Some(history)) = (&self.worktree.repo, &mut self.history) else {
            return;
        };
        let action = self.git_console.history.action(
            if history.file.is_some() {
                "Read file history"
            } else {
                "Read commit history"
            },
            false,
        );
        let file = history.file.as_ref();
        let path = file.map(|file| file.path.clone());
        let tip = file
            .map(|file| file.tip.clone())
            .or_else(|| page.and(history.tip.clone()));
        if page.is_none() {
            history.commits.clear();
            history.reading_message = None;
            self.comparison.clear_files();
        }
        let page = page.unwrap_or(0);
        let reference = history.reference.clone();
        history.error = None;
        let commits = comparison::read(repo, action, cx, move |repo| {
            let tip = match tip {
                Some(id) => id,
                None => match repo.history_tip(reference.as_deref())? {
                    Some(id) => id,
                    None => return Ok::<_, String>(None),
                },
            };
            let skip = page * HISTORY_PAGE_SIZE;
            let commits = match path {
                Some(path) => repo.file_history_commits(&tip, &path, skip)?,
                None => repo.history_commits(&tip, skip)?,
            };
            Ok(Some((tip, commits)))
        });
        history.loading = Some(cx.spawn(async move |view, cx| {
            let result = commits.await;
            let _ = view.update(cx, |view, cx| {
                let Some(history) = &mut view.history else {
                    return;
                };
                history.loading = None;
                match result {
                    Ok(Some((tip, result))) => {
                        history.tip = Some(tip);
                        history.page = page;
                        history.more = result.has_more;
                        history.scroll = UniformListScrollHandle::default();
                        history.commits = result.commits;
                        view.select_history_commit(0, cx);
                    }
                    Ok(None) => history.tip = None,
                    Err(error) => history.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn select_history_commit(&mut self, row: usize, cx: &mut Context<Self>) {
        let (Some(repo), Some(history)) = (&self.worktree.repo, &mut self.history) else {
            return;
        };
        let Some(commit) = history.commits.get(row).cloned() else {
            return;
        };
        let action = self.git_console.history.action("Inspect commit", false);
        history.message_error = None;
        history.selected = row;
        history.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        history.message_scroll = ScrollHandle::default();
        history.subject = commit.subject.clone().into();
        history.body = SharedString::default();

        let parent = commit.preview_parent;
        let message = comparison::read(repo, action, cx, move |repo| repo.history_message(&commit));
        history.reading_message = Some(cx.spawn(async move |view, cx| {
            let result = message.await;
            let _ = view.update(cx, |view, cx| {
                if let Some(history) = &mut view.history {
                    history.reading_message = None;
                    match result {
                        Ok(message) => {
                            let (subject, body) =
                                message.split_once('\n').unwrap_or((&message, ""));
                            history.subject = if subject.is_empty() {
                                "(No subject)".into()
                            } else {
                                subject.to_owned().into()
                            };
                            history.body = body.trim_matches(['\r', '\n']).to_owned().into();
                        }
                        Err(error) => history.message_error = Some(error),
                    }
                    cx.notify();
                }
            });
        }));
        self.compare_history_parent(parent, cx);
    }

    fn compare_history_parent(&mut self, parent: usize, cx: &mut Context<Self>) {
        let (Some(repo), Some(history)) = (&self.worktree.repo, &mut self.history) else {
            return;
        };
        let Some(commit) = history.commits.get(history.selected).cloned() else {
            return;
        };
        history.parent = parent;
        let action = self.git_console.history.action("Read commit files", false);
        let files = comparison::read(repo, action, cx, move |repo| {
            repo.history_changes(&commit, parent)
        });
        self.load_comparison(files, cx);
    }

    pub(super) fn history_sidebar(&self, history: &History, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let sidebar = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .children(history.file.as_ref().map(|file| {
                let back = if file.previous.is_some() {
                    "Back to History"
                } else {
                    "Back to Changes"
                };
                div()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div().flex().child(
                            Button::new("leave-file-history")
                                .small()
                                .ghost()
                                .icon(IconName::ArrowLeft)
                                .label(back)
                                .on_click(
                                    cx.listener(|view, _, _, cx| view.leave_file_history(cx)),
                                ),
                        ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .mt_1()
                            .child(format!("File history · from {}", &file.tip[..8])),
                    )
                    .child(
                        div()
                            .id("file-history-path")
                            .text_sm()
                            .font_semibold()
                            .truncate()
                            .child(file_parts(&file.path).1.to_owned())
                            .tooltip({
                                let path = file.path.clone();
                                move |window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(path.clone())
                                        .build(window, cx)
                                }
                            }),
                    )
            }))
            .children(history.refs_error.as_ref().map(|error| {
                let reference = history.reference.as_deref().unwrap_or("HEAD");
                div()
                    .px_2()
                    .pt_1()
                    .text_xs()
                    .child(
                        div()
                            .truncate()
                            .child(format!("Ref list unavailable · {reference}")),
                    )
                    .child(error.link(cx))
            }))
            .children(history.picker.as_ref().map(|picker| {
                div().p_2().child(
                    Select::new(picker)
                        .small()
                        .accessibility_label("History branch or tag"),
                )
            }));
        if history.commits.is_empty() {
            if let Some(error) = &history.error {
                return sidebar.child(empty(&error.message, cx).flex_col().child(error.link(cx)));
            }
            if history.loading.is_some() {
                return sidebar.child(empty("Reading history…", cx));
            }
            if history.file.is_some() {
                return sidebar;
            }
            return sidebar.child(empty("No commits yet.", cx));
        }
        let page = history.page;
        let list = uniform_list(
            ("history-commits", page),
            history.commits.len(),
            cx.processor(|review, range: Range<usize>, _, cx| {
                range
                    .map(|row| review.history_row(row, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&history.scroll);
        sidebar
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        comparison::navigable_list(
                            list,
                            &history.focus,
                            history.selected,
                            Self::select_history_commit,
                            cx,
                        )
                        .size_full(),
                    )
                    .child(Scrollbar::vertical(&history.scroll).mode(ScrollbarMode::Always)),
            )
            .children(history.error.as_ref().map(|error| {
                div()
                    .px_2()
                    .pt_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .child(
                        div()
                            .line_clamp(2)
                            .child(format!("Could not load page. {}", error.message)),
                    )
                    .child(error.link(cx))
            }))
            .children((page > 0 || history.more).then(|| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(theme.border)
                    .p_1()
                    .text_xs()
                    .child(
                        Button::new("newer")
                            .small()
                            .ghost()
                            .label("Newer")
                            .disabled(page == 0 || history.loading.is_some())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.read_history_page(Some(page.saturating_sub(1)), cx)
                            })),
                    )
                    .child(if history.loading.is_some() {
                        "Loading…".to_owned()
                    } else {
                        format!("Page {}", page + 1)
                    })
                    .child(
                        Button::new("older")
                            .small()
                            .ghost()
                            .label("Older")
                            .disabled(!history.more || history.loading.is_some())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.read_history_page(Some(page + 1), cx)
                            })),
                    )
            }))
            .children(history.file.is_none().then(|| {
                self.comparison_files(cx)
                    .border_t_1()
                    .border_color(theme.border)
            }))
    }

    fn history_row(&self, row: usize, cx: &Context<Self>) -> Div {
        let Some(history) = &self.history else {
            return div();
        };
        let Some(commit) = history.commits.get(row) else {
            return div();
        };
        let parents = if commit.parents.is_empty() {
            "root".to_owned()
        } else {
            commit
                .parents
                .iter()
                .map(|p| &p[..8])
                .collect::<Vec<_>>()
                .join(", ")
        };
        let edge = match &commit.file_path {
            Some(path) => format!("{} · {}", &commit.id[..8], file_parts(path).1),
            None => format!("{} ← {parents}", &commit.id[..8]),
        };
        let labels = commit.labels.join("   ");
        let subject = if commit.subject.is_empty() {
            "(No subject)"
        } else {
            &commit.subject
        };
        let detail = format!(
            "{subject}\n{}\n{} · {}\n{labels}",
            commit.file_path.as_deref().unwrap_or(&edge),
            commit.author,
            commit.date
        );
        let secondary = if row == history.selected {
            cx.theme().foreground
        } else {
            cx.theme().muted_foreground
        };
        div().h(px(60.)).px_1().py_px().child(
            Button::new(("history-commit", row))
                .tab_stop(false)
                .small()
                .ghost()
                .w_full()
                .h_full()
                .pl_2()
                .pr_3()
                .selected(row == history.selected)
                .accessibility_label(detail.clone())
                .tooltip(detail)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .min_w_0()
                        .child(div().truncate().font_semibold().child(subject.to_owned()))
                        .child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(secondary)
                                .font_family(cx.theme().mono_font_family.clone())
                                .child(edge),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(if labels.is_empty() || history.file.is_some() {
                                    secondary
                                } else {
                                    cx.theme().foreground
                                })
                                .child(if history.file.is_some() {
                                    format!(
                                        "{} · {}",
                                        commit.date.split('T').next().unwrap_or_default(),
                                        commit.author
                                    )
                                } else if labels.is_empty() {
                                    commit.author.clone()
                                } else {
                                    labels
                                }),
                        ),
                )
                .on_click(cx.listener(move |view, _, _, cx| view.select_history_commit(row, cx))),
        )
    }

    pub(super) fn history_detail(&self, history: &History, cx: &Context<Self>) -> Div {
        let Some(commit) = history.commits.get(history.selected) else {
            if history.file.is_some() && history.loading.is_none() && history.error.is_none() {
                return empty("No commits for this path at the selected revision.", cx)
                    .size_full()
                    .text_sm();
            }
            return div().size_full();
        };
        let theme = cx.theme();
        let metadata = format!("{} · {}", commit.author, commit.date.replace('T', " "));
        let parents = div()
            .flex()
            .items_center()
            .gap_1()
            .text_xs()
            .px_3()
            .py_1()
            .flex_shrink_0();
        let parents = match commit.parents.as_slice() {
            [] => parents.child("Root commit · Compared with empty tree"),
            [parent] => parents.child(format!("Compared with parent {}", &parent[..8])),
            ids => {
                let current = history.parent;
                let step = |label: &'static str, icon, target: Option<usize>| {
                    Button::new(label)
                        .small()
                        .outline()
                        .icon(icon)
                        .accessibility_label(label)
                        .tooltip(label)
                        .disabled(target.is_none())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(index) = target {
                                view.compare_history_parent(index, cx)
                            }
                        }))
                };
                parents
                    .child(step(
                        "Previous parent",
                        IconName::ArrowLeft,
                        current.checked_sub(1),
                    ))
                    .child(step(
                        "Next parent",
                        IconName::ArrowRight,
                        (current + 1 < ids.len()).then_some(current + 1),
                    ))
                    .child(format!(
                        "Parent {} of {} · {}",
                        current + 1,
                        ids.len(),
                        &ids[current][..8]
                    ))
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("history-message")
                    .tab_index(0)
                    .focus_visible(|s| s.border_1().border_color(theme.ring))
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                        let Some(history) = &view.history else { return };
                        let scroll = &history.message_scroll;
                        let mut offset = scroll.offset();
                        match event.keystroke.key.as_str() {
                            "up" => offset.y += px(19.),
                            "down" => offset.y -= px(19.),
                            "pageup" => offset.y += scroll.bounds().size.height,
                            "pagedown" => offset.y -= scroll.bounds().size.height,
                            _ => return,
                        }
                        scroll.set_offset(offset);
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .mt_2()
                    .max_h(relative(0.38))
                    .track_scroll(&history.message_scroll)
                    .overflow_y_scroll()
                    .px_3()
                    .text_sm()
                    .line_height(px(19.))
                    .child(div().font_semibold().child(history.subject.clone()))
                    .children(history.message_error.as_ref().map(|error| {
                        div()
                            .text_xs()
                            .child(format!("Could not read commit message. {}", error.message))
                            .child(error.link(cx))
                    }))
                    .children(
                        (!history.body.is_empty())
                            .then(|| div().mt_1().child(history.body.clone())),
                    )
                    .child(
                        div()
                            .pt_1()
                            .flex()
                            .flex_wrap()
                            .gap_x_3()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(metadata)
                            .child(
                                div()
                                    .min_w_0()
                                    .max_w_full()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(commit.id.clone()),
                            ),
                    ),
            )
            .child(Scrollbar::vertical(&history.message_scroll).mode(ScrollbarMode::Always))
            .child(parents)
            .child(self.comparison_diff(true, cx))
    }
}

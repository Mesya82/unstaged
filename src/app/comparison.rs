use super::{Review, changes_view::file_parts, diff::highlight};
use crate::repository::{ChangeKind, CommitChanges, GitAction, Repository};
use gpui_kit::{
    base::{Selectable as _, StyledExt as _},
    component::{
        ActiveTheme as _, IconName, Sizable as _,
        button::{Button, ButtonGroup, ButtonVariants as _},
        diff::{Diff, DiffFile, DiffMode, DiffState},
    },
    prelude::FluentBuilder as _,
    *,
};
use std::{cell::OnceCell, ops::Range, sync::Arc};

#[derive(Debug, PartialEq)]
pub(super) struct ReadFailure {
    pub(super) message: String,
    attempt: u64,
}

impl ReadFailure {
    pub(super) fn link(&self, cx: &Context<Review>) -> Button {
        failure_link(self.attempt, cx)
    }
}

fn failure_link(id: u64, cx: &Context<Review>) -> Button {
    Button::new(("view-history-failure", id))
        .link()
        .small()
        .label("View in Git Console")
        .on_click(cx.listener(move |view, _, _, cx| view.show_git_attempt(id, cx)))
}

pub(super) fn read<T: Send + 'static>(
    repo: &Repository,
    action: GitAction,
    cx: &Context<Review>,
    load: impl FnOnce(&Repository) -> crate::repository::Result<T> + Send + 'static,
) -> Task<Result<T, ReadFailure>> {
    let repo = repo.with_git_action(action.clone());
    cx.background_executor().spawn(async move {
        load(&repo).map_err(|message| ReadFailure {
            attempt: action.record_failure(&message, &repo.label()),
            message,
        })
    })
}

#[derive(Default)]
pub(super) struct Comparison {
    changes: Option<Arc<CommitChanges>>,
    file: usize,
    scroll: UniformListScrollHandle,
    focus: OnceCell<FocusHandle>,
    diff: Option<Entity<DiffState>>,
    mode: DiffMode,
    loading_files: Option<Task<()>>,
    loading_diff: Option<Task<()>>,
    error: Option<ReadFailure>,
}

impl Comparison {
    pub(super) fn selected_file(&self) -> Option<&crate::repository::Change> {
        self.changes.as_ref()?.files.get(self.file)
    }

    pub(super) fn clear_diff(&mut self) {
        self.loading_diff = None;
        self.diff = None;
        self.error = None;
    }

    pub(super) fn clear_files(&mut self) {
        self.loading_files = None;
        self.changes = None;
        self.scroll = UniformListScrollHandle::default();
        self.clear_diff();
    }
}

impl Review {
    pub(super) fn load_comparison(
        &mut self,
        files: Task<Result<CommitChanges, ReadFailure>>,
        cx: &mut Context<Self>,
    ) {
        self.comparison.clear_files();
        self.comparison.loading_files = Some(cx.spawn(async move |view, cx| {
            let result = files.await;
            let _ = view.update(cx, |view, cx| {
                view.comparison.loading_files = None;
                match result {
                    Ok(changes) => {
                        view.comparison.changes = Some(Arc::new(changes));
                        view.select_comparison_file(0, cx);
                    }
                    Err(error) => view.comparison.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn select_comparison_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let (Some(repo), Some(changes)) = (&self.worktree.repo, self.comparison.changes.clone())
        else {
            return;
        };
        if index >= changes.files.len() + changes.unavailable.len() {
            return;
        }
        self.comparison.file = index;
        self.comparison
            .scroll
            .scroll_to_item(index, ScrollStrategy::Nearest);
        self.comparison.clear_diff();
        let Some(file) = changes
            .files
            .get(index)
            .filter(|file| changes.exact_move(file).is_none())
            .cloned()
        else {
            cx.notify();
            return;
        };
        let action = self
            .git_console
            .history
            .action("Read commit diff", self.showing_changes());
        let catalog = self.languages.catalog.clone();
        let diff = read(repo, action, cx, move |repo| {
            let mut patch = repo.comparison_patch(&changes, &file)?;
            // Git splits a type change into two files. DiffState keys lines by path,
            // so give the added text a distinct spelling without changing the Git headers.
            if matches!(file.kind, ChangeKind::Modified)
                && let Some((_, added)) = patch.split_once("\ndiff --git ")
                && let Some((_, header)) = added.split_once("\n+++ ")
                && let Some((_, name)) = header.split_once("b/")
            {
                patch.insert_str(patch.len() - name.len(), "./");
            }
            let mut files = DiffFile::parse(&patch).map_err(|error| error.to_string())?;
            files.retain(|parsed| {
                let path = parsed.path().as_str();
                path.strip_prefix("./").unwrap_or(path) == file.path
                    && (!matches!(file.kind, ChangeKind::Moved { .. })
                        || parsed.original_path().map(|p| p.as_str()) == Some(file.baseline_path()))
            });
            if files.is_empty() {
                return Err("The patch did not contain the selected file.".into());
            }
            Ok(files
                .into_iter()
                .map(|file| highlight(file, repo, &catalog))
                .collect::<Vec<_>>())
        });
        self.comparison.loading_diff = Some(cx.spawn(async move |view, cx| {
            let result = diff.await;
            let _ = view.update(cx, |view, cx| {
                view.comparison.loading_diff = None;
                match result {
                    Ok(files) => {
                        let mode = view.comparison.mode;
                        let diff = cx.new(|cx| DiffState::new(files, cx).with_mode(mode));
                        cx.observe(&diff, |_, _, cx| cx.notify()).detach();
                        view.comparison.diff = Some(diff);
                    }
                    Err(error) => view.comparison.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn reload_comparison(&mut self, cx: &mut Context<Self>) {
        self.select_comparison_file(self.comparison.file, cx);
    }

    pub(super) fn comparison_files(&self, cx: &Context<Self>) -> Div {
        let comparison = &self.comparison;
        let count = comparison
            .changes
            .as_ref()
            .map(|changes| changes.files.len() + changes.unavailable.len())
            .unwrap_or_default();
        let label = if comparison.changes.is_some() {
            format!("Changed files · {count}")
        } else {
            "Changed files".to_owned()
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(pane_header(label, cx))
            .children(
                comparison
                    .changes
                    .as_ref()
                    .and_then(|c| c.stats_failure)
                    .map(|id| {
                        div()
                            .px_2()
                            .pt_1()
                            .text_xs()
                            .child("Line counts and renames unavailable.")
                            .children((!self.showing_changes()).then(|| failure_link(id, cx)))
                    }),
            )
            .child(if count == 0 {
                let message = if comparison.loading_files.is_some() {
                    "Loading files…"
                } else if comparison.changes.is_some() && self.stashes.is_some() {
                    "No net changes. The stash may still contain staged edits."
                } else if comparison.changes.is_some() {
                    "No file changes in this comparison."
                } else if comparison.error.is_some() {
                    "Could not load changed files."
                } else if self.stashes.is_some() {
                    "Select a stash to see its files."
                } else {
                    "Select a commit to see its files."
                };
                empty(message, cx).into_any_element()
            } else {
                let list = uniform_list(
                    "comparison-files",
                    count,
                    cx.processor(|review, range: Range<usize>, _, cx| {
                        range
                            .map(|row| review.comparison_file_row(row, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&comparison.scroll);
                navigable_list(
                    list,
                    &comparison.focus,
                    comparison.file,
                    Self::select_comparison_file,
                    cx,
                )
                .flex_1()
                .min_h_0()
                .into_any_element()
            })
    }

    fn comparison_file_row(&self, row: usize, cx: &Context<Self>) -> Div {
        let Some(changes) = &self.comparison.changes else {
            return div().h(px(30.));
        };
        let theme = cx.theme();
        let container = div().h(px(30.)).px_1().py_px();
        let button = Button::new(("comparison-file", row))
            .tab_stop(false)
            .ghost()
            .small()
            .px_1p5()
            .w_full()
            .h_full()
            .selected(self.comparison.file == row)
            .on_click(cx.listener(move |review, _, _, cx| review.select_comparison_file(row, cx)));
        let Some(file) = changes.files.get(row) else {
            let path = &changes.unavailable[row - changes.files.len()];
            let detail = format!("{path} · Cannot open a non-UTF-8 path");
            return container.child(
                button
                    .accessibility_label(detail.clone())
                    .tooltip(detail)
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .child(format!("Non-UTF-8 · {path}")),
                    ),
            );
        };
        let (directory, name) = file_parts(&file.path);
        let (status, color, description) = match &file.kind {
            ChangeKind::Added if file.untracked => ("?", theme.success, "Captured untracked file"),
            ChangeKind::Added => ("A", theme.success, "Added"),
            ChangeKind::Removed => ("D", theme.danger, "Deleted"),
            ChangeKind::Modified => ("M", theme.muted_foreground, "Modified"),
            ChangeKind::Moved { .. } => ("R", theme.info, "Renamed"),
            ChangeKind::Conflicted => ("U", theme.warning, "Conflict"),
        };
        let mut label = if let ChangeKind::Moved { from } = &file.kind {
            format!("{description} · {from} → {}", file.path)
        } else {
            format!("{description} · {}", file.path)
        };
        if let Some(mode) = changes.file_mode(file) {
            label.push_str(&format!(" · {mode}"));
        }
        if let Some(lines) = file.counts {
            label.push_str(&format!(
                " · {} added, {} removed",
                lines.added, lines.removed
            ));
        }
        container.child(
            button
                .accessibility_label(label.clone())
                .tooltip(label)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .w(px(13.))
                                .flex_shrink_0()
                                .text_xs()
                                .font_semibold()
                                .text_color(color.blend(theme.foreground.opacity(0.45)))
                                .child(status),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(div().min_w_0().truncate().child(name.to_owned()))
                                .children((!directory.is_empty()).then(|| {
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(directory.to_owned())
                                })),
                        )
                        .children(file.counts.map(|count| {
                            let count_color = |total, color: Hsla| {
                                if total == 0 {
                                    theme.muted_foreground
                                } else {
                                    color.blend(theme.foreground.opacity(0.45))
                                }
                            };
                            div()
                                .flex_shrink_0()
                                .flex()
                                .gap_1()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .child(
                                    div()
                                        .text_color(count_color(count.added, theme.success))
                                        .child(format!("+{}", count.added)),
                                )
                                .child(
                                    div()
                                        .text_color(count_color(count.removed, theme.danger))
                                        .child(format!("−{}", count.removed)),
                                )
                        })),
                ),
        )
    }

    pub(super) fn comparison_diff(&self, compact: bool, cx: &Context<Self>) -> Div {
        let comparison = &self.comparison;
        let theme = cx.theme();
        let mode = comparison.mode;
        let header =
            match comparison.selected_file() {
                Some(file) if self.history.is_some() => {
                    let name = file_parts(&file.path).1;
                    let label = match &file.kind {
                        ChangeKind::Moved { from } if file_parts(from).1 == name => {
                            format!("Moved · {name}")
                        }
                        ChangeKind::Moved { from } => format!("{} → {name}", file_parts(from).1),
                        ChangeKind::Added => format!("Added · {name}"),
                        ChangeKind::Removed => format!("Deleted · {name}"),
                        _ => name.to_owned(),
                    };
                    let detail = match &file.kind {
                        ChangeKind::Moved { from } => format!("{from} → {}", file.path),
                        _ => file.path.clone(),
                    };
                    pane_header(
                        div().id("revision-path").truncate().child(label).tooltip(
                            move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(detail.clone())
                                    .build(window, cx)
                            },
                        ),
                        cx,
                    )
                }
                Some(file) => pane_header(file.path.clone(), cx),
                None => pane_header("Diff", cx),
            };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .border_color(theme.border)
            .when(compact, |pane| pane.border_t_1())
            .when(!compact, |pane| pane.border_l_1())
            .child(
                header
                    .children(
                        comparison
                            .changes
                            .as_ref()
                            .and_then(|c| c.files.get(comparison.file).and_then(|f| c.file_mode(f)))
                            .map(|mode| div().text_xs().px_1().child(mode.to_owned())),
                    )
                    .children(comparison.diff.as_ref().and_then(|diff| {
                        if !diff
                            .read(cx)
                            .files()
                            .iter()
                            .any(|f| f.additions() + f.deletions() > 0)
                        {
                            return None;
                        }
                        let step = |label: &'static str, icon,
                                    navigate: fn(&mut DiffState, &mut Context<DiffState>)| {
                            let diff = diff.clone();
                            Button::new(label)
                                .small()
                                .ghost()
                                .icon(icon)
                                .accessibility_label(label)
                                .tooltip(label)
                                .on_click(move |_, _, cx| diff.update(cx, navigate))
                        };
                        Some(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .child(step(
                                    "Previous change",
                                    IconName::ArrowUp,
                                    DiffState::previous_change,
                                ))
                                .child(step(
                                    "Next change",
                                    IconName::ArrowDown,
                                    DiffState::next_change,
                                )),
                        )
                    }))
                    .children(comparison.diff.is_some().then(|| {
                        ButtonGroup::new("comparison-diff-mode")
                            .compact()
                            .outline()
                            .small()
                            .flex_shrink_0()
                            .child(
                                Button::new("comparison-diff-inline")
                                    .label("Inline")
                                    .selected(mode == DiffMode::Unified),
                            )
                            .child(
                                Button::new("comparison-diff-split")
                                    .label("Split")
                                    .selected(mode == DiffMode::Split),
                            )
                            .on_click(cx.listener(|review, selected: &Vec<usize>, _, cx| {
                                let mode = if selected.first() == Some(&1) {
                                    DiffMode::Split
                                } else {
                                    DiffMode::Unified
                                };
                                review.comparison.mode = mode;
                                if let Some(diff) = &review.comparison.diff {
                                    diff.update(cx, |diff, cx| diff.set_mode(mode, cx));
                                }
                                cx.notify();
                            }))
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(if let Some(diff) = &comparison.diff {
                        Diff::new(diff)
                            .soft_wrap(self.history.is_some())
                            .header_visible(false)
                            .size_full()
                            .into_any_element()
                    } else if let Some(unavailable) = comparison.changes.as_ref().and_then(|c| {
                        c.unavailable
                            .get(comparison.file.checked_sub(c.files.len())?)
                    }) {
                        empty(
                            &format!("{unavailable} · Cannot open a non-UTF-8 path."),
                            cx,
                        )
                        .into_any_element()
                    } else if let Some(summary) = comparison
                        .changes
                        .as_ref()
                        .and_then(|c| c.files.get(comparison.file).and_then(|f| c.exact_move(f)))
                    {
                        empty(summary, cx)
                            .text_sm()
                            .text_color(theme.foreground)
                            .into_any_element()
                    } else if let Some(error) = &comparison.error {
                        empty(&error.message, cx)
                            .flex_col()
                            .children((!self.showing_changes()).then(|| error.link(cx)))
                            .into_any_element()
                    } else {
                        empty(
                            if comparison.loading_diff.is_some() {
                                "Loading diff…"
                            } else if let Some(changes) = &comparison.changes
                                && changes.files.is_empty()
                            {
                                "This comparison has no file changes."
                            } else {
                                "Select a changed file to review its diff."
                            },
                            cx,
                        )
                        .into_any_element()
                    }),
            )
    }
}

// Virtualized row buttons only exist while visible. Keep keyboard focus on the list.
pub(super) fn navigable_list(
    list: UniformList,
    focus: &OnceCell<FocusHandle>,
    selected: usize,
    select: fn(&mut Review, usize, &mut Context<Review>),
    cx: &Context<Review>,
) -> UniformList {
    let focus = focus.get_or_init(|| cx.focus_handle()).clone();
    list.track_focus(&focus)
        .tab_index(0)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            focus.focus(window, cx)
        })
        .focus_visible(|s| s.border_1().border_color(cx.theme().ring))
        .on_key_down(cx.listener(move |view, event: &KeyDownEvent, _, cx| {
            let row = match event.keystroke.key.as_str() {
                "up" if selected > 0 => selected - 1,
                "down" => selected + 1,
                _ => return,
            };
            select(view, row, cx);
            cx.stop_propagation();
        }))
}

pub(super) fn pane_header(label: impl IntoElement, cx: &Context<Review>) -> Div {
    let theme = cx.theme();
    div()
        .h(px(31.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.muted.opacity(0.45))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_semibold()
                .child(label),
        )
}

pub(super) fn empty(message: &str, cx: &Context<Review>) -> Div {
    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .items_center()
        .justify_center()
        .px_2()
        .text_center()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(message.to_owned())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use crate::{
        app::{AppAssets, open_review_window},
        repository::{GitHistory, Repository},
    };
    use gpui_kit::{init, platform};
    use std::{fs, process::Command, time::Duration};

    #[test]
    fn history_opens_a_commit_diff_and_releases_it_on_return_to_changes() {
        let fixture = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let result = Command::new("git")
                .current_dir(fixture.path())
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        };
        git(&["init", "--template=", "--initial-branch=main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        git(&["config", "commit.gpgSign", "false"]);
        let story = fixture.path().join("story");
        fs::write(&story, "base\n").unwrap();
        git(&["add", "story"]);
        git(&["commit", "-m", "Base"]);
        git(&["rm", "story"]);
        fs::create_dir(&story).unwrap();
        fs::write(story.join("chapter.txt"), b"caf\xe9\n").unwrap();
        git(&["add", "story"]);
        git(&["commit", "-m", "Replace a file with a directory"]);
        fs::write(story.join("chapter.txt"), "worktree\n").unwrap();
        let (repo, changes) = Repository::open(fixture.path().to_owned(), None).unwrap();
        platform::headless().with_assets(AppAssets).run(move |cx| {
            init(cx);
            let opened = open_review_window(GitHistory::default(), None, cx);
            cx.spawn(async move |cx| {
                let (window, review) = opened.await.unwrap();
                window
                    .update(cx, |_, window, cx| {
                        review.update(cx, |view, cx| {
                            view.worktree.repo = Some(repo);
                            view.worktree.changes = changes.into();
                            view.open_history(window, cx);
                        });
                    })
                    .unwrap();
                for row in 0..2 {
                    if row == 1 {
                        review.update(cx, |view, cx| view.select_comparison_file(row, cx));
                    }
                    for _ in 0..200 {
                        if review.read_with(cx, |view, _| {
                            view.comparison.diff.is_some() || view.comparison.error.is_some()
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
                            review.update(cx, |view, cx| {
                                let comparison = &view.comparison;
                                let entries = view.git_console.history.entries();
                                if row == 0 {
                                    assert_eq!(comparison.error, None);
                                    let files = comparison.diff.as_ref().unwrap().read(cx).files();
                                    assert_eq!(files.len(), 1);
                                    assert_eq!(files[0].path().as_str(), "story");
                                    assert!(
                                        entries.iter().any(
                                            |e| e.action == "Read commit diff" && !e.background
                                        )
                                    );
                                } else {
                                    let error = comparison.error.as_ref().unwrap();
                                    assert!(error.message.contains("UTF-8"));
                                    assert!(
                                        entries.iter().any(|e| e.id == error.attempt && e.failed())
                                    );
                                }
                            });
                        })
                        .unwrap();
                }
                review.update(cx, |view, cx| view.open_file_history(cx));
                for _ in 0..200 {
                    if review.read_with(cx, |view, _| view.comparison.error.is_some()) {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(10))
                        .await;
                }
                review.update(cx, |view, cx| {
                    assert_eq!(view.comparison.changes.as_ref().unwrap().files.len(), 1);
                    assert_eq!(
                        view.comparison.selected_file().unwrap().path,
                        "story/chapter.txt"
                    );
                    assert!(
                        view.comparison
                            .error
                            .as_ref()
                            .unwrap()
                            .message
                            .contains("UTF-8")
                    );
                    view.leave_file_history(cx);
                    assert_eq!(view.comparison.file, 1);
                    assert_eq!(view.comparison.changes.as_ref().unwrap().files.len(), 2);
                    view.show_changes();
                    assert!(view.comparison.changes.is_none());
                    assert!(view.comparison.error.is_none());
                    assert_eq!(view.worktree.changes[0].path, "story/chapter.txt");
                });
                drop(fixture);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }
}

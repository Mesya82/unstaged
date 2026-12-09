use std::collections::HashSet;

use gpui_kit::{
    base::{Disableable as _, Selectable as _, StyledExt as _},
    component::{
        ActiveTheme as _, Icon, IconName, Sizable as _,
        button::{Button, ButtonGroup, ButtonVariants as _},
    },
    *,
};

use crate::repository::{Change, ChangeKind};

use super::Review;

enum Row {
    File { index: usize, depth: usize },
    Folder { path: String, depth: usize },
}

impl Row {
    fn file_index(&self) -> Option<usize> {
        match self {
            Self::File { index, .. } => Some(*index),
            Self::Folder { .. } => None,
        }
    }
}

#[derive(Default)]
pub(super) struct ChangesSidebar {
    tree: bool,
    rows: Vec<Row>,
    collapsed: HashSet<String>,
    scroll: UniformListScrollHandle,
}

impl ChangesSidebar {
    pub(super) fn set_changes(&mut self, changes: &[Change], new_worktree: bool) {
        if new_worktree {
            self.collapsed.clear();
            self.scroll = UniformListScrollHandle::new();
        }
        self.rebuild(changes);
    }

    fn rebuild(&mut self, changes: &[Change]) {
        self.rows = if self.tree {
            tree_rows(changes, &self.collapsed)
        } else {
            let mut indices = (0..changes.len()).collect::<Vec<_>>();
            indices.sort_unstable_by_key(|&index| {
                let path = changes[index].path.as_str();
                (file_parts(path).1, path)
            });
            indices
                .into_iter()
                .map(|index| Row::File { index, depth: 0 })
                .collect()
        };
    }

    fn position(&self, index: usize) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| row.file_index() == Some(index))
    }

    pub(super) fn reveal(&mut self, index: usize, changes: &[Change]) {
        if self.tree
            && let Some(change) = changes.get(index)
        {
            let mut expanded = false;
            for (separator, _) in change.path.match_indices('/') {
                expanded |= self.collapsed.remove(&change.path[..separator]);
            }
            if expanded {
                self.rebuild(changes);
            }
        }
        if let Some(position) = self.position(index) {
            self.scroll
                .scroll_to_item(position, ScrollStrategy::Nearest);
        }
    }

    pub(super) fn adjacent_file(&self, index: usize, count: usize, forward: bool) -> Option<usize> {
        let step = if forward { 1 } else { -1 };
        if self.tree {
            // Tree order follows repository paths, including files in collapsed folders.
            index.checked_add_signed(step).filter(|&next| next < count)
        } else {
            self.rows
                .get(self.position(index)?.checked_add_signed(step)?)?
                .file_index()
        }
    }
}

fn file_parts(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn tree_rows(changes: &[Change], collapsed: &HashSet<String>) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut ancestors = Vec::new();
    // Git changes are sorted by path, so every directory's descendants are contiguous.
    'files: for (index, change) in changes.iter().enumerate() {
        let mut depth = 0;
        for (separator, _) in change.path.match_indices('/') {
            let path = &change.path[..separator];
            if ancestors.get(depth) != Some(&path) {
                ancestors.truncate(depth);
                ancestors.push(path);
                rows.push(Row::Folder {
                    path: path.into(),
                    depth,
                });
            }
            if collapsed.contains(path) {
                continue 'files;
            }
            depth += 1;
        }
        ancestors.truncate(depth);
        rows.push(Row::File { index, depth });
    }
    rows
}

impl Review {
    pub(super) fn changes_sidebar(&self, cx: &Context<Self>) -> Option<Div> {
        let repo = self.worktree.repo.as_ref()?;
        let theme = cx.theme();
        let tree = self.sidebar.tree;
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .min_w_0()
                .bg(theme.sidebar)
                .child(
                    div()
                        .px_3()
                        .py_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div().min_w_0().truncate().text_sm().font_semibold().child(
                                        format!("Changes ({})", self.worktree.changes.len()),
                                    ),
                                )
                                .child(
                                    ButtonGroup::new("changes-view")
                                        .compact()
                                        .outline()
                                        .small()
                                        .child(
                                            Button::new("flat-changes")
                                                .label("Flat")
                                                .selected(!tree),
                                        )
                                        .child(
                                            Button::new("tree-changes")
                                                .label("Tree")
                                                .selected(tree),
                                        )
                                        .on_click(cx.listener(
                                            |review, selected: &Vec<usize>, _, cx| {
                                                let Some(&mode) = selected.first() else {
                                                    return;
                                                };
                                                let tree = mode == 1;
                                                if review.sidebar.tree != tree {
                                                    review.sidebar.tree = tree;
                                                    review
                                                        .sidebar
                                                        .rebuild(&review.worktree.changes);
                                                    if let Some(index) = review.selected_change() {
                                                        review.sidebar.reveal(
                                                            index,
                                                            &review.worktree.changes,
                                                        );
                                                    }
                                                    cx.notify();
                                                }
                                            },
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(repo.branch.clone()),
                        ),
                )
                .child(
                    uniform_list(
                        "changed-files",
                        self.sidebar.rows.len(),
                        cx.processor(|review, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|index| review.change_row(&review.sidebar.rows[index], cx))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.sidebar.scroll)
                    .flex_1()
                    .min_h_0()
                    .pb_2(),
                ),
        )
    }

    fn selected_change(&self) -> Option<usize> {
        self.diff
            .pending
            .or_else(|| self.diff.current.as_ref().map(|file| file.index))
    }

    fn change_row(&self, row: &Row, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let depth = match row {
            Row::File { depth, .. } | Row::Folder { depth, .. } => *depth,
        };
        let content = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1p5()
            .pl(px(depth.min(8) as f32 * 12.));
        let button = match row {
            Row::File { index, .. } => {
                let index = *index;
                let change = &self.worktree.changes[index];
                let (directory, name) = file_parts(&change.path);
                let accent_text = |color: Hsla| color.blend(theme.foreground.opacity(0.5));
                let added = accent_text(theme.success);
                let removed = accent_text(theme.danger);
                let (status, color) = match &change.kind {
                    ChangeKind::Modified => ("Modified", muted),
                    ChangeKind::Moved { .. } => ("Moved", accent_text(theme.info)),
                    ChangeKind::Removed => ("Removed", removed),
                    ChangeKind::Added => ("Added", added),
                    ChangeKind::Conflicted => ("Conflict", accent_text(theme.warning)),
                };
                let path = match &change.kind {
                    ChangeKind::Moved { from } => format!("{from} → {}", change.path),
                    _ => change.path.clone(),
                };
                let origin = if change.untracked {
                    " · Untracked"
                } else {
                    ""
                };
                let show_directory = !self.sidebar.tree && !directory.is_empty();
                let file_name = div().min_w_0().truncate().child(name.to_owned());
                let file_name = if show_directory {
                    file_name.max_w(relative(0.8))
                } else {
                    file_name
                };
                let mut counts = div()
                    .flex()
                    .gap_1()
                    .flex_shrink_0()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone());
                if let Some(lines) = change.counts {
                    counts = counts
                        .child(
                            div()
                                .text_color(if lines.added == 0 { muted } else { added })
                                .child(format!("+{}", lines.added)),
                        )
                        .child(
                            div()
                                .text_color(if lines.removed == 0 { muted } else { removed })
                                .child(format!("−{}", lines.removed)),
                        );
                } else {
                    counts = counts.text_color(muted).child("—");
                }
                Button::new(("changed-file", index))
                    .child(
                        content
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .flex_1()
                                    .min_w_0()
                                    .child(file_name)
                                    .children(show_directory.then(|| {
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(directory.to_owned())
                                    })),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(color)
                                    .child(status),
                            )
                            .child(counts),
                    )
                    .tooltip(format!("{status}{origin} · {path}"))
                    .selected(self.selected_change() == Some(index))
                    .disabled(self.worktree.is_scanning())
                    .on_click(cx.listener(move |view, _, _, cx| view.select(index, cx)))
            }
            Row::Folder { path, .. } => {
                let expanded = !self.sidebar.collapsed.contains(path);
                let chevron = if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                };
                let icon = if expanded {
                    IconName::FolderOpen
                } else {
                    IconName::Folder
                };
                let folder = path.clone();
                Button::new(SharedString::from(format!("folder:{path}")))
                    .child(
                        content
                            .child(
                                Icon::new(chevron)
                                    .with_size(px(12.))
                                    .flex_shrink_0()
                                    .text_color(muted),
                            )
                            .child(
                                Icon::new(icon)
                                    .with_size(px(14.))
                                    .flex_shrink_0()
                                    .text_color(muted),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(file_parts(path).1.to_owned()),
                            ),
                    )
                    .tooltip(path.clone())
                    .aria_expanded(expanded)
                    .on_click(cx.listener(move |review, _, _, cx| {
                        if !review.sidebar.collapsed.remove(&folder) {
                            review.sidebar.collapsed.insert(folder.clone());
                        }
                        review.sidebar.rebuild(&review.worktree.changes);
                        cx.notify();
                    }))
            }
        };
        div()
            .px_2()
            .child(button.ghost().small().w_full().h(px(28.)))
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, ChangeKind, ChangesSidebar, Row};

    #[test]
    fn groups_changed_paths_and_reveals_the_right_duplicate_name() {
        let changes = [
            "README.md",
            "src/app/index.ts",
            "src/index.ts",
            "src-tools/index.ts",
        ]
        .into_iter()
        .map(|path| Change {
            path: path.into(),
            untracked: false,
            kind: ChangeKind::Modified,
            counts: None,
        })
        .collect::<Vec<_>>();
        let mut sidebar = ChangesSidebar::default();
        sidebar.rebuild(&changes);
        assert_eq!(
            sidebar
                .rows
                .iter()
                .filter_map(Row::file_index)
                .collect::<Vec<_>>(),
            [0, 3, 1, 2]
        );
        assert_eq!(sidebar.adjacent_file(0, changes.len(), true), Some(3));
        assert_eq!(sidebar.adjacent_file(1, changes.len(), false), Some(3));
        assert_eq!(sidebar.adjacent_file(0, changes.len(), false), None);
        assert_eq!(sidebar.adjacent_file(2, changes.len(), true), None);

        // The repository orders by the entire path, including the slash separator.
        let mut changes = changes;
        changes.sort_by(|left, right| left.path.cmp(&right.path));
        sidebar.tree = true;
        sidebar.collapsed.insert("src".into());
        sidebar.rebuild(&changes);
        assert_eq!(
            sidebar
                .rows
                .iter()
                .filter_map(Row::file_index)
                .collect::<Vec<_>>(),
            [0, 1]
        );

        assert_eq!(sidebar.adjacent_file(1, changes.len(), true), Some(2));
        assert_eq!(sidebar.adjacent_file(2, changes.len(), false), Some(1));
        sidebar.reveal(2, &changes);
        assert!(matches!(
            sidebar.rows[sidebar.position(2).unwrap()],
            Row::File { depth: 2, .. }
        ));
    }
}

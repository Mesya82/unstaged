use std::collections::HashSet;

use gpui_kit::{
    base::{Selectable as _, StyledExt as _},
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonGroup},
        scroll::ScrollableElement as _,
        tooltip::Tooltip,
    },
    *,
};

use crate::repository::{Change, CommitIndex, IndexSide};

use super::Review;

pub(super) enum Row {
    File { index: usize, depth: usize },
    Folder { path: String, depth: usize },
}

impl Row {
    pub(super) fn file_index(&self) -> Option<usize> {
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
    staged: Vec<Row>,
    unstaged: Vec<Row>,
}

impl ChangesSidebar {
    pub(super) fn set_changes(&mut self, changes: &[Change], new_worktree: bool) {
        if new_worktree {
            self.collapsed.clear();
            self.staged.clear();
            self.unstaged.clear();
        }
        self.rebuild(changes);
    }

    fn rebuild(&mut self, changes: &[Change]) {
        self.rows = self.rows_for(changes);
    }

    pub(super) fn rebuild_index(&mut self, index: &CommitIndex) {
        self.staged = self.rows_for(index.changes(IndexSide::Staged));
        self.unstaged = self.rows_for(index.changes(IndexSide::Unstaged));
    }

    pub(super) fn index_rows(&self, side: IndexSide) -> &[Row] {
        match side {
            IndexSide::Staged => &self.staged,
            IndexSide::Unstaged => &self.unstaged,
        }
    }

    pub(super) fn is_collapsed(&self, path: &str) -> bool {
        self.collapsed.contains(path)
    }

    pub(super) fn reveal_path(&mut self, path: &str, index: &CommitIndex) {
        let expanded = path
            .match_indices('/')
            .fold(false, |expanded, (separator, _)| {
                self.collapsed.remove(&path[..separator]) || expanded
            });
        if expanded {
            self.rebuild_index(index);
        }
    }

    fn rows_for(&self, changes: &[Change]) -> Vec<Row> {
        if self.tree {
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
        }
    }

    fn position(&self, index: usize) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| row.file_index() == Some(index))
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

pub(super) fn file_parts(path: &str) -> (&str, &str) {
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
    pub(super) fn changes_sidebar(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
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
                        .max_h(relative(0.65))
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .id("sidebar-branch-controls")
                                .min_h_0()
                                .overflow_y_scrollbar()
                                .child(
                                    div()
                                        .px_3()
                                        .py_2()
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .child(self.branch_button(repo, cx)),
                                                )
                                                .child(self.push_button(cx)),
                                        )
                                        .child(self.remote_controls(cx)),
                                ),
                        )
                        .child(
                            div()
                                .px_3()
                                .py_1p5()
                                .border_t_1()
                                .border_color(theme.border)
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_1()
                                .child(
                                    div()
                                        .id("changes-count")
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .font_semibold()
                                        .child(format!("Changes ({})", self.worktree.changes.len()))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Files changed against HEAD")
                                                .build(window, cx)
                                        }),
                                )
                                .child(
                                    ButtonGroup::new("changes-view")
                                        .compact()
                                        .outline()
                                        .small()
                                        .flex_shrink_0()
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
                                                if let Some(&mode) = selected.first() {
                                                    review.sidebar.tree = mode == 1;
                                                    review
                                                        .sidebar
                                                        .rebuild(&review.worktree.changes);
                                                    if let Some(index) = &review.commit.index {
                                                        review.sidebar.rebuild_index(index);
                                                    }
                                                    review.reveal_staging_selection();
                                                    cx.notify();
                                                }
                                            },
                                        )),
                                ),
                        ),
                )
                .child(self.staging_files(cx))
                .child(self.commit_footer(window, cx)),
        )
    }

    pub(super) fn toggle_staging_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.sidebar.collapsed.remove(path) {
            self.sidebar.collapsed.insert(path.to_owned());
        }
        if let Some(index) = &self.commit.index {
            self.sidebar.rebuild_index(index);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, ChangesSidebar, Row};
    use crate::repository::ChangeKind;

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
        sidebar.collapsed.remove("src");
        sidebar.rebuild(&changes);
        assert!(matches!(
            sidebar.rows[sidebar.position(2).unwrap()],
            Row::File { depth: 2, .. }
        ));
    }
}

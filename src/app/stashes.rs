mod view;

use std::{cell::OnceCell, sync::Arc};

use gpui_kit::*;

use super::{
    Review,
    comparison::{self, ReadFailure},
};
use crate::repository::{CommitIndex, IndexSide, Stash, StashEdit};

#[derive(Default)]
pub(super) struct Stashes {
    entries: Vec<Stash>,
    selected: Option<usize>,
    index: Option<Arc<CommitIndex>>,
    dirty: bool,
    scroll: UniformListScrollHandle,
    focus: OnceCell<FocusHandle>,
    loading: Option<Task<()>>,
    dropping: Option<Task<()>>,
    error: Option<ReadFailure>,
}

impl Stashes {
    fn selected(&self) -> Option<&Stash> {
        self.entries.get(self.selected?)
    }

    fn blocked(&self) -> Option<&'static str> {
        let index = self.index.as_ref()?;
        if index.head.is_unborn() {
            Some("Create an initial commit first.")
        } else if index.conflicts > 0 || index.operation.is_some() {
            Some("Finish the Git operation in Changes first.")
        } else {
            None
        }
    }

    fn has_stashable_changes(&self) -> bool {
        self.index.as_ref().is_some_and(|index| {
            !index.changes(IndexSide::Staged).is_empty()
                || !index.changes(IndexSide::Unstaged).is_empty()
        })
    }
}

impl Review {
    pub(super) fn dropping_stash(&self) -> bool {
        self.stashes.as_ref().is_some_and(|s| s.dropping.is_some())
    }

    pub(super) fn open_stashes(&mut self, select: bool, cx: &mut Context<Self>) {
        if !self.can_open_folder() {
            return;
        }
        let Some(repo) = &self.worktree.repo else {
            return;
        };
        let selected = self
            .stashes
            .as_ref()
            .and_then(Stashes::selected)
            .map(|s| s.id.clone());
        let action = self.git_console.history.action("List stashes", false);
        let load = comparison::read(repo, action, cx, |repo| {
            Ok((repo.stashes()?, repo.stash_index()?))
        });
        self.history = None;
        self.comparison.clear_files();
        self.stashes = Some(Stashes {
            loading: Some(cx.spawn(async move |view, cx| {
                let result = load.await;
                let _ = view.update(cx, |view, cx| {
                    let Some(stashes) = &mut view.stashes else {
                        return;
                    };
                    stashes.loading = None;
                    match result {
                        Ok((entries, (index, dirty))) => {
                            let row = entries
                                .iter()
                                .position(|s| Some(&s.id) == selected.as_ref())
                                .unwrap_or(0);
                            stashes.entries = entries;
                            stashes.dirty = dirty;
                            stashes.index = Some(Arc::new(index));
                            if select {
                                view.select_stash(row, cx);
                            }
                        }
                        Err(error) => stashes.error = Some(error),
                    }
                    cx.notify();
                });
            })),
            ..Default::default()
        });
        cx.notify();
    }

    fn select_stash(&mut self, row: usize, cx: &mut Context<Self>) {
        let (Some(stashes), Some(repo)) = (&mut self.stashes, &self.worktree.repo) else {
            return;
        };
        let Some(entry) = stashes.entries.get(row).cloned() else {
            return;
        };
        if stashes.dropping.is_some() {
            return;
        }
        stashes.error = None;
        stashes.selected = Some(row);
        stashes.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        let action = self.git_console.history.action("Preview stash", false);
        self.load_comparison(
            comparison::read(repo, action, cx, move |repo| repo.stash_changes(&entry)),
            cx,
        );
    }

    fn drop_stash(&mut self, edit: StashEdit, cx: &mut Context<Self>) {
        if !self.can_open_folder() {
            return;
        }
        let (Some(stashes), Some(repo)) = (&mut self.stashes, &self.worktree.repo) else {
            return;
        };
        let action = self.git_console.history.action("Drop stash", false);
        let drop = comparison::read(repo, action, cx, move |repo| repo.edit_stash(edit));
        stashes.dropping = Some(cx.spawn(async move |view, cx| {
            let result = drop.await;
            let _ = view.update(cx, |view, cx| {
                let Some(stashes) = &mut view.stashes else {
                    return;
                };
                stashes.dropping = None;
                view.open_stashes(result.is_ok(), cx);
                if let Some(stashes) = &mut view.stashes {
                    stashes.error = result.err();
                }
            });
        }));
        cx.notify();
    }

    fn change_stash(&mut self, edit: StashEdit, cx: &mut Context<Self>) {
        if !self.can_open_folder() {
            return;
        }
        let (name, progress) = match edit {
            StashEdit::Save { .. } => ("Save stash", "Saving stash…"),
            StashEdit::Apply { .. } => ("Apply stash", "Applying stash…"),
            StashEdit::Drop { .. } => return self.drop_stash(edit, cx),
        };
        self.commit.reviewing = false;
        self.write_and_refresh(name, progress, move |repo| repo.edit_stash(edit), cx);
    }
}

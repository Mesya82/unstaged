mod hunks;

use std::{collections::VecDeque, path::Path, sync::Arc};

use gpui_kit::{
    component::diff::{DiffEvent, DiffFile, DiffLinePosition, DiffMode, DiffState},
    *,
};

use crate::{
    languages::{self, Catalog},
    repository::{Change, FileRevision, GitAction, OUTDATED, Repository, Result},
};

use super::Review;

const CACHE_FILES: usize = 6;
const CACHE_BYTES: usize = 24 * 1024 * 1024;

pub(super) struct DiffSnapshot {
    pub(super) files: Vec<DiffFile>,
    pub(super) hunks: Arc<[hunks::Hunk]>,
    pub(super) revision: Option<FileRevision>,
    pub(super) cost: usize,
}

#[derive(Clone)]
pub(super) struct FileDiff {
    pub(super) index: usize,
    pub(super) snapshot: Arc<DiffSnapshot>,
    pub(super) view: Entity<DiffState>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HunkDirection {
    Previous,
    Next,
}

pub(super) struct DiffPane {
    pub(super) current: Option<FileDiff>,
    pub(super) cache: VecDeque<FileDiff>,
    pub(super) mode: DiffMode,
    pub(super) pending: Option<usize>,
    pub(super) loading: Option<(usize, Task<()>)>,
    hunk: Option<usize>,
    boundary: Option<(HunkDirection, Option<usize>)>,
    land_on_hunk: Option<HunkDirection>,
}

impl Default for DiffPane {
    fn default() -> Self {
        Self {
            current: None,
            cache: VecDeque::new(),
            mode: DiffMode::Split,
            pending: None,
            loading: None,
            hunk: None,
            boundary: None,
            land_on_hunk: None,
        }
    }
}

impl DiffPane {
    pub(super) fn clear_hunk_position(&mut self) -> bool {
        let had_hunk = self.hunk.take().is_some();
        self.boundary.take().is_some() || had_hunk
    }

    pub(super) fn cancel_file_load(&mut self) {
        self.pending = None;
        self.loading = None;
        self.land_on_hunk = None;
        self.clear_hunk_position();
    }

    pub(super) fn hunk_position(&self) -> Option<DiffLinePosition> {
        let snapshot = &self.current.as_ref()?.snapshot;
        let hunk = snapshot.hunks.get(self.hunk?)?;
        Some(hunk.position(&snapshot.files))
    }

    pub(super) fn hunk_notice(&self) -> Option<&'static str> {
        Some(match self.boundary? {
            (HunkDirection::Previous, Some(_)) => {
                "Start of diff. Click ↑ again for the previous file."
            }
            (HunkDirection::Next, Some(_)) => "End of diff. Click ↓ again for the next file.",
            (HunkDirection::Previous, None) => "No previous changed file.",
            (HunkDirection::Next, None) => "No next changed file.",
        })
    }
}

impl Review {
    pub(super) fn toggle_diff_mode(&mut self, cx: &mut Context<Self>) {
        self.diff.mode = if self.diff.mode == DiffMode::Split {
            DiffMode::Unified
        } else {
            DiffMode::Split
        };
        if let Some(current) = &self.diff.current {
            current
                .view
                .update(cx, |diff, cx| diff.set_mode(self.diff.mode, cx));
        }
        if let Some(staged) = &self.commit.diff {
            staged.update(cx, |diff, cx| diff.set_mode(self.diff.mode, cx));
        }
        cx.notify();
    }

    pub(super) fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.commit.reviewing = true;
        self.select_file(index, None, cx);
    }

    pub(super) fn can_step_hunk(&self) -> bool {
        !self.worktree.is_scanning()
            && self.diff.pending.is_none()
            && !self.navigation.is_looking_up()
    }

    pub(super) fn step_hunk(&mut self, direction: HunkDirection, cx: &mut Context<Self>) {
        let Some(file) = self.diff.current.clone().filter(|_| self.can_step_hunk()) else {
            return;
        };
        let forward = direction == HunkDirection::Next;
        let target = match self.diff.hunk {
            Some(index) if forward => Some(index + 1),
            Some(index) => index.checked_sub(1),
            None => hunks::from_viewport(
                &file.snapshot.hunks,
                &file.snapshot.files,
                file.view.read(cx),
                forward,
            ),
        }
        .filter(|&index| index < file.snapshot.hunks.len());

        if let Some(target) = target {
            self.diff.boundary = None;
            self.reveal_hunk(&file, target, cx);
        } else {
            let adjacent =
                self.sidebar
                    .adjacent_file(file.index, self.worktree.changes.len(), forward);
            let boundary = (direction, adjacent);
            if self.diff.boundary == Some(boundary)
                && let Some(index) = adjacent
            {
                self.select_file(index, Some(direction), cx);
                return;
            }
            self.diff.boundary = Some(boundary);
        }
        cx.notify();
    }

    pub(super) fn reset_hunk_position(&mut self, cx: &mut Context<Self>) {
        if self.diff.clear_hunk_position() {
            cx.notify();
        }
    }

    fn reveal_hunk(&mut self, file: &FileDiff, index: usize, cx: &mut Context<Self>) {
        let position = file.snapshot.hunks[index].position(&file.snapshot.files);
        self.diff.hunk = Some(index);
        file.view
            .update(cx, |diff, cx| diff.scroll_to_line(position, cx));
    }

    fn select_file(
        &mut self,
        index: usize,
        land_on_hunk: Option<HunkDirection>,
        cx: &mut Context<Self>,
    ) {
        if self.worktree.is_scanning() || self.worktree.changes.get(index).is_none() {
            return;
        }
        self.diff.clear_hunk_position();
        self.diff.land_on_hunk = land_on_hunk;
        self.reveal_review_file(index);
        self.navigation.clear_destination();
        self.worktree.message = None;
        self.worktree.git_failure = None;
        self.notes.clear_jump();
        self.activate_note_editor_if_needed(index);

        let cached = self
            .diff
            .current
            .as_ref()
            .filter(|file| file.index == index)
            .cloned()
            .or_else(|| {
                self.diff
                    .cache
                    .iter()
                    .find(|file| file.index == index)
                    .cloned()
            });
        if let Some(file) = cached {
            self.diff.loading = None;
            self.visit_file(file, cx);
        } else {
            self.diff.pending = Some(index);
            self.request_file(index, cx);
        }
        cx.notify();
    }

    pub(super) fn request_file(&mut self, index: usize, cx: &mut Context<Self>) {
        if self
            .diff
            .loading
            .as_ref()
            .is_some_and(|(loading, _)| *loading == index)
        {
            return;
        }
        let (Some(repo), Some(change)) = (
            self.worktree.repo.clone(),
            self.worktree.changes.get(index).cloned(),
        ) else {
            return;
        };
        let changes = self.worktree.changes.clone();
        let languages = self.languages.catalog.clone();
        let generation = languages.generation;
        let background = self.diff.pending != Some(index);
        let label = if background {
            "Prefetch diff"
        } else {
            "Open diff"
        };
        let action = self.git_console.history.action(label, background);
        self.diff.loading = Some((
            index,
            cx.spawn(async move |view, cx| {
                let (result, failure) = cx
                    .background_executor()
                    .spawn(async move { load_diff_for_action(&repo, &change, &languages, action) })
                    .await;
                let _ = view.update(cx, |view, cx| {
                    if !Arc::ptr_eq(&view.worktree.changes, &changes)
                        || view.languages.catalog.generation != generation
                    {
                        return;
                    }
                    view.diff.loading = None;
                    let requested = view.diff.pending == Some(index);
                    if requested {
                        view.diff.pending = None;
                    }
                    match result {
                        Ok(snapshot)
                            if !snapshot.files.is_empty()
                                && (requested || snapshot.cost <= CACHE_BYTES) =>
                        {
                            let file = view.prepare_file(index, Arc::new(snapshot), cx);
                            if requested {
                                view.visit_file(file, cx);
                            } else {
                                view.remember(file);
                            }
                        }
                        Ok(_) if requested => {
                            view.diff.land_on_hunk = None;
                            view.show_error(OUTDATED.into());
                        }
                        Err(error) if requested => {
                            view.diff.land_on_hunk = None;
                            view.show_git_error(error, failure);
                        }
                        _ => {}
                    }
                    cx.notify();
                });
            }),
        ));
    }

    pub(super) fn prepare_file(
        &self,
        index: usize,
        snapshot: Arc<DiffSnapshot>,
        cx: &mut Context<Self>,
    ) -> FileDiff {
        let view = cx.new(|cx| {
            let mut view = DiffState::new([], cx).with_mode(self.diff.mode);
            view.set_files(snapshot.files.clone(), cx);
            view
        });
        cx.observe(&view, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&view, |review, source, event, cx| {
            if matches!(event, DiffEvent::Scrolled)
                && review
                    .diff
                    .current
                    .as_ref()
                    .is_some_and(|file| file.view == source)
            {
                review.reset_hunk_position(cx);
            }
        })
        .detach();
        FileDiff {
            index,
            snapshot,
            view,
        }
    }

    pub(super) fn remember(&mut self, file: FileDiff) {
        self.diff.cache.retain(|entry| entry.index != file.index);
        if file.snapshot.cost <= CACHE_BYTES {
            self.diff.cache.push_back(file);
            while self.diff.cache.len() > CACHE_FILES
                || self
                    .diff
                    .cache
                    .iter()
                    .map(|entry| entry.snapshot.cost)
                    .sum::<usize>()
                    > CACHE_BYTES
            {
                self.diff.cache.pop_front();
            }
        }
    }

    fn visit_file(&mut self, file: FileDiff, cx: &mut Context<Self>) {
        file.view
            .update(cx, |diff, cx| diff.set_mode(self.diff.mode, cx));
        let next = self
            .sidebar
            .adjacent_file(file.index, self.worktree.changes.len(), true);
        let index = file.index;
        self.diff.pending = None;
        if let Some(direction) = self.diff.land_on_hunk.take() {
            let target = match direction {
                HunkDirection::Previous => file.snapshot.hunks.len().checked_sub(1),
                HunkDirection::Next => (!file.snapshot.hunks.is_empty()).then_some(0),
            };
            if let Some(target) = target {
                self.reveal_hunk(&file, target, cx);
            }
        }
        self.remember(file.clone());
        self.diff.current = Some(file);
        self.reveal_note(index, cx);
        self.warm_language(cx);
        if let Some(next) = next
            && !self.diff.cache.iter().any(|entry| entry.index == next)
        {
            self.request_file(next, cx);
        }
    }
}

fn load_diff_for_action(
    repo: &Repository,
    change: &Change,
    languages: &Catalog,
    action: GitAction,
) -> (Result<DiffSnapshot>, Option<u64>) {
    let repo = repo.with_git_action(action.clone());
    let result = load_diff(&repo, change, languages);
    let failure = result
        .as_ref()
        .err()
        .filter(|error| error.as_str() != OUTDATED)
        .map(|error| action.record_failure(error, &repo.label()));
    (result, failure)
}

pub(super) fn load_diff(
    repo: &Repository,
    change: &Change,
    languages: &Catalog,
) -> Result<DiffSnapshot> {
    let path = Path::new(&change.path);
    let revision = repo.file_revision(path)?;
    let from = (change.baseline_path() != change.path).then(|| Path::new(change.baseline_path()));
    let from_revision = from.map(|path| repo.file_revision(path)).transpose()?;
    let patch = repo.patch(change)?;
    if repo.file_revision(path)? != revision
        || from.map(|path| repo.file_revision(path)).transpose()? != from_revision
    {
        return Err(OUTDATED.into());
    }
    let cost = patch.len().saturating_mul(2) + patch.lines().count().saturating_mul(192);
    let files: Vec<_> = if patch.is_empty() {
        Vec::new()
    } else {
        DiffFile::parse(&patch)
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|file| highlight(file, repo, languages))
            .collect()
    };
    let hunks = hunks::collect(&patch, files.len()).into();
    Ok(DiffSnapshot {
        files,
        hunks,
        revision,
        cost,
    })
}

pub(super) fn highlight(file: DiffFile, repo: &Repository, catalog: &Catalog) -> DiffFile {
    let language = languages::language_for(file.path().as_str(), repo, catalog);
    file.with_language(language)
}

#[cfg(test)]
mod tests {
    use super::{Catalog, Repository, load_diff_for_action};
    use crate::repository::GitHistory;

    #[test]
    fn links_a_non_utf8_patch_error_and_preserves_the_git_exit_status() {
        let directory = tempfile::tempdir().unwrap();
        let git = std::process::Command::new("git")
            .current_dir(directory.path())
            .args(["init", "--quiet", "--template="])
            .output()
            .unwrap();
        assert!(git.status.success());
        std::fs::write(directory.path().join("text.txt"), b"caf\xe9\n").unwrap();
        let (repo, changes) = Repository::open(directory.path().to_owned(), None).unwrap();
        let history = GitHistory::default();
        let action = history.action("Open diff", false);
        let (result, failure) =
            load_diff_for_action(&repo, &changes[0], &Catalog::default(), action);

        assert!(matches!(result, Err(error) if error.contains("UTF-8")));
        let entries = history.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].status(), "Exit 1 (expected)");
        assert_eq!(failure, Some(entries[1].id));
        assert!(entries[1].failed());
        assert!(entries[1].transcript().contains("UTF-8"));
    }
}

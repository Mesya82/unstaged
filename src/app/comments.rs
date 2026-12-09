use std::collections::HashMap;

use gpui_kit::{
    base::{Disableable as _, StyledExt as _},
    component::{
        WindowExt as _,
        button::{Button, ButtonVariant, ButtonVariants as _},
        diff::{Diff, DiffAnnotation, DiffLinePosition, DiffLineRange, DiffSide, DiffTextPosition},
        input::{Textarea, TextareaState},
        theme::ActiveTheme as _,
    },
    prelude::FluentBuilder as _,
    *,
};

mod anchors;
mod view;

use crate::{
    repository::{OUTDATED, Result},
    review_notes::{self, Anchor, Draft, Side, Status, Store},
};

use self::anchors::{capture_anchor, reconcile, resolve_one};

use super::Review;

#[derive(Default)]
pub(super) struct ReviewNotes {
    store: Option<Store>,
    draft: Draft,
    statuses: HashMap<u64, Status>,
    generation: u64,
    loading: Option<Task<()>>,
    saving: bool,
    open: bool,
    error: Option<String>,
    composer: Option<Composer>,
    reattach: Option<u64>,
    jump: Option<(usize, u64)>,
    preview: Option<Entity<TextareaState>>,
    copied: bool,
    last_text_point: Option<DiffLinePosition>,
    selected_snippet: Option<(DiffLinePosition, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ComposeAction {
    Add,
    Edit(u64),
    Reattach(u64),
}

#[derive(Clone)]
enum Placement {
    File(String),
    Lines(DiffLineRange),
}

impl Placement {
    fn path(&self) -> &str {
        match self {
            Self::File(path) => path,
            Self::Lines(range) => range.path().as_str(),
        }
    }

    fn caption(&self) -> String {
        match self {
            Self::File(_) => "File".into(),
            Self::Lines(range) => line_caption(note_side(range.side()), range.start(), range.end()),
        }
    }

    fn annotation(&self, id: ElementId) -> DiffAnnotation {
        match self {
            Self::File(path) => DiffAnnotation::file(id, path.clone()),
            Self::Lines(range) => DiffAnnotation::line(
                id,
                DiffLinePosition::new(range.path().clone(), range.side(), range.end()),
            ),
        }
    }
}

struct Composer {
    action: ComposeAction,
    placement: Option<Placement>,
    generation: u64,
    input: Entity<TextareaState>,
    anchor: Option<Anchor>,
    capturing: bool,
}

impl ReviewNotes {
    pub(super) fn saving(&self) -> bool {
        self.saving
    }

    pub(super) fn clear_jump(&mut self) {
        self.jump = None;
        self.last_text_point = None;
        self.selected_snippet = None;
    }

    fn ready(&self) -> bool {
        !self.saving && self.store.is_some() && self.loading.is_none()
    }

    fn status(&self, id: u64) -> Status {
        self.statuses.get(&id).copied().unwrap_or(Status::Outdated)
    }
}

impl Review {
    fn remember_selected_text(&mut self, hit: Option<&DiffTextPosition>, cx: &App) {
        if let Some(hit) = hit {
            self.notes.last_text_point = Some(hit.position().clone());
            self.notes.selected_snippet = None;
        } else if let (Some(position), Some(file)) =
            (self.notes.last_text_point.take(), &self.diff.current)
        {
            let diff = file.view.read(cx);
            if diff.selected_lines().is_none() {
                let selected = diff.selected_text(cx);
                self.notes.selected_snippet =
                    (!selected.is_empty()).then_some((position, selected));
            }
        }
    }

    pub(super) fn activate_note_editor_if_needed(&mut self, index: usize) {
        if self.notes.composer.as_ref().is_some_and(|editor| {
            editor
                .placement
                .as_ref()
                .is_some_and(|place| place.path() != self.worktree.changes[index].path)
        }) {
            self.notes.open = true;
        }
    }

    pub(super) fn reset_notes(&mut self, cx: &mut Context<Self>) -> bool {
        if self.notes.saving
            || self
                .notes
                .composer
                .as_ref()
                .is_some_and(|editor| !editor.input.read(cx).value().trim().is_empty())
        {
            self.notes.error =
                Some("Save or cancel the open comment before switching worktrees.".into());
            self.notes.open = true;
            cx.notify();
            return false;
        }
        self.notes = ReviewNotes::default();
        true
    }

    pub(super) fn reload_notes(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.worktree.repo.clone() else {
            return;
        };
        let changes = self.worktree.changes.clone();
        self.notes.generation += 1;
        self.notes.jump = None;
        self.notes.reattach = None;
        self.notes.preview = None;
        self.notes.error = None;
        if self.notes.composer.is_some() {
            self.notes.open = true;
        }
        self.notes.loading = Some(cx.spawn(async move |view, cx| {
            let result: Result<_> = cx
                .background_executor()
                .spawn(async move {
                    let store = Store::for_worktree(&repo.label())?;
                    let draft = store.load()?;
                    let statuses = reconcile(&repo, &changes, &draft);
                    Ok((store, draft, statuses))
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.notes.loading = None;
                match result {
                    Ok((store, draft, statuses)) => {
                        view.notes.store = Some(store);
                        view.notes.draft = draft;
                        view.notes.statuses = statuses;
                    }
                    Err(error) => {
                        view.notes.store = None;
                        view.notes.error = Some(error);
                        view.notes.open = true;
                    }
                }
                cx.notify();
            });
        }));
    }

    fn begin_comment(
        &mut self,
        mut placement: Placement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.notes.ready() || self.worktree.is_scanning() || self.diff.pending.is_some() {
            return;
        }
        let (Some(repo), Some(current)) = (self.worktree.repo.clone(), &self.diff.current) else {
            return;
        };
        if self.worktree.changes[current.index].path != placement.path() {
            return;
        }
        if self.notes.composer.is_some() {
            self.notes.error = Some("Save or cancel the open comment first.".into());
            self.notes.open = true;
            cx.notify();
            return;
        }
        let (selection, revision) = match &mut placement {
            Placement::Lines(range) => {
                if range.side() != range.end_side() {
                    self.notes.error = Some("Select lines on one side of the diff.".into());
                    self.notes.open = true;
                    cx.notify();
                    return;
                }
                let diff = current.view.read(cx);
                let text = if diff.selected_lines().is_none() {
                    self.notes
                        .selected_snippet
                        .take()
                        .filter(|(point, _)| {
                            point.path() == range.path() && point.side() == range.side()
                        })
                        .map_or_else(|| diff.selected_text(cx), |(_, text)| text)
                } else {
                    String::new()
                };
                (
                    Some(text).filter(|text| !text.trim().is_empty()),
                    current.snapshot.revision.clone(),
                )
            }
            Placement::File(_) => (None, None),
        };
        let action = self
            .notes
            .reattach
            .take()
            .map_or(ComposeAction::Add, ComposeAction::Reattach);
        let body = match action {
            ComposeAction::Reattach(id) => self
                .notes
                .draft
                .notes
                .iter()
                .find(|note| note.id == id)
                .map(|note| note.body.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let input = note_input(body, window, cx);
        let input_id = input.entity_id();
        let ready_anchor = match &placement {
            Placement::File(path) => Some(Anchor::file(path.clone(), repo.baseline().into())),
            Placement::Lines(_) => None,
        };
        let capturing = ready_anchor.is_none();
        self.notes.composer = Some(Composer {
            action,
            placement: Some(placement.clone()),
            generation: self.notes.generation,
            input,
            anchor: ready_anchor,
            capturing,
        });
        self.notes.preview = None;
        self.notes.error = None;
        cx.notify();
        if let Placement::Lines(range) = placement {
            let change = self.worktree.changes[current.index].clone();
            cx.spawn(async move |view, cx| {
                let anchor = cx
                    .background_executor()
                    .spawn(async move {
                        capture_anchor(
                            &repo,
                            &change,
                            &range,
                            revision.as_ref(),
                            selection.as_deref(),
                        )
                    })
                    .await;
                let _ = view.update(cx, |view, cx| {
                    let Some(editor) = view
                        .notes
                        .composer
                        .as_mut()
                        .filter(|editor| editor.input.entity_id() == input_id)
                    else {
                        return;
                    };
                    editor.capturing = false;
                    match anchor {
                        Ok(anchor) => {
                            editor.placement = placement_for(&anchor, captured_status(&anchor));
                            editor.anchor = Some(anchor);
                        }
                        Err(error) => {
                            view.worktree.stale |= error == OUTDATED;
                            view.notes.error = Some(error);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn edit_note(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if !self.notes.ready() || self.notes.composer.is_some() {
            return;
        }
        let Some(note) = self.notes.draft.notes.iter().find(|note| note.id == id) else {
            return;
        };
        let placement = placement_for(&note.anchor, self.notes.status(id));
        let inline = placement.as_ref().is_some_and(|place| {
            self.diff
                .current
                .as_ref()
                .and_then(|current| self.worktree.changes.get(current.index))
                .is_some_and(|change| change.path == place.path())
        }) && self.navigation.source.is_none();
        self.notes.composer = Some(Composer {
            action: ComposeAction::Edit(id),
            placement: placement.filter(|_| inline),
            generation: self.notes.generation,
            input: note_input(note.body.clone(), window, cx),
            anchor: None,
            capturing: false,
        });
        self.notes.open |= !inline;
        self.notes.preview = None;
        self.notes.error = None;
        cx.notify();
    }

    fn save_comment(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.notes.composer else {
            return;
        };
        let action = editor.action;
        let anchor = editor.anchor.clone();
        if !matches!(action, ComposeAction::Edit(_)) && anchor.is_none() {
            return;
        }
        let body = editor.input.read(cx).value().trim().to_owned();
        let moved_to_new_snapshot = editor.generation != self.notes.generation;
        let repo = self.worktree.repo.clone();
        let changes = self.worktree.changes.clone();
        self.save_notes(cx, true, move |draft, statuses| {
            let anchor = if matches!(action, ComposeAction::Edit(_)) {
                None
            } else {
                let anchor = anchor.ok_or("Choose a comment location first.")?;
                let status = if moved_to_new_snapshot {
                    repo.as_ref().map_or(Status::Outdated, |repo| {
                        resolve_one(repo, &changes, &anchor)
                    })
                } else {
                    captured_status(&anchor)
                };
                Some((anchor, status))
            };
            match action {
                ComposeAction::Add => {
                    let (anchor, status) = anchor.expect("captured comment location");
                    let id = draft.add(anchor, body)?;
                    statuses.insert(id, status);
                }
                ComposeAction::Edit(id) => draft.edit(id, body)?,
                ComposeAction::Reattach(id) => {
                    let (anchor, status) = anchor.expect("captured comment location");
                    draft.edit(id, body)?;
                    draft.reattach(id, anchor)?;
                    statuses.insert(id, status);
                }
            }
            Ok(())
        });
    }

    fn save_notes(
        &mut self,
        cx: &mut Context<Self>,
        close_composer: bool,
        mutate: impl FnOnce(&mut Draft, &mut HashMap<u64, Status>) -> Result<()> + Send + 'static,
    ) {
        if !self.notes.ready() || self.worktree.is_scanning() {
            return;
        }
        let Some(store) = self.notes.store.clone() else {
            return;
        };
        let mut draft = self.notes.draft.clone();
        let mut statuses = self.notes.statuses.clone();
        self.notes.saving = true;
        self.notes.error = None;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    mutate(&mut draft, &mut statuses)?;
                    store.save(&mut draft)?;
                    Ok::<_, String>((draft, statuses))
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.notes.saving = false;
                match result {
                    Ok((draft, statuses)) => {
                        view.notes.draft = draft;
                        view.notes.statuses = statuses;
                        view.notes.preview = None;
                        if close_composer {
                            view.notes.composer = None;
                        }
                    }
                    Err(error) => view.notes.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_delete(&self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            alert
                .confirm()
                .title("Delete comment?")
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = view.update(cx, |view, cx| {
                        view.save_notes(cx, false, move |draft, statuses| {
                            draft.delete(id)?;
                            statuses.remove(&id);
                            Ok(())
                        });
                    });
                    true
                })
        });
    }

    fn jump_to_note(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.worktree.is_scanning() || self.notes.loading.is_some() {
            return;
        }
        let Some(note) = self.notes.draft.notes.iter().find(|note| note.id == id) else {
            return;
        };
        if self.notes.status(id) == Status::Outdated {
            return;
        }
        let Some(index) = self
            .worktree
            .changes
            .iter()
            .position(|change| change.path == note.anchor.path)
        else {
            return;
        };
        self.select(index, cx);
        self.notes.jump = Some((index, id));
        if self.diff.pending.is_none() {
            self.reveal_note(index, cx);
        }
    }

    pub(super) fn reveal_note(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((_, id)) = self
            .notes
            .jump
            .take()
            .filter(|(target, _)| *target == index)
        else {
            return;
        };
        let Some(note) = self.notes.draft.notes.iter().find(|note| note.id == id) else {
            return;
        };
        let Some(file) = &self.diff.current else {
            return;
        };
        match placement_for(&note.anchor, self.notes.status(id)) {
            Some(Placement::File(path)) => file
                .view
                .update(cx, |view, cx| view.scroll_to_file(&path, cx)),
            Some(Placement::Lines(range)) => {
                let position =
                    DiffLinePosition::new(range.path().clone(), range.side(), range.end());
                if file.view.read(cx).has_line(&position) {
                    file.view
                        .update(cx, |view, cx| view.scroll_to_line(position, cx));
                } else {
                    self.notes.error =
                        Some("This line is outside the visible patch context.".into());
                }
            }
            None => {}
        }
        cx.notify();
    }

    fn preview_markdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = &self.worktree.repo else {
            return;
        };
        if !self.notes.ready() || self.notes.draft.notes.is_empty() {
            return;
        }
        let head_paths = self
            .worktree
            .changes
            .iter()
            .map(|change| (change.path.as_str(), change.baseline_path()))
            .collect();
        let markdown = review_notes::markdown(
            &repo.label(),
            repo.baseline(),
            &self.notes.draft,
            &self.notes.statuses,
            &head_paths,
        );
        self.notes.preview =
            Some(cx.new(|cx| TextareaState::new(window, cx).default_value(markdown)));
        self.notes.copied = false;
        cx.notify();
    }
}

fn note_input(
    body: String,
    window: &mut Window,
    cx: &mut Context<Review>,
) -> Entity<TextareaState> {
    let input = cx.new(|cx| {
        TextareaState::new(window, cx)
            .placeholder("What should the agent change?")
            .default_value(body)
            .rows(3)
    });
    input.update(cx, |input, cx| input.focus(window, cx));
    input
}

fn note_side(side: DiffSide) -> Side {
    match side {
        DiffSide::Original => Side::Head,
        DiffSide::Modified => Side::Worktree,
    }
}

fn diff_side(side: Side) -> DiffSide {
    match side {
        Side::Head => DiffSide::Original,
        Side::Worktree => DiffSide::Modified,
    }
}

fn line_caption(side: Side, start: usize, end: usize) -> String {
    if start == end {
        format!("{} · Line {start}", side.label())
    } else {
        format!("{} · Lines {start}–{end}", side.label())
    }
}

fn placement_for(anchor: &Anchor, status: Status) -> Option<Placement> {
    match status {
        Status::AtFile => Some(Placement::File(anchor.path.clone())),
        Status::AtLines { start, end } => Some(Placement::Lines(DiffLineRange::new(
            &anchor.path,
            diff_side(anchor.span.as_ref()?.side),
            start,
            end,
        ))),
        Status::Outdated => None,
    }
}

fn captured_status(anchor: &Anchor) -> Status {
    anchor
        .span
        .as_ref()
        .map_or(Status::AtFile, |span| Status::AtLines {
            start: span.start,
            end: span.end,
        })
}

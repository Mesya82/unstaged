use std::time::{Duration, Instant};

use gpui_kit::component::diff::{
    Diff, DiffConflict, DiffDecoration, DiffFile, DiffGutterMarker, DiffLinePosition,
    DiffLineRange, DiffSide,
};
use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};

use super::*;

#[derive(Default)]
pub(super) struct Conflicts {
    blocks: Vec<Vec<DiffLineRange>>,
    active: usize,
    pub(super) initial_scroll: bool,
    incoming: String,
}

// The working file includes clean merges and possibly some manual resolutions.
// Project one side of each marker block, then align it with that index stage.
// Only exact, contiguous matches are safe to highlight.
fn align(
    lines: &[&str],
    conflicts: &[DiffConflict],
    stage: &str,
    side: DiffSide,
) -> Vec<Option<Range<usize>>> {
    let mut projected = Vec::new();
    let mut spans = Vec::new();
    let mut cursor = 0;
    for block in conflicts {
        projected.extend_from_slice(&lines[cursor..block.lines().start - 1]);
        let part = match side {
            DiffSide::Original => block.current_lines(),
            DiffSide::Modified => block.incoming_lines(),
        };
        let start = projected.len();
        projected.extend_from_slice(&lines[part.start - 1..part.end - 1]);
        spans.push(start..projected.len());
        cursor = block.lines().end - 1;
    }
    projected.extend_from_slice(&lines[cursor..]);
    let source = stage.lines().collect::<Vec<_>>();
    let ops = capture_diff_slices_deadline(
        Algorithm::Myers,
        &projected,
        &source,
        Some(Instant::now() + Duration::from_millis(150)),
    );
    let mut equal = ops
        .iter()
        .map(|op| op.as_tag_tuple())
        .filter(|(tag, _, _)| *tag == DiffTag::Equal)
        .peekable();
    spans
        .into_iter()
        .map(|span| {
            if span.is_empty() {
                return None;
            }
            while equal
                .peek()
                .is_some_and(|(_, from, _)| from.end <= span.start)
            {
                equal.next();
            }
            let (_, from, to) = equal.peek()?;
            if from.start > span.start || from.end < span.end {
                return None;
            }
            let start = to.start + (span.start - from.start) + 1;
            Some(start..start + span.len())
        })
        .collect()
}

impl Conflicts {
    pub(super) fn load(file: &DiffFile, source: crate::repository::ConflictSources) -> Self {
        if file.is_binary() || file.is_truncated() {
            return Self::default();
        }
        let Ok(parsed) = DiffFile::parse_conflicts(file.path().clone(), &source.working) else {
            return Self::default();
        };
        let conflicts = parsed.conflicts();
        let Some(first) = conflicts.first() else {
            return Self::default();
        };
        let lines = source.working.lines().collect::<Vec<_>>();
        let mut blocks = vec![Vec::new(); conflicts.len()];
        for (side, text) in [
            (DiffSide::Original, source.ours),
            (DiffSide::Modified, source.theirs),
        ] {
            for (block, span) in blocks.iter_mut().zip(align(&lines, conflicts, &text, side)) {
                if let Some(span) = span {
                    block.push(DiffLineRange::new(
                        file.path().clone(),
                        side,
                        span.start,
                        span.end - 1,
                    ));
                }
            }
        }
        if blocks.iter().any(Vec::is_empty) {
            return Self::default();
        }
        Self {
            blocks,
            active: 0,
            initial_scroll: true,
            incoming: first.incoming_label().to_string(),
        }
    }

    pub(super) fn reveal(&self, state: &mut DiffState, cx: &mut Context<DiffState>) {
        if let Some(block) = self.blocks.get(self.active) {
            state.scroll_to_line(position(&block[0]), cx);
        }
    }

    pub(super) fn decorate(&self, diff: Diff, cx: &Context<Review>) -> Diff {
        if self.blocks.is_empty() {
            return diff;
        }
        let theme = cx.theme();
        let amber = theme.warning;
        let ink = amber.blend(theme.foreground.opacity(0.52));
        let mut markers = Vec::new();
        let mut decorations = Vec::new();
        for (index, block) in self.blocks.iter().enumerate() {
            for range in block {
                let tint = amber.opacity(if index == self.active { 0.32 } else { 0.15 });
                decorations.push(
                    DiffDecoration::new(range.clone())
                        .with_background(theme.background.blend(tint)),
                );
                markers.push(
                    DiffGutterMarker::new(("conflict", markers.len()), position(range))
                        .with_label(format!("Conflict {} of {}", index + 1, self.blocks.len())),
                );
            }
        }
        diff.decorations(decorations)
            .gutter_markers(markers)
            .render_gutter_marker(move |marker, _, _| {
                div()
                    .id(marker.id().clone())
                    .size_full()
                    .flex()
                    .justify_center()
                    .items_center()
                    .border_l_2()
                    .border_color(amber)
                    .text_color(ink)
                    .font_semibold()
                    .child("!")
                    .tooltip({
                        let label = marker.label().clone();
                        move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(label.clone())
                                .build(window, cx)
                        }
                    })
            })
    }

    pub(super) fn controls(&self, cx: &Context<Review>) -> Div {
        let n = self.blocks.len();
        if n == 0 {
            return div().text_sm().text_color(cx.theme().muted_foreground).child(
                div().id("index-only").child("Index only").tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("No working tree conflict markers could be matched. Git still lists this file as unmerged.").build(window,cx)
                })
            );
        }
        let active = self.active;
        let button = |next: bool| {
            let (id, icon, label) = if next {
                ("next-conflict", IconName::ArrowDown, "Next conflict")
            } else {
                ("previous-conflict", IconName::ArrowUp, "Previous conflict")
            };
            Button::new(id)
                .ghost()
                .small()
                .icon(icon)
                .accessibility_label(label)
                .tooltip(label)
                .disabled(if next { active + 1 >= n } else { active == 0 })
                .on_click(cx.listener(move |view, _, _, cx| {
                    let conflicts = &mut view.commit.conflicts;
                    let target = if next {
                        active + 1
                    } else {
                        active.saturating_sub(1)
                    };
                    if target < conflicts.blocks.len()
                        && let Some(diff) = &view.commit.diff
                    {
                        conflicts.active = target;
                        diff.update(cx, |state, cx| conflicts.reveal(state, cx));
                        cx.notify();
                    }
                }))
        };
        div()
            .flex()
            .items_center()
            .text_sm()
            .when(n > 1, |row| row.child(button(false)))
            .child(match n {
                1 => "1 conflict".to_owned(),
                _ => format!("{} of {n}", active + 1),
            })
            .when(n > 1, |row| row.child(button(true)))
    }

    pub(super) fn labels(&self, index: &CommitIndex) -> (String, String) {
        let ours = match index.operation {
            Some(GitOperation::Rebase) => {
                return ("Rebase target".into(), "Replayed commit".into());
            }
            Some(GitOperation::Merge) => index.head.label(),
            // A stash can conflict with staged edits that differ from HEAD.
            None => "Ours".into(),
        };
        let incoming = if self.incoming.is_empty() {
            "Theirs".into()
        } else {
            self.incoming.clone()
        };
        (ours, incoming)
    }
}

fn position(range: &DiffLineRange) -> DiffLinePosition {
    DiffLinePosition::new(range.path().clone(), range.side(), range.start())
}

#[cfg(test)]
mod tests {
    use super::{Conflicts, DiffFile, DiffSide};
    use crate::repository::ConflictSources;

    #[test]
    fn locates_only_remaining_blocks_across_clean_edits_and_diff3_sections() {
        let file = DiffFile::unchanged("test", "");
        let working = "added\nstart\n<<<<<<< HEAD\na\n||||||| base\nold\n=======\nb\n>>>>>>> topic\ngap\n<<<<<<< HEAD\n=======\nc\n>>>>>>> topic\n";
        let load = |text: &str| {
            Conflicts::load(
                &file,
                ConflictSources {
                    working: text.replace('\n', "\r\n"),
                    ours: "added\nstart\na\ngap\n".into(),
                    theirs: "start\nb\ngap\nc".into(),
                },
            )
        };
        let result = load(working);
        assert_eq!(result.incoming, "topic");
        assert_eq!(result.blocks.len(), 2);
        let lines = result
            .blocks
            .iter()
            .flatten()
            .map(|r| (r.side(), r.start(), r.end()))
            .collect::<Vec<_>>();
        assert_eq!(
            lines,
            [
                (DiffSide::Original, 3, 3),
                (DiffSide::Modified, 2, 2),
                (DiffSide::Modified, 4, 4)
            ]
        );
        let partial =
            load("added\nstart\nresolved\ngap\n<<<<<<< HEAD\n=======\nc\n>>>>>>> topic\n");
        assert_eq!(partial.blocks.len(), 1);
        assert_eq!(partial.blocks[0][0].start(), 4);
        assert!(load("<<<<<<< HEAD\nunfinished").blocks.is_empty());
        assert!(load("resolved").blocks.is_empty());
    }
}

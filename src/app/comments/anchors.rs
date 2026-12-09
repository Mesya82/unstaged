use std::{collections::HashMap, path::Path};

use gpui_kit::component::diff::DiffLineRange;

use crate::{
    repository::{Change, FileRevision, OUTDATED, Repository, Result},
    review_notes::{Anchor, Draft, Note, Side, Status},
};

use super::note_side;

fn read_anchor_source(repo: &Repository, change: &Change, side: Side) -> Result<String> {
    match side {
        Side::Head => repo.read_baseline_source(Path::new(change.baseline_path())),
        Side::Worktree => {
            let path = Path::new(&change.path);
            let revision = repo.source_revision(path)?.ok_or(OUTDATED)?;
            let source = repo.read_source(path)?;
            if repo.source_revision(path)?.as_ref() != Some(&revision) {
                return Err(OUTDATED.into());
            }
            Ok(source)
        }
    }
}

pub(super) fn capture_anchor(
    repo: &Repository,
    change: &Change,
    range: &DiffLineRange,
    revision: Option<&FileRevision>,
    text: Option<&str>,
) -> Result<Anchor> {
    let path = range.path().as_str();
    let side = note_side(range.side());
    let expected_worktree = side == Side::Worktree;
    if expected_worktree && repo.source_revision(Path::new(path))?.as_ref() != revision {
        return Err(OUTDATED.into());
    }
    let source = read_anchor_source(repo, change, side)?;
    if expected_worktree && repo.source_revision(Path::new(path))?.as_ref() != revision {
        return Err(OUTDATED.into());
    }
    let (mut start, mut end) = (
        range.start().min(range.end()),
        range.start().max(range.end()),
    );
    let selection = text.and_then(|selected| {
        selection_lines(&source, selected, start).map(|lines| (selected, lines))
    });
    if let Some((_, (first, last))) = selection {
        start = first;
        end = last;
    }
    let mut anchor = Anchor::range(
        path.into(),
        repo.baseline().into(),
        side,
        start,
        end,
        &source,
        selection.map(|(text, _)| text),
    )?;
    if side == Side::Head && change.baseline_path() != path {
        anchor.head_path = Some(change.baseline_path().into());
    }
    Ok(anchor)
}

pub(super) fn selection_lines(
    source: &str,
    selection: &str,
    nearby_line: usize,
) -> Option<(usize, usize)> {
    let source = source.replace("\r\n", "\n");
    let selection = selection.replace("\r\n", "\n");
    let selection = selection.trim_end_matches('\n');
    if selection.is_empty() {
        return None;
    }
    let mut offsets = vec![0];
    offsets.extend(source.match_indices('\n').map(|(index, _)| index + 1));
    let mut resolved = None;
    for (first, _) in source.match_indices(selection) {
        let start = offsets.partition_point(|offset| *offset <= first);
        let end = offsets.partition_point(|offset| *offset < first + selection.len());
        if (start..=end).contains(&nearby_line) {
            if resolved.is_some_and(|previous| previous != (start, end)) {
                return None;
            }
            resolved = Some((start, end));
        }
    }
    resolved
}

pub(super) fn reconcile(
    repo: &Repository,
    changes: &[Change],
    draft: &Draft,
) -> HashMap<u64, Status> {
    let changed: HashMap<_, _> = changes
        .iter()
        .map(|change| (change.path.as_str(), change))
        .collect();
    let mut statuses = HashMap::new();
    let mut grouped: HashMap<(&str, bool), Vec<&Note>> = HashMap::new();
    for note in &draft.notes {
        let path = note.anchor.path.as_str();
        match &note.anchor.span {
            _ if !changed.contains_key(path) => {
                statuses.insert(note.id, Status::Outdated);
            }
            None => {
                statuses.insert(note.id, Status::AtFile);
            }
            Some(span) => grouped
                .entry((path, span.side == Side::Head))
                .or_default()
                .push(note),
        }
    }
    for ((path, head), notes) in grouped {
        let side = if head { Side::Head } else { Side::Worktree };
        let source = read_anchor_source(repo, changed[path], side).ok();
        for note in notes {
            let location = source.as_ref().and_then(|text| note.anchor.resolve(text));
            statuses.insert(
                note.id,
                location.map_or(Status::Outdated, |(start, end)| Status::AtLines {
                    start,
                    end,
                }),
            );
        }
    }
    statuses
}

pub(super) fn resolve_one(repo: &Repository, changes: &[Change], anchor: &Anchor) -> Status {
    let Some(change) = changes.iter().find(|change| change.path == anchor.path) else {
        return Status::Outdated;
    };
    let Some(span) = &anchor.span else {
        return Status::AtFile;
    };
    read_anchor_source(repo, change, span.side)
        .ok()
        .and_then(|source| anchor.resolve(&source))
        .map_or(Status::Outdated, |(start, end)| Status::AtLines {
            start,
            end,
        })
}

#[cfg(test)]
mod tests {
    use super::selection_lines;

    #[test]
    fn selected_text_maps_to_the_nearby_occurrence_and_retains_line_numbers() {
        let source = "same\r\nretry value\r\nfn trailing\r\nretry value\r\nfn trailing\r\n";
        assert_eq!(
            selection_lines(source, "retry value\nfn trailing", 3),
            Some((2, 3))
        );
        assert_eq!(
            selection_lines(source, "retry value\r\nfn trailing", 4),
            Some((4, 5))
        );
        assert_eq!(selection_lines(source, "retry value", 1), None);
    }
}

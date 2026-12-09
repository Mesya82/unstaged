use gpui_kit::component::diff::{DiffFile, DiffLinePosition, DiffSide, DiffState};

pub(in crate::app) struct Hunk {
    file: usize,
    original: usize,
    modified: usize,
    first_side: DiffSide,
}

impl Hunk {
    pub(super) fn position(&self, files: &[DiffFile]) -> DiffLinePosition {
        DiffLinePosition::new(
            files[self.file].path().clone(),
            self.first_side,
            self.line(self.first_side),
        )
    }

    fn line(&self, side: DiffSide) -> usize {
        match side {
            DiffSide::Original => self.original,
            DiffSide::Modified => self.modified,
        }
    }
}

// Git includes full context in the patch. Each run of edits is a stop, even
// when several runs share the same @@ header. DiffFile validates the patch first.
pub(super) fn collect(patch: &str, file_count: usize) -> Vec<Hunk> {
    let mut hunks = Vec::new();
    for (file, patch) in patch.split("\ndiff --git ").take(file_count).enumerate() {
        let mut lines = None;
        let mut changing = false;
        for line in patch.lines() {
            if let Some(header) = line.strip_prefix("@@ -") {
                lines = header_lines(header);
                changing = false;
                continue;
            }
            let Some((original, modified)) = &mut lines else {
                continue;
            };
            match line.as_bytes().first() {
                Some(b' ') => {
                    *original += 1;
                    *modified += 1;
                    changing = false;
                }
                Some(marker @ (b'-' | b'+')) => {
                    let first_side = if *marker == b'-' {
                        DiffSide::Original
                    } else {
                        DiffSide::Modified
                    };
                    if !changing {
                        hunks.push(Hunk {
                            file,
                            original: *original,
                            modified: *modified,
                            first_side,
                        });
                        changing = true;
                    }
                    match first_side {
                        DiffSide::Original => *original += 1,
                        DiffSide::Modified => *modified += 1,
                    }
                }
                // A missing-newline marker can sit between the two sides of a change.
                Some(b'\\') => {}
                _ => lines = None,
            }
        }
    }
    hunks
}

fn header_lines(header: &str) -> Option<(usize, usize)> {
    fn first_line(range: &str) -> Option<usize> {
        let (start, count) = range.split_once(',').unwrap_or((range, "1"));
        start
            .parse::<usize>()
            .ok()?
            .checked_add(usize::from(count == "0"))
    }
    let mut fields = header.split_whitespace();
    let original = first_line(fields.next()?)?;
    let modified = first_line(fields.next()?.strip_prefix('+')?)?;
    Some((original, modified))
}

pub(super) fn from_viewport(
    hunks: &[Hunk],
    files: &[DiffFile],
    diff: &DiffState,
    forward: bool,
) -> Option<usize> {
    let top = |side| {
        let position = diff.top_visible_line(side)?;
        let file = files
            .iter()
            .position(|file| file.path() == position.path())?;
        Some((side, (file, position.line())))
    };
    let original = top(DiffSide::Original);
    let modified = top(DiffSide::Modified);
    let matches = |hunk: &Hunk| {
        let viewport = match hunk.first_side {
            DiffSide::Original => original.or(modified),
            DiffSide::Modified => modified.or(original),
        };
        viewport.map_or(forward, |(side, top)| {
            let position = (hunk.file, hunk.line(side));
            if forward {
                position > top
            } else {
                position < top
            }
        })
    };
    if forward {
        hunks.iter().position(matches)
    } else {
        hunks.iter().rposition(matches)
    }
}

#[cfg(test)]
mod tests {
    use super::{DiffFile, DiffSide, collect};

    #[test]
    fn indexes_edit_runs_inside_full_context_and_uses_the_side_with_source() {
        let patch = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,5 +1,4 @@\n keep\n-old\n+new\n middle\n-remove\n end\ndiff --git a/b.txt b/b.txt\nnew file mode 100644\n--- /dev/null\n+++ b/b.txt\n@@ -0,0 +1 @@\n+added\n\\ No newline at end of file\n";
        let files = DiffFile::parse(patch).unwrap();
        let positions = collect(patch, files.len());
        let stops: Vec<_> = positions
            .iter()
            .map(|hunk| {
                let position = hunk.position(&files);
                (
                    position.path().to_string(),
                    position.side(),
                    position.line(),
                )
            })
            .collect();
        assert_eq!(
            stops,
            [
                ("a.txt".into(), DiffSide::Original, 2),
                ("a.txt".into(), DiffSide::Original, 4),
                ("b.txt".into(), DiffSide::Modified, 1),
            ]
        );
        assert_eq!(files.len(), 2);
    }
}

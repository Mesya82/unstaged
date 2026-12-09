mod markdown;
mod store;

pub(crate) use markdown::markdown;
pub(crate) use store::Store;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const EXCERPT_LIMIT: usize = 4096;
const ROLLING_BASE: u64 = 0x9e3779b185ebca87;

type Fingerprint = [u8; 32];
type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Head,
    Worktree,
}

impl Side {
    pub fn label(self) -> &'static str {
        match self {
            Self::Head => "HEAD",
            Self::Worktree => "Working tree",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub side: Side,
    pub start: usize,
    pub end: usize,
    pub excerpt: String,
    excerpt_truncated: bool,
    source: Fingerprint,
    selection: Fingerprint,
    before: Option<Fingerprint>,
    after: Option<Fingerprint>,
    rolling: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    pub path: String,
    pub baseline: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_path: Option<String>,
    pub span: Option<Span>,
}

impl Anchor {
    pub fn file(path: String, baseline: String) -> Self {
        Self {
            path,
            baseline,
            head_path: None,
            span: None,
        }
    }

    pub fn range(
        path: String,
        baseline: String,
        side: Side,
        start: usize,
        end: usize,
        source: &str,
        selection: Option<&str>,
    ) -> Result<Self> {
        let lines: Vec<_> = source.lines().collect();
        let offset = start.checked_sub(1).ok_or("Line numbers start at 1.")?;
        let selected = lines
            .get(offset..end)
            .filter(|lines| !lines.is_empty())
            .ok_or("The selected lines are outside the file.")?;
        let excerpt = selection
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| selected.join("\n"));
        let limit = excerpt.floor_char_boundary(EXCERPT_LIMIT.min(excerpt.len()));
        let span = Span {
            side,
            start,
            end,
            excerpt: excerpt[..limit].to_owned(),
            excerpt_truncated: limit < excerpt.len(),
            source: fingerprint(source),
            selection: lines_fingerprint(selected),
            before: offset.checked_sub(1).map(|index| fingerprint(lines[index])),
            after: lines.get(end).map(|line| fingerprint(line)),
            rolling: rolling_fingerprint(selected),
        };
        Ok(Self {
            path,
            baseline,
            head_path: None,
            span: Some(span),
        })
    }

    pub fn resolve(&self, source: &str) -> Option<(usize, usize)> {
        let span = self.span.as_ref()?;
        let count = span.end.checked_sub(span.start.checked_sub(1)?)?;
        let lines: Vec<_> = source.lines().collect();
        if count == 0 || count > lines.len() {
            return None;
        }
        if fingerprint(source) == span.source {
            return (span.end <= lines.len()).then_some((span.start, span.end));
        }

        let mut rolling = rolling_fingerprint(&lines[..count]);
        let power = ROLLING_BASE.wrapping_pow((count - 1).try_into().ok()?);
        let mut found = None;
        for (index, window) in lines.windows(count).enumerate() {
            if index != 0 {
                let dropped = line_fingerprint(lines[index - 1]).wrapping_mul(power);
                rolling = roll(rolling.wrapping_sub(dropped), window[count - 1]);
            }
            // The rolling fingerprint prunes candidate windows. SHA-256 confirms a match.
            if rolling != span.rolling {
                continue;
            }
            let end = index + count;
            let before = index.checked_sub(1).map(|i| lines[i]);
            let after = lines.get(end).copied();
            if span
                .before
                .is_some_and(|expected| before.map(fingerprint) != Some(expected))
                || span
                    .after
                    .is_some_and(|expected| after.map(fingerprint) != Some(expected))
                || lines_fingerprint(window) != span.selection
            {
                continue;
            }
            if found.replace((index + 1, end)).is_some() {
                return None;
            }
        }
        found
    }
}

fn fingerprint(text: &str) -> Fingerprint {
    Sha256::digest(text).into()
}

fn lines_fingerprint(lines: &[&str]) -> Fingerprint {
    let mut digest = Sha256::new();
    for line in lines {
        digest.update(line);
        digest.update(b"\n");
    }
    digest.finalize().into()
}

fn line_fingerprint(line: &str) -> u64 {
    line.bytes().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

fn roll(value: u64, line: &str) -> u64 {
    value
        .wrapping_mul(ROLLING_BASE)
        .wrapping_add(line_fingerprint(line))
}

fn rolling_fingerprint(lines: &[&str]) -> u64 {
    lines.iter().fold(0, |value, line| roll(value, line))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    AtFile,
    AtLines { start: usize, end: usize },
    Outdated,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: u64,
    pub body: String,
    pub original: Anchor,
    pub anchor: Anchor,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub notes: Vec<Note>,
    revision: u64,
    last_id: u64,
}

impl Draft {
    pub fn add(&mut self, anchor: Anchor, body: String) -> Result<u64> {
        validate_body(&body)?;
        let id = self
            .last_id
            .checked_add(1)
            .ok_or("No more comment IDs are available.")?;
        self.notes.push(Note {
            id,
            body,
            original: anchor.clone(),
            anchor,
        });
        self.last_id = id;
        Ok(id)
    }

    pub fn edit(&mut self, id: u64, body: String) -> Result<()> {
        validate_body(&body)?;
        self.note_mut(id)?.body = body;
        Ok(())
    }

    pub fn delete(&mut self, id: u64) -> Result<()> {
        let index = self
            .notes
            .iter()
            .position(|note| note.id == id)
            .ok_or("That comment no longer exists.")?;
        self.notes.remove(index);
        Ok(())
    }

    pub fn reattach(&mut self, id: u64, anchor: Anchor) -> Result<()> {
        self.note_mut(id)?.anchor = anchor;
        Ok(())
    }

    fn note_mut(&mut self, id: u64) -> Result<&mut Note> {
        self.notes
            .iter_mut()
            .find(|note| note.id == id)
            .ok_or_else(|| "That comment no longer exists.".into())
    }
}

fn validate_body(body: &str) -> Result<()> {
    if body.trim().is_empty() {
        return Err("Write a comment before saving it.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn reattaches_only_the_unique_range_with_matching_context() {
        let source = "before\n  const café = 1;\n  use(café);\nafter\n";
        let anchor = Anchor::range(
            "app.ts".into(),
            "a1".into(),
            Side::Worktree,
            2,
            3,
            source,
            Some("café = 1"),
        )
        .unwrap();
        assert_eq!(anchor.span.as_ref().unwrap().excerpt, "café = 1");
        assert_eq!(anchor.resolve(source), Some((2, 3)));
        assert_eq!(
            anchor.resolve(&format!("import x;\n{source}")),
            Some((3, 4))
        );
        assert_eq!(anchor.resolve(&format!("{source}{source}")), None);
        assert_eq!(anchor.resolve(&source.replace("= 1", "= 2")), None);
        assert_eq!(
            anchor.resolve(&source.replace("before", "changed before")),
            None
        );
    }

    #[test]
    fn keeps_an_exact_position_for_unchanged_ambiguous_source() {
        let source = "before\nretry();\nafter\nbefore\nretry();\nafter\n";
        let anchor =
            Anchor::range("app.ts".into(), "a1".into(), Side::Head, 5, 5, source, None).unwrap();
        assert_eq!(anchor.resolve(source), Some((5, 5)));
        assert_eq!(anchor.resolve(&format!("import x;\n{source}")), None);
    }

    #[test]
    fn quotes_paths_and_keeps_code_and_outdated_locations_in_markdown() {
        let source = "before\n    ```\nafter\n";
        let anchor = Anchor::range(
            "sub/space ` file\n.ts".into(),
            "a1".into(),
            Side::Head,
            2,
            2,
            source,
            None,
        )
        .unwrap();
        let mut draft = Draft::default();
        let id = draft.add(anchor, "**Retain indentation**".into()).unwrap();
        let stale = HashMap::from([(id, Status::Outdated)]);
        let output = markdown("review\nrepo", "b2", &draft, &stale, &HashMap::new());
        assert!(output.contains("Outdated · `` sub/space ` file\\n.ts `` · HEAD line 2"));
        assert!(output.contains("Originally attached to"));
        assert!(output.contains("baseline ` a1 `"));
        assert!(output.contains("**Retain indentation**"));
        assert!(output.contains("\n````\n    ```\n````\n"));
    }

    #[test]
    fn exports_the_source_path_for_a_head_comment_on_a_moved_file() {
        let mut anchor = Anchor::range(
            "new.rs".into(),
            "a1".into(),
            Side::Head,
            1,
            1,
            "old\n",
            None,
        )
        .unwrap();
        anchor.head_path = Some("old.rs".into());
        let mut draft = Draft::default();
        let id = draft.add(anchor, "Review the old line".into()).unwrap();
        let status = HashMap::from([(id, Status::AtLines { start: 2, end: 2 })]);
        let paths = HashMap::from([("new.rs", "renamed-baseline.rs")]);
        let output = markdown("review", "b2", &draft, &status, &paths);
        assert!(output.contains("## ` renamed-baseline.rs ` · HEAD line 2"));
        assert!(output.contains("Originally attached to ` old.rs ` · HEAD line 1"));
    }
}

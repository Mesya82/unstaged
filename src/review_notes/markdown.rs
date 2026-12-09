use super::{Anchor, Draft, Side, Span, Status};
use std::collections::HashMap;
use std::fmt::Write as _;

pub fn markdown(
    worktree: &str,
    baseline: &str,
    draft: &Draft,
    status: &HashMap<u64, Status>,
    head_paths: &HashMap<&str, &str>,
) -> String {
    let mut output = format!(
        "# Review comments\n\nWorktree {}  \nBaseline {}\n",
        code(worktree),
        code(baseline)
    );
    for note in &draft.notes {
        let status = status.get(&note.id).copied().unwrap_or(Status::Outdated);
        let location = match status {
            Status::AtLines { start, end } => {
                let head_path = note
                    .anchor
                    .span
                    .as_ref()
                    .filter(|span| span.side == Side::Head)
                    .and_then(|_| head_paths.get(note.anchor.path.as_str()).copied());
                anchor_location(&note.anchor, Some((start, end)), head_path)
            }
            _ => anchor_location(&note.anchor, None, None),
        };
        let outdated = if status == Status::Outdated {
            "Outdated · "
        } else {
            ""
        };
        let _ = write!(output, "\n## {outdated}{location}\n\n{}\n", note.body);

        let original = anchor_location(&note.original, None, None);
        if original != location || note.original.baseline != baseline || status == Status::Outdated
        {
            let _ = write!(
                output,
                "\nOriginally attached to {original} (baseline {}).\n",
                code(&note.original.baseline)
            );
        }
        if let Some(span) = &note.anchor.span {
            write_excerpt(&mut output, span);
        }
        if note.original != note.anchor && status == Status::Outdated {
            if let Some(span) = &note.original.span {
                output.push_str("\nOriginal excerpt\n");
                write_excerpt(&mut output, span);
            }
        }
    }
    output
}

fn anchor_location(
    anchor: &Anchor,
    lines: Option<(usize, usize)>,
    head_path: Option<&str>,
) -> String {
    let path = code(
        head_path
            .or(anchor.head_path.as_deref())
            .unwrap_or(&anchor.path),
    );
    let Some(span) = &anchor.span else {
        return path;
    };
    let (start, end) = lines.unwrap_or((span.start, span.end));
    let side = span.side.label();
    if start == end {
        format!("{path} · {side} line {start}")
    } else {
        format!("{path} · {side} lines {start}–{end}")
    }
}

fn code(value: &str) -> String {
    let mut escaped = String::new();
    for ch in value.chars() {
        if ch.is_control() || ch == '\\' {
            escaped.extend(ch.escape_default());
        } else {
            escaped.push(ch);
        }
    }
    let delimiter = "`".repeat(backtick_run(&escaped) + 1);
    format!("{delimiter} {escaped} {delimiter}")
}

fn backtick_run(value: &str) -> usize {
    let (max, _) = value.bytes().fold((0, 0), |(max, run), byte| {
        let run = if byte == b'`' { run + 1 } else { 0 };
        (max.max(run), run)
    });
    max
}

fn write_excerpt(output: &mut String, span: &Span) {
    if span.excerpt.is_empty() {
        return;
    }
    let fence = "`".repeat((backtick_run(&span.excerpt) + 1).max(3));
    let _ = write!(
        output,
        "\n{fence}\n{}{}{fence}\n",
        span.excerpt,
        if span.excerpt.ends_with('\n') {
            ""
        } else {
            "\n"
        }
    );
    if span.excerpt_truncated {
        output.push_str("\nExcerpt truncated.\n");
    }
}

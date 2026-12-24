//! Use the terminal's wrap information only after call boundaries, results
//! and picture references have been determined from the original prefixes.

use crate::model::{DocumentLimits, ToolCall};
use crate::reader::common::trim_spaces;
use crate::reader::layout::CODE_MARK;
use crate::reader::program_notices::strip_program_key_hint_suffix;
use crate::reader::{RawBlock, RawBlockContent, TerminalLine, TerminalLines};

const NOTICE: &str = "… [Text shortened. See Terminal.]";

pub(super) fn restore(blocks: &[RawBlock], calls: &mut [ToolCall], source: &TerminalLines) {
    // Reserve all existing prefixes, including later results. The extra text
    // must fit in one text budget shared by the whole group.
    let mut room = DocumentLimits::MAX_TEXT_BYTES;
    for call in &*calls {
        room = room.saturating_sub(call.name.len() + call.argument.len());
        for line in &call.preview {
            room = room.saturating_sub(line.len());
        }
    }

    let mut blocks = blocks.iter().peekable();
    for call in calls {
        if let Some(header) = blocks.next_if(|block| matches!(block.content, RawBlockContent::Tool { .. })) {
            let rows = source_rows(source, header.id, blocks.peek().map(|next| next.id));
            extend(&mut call.argument, rows, Some(&call.name), &mut room);
        }
        let mut results = call.preview.iter_mut();
        while let Some(RawBlock {
            id,
            content: RawBlockContent::Result { plain_lines, .. },
        }) = blocks.peek()
        {
            for (offset, line) in results.by_ref().take(plain_lines.len()).enumerate() {
                let rows = source_rows(source, id.saturating_add(offset as u64), None);
                extend(line, rows, None, &mut room);
            }
            blocks.next();
        }
    }
}

fn source_rows(source: &TerminalLines, id: u64, next: Option<u64>) -> &[TerminalLine] {
    let Some(start) = id.checked_sub(source.base_line).and_then(|n| usize::try_from(n).ok()) else {
        return &[];
    };
    let rows = source.lines.get(start..).unwrap_or_default();
    let count = next
        .and_then(|end| usize::try_from(end.saturating_sub(id)).ok())
        .unwrap_or(rows.len());
    &rows[..count.min(rows.len())]
}

fn extend(text: &mut String, rows: &[TerminalLine], name: Option<&str>, room: &mut usize) {
    if rows.first().and_then(TerminalLine::wrapped_message).is_none() && (name.is_none() || rows.len() < 2) {
        return;
    }
    let copy = if let Some(parts) = name.and_then(|name| joined_argument(rows, name, text)) {
        extend_parts(text, parts.into_iter(), room)
    } else {
        let parts = text.split('\n').zip(rows).map(|(prefix, row)| {
            let head = row.text.trim_end();
            let enclosed = name.is_some_and(|name| {
                head.strip_suffix(')')
                    .unwrap_or(head)
                    .strip_suffix(prefix)
                    .and_then(|start| start.trim_end().strip_suffix('('))
                    .is_some_and(|start| start.ends_with(name))
            });
            Part { row, prefix, enclosed }
        });
        extend_parts(text, parts, room)
    };
    if let Some(copy) = copy {
        *text = copy;
    }
}

struct Part<'a> {
    row: &'a TerminalLine,
    prefix: &'a str,
    enclosed: bool,
}

// The reader joins hard breaks inside Name(...) with a space. Never
// guess at a space in code. All the source prefixes must match in order.
fn joined_argument<'a>(rows: &'a [TerminalLine], name: &str, mut text: &str) -> Option<Vec<Part<'a>>> {
    let line = &rows.first()?.text;
    let body = line.strip_prefix("⏺ ").or_else(|| line.strip_prefix("● "))?;
    let first = trim_spaces(body.strip_prefix(name)?.strip_prefix('(')?);
    if first.len() >= text.len() && !separate_close(rows, 0) {
        return None;
    }
    let mut parts = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let visible = if index == 0 { first } else { trim_spaces(&row.text) };
        if index == 0 && visible.is_empty() && row.wrapped_message().is_none() {
            continue;
        }
        // Only the last ')' closes the call. One in an earlier row is code.
        let whole = text
            .strip_prefix(visible)
            .filter(|rest| rest.starts_with(' ') || separate_close(rows, index));
        let (prefix, rest) = if let Some(rest) = whole {
            (visible, rest)
        } else {
            let prefix = visible.strip_suffix(')').unwrap_or(visible);
            (prefix, text.strip_prefix(prefix)?)
        };
        if prefix.is_empty() {
            return None;
        }
        let last = rest.is_empty();
        // A separate closing row leaves the last ')' in the code.
        let enclosed = last && !separate_close(rows, index);
        parts.push(Part { row, prefix, enclosed });
        if last {
            return Some(parts);
        }
        if prefix.len() < visible.len() {
            return None;
        }
        text = rest.strip_prefix(' ')?;
    }
    None
}

fn separate_close(rows: &[TerminalLine], index: usize) -> bool {
    rows.get(index + 1)
        .is_some_and(|row| row.wrapped_message().is_none() && trim_spaces(&row.text) == ")")
}

fn extend_parts<'a>(text: &str, parts: impl Iterator<Item = Part<'a>>, room: &mut usize) -> Option<String> {
    let mut copy = String::new();
    let mut copied = 0;
    let mut before = 0;
    for Part { row, prefix, enclosed } in parts {
        let end = before + prefix.len();
        before = end + 1;
        let Some((tail, clipped)) = continuation(row, prefix, enclosed) else {
            continue;
        };
        copy.push_str(&text[copied..end]);
        copied = end;
        let clean;
        let tail = if tail.contains(CODE_MARK) {
            clean = super::strip_code_mark(tail);
            clean.as_str()
        } else {
            tail
        };
        if clipped || tail.len() > *room {
            // The marker can replace the end of this prefix, never earlier rows.
            if prefix.len() + *room < NOTICE.len() {
                continue;
            }
            let cut = copy.len() + *room - NOTICE.len();
            if cut < copy.len() {
                copy.truncate(copy.floor_char_boundary(cut));
            } else {
                copy.push_str(&tail[..tail.floor_char_boundary(cut - copy.len())]);
            }
            copy.push_str(NOTICE);
            *room = 0;
        } else {
            copy.push_str(tail);
            *room -= tail.len();
        }
    }
    if copied == 0 {
        return None;
    }
    copy.push_str(&text[copied..]);
    Some(copy)
}

fn continuation<'a>(row: &'a TerminalLine, part: &str, enclosed: bool) -> Option<(&'a str, bool)> {
    let (wrapped, clipped) = row.wrapped_message()?;
    let head = row.text.trim_end();
    let head = if enclosed {
        head.strip_suffix(')').unwrap_or(head)
    } else if !head.ends_with(part) && !wrapped.text.strip_prefix(head)?.trim_end().is_empty() {
        // A hint at the end of the detection prefix can be literal text
        // inside the same command or output line. Match the reader's cut.
        strip_program_key_hint_suffix(head, Some(row))
    } else {
        head
    };
    if part.is_empty() || !head.ends_with(part) {
        return None;
    }
    let tail = wrapped.text.strip_prefix(head)?.trim_end();
    let tail = if enclosed && !clipped {
        tail.strip_suffix(')').unwrap_or(tail)
    } else {
        tail
    };
    Some((tail, clipped))
}

#[cfg(test)]
mod tests {
    use super::{TerminalLine, TerminalLines, joined_argument, source_rows};

    #[test]
    fn joined_argument_stops_at_the_next_block_and_requires_every_prefix() {
        let input = TerminalLines {
            base_line: 21,
            lines: ["⏺ Bash(read", "     first", "     last)"]
                .map(TerminalLine::from_raw)
                .to_vec(),
        };
        let rows = source_rows(&input, 21, None);
        assert!(joined_argument(rows, "Bash", "read first last").is_some());
        assert!(joined_argument(rows, "Bash", "read last").is_none());
        assert!(joined_argument(rows, "Other", "read first last").is_none());
        let before_next = source_rows(&input, 21, Some(23));
        assert!(joined_argument(before_next, "Bash", "read first last").is_none());
    }

    #[test]
    fn a_bracket_at_the_end_of_an_earlier_row_is_part_of_the_argument() {
        let rows = |rows: &[&str]| rows.iter().map(|row| TerminalLine::from_raw(row)).collect::<Vec<_>>();
        let prefixes = |rows: &[TerminalLine], text| {
            joined_argument(rows, "Bash", text).map(|parts| {
                parts
                    .iter()
                    .map(|part| (part.prefix.to_owned(), part.enclosed))
                    .collect::<Vec<_>>()
            })
        };
        let part = |text: &str, enclosed| (text.to_owned(), enclosed);
        let two = rows(&["● Bash(cd $(pwd)", "      cargo test $(names))"]);
        assert_eq!(
            prefixes(&two, "cd $(pwd) cargo test $(names)"),
            Some(vec![part("cd $(pwd)", false), part("cargo test $(names)", true)])
        );
        assert_eq!(prefixes(&two, "cd $(pwd cargo test $(names)"), None);
        let close = rows(&["● Bash((cd beds", "      ls)", "      )"]);
        assert_eq!(
            prefixes(&close, "(cd beds ls)"),
            Some(vec![part("(cd beds", false), part("ls)", false)])
        );
    }
}

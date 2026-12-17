//! Use the terminal's wrap information only after call boundaries, results
//! and picture references have been determined from the original prefixes.

use crate::model::{DocumentLimits, ToolCall};
use crate::reader::layout::CODE_MARK;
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
            extend(&mut call.argument, source, header.id, Some(&call.name), &mut room);
        }
        let mut results = call.preview.iter_mut();
        while let Some(RawBlock {
            id,
            content: RawBlockContent::Result { plain_lines, .. },
        }) = blocks.peek()
        {
            for (offset, line) in results.by_ref().take(plain_lines.len()).enumerate() {
                extend(line, source, id.saturating_add(offset as u64), None, &mut room);
            }
            blocks.next();
        }
    }
}

fn extend(text: &mut String, source: &TerminalLines, id: u64, name: Option<&str>, room: &mut usize) {
    let Some(start) = id.checked_sub(source.base_line).and_then(|n| usize::try_from(n).ok()) else {
        return;
    };
    let Some(rows) = source.lines.get(start..) else {
        return;
    };
    if name.is_none() && rows.first().and_then(TerminalLine::wrapped_message).is_none() {
        return;
    }
    let mut copy = String::new();
    let mut copied = 0;
    let mut before = 0;
    for (part, row) in text.split('\n').zip(rows) {
        let end = before + part.len();
        before = end + 1;
        let Some((tail, clipped)) = continuation(row, part, name) else {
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
            if part.len() + *room < NOTICE.len() {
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
    if copied != 0 {
        copy.push_str(&text[copied..]);
        *text = copy;
    }
}

fn continuation<'a>(row: &'a TerminalLine, part: &str, name: Option<&str>) -> Option<(&'a str, bool)> {
    let (wrapped, clipped) = row.wrapped_message()?;
    let head = row.text.trim_end();
    let enclosed = name.is_some_and(|name| {
        head.strip_suffix(')')
            .unwrap_or(head)
            .strip_suffix(part)
            .and_then(|start| start.trim_end().strip_suffix('('))
            .is_some_and(|start| start.ends_with(name))
    });
    let head = if enclosed {
        head.strip_suffix(')').unwrap_or(head)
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

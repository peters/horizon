//! The fixed columns of an Agy reply (CONV-171, CONV-172).
//!
//! Agy sets each part of a reply in its own column. Prose, headings and the
//! first list level stand two columns in. Each deeper list level adds four
//! columns, and a wrapped row of an item stays in the column of its marker.
//! All other rows from column four are code or a diff. Thus the column proves
//! code, and the colors are not necessary.

use std::ops::Range;

use crate::model::AgentKind;
use crate::reader::common::trim_spaces;
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine};
use crate::reader::layout::CODE_MARK;
use crate::reader::live_status::parse_line_format_live_status;
use crate::reader::wrap::{ItemMarker, item_marker};

use super::agy_rows::{is_agy_person_start, is_number};
use super::is_timed_progress_chrome;

const CODE_COLUMN: usize = 4;
const LIST_STEP: usize = 4;
/// Code in a list item stands this number of columns after the marker.
const CODE_STEP: usize = 2;
/// Agy draws a Markdown rule in a reply with six glyphs at column two. A
/// table rule has the column of its table and a longer line.
const REPLY_RULE: &str = "  ──────";
/// The title of `/compact` without the rule on both sides, which is as wide as
/// the terminal and is no proof of the width of the text.
pub(super) const COMPACTION_ROW: &str = "── Conversation compacted ──";
const INTERRUPT_NOTICE: &str = "⎿  Interrupted · What should Antigravity CLI do instead?";

/// Clear the rows that tell about the work, and mark the code rows.
pub(super) fn prepare(plain: &mut [String], lines: &[TerminalLine]) {
    clear_status_rows(plain, lines);
    for block in code_blocks(plain) {
        mark(&mut plain[block]);
    }
}

fn clear_status_rows(plain: &mut [String], lines: &[TerminalLine]) {
    let mut in_person = false;
    for idx in 0..plain.len() {
        if is_closed_screen(plain, idx) {
            plain[idx..=idx + 1].iter_mut().for_each(String::clear);
        }
        if is_loose_interrupt(plain, idx) {
            plain[idx].clear();
        }
        in_person = is_agy_person_start(&plain[idx])
            || (in_person && !plain[idx].is_empty() && !plain[idx].starts_with(['●', '○', '⏺']));
        if in_person {
            continue;
        }
        if is_thought_preview(plain, lines, idx)
            || is_action_count(&plain[idx])
            || is_artifact_count(&plain[idx])
            || is_compaction_count(&plain[idx])
            || is_reply_rule(plain, idx)
        {
            plain[idx].clear();
        } else if is_compaction_title(&plain[idx]) {
            COMPACTION_ROW.clone_into(&mut plain[idx]);
        }
    }
}

/// `> /model` with `⎿  Exited /model command` below it: the person opened a
/// screen of the program and closed it, and sent nothing.
fn is_closed_screen(plain: &[String], idx: usize) -> bool {
    let command = plain[idx].strip_prefix("> ").filter(|text| text.starts_with('/'));
    let result = plain
        .get(idx + 1)
        .and_then(|row| row.trim_start().strip_prefix("⎿  Exited "))
        .and_then(|row| row.strip_suffix(" command"));
    command.is_some() && command == result
}

/// The stop notice below a thought or a prompt. Below a tool it is the result
/// of that tool.
fn is_loose_interrupt(plain: &[String], idx: usize) -> bool {
    plain[idx].trim_start() == INTERRUPT_NOTICE
        && !plain[..idx]
            .iter()
            .rev()
            .take_while(|row| !row.is_empty())
            .any(|row| row.starts_with(['●', '○', '⏺']))
}

/// Agy cuts its last thought to one row below the time of the thought, in the
/// same muted color.
fn is_thought_preview(plain: &[String], lines: &[TerminalLine], idx: usize) -> bool {
    let row = &plain[idx];
    let Some(above) = idx.checked_sub(1).and_then(|above| plain.get(above)) else {
        return false;
    };
    indent(row) == 2
        && is_timed_progress_chrome(trim_spaces(above))
        && plain
            .get(idx + 1)
            .is_none_or(|below| below.is_empty() || parse_line_format_live_status(AgentKind::Agy, below).is_some())
        && (row.ends_with("...")
            || single_color(&lines[idx]).is_some_and(|color| single_color(&lines[idx - 1]) == Some(color)))
}

/// The level of a heading. Agy paints the title without its marker: bold with a
/// space at each end for level one, bold and underlined for level two, and only
/// bold for the others.
pub(super) fn heading_level(line: &TerminalLine) -> Option<u8> {
    let text = line.text.trim_end();
    if indent(text) < 2 || indent(text) > 3 {
        return None;
    }
    let mut title = line.runs.iter().filter(|run| {
        line.text
            .get(run.start..run.end)
            .is_some_and(|text| !text.trim().is_empty())
    });
    let attributes = title.next()?.attributes;
    if !attributes.contains(CellAttributes::BOLD) {
        return None;
    }
    if attributes.contains(CellAttributes::UNDERLINE) {
        return (indent(text) == 2).then_some(2);
    }
    Some(if indent(text) == 3 { 1 } else { 3 })
}

/// The color of a row that has one color, and not the color of a reply.
fn single_color(line: &TerminalLine) -> Option<TerminalColor> {
    let mut colors = line
        .runs
        .iter()
        .filter(|run| {
            line.text
                .get(run.start..run.end)
                .is_some_and(|text| !text.trim().is_empty())
        })
        .map(|run| run.fg);
    let first = colors.next()?;
    (first != TerminalColor::DefaultForeground && colors.all(|color| color == first)).then_some(first)
}

/// `… 3 more actions (2 reads, 1 command) …` between two tool rows.
fn is_action_count(row: &str) -> bool {
    row.strip_prefix("… ")
        .and_then(|rest| rest.strip_suffix(" …"))
        .and_then(|rest| rest.split_once(" more action"))
        .is_some_and(|(count, _)| is_number(count))
}

/// `1 artifact · /artifact to review` at the right edge above the composer.
fn is_artifact_count(row: &str) -> bool {
    let text = trim_spaces(row);
    indent(row) >= CODE_COLUMN
        && text
            .split_once(' ')
            .is_some_and(|(count, rest)| is_number(count) && rest.starts_with("artifact"))
        && text.ends_with(" · /artifact to review")
}

/// The title in a rule after `/compact`.
fn is_compaction_title(row: &str) -> bool {
    row.starts_with("──") && row.ends_with("──") && row.trim_matches('─') == " Conversation compacted "
}

/// The centered count below that title.
fn is_compaction_count(row: &str) -> bool {
    row.contains(" steps summarized · context ") && trim_spaces(row).starts_with(|ch: char| ch.is_ascii_digit())
}

/// A rule of the reply separates two parts. A one-column table has its header
/// one column deeper than the rule. A row with cells above the rule is the last
/// row of its table.
fn is_reply_rule(plain: &[String], idx: usize) -> bool {
    plain[idx] == REPLY_RULE
        && idx
            .checked_sub(1)
            .is_none_or(|above| indent(&plain[above]) != 3 || plain[above].contains('│'))
}

/// What the rows above a row are.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Above {
    /// Prose, or the start of the window.
    Prose,
    /// The rows of a person, a tool, a table or the banner, up to a blank row.
    Other,
    /// A list item with its marker in this column.
    Item(usize),
}

/// The blocks from the code column that are not list items. A block stands
/// below a blank row, or directly below an item in the code column of that
/// item. A blank row in a block ends it only when the row below it leaves the
/// block.
fn code_blocks(plain: &[String]) -> Vec<Range<usize>> {
    let mut blocks = Vec::new();
    let mut above = Above::Prose;
    let mut touches = false;
    let mut idx = 0;
    while idx < plain.len() {
        let row = &plain[idx];
        if row.is_empty() {
            touches = false;
            if above == Above::Other {
                above = Above::Prose;
            }
            idx += 1;
            continue;
        }
        let column = indent(row);
        let marker = item_marker(&row[column..]);
        above = match above {
            Above::Other => above,
            _ if starts_other(plain, idx) => Above::Other,
            _ if marker.is_some() && column == 2 => Above::Item(column),
            _ if matches!(marker, Some(ItemMarker::Bullet | ItemMarker::Task)) && column % LIST_STEP == 2 => {
                Above::Item(column)
            }
            Above::Item(parent) if marker.is_some() && column <= parent + LIST_STEP && column % LIST_STEP == 2 => {
                Above::Item(column)
            }
            Above::Item(parent) if column == parent && (touches || column >= CODE_COLUMN) => above,
            _ if column < CODE_COLUMN => Above::Prose,
            Above::Prose if touches => above,
            Above::Item(parent) if touches && column != parent + CODE_STEP => above,
            _ => {
                let edge = match above {
                    Above::Item(parent) if touches => parent + CODE_STEP,
                    _ => CODE_COLUMN,
                };
                let end = block_end(plain, idx, edge);
                blocks.push(idx..end);
                touches = false;
                idx = end;
                continue;
            }
        };
        touches = true;
        idx += 1;
    }
    blocks
}

/// A row of another owner: a prompt, a tool, a table or the banner.
fn starts_other(plain: &[String], idx: usize) -> bool {
    let row = &plain[idx];
    let is_table = |row: &str| row.contains('│');
    let has_rule_below = plain[idx + 1..]
        .iter()
        .take_while(|row| !row.is_empty())
        .find(|row| !is_table(row))
        .is_some_and(|row| row.contains('┼'));
    is_agy_person_start(row)
        || row.starts_with(['●', '○', '⏺'])
        || row.trim_start().starts_with('⎿')
        || row.trim_start().starts_with("└ ")
        || row.trim_start().starts_with(['▀', '▄'])
        || (is_table(row) && has_rule_below)
}

fn block_end(plain: &[String], start: usize, edge: usize) -> usize {
    let mut end = start + 1;
    for (offset, row) in plain[start + 1..].iter().enumerate() {
        if row.is_empty() {
            continue;
        }
        if indent(row) < edge {
            break;
        }
        end = start + offset + 2;
    }
    end
}

/// Mark the rows and keep the indentation relative to the block.
fn mark(rows: &mut [String]) {
    let base = rows
        .iter()
        .filter(|row| !row.is_empty())
        .map(|row| indent(row))
        .min()
        .unwrap_or(CODE_COLUMN);
    for row in rows {
        if row.is_empty() {
            *row = " ".repeat(base);
        }
        row.insert(base, CODE_MARK);
    }
}

fn indent(row: &str) -> usize {
    row.bytes().take_while(|&byte| byte == b' ').count()
}

//! Rows that end inside a word.
//!
//! Codex can end a row after a slash or a hyphen: a path or a word such as
//! `well-kept` continues on the next row. The two parts have no space between
//! them, but a row that ends at a space has the same signs. The styles of the
//! two parts tell the difference where the text has styles.

use super::input::{StyleRun, TerminalLine};
use super::raw::RawParagraph;
use super::wrap::WrapInfo;

/// Mark each continuation of a word in the rows that the program wrapped.
pub(super) fn mark(wrap: &mut WrapInfo, lines: &[TerminalLine]) {
    for (idx, rows) in lines.windows(2).enumerate() {
        if wrap.is_wrapped(idx + 1) && is_split(&rows[0].text, &rows[1].text) && has_one_style(&rows[0], &rows[1]) {
            wrap.mark_split_word(idx + 1);
        }
    }
}

/// Append the next row of a table cell. `splits_words` is true for a program
/// that can end a row inside a word.
pub(super) fn append_cell_row(cell: &mut RawParagraph, row: RawParagraph, splits_words: bool) {
    let separator = if cell.text.is_empty() || (splits_words && is_split(&cell.text, &row.text)) {
        ""
    } else {
        " "
    };
    cell.append(row, separator);
}

/// No row starts with a digit after a slash, thus a digit there shows that a
/// space was between the rows.
pub(super) fn is_split(above: &str, below: &str) -> bool {
    let Some(next) = below.trim_start().chars().next() else {
        return false;
    };
    let mut end = above.trim_end().chars().rev();
    match end.next() {
        Some('/') => next.is_alphabetic() && end.next().is_some_and(|ch| !ch.is_whitespace()),
        Some('-') => next.is_alphanumeric() && end.next().is_some_and(char::is_alphanumeric),
        _ => false,
    }
}

fn has_one_style(above: &TerminalLine, below: &TerminalLine) -> bool {
    let is_visible = |line: &TerminalLine, run: &StyleRun| {
        line.text
            .get(run.start..run.end)
            .is_some_and(|text| !text.trim().is_empty())
    };
    let last = above.runs.iter().rev().find(|run| is_visible(above, run));
    let first = below.runs.iter().find(|run| is_visible(below, run));
    match (last, first) {
        (Some(last), Some(first)) => {
            (last.fg, last.attributes, &last.link_uri) == (first.fg, first.attributes, &first.link_uri)
        }
        (None, None) => true,
        _ => false,
    }
}

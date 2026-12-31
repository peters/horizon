//! A table with one rule below its heading and no outer border (CONV-175).
//!
//! No rule separates its records, so the cells must prove that a row
//! continues the record above it.

use super::{TableRow, is_junction_glyph};
use crate::reader::common::trim_spaces;
use crate::reader::raw::RawParagraph;
use crate::reader::wrap::{first_word_display_width, str_display_width};

/// A cell keeps one free column on each side.
const CELL_PADDING: usize = 2;

/// The display width of each column.
pub(super) fn column_widths(rule: &str) -> Vec<usize> {
    trim_spaces(rule)
        .split(is_junction_glyph)
        .map(str_display_width)
        .collect()
}

/// A continued row of a two-column table can have its only separator at the
/// start of its text, in the column of the first junction.
pub(super) fn has_blank_first_cell(row: &str, rule: &str) -> bool {
    let separator = row.chars().take_while(|&ch| ch == ' ').count();
    matches!(row.chars().nth(separator), Some('│' | '┃')) && rule.chars().position(is_junction_glyph) == Some(separator)
}

/// Join each row that continues a record to the first row of that record.
pub(super) fn merge_continued_rows(rows: &mut [TableRow], widths: &[usize]) {
    let mut record: Option<usize> = None;
    let mut above: Vec<String> = Vec::new();
    for idx in 0..rows.len() {
        let Some(cells) = rows[idx].as_ref() else {
            record = None;
            continue;
        };
        let texts: Vec<String> = cells.iter().map(|cell| cell.text.clone()).collect();
        match record {
            Some(first) if continues(&above, &texts, widths) => {
                let row = rows[idx].take().unwrap_or_default();
                if let Some(target) = rows[first].as_mut() {
                    join_cells(target, row, &above, widths);
                }
            }
            _ => record = Some(idx),
        }
        above = texts;
    }
}

/// Each filled cell of a continued row has a first word that does not fit on
/// the row above. A row that fills all columns must also start in the middle
/// of a sentence, because a column of short words has the same widths.
fn continues(above: &[String], cells: &[String], widths: &[usize]) -> bool {
    let does_not_fit = |column: usize, cell: &String| {
        let Some(above) = above.get(column).filter(|above| !above.is_empty()) else {
            return false;
        };
        let free = widths.get(column).map_or(0, |width| width.saturating_sub(CELL_PADDING));
        str_display_width(above) + 1 + first_word_display_width(cell) > free
    };
    cells.len() == above.len()
        && cells.iter().any(|cell| !cell.is_empty())
        && cells
            .iter()
            .enumerate()
            .all(|(column, cell)| cell.is_empty() || does_not_fit(column, cell))
        && (cells.iter().any(String::is_empty)
            || cells
                .first()
                .is_some_and(|cell| !cell.starts_with(|ch: char| ch.is_uppercase() || ch.is_ascii_digit())))
}

fn join_cells(target: &mut [RawParagraph], row: Vec<RawParagraph>, above: &[String], widths: &[usize]) {
    for (column, cell) in row.into_iter().enumerate() {
        if cell.text.is_empty() {
            continue;
        }
        let Some(joined) = target.get_mut(column) else {
            continue;
        };
        let free = widths.get(column).map_or(0, |width| width.saturating_sub(CELL_PADDING));
        if joined.text.is_empty() {
            joined.append(cell, "");
        } else if breaks_path(&above[column], free) || breaks_compound(&above[column], &cell.text) {
            joined.append_split(cell);
        } else {
            joined.append_wrapped(cell);
        }
    }
}

/// A path or name that is wider than its column goes on without a space.
fn breaks_path(above: &str, free: usize) -> bool {
    str_display_width(above) >= free && !above.contains(' ') && above.contains(['/', '\\', '_'])
}

/// A word that breaks after its hyphen (`empty-` and `list`) stays one word.
/// The hyphen of `pre- and post-` belongs to a word that comes later.
fn breaks_compound(above: &str, below: &str) -> bool {
    let word = below.split(' ').next().unwrap_or_default();
    above
        .strip_suffix('-')
        .is_some_and(|text| text.ends_with(char::is_alphanumeric))
        && word.starts_with(char::is_alphanumeric)
        && !["and", "or", "og", "eller"].contains(&word)
}

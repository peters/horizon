//! A box with outer borders, one inner rule and one record (CONV-156).
//!
//! Claude Code draws a rule between two records. A box with one inner rule can
//! thus hold one record with wrapped cells. A box that a tool or a person drew
//! can hold many records below one rule, so the cells must prove the wrap:
//!
//! - The header text is in the center of its column.
//! - The rows of each cell are adjacent and in the vertical center.
//! - One or more cells have fewer rows than the record.
//! - The first word of each next row had no space on the row above.

use super::is_table_rule;
use crate::reader::common::trim_spaces;
use crate::reader::wrap::{first_word_display_width, str_display_width};

/// `lines` are the rows of one box.
pub(super) fn is_one_record(lines: &[String]) -> bool {
    let Some((top, rest)) = lines.split_first() else {
        return false;
    };
    let Some(top) = trim_spaces(top).strip_prefix('┌') else {
        return false;
    };
    let widths: Vec<usize> = top
        .trim_end_matches('┐')
        .split('┬')
        .map(|rule| rule.chars().count().saturating_sub(2))
        .collect();
    let mut parts = rest.split(|line| is_table_rule(line));
    let (Some(header), Some(record)) = (parts.next(), parts.next()) else {
        return false;
    };
    // The part below the bottom border is empty.
    if parts.any(|part| !part.is_empty()) {
        return false;
    }
    let (Some(header), Some(record)) = (Part::new(header, &widths), Part::new(record, &widths)) else {
        return false;
    };
    header.has_centered_text() && header.is_wrapped() && record.is_wrapped() && (header.is_short || record.is_short)
}

/// The rows between two rules.
struct Part<'a> {
    /// The cells of each column, from the top to the bottom.
    columns: Vec<Vec<&'a str>>,
    widths: &'a [usize],
    /// A cell has fewer rows than the part.
    is_short: bool,
}

impl<'a> Part<'a> {
    fn new(rows: &'a [String], widths: &'a [usize]) -> Option<Self> {
        if rows.is_empty() {
            return None;
        }
        let mut columns = vec![Vec::with_capacity(rows.len()); widths.len()];
        for row in rows {
            let inner = trim_spaces(row).strip_prefix('│')?.strip_suffix('│')?;
            let mut cells = inner.split('│');
            for column in &mut columns {
                column.push(cells.next()?);
            }
            if cells.next().is_some() {
                return None;
            }
        }
        let is_short = rows.len() > 1 && columns.iter().flatten().any(|cell| trim_spaces(cell).is_empty());
        Some(Self {
            columns,
            widths,
            is_short,
        })
    }

    /// Some cell must have space at its two sides. Otherwise the position of
    /// the text proves nothing.
    fn has_centered_text(&self) -> bool {
        let mut has_space = false;
        self.columns.iter().flatten().all(|cell| {
            let left = cell.len() - cell.trim_start_matches(' ').len();
            let right = cell.len() - cell.trim_end_matches(' ').len();
            has_space |= left > 1 && right > 1;
            left.abs_diff(right) <= 1 || left == cell.len()
        }) && has_space
    }

    fn is_wrapped(&self) -> bool {
        self.columns.iter().zip(self.widths).all(|(cells, &width)| {
            let Some(first) = cells.iter().position(|cell| !trim_spaces(cell).is_empty()) else {
                return true;
            };
            let text = cells[first..].iter().map(|cell| trim_spaces(cell));
            let filled: Vec<&str> = text.take_while(|cell| !cell.is_empty()).collect();
            let has_gap = cells[first + filled.len()..]
                .iter()
                .any(|cell| !trim_spaces(cell).is_empty());
            !has_gap
                && first == (cells.len() - filled.len()) / 2
                && filled
                    .windows(2)
                    .all(|pair| str_display_width(pair[0]) + 1 + first_word_display_width(pair[1]) > width)
        })
    }
}

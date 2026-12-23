//! The number of a list item that arrives before its text.
//!
//! A program can draw `1`, then `10.`, then the text of item 10. Without the
//! list above it, such a row looks like a paragraph for one step. The gap below
//! the list then comes and goes, and the text at the end of the view moves.

use crate::model::DocumentLimits;

use super::{ClassifiedLine, ListKind};

/// The last number of each open level of a list.
#[derive(Default)]
pub(super) struct ListNumbers {
    levels: [Option<u64>; DocumentLimits::MAX_NESTING_DEPTH],
}

impl ListNumbers {
    pub(super) fn note(&mut self, level: usize, kind: ListKind) {
        self.levels[level..].fill(None);
        if let ListKind::Ordered(number) = kind {
            self.levels[level] = Some(number);
        }
    }

    /// The item that `row` starts, when `row` holds the first digits of the
    /// number that comes next in a list with its numbers at the same column.
    /// `columns` are the columns of the open levels.
    pub(super) fn starts_next(
        &self,
        row: &str,
        column: usize,
        columns: &[usize],
        end: usize,
    ) -> Option<ClassifiedLine> {
        let digits = row.strip_suffix('.').unwrap_or(row);
        let is_complete = digits.len() < row.len();
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let level = columns.iter().rposition(|&open| open == column)?;
        let next = self.levels.get(level).copied().flatten()?.checked_add(1)?;
        let number = next.to_string();
        let is_next = if is_complete {
            number == digits
        } else {
            number.starts_with(digits)
        };
        is_next.then_some(ClassifiedLine::ListItem {
            indent: column,
            kind: ListKind::Ordered(next),
            checked: None,
            body_start: end,
            body_end: end,
        })
    }
}

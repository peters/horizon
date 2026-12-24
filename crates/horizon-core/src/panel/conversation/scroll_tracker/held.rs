//! Check of the cached history rows after a time without snapshots.
//!
//! A snapshot finds the newest cached row again by its address and its hash, and then uses the
//! rows above it without a look at them. That is safe while a snapshot comes each fraction of a
//! second. In a longer time the terminal can write its complete row storage again. Then the
//! same address can have another row with the same hash, for example a blank one, and the rows
//! above it are other rows.

use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Term, TermMode};

use super::super::extract::{CONVERSATION_MAX_CELLS_PER_LINE, conversation_lock_row_budget};
use super::super::grid_copy::{FlatRowBuffer, GridRowReader, row_is_wrapped, trimmed_row_end};
use super::{CachedRow, ConversationScrollTracker};
use crate::terminal::row_ptr_token;

/// A row of the terminal, for the time between two lock holds.
#[derive(Clone, Copy)]
struct Place {
    /// Distance from the screen. New output can only move the row farther away.
    distance: usize,
    /// Address of the row. `None` for the row that is at `distance` now.
    address: Option<usize>,
}

/// Rows copied under one lock hold.
struct Slice {
    rows: FlatRowBuffer,
    /// The oldest row of the slice.
    last: Place,
    reached_top: bool,
}

impl ConversationScrollTracker {
    /// Whether the next snapshot can use this tracker: each cached row that it would use is
    /// equal to the row in the terminal.
    ///
    /// Compares newest first. Each lock hold reads at most [`conversation_lock_row_budget`] rows.
    pub(crate) fn matches_terminal<T>(&self, term: &FairMutex<Term<T>>) -> bool {
        let Some((mut unchecked, mut place)) = self.rows_to_check(&term.lock()) else {
            return false;
        };
        while unchecked > 0 {
            let slice = copy_slice(&term.lock(), place, unchecked);
            let Some(slice) = slice else {
                return false;
            };
            let live = slice.rows.into_rows_chronological();
            let cached = self.cached_history.range(unchecked - live.len()..unchecked);
            if !cached.zip(&live).all(|(cached, live)| cached.has_content_of(live)) {
                return false;
            }
            if slice.reached_top || live.len() == unchecked {
                return true;
            }
            if live.len() < 2 {
                return false;
            }
            // The next slice starts with the oldest row of this one, to find its place again.
            unchecked -= live.len() - 1;
            place = slice.last;
        }
        true
    }

    /// The number of cached rows, oldest first, that the next snapshot would use, and the place
    /// of the newest of them. `None` when the terminal lost the rows. The cases are those of
    /// `copy_bounded_grid`.
    fn rows_to_check<T>(&self, term: &Term<T>) -> Option<(usize, Place)> {
        let grid = term.grid();
        let hist = grid.history_size();
        let cached = self.cached_history.len();
        let newest = Place {
            distance: 1,
            address: None,
        };
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        // Another width: the snapshot copies all rows again.
        if cached == 0 || grid.columns() != self.prev_cols {
            return Some((0, newest));
        }
        if hist < self.prev_history_size {
            // A taller window takes the newest history rows back to the screen.
            let pulled = self.prev_history_size - hist;
            let rows_added = grid.screen_lines().saturating_sub(self.prev_rows);
            return (pulled <= rows_added).then(|| (cached.saturating_sub(pulled), newest));
        }
        let (address, _) = self.row_anchor?;
        let anchor = Place {
            distance: hist - self.prev_history_size + 1,
            address: Some(address),
        };
        Some((cached, anchor))
    }
}

impl CachedRow {
    fn has_content_of(&self, other: &Self) -> bool {
        self.text == other.text && self.runs == other.runs && self.links == other.links && self.wrapped == other.wrapped
    }
}

/// Copy at most `count` rows from `place` to the top. `None` when the row is not there.
fn copy_slice<T>(term: &Term<T>, place: Place, count: usize) -> Option<Slice> {
    let grid = term.grid();
    let (grid_cols, hist) = (grid.columns(), grid.history_size());
    let cols = grid_cols.min(CONVERSATION_MAX_CELLS_PER_LINE);
    let mut reader = GridRowReader::new(grid, hist, conversation_lock_row_budget(cols));
    let mut distance = place.distance;
    let mut next = reader.read_history_row(distance);
    while let (Some(row), Some(address)) = (next, place.address)
        && row_ptr_token(row, cols) != address
    {
        distance += 1;
        next = reader.read_history_row(distance);
    }

    let mut rows = FlatRowBuffer::with_capacity(count.min(reader.remaining() + 1), cols);
    let mut copied = 0;
    let mut last = None;
    while let Some(row) = next {
        let wrapped = row_is_wrapped(row, grid_cols);
        let end = if wrapped { cols } else { trimmed_row_end(row, cols) };
        rows.push_row(row, end, wrapped);
        last = Some(Place {
            distance,
            address: Some(row_ptr_token(row, cols)),
        });
        copied += 1;
        if copied == count {
            break;
        }
        distance += 1;
        next = reader.read_history_row(distance);
    }
    last.map(|last| Slice {
        rows,
        last,
        reached_top: last.distance == hist,
    })
}

#[cfg(test)]
mod tests;

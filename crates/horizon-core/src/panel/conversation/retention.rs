//! Evidence that the terminal still keeps the beginning of a conversation.

use alacritty_terminal::grid::{Dimensions as _, Grid, Row};
use alacritty_terminal::term::{TermMode, cell::Cell};

use super::extract::{CONVERSATION_MAX_CELLS_PER_LINE, GridSnapshot, conversation_lock_row_budget};
use super::grid_copy::{self, GridRowReader, RawGridCopy, copy_bounded_grid, row_is_wrapped, trimmed_row_end};
use super::scroll_tracker::{ConversationScrollTracker, row_content_hash};
use crate::terminal::{Terminal, row_ptr_token};

#[derive(Clone, Copy, PartialEq, Eq)]
struct RowStamp {
    identity: usize,
    content: u64,
}

impl RowStamp {
    fn new(row: &Row<Cell>, cols: usize) -> Self {
        Self::from_prefix(row, cols, cols.min(CONVERSATION_MAX_CELLS_PER_LINE))
    }

    fn from_prefix(row: &Row<Cell>, cols: usize, end: usize) -> Self {
        Self {
            identity: row_ptr_token(row, cols),
            content: row_content_hash(row, end, cols),
        }
    }
}

/// A terminal clear can leave its screen at the beginning of the new history.
/// These stamps never become transcript text or a session boundary.
#[derive(Default)]
pub(super) struct Screen {
    rows: Vec<RowStamp>,
    lines: u64,
}

impl Screen {
    fn reset(&mut self) {
        self.rows.clear();
        self.lines = 0;
    }

    /// Called only for rows already being read, bottom first. Ignore blank
    /// padding and keep the logical line count across wraps.
    pub(super) fn push_reversed(&mut self, row: &Row<Cell>, cols: usize, end: usize, wrapped: bool) {
        if self.rows.is_empty() && !wrapped && end == 0 {
            return;
        }
        self.rows.push(RowStamp::from_prefix(row, cols, end));
        self.lines += u64::from(!wrapped);
    }

    fn locate_break(&self, reader: &mut GridRowReader<'_>, hist: usize, height: usize, cols: usize) -> ScreenMatch {
        if self.rows.is_empty() || self.rows.len() > hist.saturating_add(height) {
            return ScreenMatch::Missing;
        }
        let mut row_at = |index: usize| {
            if index < hist {
                reader.read_history_row(hist - index)
            } else {
                reader.read_screen_row(index - hist)
            }
        };
        for (index, stamp) in self.rows.iter().rev().enumerate() {
            let Some(row) = row_at(index) else {
                return ScreenMatch::Missing;
            };
            if (index + 1 == self.rows.len() && row_is_wrapped(row, cols)) || RowStamp::new(row, cols) != *stamp {
                return ScreenMatch::Missing;
            }
        }
        // Only a new block at the first nonblank line can follow this
        // break. Never move a break inside a message to the next block.
        for (line, index) in (self.lines..).zip(self.rows.len()..hist.saturating_add(height)) {
            if index - self.rows.len() >= height {
                return ScreenMatch::Missing;
            }
            let Some(row) = row_at(index) else {
                return ScreenMatch::Missing;
            };
            if row_is_wrapped(row, cols) || trimmed_row_end(row, cols) > 0 {
                return ScreenMatch::Found(line);
            }
        }
        ScreenMatch::AwaitingOutput
    }
}

enum ScreenMatch {
    Missing,
    AwaitingOutput,
    Found(u64),
}

struct ScreenBreak {
    lines: u64,
    after_request: u64,
}

/// A full-window restart can hide both a clear and an ordinary burst. Check
/// a fixed history row independently of the tracker's restarted coordinates.
#[derive(Default)]
pub(super) struct HistoryRetention {
    checked_generation: Option<u64>,
    rows_dropped: bool,
    unverified_start: bool,
    reference: Option<RowStamp>,
    initial_offset: usize,
    columns: usize,
    screen: Screen,
    pending_clear: bool,
    screen_break: Option<ScreenBreak>,
}

impl HistoryRetention {
    /// A hidden or throttled panel still needs to notice loss of history.
    pub(super) fn observe(&mut self, terminal: &Terminal, last_request: u64) {
        let generation = terminal.content_generation();
        if self.checked_generation == Some(generation) {
            return;
        }
        self.with_reader(
            terminal,
            generation,
            last_request,
            false,
            grid_copy::capture_screen_only,
        );
    }

    /// Check retention and copy the tail with a single lock and row budget.
    pub(super) fn snapshot(
        &mut self,
        terminal: &Terminal,
        generation: u64,
        last_request: u64,
        tracker: &mut ConversationScrollTracker,
    ) -> GridSnapshot {
        let raw = self
            .with_reader(
                terminal,
                generation,
                last_request,
                !tracker.is_initialized(),
                |reader| copy_bounded_grid(reader, tracker),
            )
            .unwrap_or_else(RawGridCopy::alternate_screen);
        if self.initial_offset != 0 && raw.hist > 0 {
            self.reference = raw
                .new_row_anchor
                .map(|(identity, content)| RowStamp { identity, content });
            self.unverified_start |= self.reference.is_none();
        }
        tracker
            .finish_snapshot(raw)
            .with_replay_start(terminal.replay_start)
            .with_clear_mark(&terminal.clear_mark)
    }

    fn with_reader<R>(
        &mut self,
        terminal: &Terminal,
        generation: u64,
        last_request: u64,
        first_tail: bool,
        read: impl FnOnce(GridRowReader<'_>) -> R,
    ) -> Option<R> {
        self.checked_generation = Some(generation);
        self.unverified_start |= terminal.replay_start.at_limit();
        if terminal.is_synced_mirror_alt_screen() {
            return None;
        }
        terminal.with_term_lock(|term| {
            if term.mode().contains(TermMode::ALT_SCREEN) {
                return None;
            }
            let grid = term.grid();
            let height = grid.screen_lines();
            let cols = grid.columns().min(CONVERSATION_MAX_CELLS_PER_LINE);
            let budget = conversation_lock_row_budget(cols);
            let mut reader = GridRowReader::new(grid, grid.history_size(), budget);
            // The first tail already stamps its newest history row. When the
            // copy would fill the budget, keep that row at its fixed offset
            // from the top until the next sample. An extra probe here could
            // move the tail into the middle of a message.
            if first_tail
                && self.reference.is_none()
                && !self.pending_clear
                && height.saturating_add(2) < budget
                && grid.history_size().saturating_add(height) >= budget
            {
                self.record_scrollback(grid.history_size(), terminal.scrollback_limit());
                self.initial_offset = grid.history_size().saturating_sub(1);
                self.columns = grid.columns();
            } else {
                reader.before_tail_copy(|reader| {
                    self.observe_grid(grid, reader, terminal.scrollback_limit(), last_request);
                });
            }
            let record = !self.pending_clear
                && grid.history_size() > 0
                && height <= reader.remaining()
                && grid.columns() == cols;
            if !self.pending_clear {
                self.screen.reset();
            }
            if record {
                reader.track_screen(&mut self.screen);
            }
            Some(read(reader))
        })
    }

    fn observe_grid(&mut self, grid: &Grid<Cell>, reader: &mut GridRowReader<'_>, limit: usize, last_request: u64) {
        let hist = grid.history_size();
        let cols = grid.columns();
        self.record_scrollback(hist, limit);
        let offset = std::mem::take(&mut self.initial_offset);
        let probes = 1 + usize::from(offset > 0 && hist > 0);
        if reader.remaining() < probes && (hist > 0 || self.reference.is_some()) {
            self.unverified_start = true;
            self.pending_clear = false;
            self.screen_break = None;
            self.reference = None;
            return;
        }
        let oldest = reader.read_history_row(hist).map(|row| RowStamp::new(row, cols));

        // Clearing and reprinting the same text can recycle the tail
        // anchor. The former screen cannot also be row zero in a history
        // that still keeps its original prefix.
        let screen_at_top = offset > 0 && oldest.is_some_and(|row| self.screen.rows.last() == Some(&row));
        let lost = screen_at_top
            || self.reference.is_some_and(|stamp| {
                if offset == 0 && hist > 0 {
                    return Some(stamp) != oldest;
                }
                // A taller grid can pull a previous history row onto the screen.
                let row = if offset < hist {
                    reader.read_history_row(hist - offset)
                } else if offset - hist < grid.screen_lines() {
                    reader.read_screen_row(offset - hist)
                } else {
                    None
                };
                row.is_none_or(|row| RowStamp::new(row, cols) != stamp)
            });
        if cols != self.columns {
            // Reflow can invalidate a stamp without losing any history.
            self.unverified_start |= lost;
            self.columns = cols;
            self.pending_clear = false;
            self.screen_break = None;
        } else if lost {
            self.rows_dropped = true;
            self.pending_clear = hist < limit;
            self.screen_break = None;
        }
        self.reference = oldest;

        // A sample between CSI 3 J and the next output can see zero history.
        // Preserve the previous screen until its entire prefix can be checked.
        if self.pending_clear {
            let result = self.screen.locate_break(reader, hist, grid.screen_lines(), cols);
            if let ScreenMatch::Found(lines) = result {
                // Screen rows remain editable until they move into history.
                self.pending_clear = hist < self.screen.rows.len();
                if self.screen_break.as_ref().is_none_or(|b| b.lines != lines) {
                    self.screen_break = Some(ScreenBreak {
                        lines,
                        after_request: last_request,
                    });
                }
            } else {
                self.pending_clear = matches!(result, ScreenMatch::AwaitingOutput);
                self.screen_break = None;
            }
        }
    }

    /// The break only belongs to a document submitted after the observed clear.
    pub(super) fn retained_screen_lines(&self, applied_request: u64) -> Option<u64> {
        let boundary = self.screen_break.as_ref()?;
        (applied_request > boundary.after_request).then_some(boundary.lines)
    }

    /// A full scrollback cannot prove that it still holds the first row.
    fn record_scrollback(&mut self, history_rows: usize, scrollback_limit: usize) {
        if history_rows >= scrollback_limit {
            self.rows_dropped = true;
            self.screen_break = None;
            self.pending_clear = false;
        }
    }

    pub(super) fn record_min_surviving_hrow(&mut self, min_surviving_hrow: u64) {
        if min_surviving_hrow > 0 {
            self.rows_dropped = true;
            self.screen_break = None;
        }
    }

    pub(super) const fn uncertain(&self) -> bool {
        self.unverified_start && !self.rows_dropped
    }

    pub(super) const fn rows_dropped(&self) -> bool {
        self.rows_dropped
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::HistoryRetention;

    #[test]
    fn history_retention_keeps_the_start_below_the_scrollback_limit() {
        let mut retention = HistoryRetention::default();
        retention.record_scrollback(0, 400);
        retention.record_scrollback(399, 400);
        retention.record_min_surviving_hrow(0);
        assert!(!retention.rows_dropped());
    }

    #[test]
    fn history_retention_is_sticky_after_a_full_scrollback_or_a_dropped_row() {
        let mut full = HistoryRetention::default();
        full.record_scrollback(400, 400);
        full.record_scrollback(0, 400);
        assert!(
            full.rows_dropped(),
            "a later smaller history must not restore the proof"
        );

        let mut dropped = HistoryRetention::default();
        dropped.record_min_surviving_hrow(7);
        dropped.record_min_surviving_hrow(0);
        assert!(dropped.rows_dropped());

        dropped.reset();
        assert!(!dropped.rows_dropped(), "a terminal restart starts a new record");
    }
}

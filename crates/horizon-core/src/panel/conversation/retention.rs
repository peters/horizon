//! Whether the terminal still keeps each row since the conversation started.

use crate::terminal::Terminal;

/// Sticky record that the scrollback dropped rows of this conversation.
///
/// The scroll tracker counts dropped rows only between two snapshots, and a
/// full-window restart sets that count to zero again. This record keeps the
/// fact until the terminal restarts, so the top of the conversation claims the
/// true start only when no row was dropped.
#[derive(Debug, Default)]
pub(super) struct HistoryRetention {
    checked_generation: Option<u64>,
    rows_dropped: bool,
}

impl HistoryRetention {
    /// Examine the scrollback one time for each content generation.
    ///
    /// Reads one atomic on a steady frame and locks the terminal only after
    /// new output.
    pub(super) fn observe(&mut self, terminal: &Terminal) {
        if self.rows_dropped {
            return;
        }
        let generation = terminal.content_generation();
        if self.checked_generation == Some(generation) {
            return;
        }
        self.checked_generation = Some(generation);
        self.record_scrollback(terminal.history_size(), terminal.scrollback_limit());
    }

    /// A full scrollback cannot prove that it still holds the first row, so
    /// it counts as dropped rows.
    fn record_scrollback(&mut self, history_rows: usize, scrollback_limit: usize) {
        if history_rows >= scrollback_limit {
            self.rows_dropped = true;
        }
    }

    /// Record the oldest history row that survives in the tracker's count.
    pub(super) fn record_min_surviving_hrow(&mut self, min_surviving_hrow: u64) {
        if min_surviving_hrow > 0 {
            self.rows_dropped = true;
        }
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

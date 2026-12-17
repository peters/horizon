//! Recover the start of a previously warm tail from the same terminal.
//! Never reuse a row of content from a subscription that has ended.

use horizon_conversation::CONVERSATION_HISTORY_PAGE_LINES;

use super::{CONVERSATION_MAX_SNAPSHOT_ROWS, ConversationScrollTracker, GridSnapshot};
use crate::SyncTerminalHandle;
use crate::panel::conversation::paging::copy::{OlderPageCopyParams, OlderPageCopyResult};

impl ConversationScrollTracker {
    /// A warm tracker can hold a few more rows than a fresh one can read
    /// in one lock hold. Only bridge whole, unwrapped rows in the same line
    /// space. Any doubt leaves the ordinary fresh snapshot untouched.
    pub(crate) fn extend_reconnected_tail(
        &mut self,
        snapshot: &mut GridSnapshot,
        term: &SyncTerminalHandle,
        generation: u64,
        start: u64,
        base: u64,
    ) {
        let end = snapshot.tail_hist_start_hrow;
        let Some(count) = end.checked_sub(start).and_then(|n| usize::try_from(n).ok()) else {
            return;
        };
        if !(1..=CONVERSATION_HISTORY_PAGE_LINES).contains(&count)
            || snapshot.base_line.checked_sub(base) != end.checked_sub(start)
            || self.dropped_prefix_rows != 0
            || self.dropping_partial_into_screen
            || self.cached_history.len() != snapshot.history_rows.len()
            || self.cached_history.len() + count > CONVERSATION_MAX_SNAPSHOT_ROWS
            || self.base_logical_line_no != snapshot.base_line
        {
            return;
        }
        let params = OlderPageCopyParams {
            expected_cols: self.prev_cols,
            tracker_prev_hist: self.prev_history_size,
            tracker_total_hist_pushed: self.total_hist_rows_pushed,
            tracker_row_anchor: self.row_anchor,
            terminal_unchanged: true,
            target_end_hrow: end,
            stop_at_hrow: Some(start),
            max_logical_lines: count,
        };
        let OlderPageCopyResult::Copied(page) = term.copy_older_conversation_page(params) else {
            return;
        };
        if page.leading_partial
            || page.start_hrow != start
            || page.end_hrow != end
            || page.live_min_surviving_hrow != snapshot.min_surviving_hrow
            || page.live_total_hist_pushed != snapshot.total_hist_rows_pushed
            || term.output_wake.generation() != generation
        {
            return;
        }
        let rows = page.rows_rev.into_arc_rows_chronological();
        if rows.len() != count || rows.iter().any(|r| r.wrapped) {
            return;
        }
        for row in rows.into_iter().rev() {
            self.cached_history.push_front(row);
        }
        self.base_logical_line_no = base;
        let screen = std::mem::take(&mut snapshot.screen_rows);
        *snapshot = self
            .build_snapshot_and_refresh_anchors(screen, true)
            .with_replay_start(snapshot.replay_start);
    }
}

//! Sessions in one parse window: the reply that continues from above the
//! window, the start of a session at a clear, and the blocks of all of them.

use super::history::{CONVERSATION_CLEARED_LABEL, ClaudeTurn, CompactedPathNote, RedrawSeam, dedup_sessions};
use super::{ClaudeParserState, call_rows, notice_span};
use crate::reader::OpenReply;
use crate::reader::active_block::ActiveBlock;
use crate::reader::input::ReaderLimits;
use crate::reader::raw::RawBlock;
use crate::reader::stability::TurnDedupKey;

impl ClaudeParserState {
    /// Continue the reply that `open_reply` names: the first lines of the
    /// window go to one agent block with the line of the original marker.
    pub(super) fn continue_open_reply(&mut self, open_reply: Option<OpenReply>) {
        let Some(open) = open_reply else {
            return;
        };
        self.active = Some(ActiveBlock::continued_reply(open.fence));
        self.active_start_line = open.marker_line;
        self.saw_marker = true;
    }

    /// End everything that the session above a clear left open, and show the
    /// clear at its own row.
    pub(super) fn start_session(&mut self, line_no: u64) {
        self.flush();
        // The banner above a clear belongs to the clear. It is no proof that
        // the first turn below repeats a turn from above.
        self.pending_redraw_seam = RedrawSeam::None;
        self.latest_status_idx = None;
        self.compacted_path = CompactedPathNote::None;
        self.active_is_bare_local_echo = false;
        self.call_rows = call_rows::CallRows::default();
        self.notice_span = notice_span::ClaudeNoticeSpan::default();
        self.push_divider(line_no, CONVERSATION_CLEARED_LABEL);
    }

    /// The blocks of the window with the turn keys before and after redraw
    /// deduplication. Above the block limit the oldest blocks go.
    pub(super) fn finish_blocks_and_keys(self, dedup: bool) -> (Vec<RawBlock>, Vec<TurnDedupKey>, Vec<TurnDedupKey>) {
        let keys = |turns: &[ClaudeTurn]| -> Vec<TurnDedupKey> {
            if dedup {
                turns.iter().filter_map(ClaudeTurn::dedup_key).collect()
            } else {
                Vec::new()
            }
        };
        let pre_keys = keys(&self.turns);
        let turns = if dedup { dedup_sessions(self.turns) } else { self.turns };
        let post_keys = keys(&turns);
        let count: usize = turns.iter().map(|turn| turn.blocks.len()).sum();
        let blocks = turns
            .into_iter()
            .flat_map(|turn| turn.blocks)
            .skip(count.saturating_sub(ReaderLimits::MAX_BLOCKS))
            .collect();
        (blocks, pre_keys, post_keys)
    }
}

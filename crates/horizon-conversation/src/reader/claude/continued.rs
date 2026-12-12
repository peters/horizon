//! Continuation of a reply whose marker is above the parse window.

use super::ClaudeParserState;
use super::history::ClaudeHistoryPrepass;
use crate::reader::OpenReply;
use crate::reader::active_block::ActiveBlock;

/// A clear in the window ends the reply that continues from above it.
pub(super) fn without_clear(open_reply: Option<OpenReply>, prepass: &ClaudeHistoryPrepass) -> Option<OpenReply> {
    open_reply.filter(|_| prepass.clear_divider_idx.is_none())
}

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
}

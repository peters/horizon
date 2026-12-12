//! The one place that decides what the paged history does while the tail
//! document continues an agent reply from above the parse window (CONV-59).
//!
//! The older pages are parsed without the memory of the tail builder, so a
//! page that holds the lines above the window cannot name the reply that they
//! belong to. While the reply is cut, the history is the tail only.

use horizon_conversation::PagedDocument;

use super::worker_state::PanelPagedState;

impl PanelPagedState {
    /// Record whether the new tail document continues a reply from above the
    /// parse window. While it does, release each older page and each line
    /// that joined the tail page, so that the snapshot is the tail document.
    pub(super) fn hold_reply_cut(&mut self, reply_cut: bool) {
        self.reply_cut = reply_cut;
        if !reply_cut {
            return;
        }
        let held = !self.older_store.is_empty() || !self.merged_tail_prefix.is_empty();
        self.older_store.clear();
        self.merged_tail_prefix.clear();
        self.merged_tail_prefix_hrows.clear();
        self.recent_slid_lines.clear();
        self.last_keep_range = None;
        if held {
            self.paged_doc = PagedDocument::new();
        }
    }

    /// Whether older history must stay unloaded.
    pub(super) const fn reply_cut_blocks_older_history(&self) -> bool {
        self.reply_cut
    }
}

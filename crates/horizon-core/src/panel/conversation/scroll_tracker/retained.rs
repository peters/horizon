use std::mem::size_of;

use alacritty_terminal::term::cell::Hyperlink;
use horizon_conversation::reader::StyleRun;

use super::super::extract::SnapshotRun;
use super::{CachedRow, ConversationScrollTracker};

/// Escape bytes that a converted row keeps for one style run, rounded up.
const ESCAPE_BYTES_PER_RUN: usize = 32;

impl ConversationScrollTracker {
    /// Estimated heap bytes of the cached rows.
    pub(crate) fn retained_bytes(&self) -> usize {
        self.cached_history.iter().map(|row| row.retained_bytes()).sum()
    }
}

impl CachedRow {
    fn retained_bytes(&self) -> usize {
        let links: usize = self
            .links
            .iter()
            .map(|link| size_of::<Hyperlink>() + link.uri().len() + link.id().len())
            .sum();
        // A converted line keeps its text two times: plain, and with the escape sequences.
        let converted = self.cached_line.get().map_or(0, |line| {
            line.text.len() * 2 + line.runs.len() * (size_of::<StyleRun>() + ESCAPE_BYTES_PER_RUN)
        });
        size_of::<Self>() + self.text.capacity() + self.runs.capacity() * size_of::<SnapshotRun>() + links + converted
    }
}

//! A client can ask for only the end of a conversation (SYNC-244).
//!
//! On a slow link the whole live document makes a person wait for text that the screen does not
//! show. So a subscription can name a size, and the full document then has only the newest blocks
//! up to that size. The first line of that document stays the start of what the client gets: each
//! later message leaves out the blocks above it. The client gets those blocks as history pages, which
//! come from the published document and not from a history worker.
//!
//! The revisions, the history and the parts of a change are the same for all clients of a panel.
//! Only the messages to one client differ.

use horizon_conversation::{Block, BlockDelta};
use horizon_sync_protocol::{CONVERSATION_HISTORY_MAX_ROWS, ConversationSubscribe, conversation_block_from_model};

use super::history::TailHistoryExtent;
use super::parts::upsert_bytes;
use super::pieces::PublishedDocument;
use super::{SubscriberSendState, blocks_are_strictly_ascending};

/// The part of the live document that one client gets. The default is the whole document.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TailWindow {
    /// Size limit for the blocks of a full document and of a history page.
    max_bytes: Option<usize>,
    /// The client gets no block above this line. `None` until a full document sets it.
    first_line: Option<u64>,
}

impl TailWindow {
    /// The window that `sub` asks for. A cursor belongs to a document that the client holds, so its
    /// first line comes with it.
    pub(super) fn requested(sub: &ConversationSubscribe) -> Self {
        let Some(tail) = &sub.tail else {
            return Self::default();
        };
        let has_cursor = sub.stream_epoch > 0 && sub.last_revision > 0;
        Self {
            max_bytes: Some(usize::try_from(tail.max_bytes).unwrap_or(usize::MAX)),
            first_line: has_cursor.then_some(tail.first_line),
        }
    }

    /// A window without a size limit that starts at `line`.
    pub(super) fn starting_at(line: u64) -> Self {
        Self {
            max_bytes: None,
            first_line: Some(line),
        }
    }

    /// Index of the first of the `blocks` that go on one page.
    pub(super) fn page_start(self, blocks: &[Block]) -> usize {
        self.max_bytes.map_or(0, |max_bytes| newest_within(blocks, max_bytes))
    }

    pub(super) fn first_line(self) -> u64 {
        self.first_line.unwrap_or(0)
    }

    /// Line of the first block of `doc` that the client gets.
    pub(super) fn first_block_line(self, doc: &PublishedDocument) -> Option<u64> {
        let mut lines = doc.blocks.iter().map(|block| block.id.line());
        lines.find(|line| *line >= self.first_line())
    }

    /// Drop the start line: the next message is a full document with a new one.
    pub(super) fn restart(&mut self) {
        self.first_line = None;
    }

    /// Whether the client cannot follow `doc` with a delta: the window has no start line, or no
    /// block of `doc` is in it.
    pub(super) fn needs_full(self, doc: &PublishedDocument) -> bool {
        self.max_bytes.is_some() && (self.first_line.is_none() || self.first_block_line(doc).is_none())
    }

    /// The changes that the client gets.
    pub(super) fn changes(self, mut diff: BlockDelta) -> BlockDelta {
        diff.upsert.retain(|block| block.id.line() >= self.first_line());
        diff.remove.retain(|id| id.line() >= self.first_line());
        diff
    }

    /// `extent` of the live tail with the left out rows of `doc` counted as older rows.
    pub(super) fn extent(self, extent: TailHistoryExtent, doc: &PublishedDocument) -> TailHistoryExtent {
        let left_out = (doc.blocks.first()).map_or(0, |first| self.first_line().saturating_sub(first.id.line()));
        if left_out == 0 {
            return extent;
        }
        let rows = u32::try_from(left_out).unwrap_or(u32::MAX);
        TailHistoryExtent {
            has_more_above: true,
            unloaded_older_rows: (extent.unloaded_older_rows.saturating_add(rows)).min(CONVERSATION_HISTORY_MAX_ROWS),
            loaded_history_rows: extent.loaded_history_rows.saturating_sub(rows),
        }
    }
}

impl SubscriberSendState {
    /// The window for a full document `doc`. The start line stays when only a message was lost,
    /// because the client can show pages directly above it. A client that comes back with a cursor
    /// that does not help starts at a new line, or it would wait for all that came in the meantime.
    pub(super) fn window_for_full(&mut self, doc: &PublishedDocument) -> TailWindow {
        let came_back = self.resume_base.is_some() && !self.force_reply;
        if let Some(max_bytes) = self.window.max_bytes
            && (came_back || self.window.needs_full(doc))
        {
            self.window.first_line = start_line(doc, max_bytes);
        }
        self.window
    }
}

/// Line of the first block for a client that wants `max_bytes`: 0 when the whole document fits,
/// `None` when the document has no block.
///
/// The older part of a tool run in pieces is one block on a history page, so a run is not divided
/// here: the client gets all of the run, or starts below it.
fn start_line(doc: &PublishedDocument, max_bytes: usize) -> Option<u64> {
    if !blocks_are_strictly_ascending(doc) {
        return Some(0);
    }
    let blocks = &doc.blocks;
    let run_of = |block: &Block| doc.runs().get(&block.id.line()).copied();
    let mut start = newest_within(blocks, max_bytes);
    let line = blocks.get(start)?.id.line();
    // A picture of the run can be between two pieces, so the last piece decides.
    let divided_run = (blocks.iter().enumerate().skip(start).rev())
        .find_map(|(at, block)| run_of(block).filter(|first| *first < line).map(|first| (at, first)));
    if let Some((last_piece, first)) = divided_run {
        start = if last_piece + 1 < blocks.len() {
            last_piece + 1
        } else {
            blocks.partition_point(|block| block.id.line() < first)
        };
    }
    let line = blocks[start].id.line();
    Some(if start == 0 { 0 } else { line })
}

/// Index of the first of the newest blocks that together have at most `max_bytes` on the wire. The
/// last block always counts, also when it alone is larger.
fn newest_within(blocks: &[Block], max_bytes: usize) -> usize {
    let mut bytes = 0;
    let too_old = blocks.iter().rposition(|block| {
        bytes += upsert_bytes(conversation_block_from_model(block));
        bytes > max_bytes
    });
    too_old.map_or(0, |at| (at + 1).min(blocks.len() - 1))
}

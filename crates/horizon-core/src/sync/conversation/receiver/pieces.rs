//! Tool runs that the home sends in pieces, shown as one run.
//!
//! The first piece has no number. Each later piece has the line of the first piece. The document that
//! deltas apply to keeps the pieces as they came, and only the view gets the joined runs.
//!
//! The numbers come from the wire. A number that does not fit has no effect: its block stays a run of
//! its own, so no number can hide a call.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, DocumentLimits, ToolCall};
use horizon_sync_protocol::ConversationBlock;

use super::{RemoteConversationState, RemoteConversationStatus};

/// Line of a block, and the line of the first piece that the block names.
type RunNumbers = HashMap<u64, u64>;

/// Numbers of the pieces in the live tail, and the tail with its runs joined.
#[derive(Default)]
pub(super) struct RunPieces {
    numbers: RunNumbers,
    /// Numbers of a full document whose last chunk did not come yet.
    arriving: RunNumbers,
    joined: Option<Arc<ConversationDocument>>,
}

/// Line and run number of each block of a delta. The number is `0` when the block names no run.
pub(super) fn wire_numbers(blocks: &[ConversationBlock]) -> Vec<(u64, u64)> {
    blocks.iter().map(|block| (block.id, block.run)).collect()
}

impl RunPieces {
    /// Keep the numbers of one chunk of a full document.
    pub(super) fn arrive(&mut self, blocks: &[ConversationBlock]) {
        self.arriving
            .extend(wire_numbers(blocks).into_iter().filter(|(_, run)| *run != 0));
    }

    /// Forget the numbers of a full document that is not complete.
    pub(super) fn clear_arriving(&mut self) {
        self.arriving = RunNumbers::new();
    }

    /// The full document is complete, and `tail` replaces the document before it.
    pub(super) fn commit(&mut self, tail: &ConversationDocument) {
        self.numbers = std::mem::take(&mut self.arriving);
        self.joined = joined(tail, &self.numbers);
    }

    /// A delta changed the tail into `tail`. `upserts` has the blocks that the delta added or replaced.
    pub(super) fn change(&mut self, tail: &ConversationDocument, removed: &HashSet<BlockId>, upserts: &[(u64, u64)]) {
        for id in removed {
            self.numbers.remove(&id.line());
        }
        for &(line, run) in upserts {
            if run == 0 {
                self.numbers.remove(&line);
            } else {
                self.numbers.insert(line, run);
            }
        }
        self.joined = joined(tail, &self.numbers);
    }

    /// The live tail with its runs joined, or `None` when no run is in pieces.
    pub(super) const fn joined(&self) -> Option<&Arc<ConversationDocument>> {
        self.joined.as_ref()
    }
}

impl RemoteConversationState {
    /// State for the view. Only this one has the joined runs.
    pub(super) fn shown_status(&self) -> RemoteConversationStatus {
        self.run_pieces.joined().map_or_else(
            || self.status.clone(),
            |tail| RemoteConversationStatus::Document(Arc::clone(tail)),
        )
    }
}

/// `tail` with the calls of each later piece in the run that the piece names.
///
/// A piece joins only a tool run that is before it, that names no run itself, and that has room for all
/// calls of the piece. Each other block stays as it is.
fn joined(tail: &ConversationDocument, numbers: &RunNumbers) -> Option<Arc<ConversationDocument>> {
    if numbers.is_empty() {
        return None;
    }
    let mut blocks: Vec<Block> = Vec::with_capacity(tail.blocks.len());
    // Where each run that can take a piece is in `blocks`.
    let mut open: HashMap<u64, usize> = HashMap::new();
    for block in &tail.blocks {
        if let BlockBody::ToolRun(calls) = &block.body {
            let line = block.id.line();
            if let Some(first) = numbers.get(&line) {
                if let Some(run) = calls_with_room(&mut blocks, open.get(first).copied(), calls.len()) {
                    run.extend_from_slice(calls);
                    continue;
                }
                // The next pieces of this run come after these calls, so they also stay apart.
                open.remove(first);
            } else {
                open.insert(line, blocks.len());
            }
        }
        blocks.push(block.clone());
    }
    (blocks.len() < tail.blocks.len()).then(|| {
        Arc::new(ConversationDocument::from_stream_parts(
            tail.has_conversation_form,
            blocks,
            tail.status.clone(),
            tail.revision,
            tail.agent_sent_files.clone(),
            tail.queued_previews.clone(),
        ))
    })
}

/// Calls of the run at `at` when `more` calls fit in it.
fn calls_with_room(blocks: &mut [Block], at: Option<usize>, more: usize) -> Option<&mut Vec<ToolCall>> {
    match &mut blocks.get_mut(at?)?.body {
        BlockBody::ToolRun(calls) if calls.len() + more <= DocumentLimits::MAX_TOOL_CALLS_PER_RUN => Some(calls),
        _ => None,
    }
}

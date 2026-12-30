//! A long tool run goes to a client in pieces (SYNC-205).
//!
//! A run of an agent grows call by call, and each step sends the block that grew. So the home
//! divides a run above [`PART_BYTES`] into several tool run blocks. The start of each piece stays
//! where it is while the run grows, so only the last piece goes again. Each later piece names the
//! first one, and a client that knows the number shows the pieces as one run.

use std::ops::Deref;
use std::sync::Arc;

use horizon_conversation::{
    Block, BlockBody, BlockDelta, BlockId, ConversationDocument, DocumentLimits, Node, ToolCall, changed_blocks,
};
use horizon_sync_protocol::ConversationRunNumbers;

use super::blocks_are_strictly_ascending;
use super::parts::{PART_BYTES, varint_bytes};

/// A document as the clients get it: its long tool runs are in pieces.
#[derive(Clone, Debug, Default)]
pub(super) struct PublishedDocument {
    document: Arc<ConversationDocument>,
    runs: Arc<ConversationRunNumbers>,
}

impl Deref for PublishedDocument {
    type Target = ConversationDocument;

    fn deref(&self) -> &ConversationDocument {
        &self.document
    }
}

/// A document without a run in pieces.
impl From<Arc<ConversationDocument>> for PublishedDocument {
    fn from(document: Arc<ConversationDocument>) -> Self {
        Self {
            document,
            runs: Arc::default(),
        }
    }
}

impl PublishedDocument {
    /// `document` with each tool run above [`PART_BYTES`] in pieces. A piece has calls up to that
    /// size, from the start of the run on, and at least one call.
    pub(super) fn with_runs_in_pieces(document: Arc<ConversationDocument>) -> Self {
        let mut runs = ConversationRunNumbers::new();
        for (at, block) in document.blocks.iter().enumerate() {
            if let BlockBody::ToolRun(calls) = &block.body {
                let first = block.id.line();
                let pieces = later_pieces(first, calls, &document.blocks[at + 1..]);
                runs.extend(pieces.into_iter().map(|line| (line, first)));
            }
        }
        if runs.is_empty()
            || document.blocks.len() + runs.len() > DocumentLimits::MAX_BLOCKS
            || !blocks_are_strictly_ascending(&document)
        {
            return document.into();
        }
        let mut document = Arc::unwrap_or_clone(document);
        let mut pieces = Vec::with_capacity(runs.len());
        for block in &mut document.blocks {
            let BlockBody::ToolRun(calls) = &mut block.body else {
                continue;
            };
            let first = block.id.line();
            // From the last piece to the first one, so each split takes the calls of one piece.
            let lines = first..=first.saturating_add(calls.len() as u64);
            for (&line, _) in runs.range(lines).rev().filter(|(_, run)| **run == first) {
                let at = usize::try_from(line - first).unwrap_or(calls.len());
                pieces.push(Block {
                    id: BlockId::new(line),
                    body: BlockBody::ToolRun(calls.split_off(at)),
                });
            }
        }
        document.blocks.append(&mut pieces);
        document.blocks.sort_by_key(|block| block.id);
        Self {
            document: Arc::new(document),
            runs: Arc::new(runs),
        }
    }

    /// The document between two parts of the change from `old` to `new`: it has the blocks of
    /// `new` before the line `cut` and the blocks of `old` from it on.
    pub(super) fn between(document: ConversationDocument, old: &Self, new: &Self, cut: u64) -> Self {
        let runs = new.runs.range(..cut).chain(old.runs.range(cut..));
        Self {
            document: Arc::new(document),
            runs: Arc::new(runs.map(|(line, first)| (*line, *first)).collect()),
        }
    }

    /// This document without the blocks above `line`.
    pub(super) fn without_blocks_above(&self, line: u64) -> Self {
        if self.blocks.iter().all(|block| block.id.line() >= line) {
            return self.clone();
        }
        let in_window = |block: &&Block| block.id.line() >= line;
        let ConversationDocument {
            has_conversation_form,
            blocks,
            status,
            queued_previews,
            revision,
            agent_sent_files,
            permission_prompt,
        } = &*self.document;
        Self {
            document: Arc::new(ConversationDocument {
                has_conversation_form: *has_conversation_form,
                blocks: blocks.iter().filter(in_window).cloned().collect(),
                status: status.clone(),
                queued_previews: queued_previews.clone(),
                revision: *revision,
                agent_sent_files: agent_sent_files.clone(),
                permission_prompt: permission_prompt.clone(),
            }),
            runs: Arc::new(self.runs.range(line..).map(|(line, first)| (*line, *first)).collect()),
        }
    }

    /// The blocks above `line` for a device that has the blocks from `held` on. Each run in pieces is
    /// one block again, because a page cannot number the pieces. Such a run has all of its calls also
    /// when a picture of the run is at `line`, between two of its pieces.
    pub(super) fn whole_blocks_before(&self, line: u64, held: u64) -> Vec<Block> {
        let mut blocks: Vec<Block> = Vec::new();
        for block in self.blocks.iter().take_while(|block| block.id.line() < held) {
            let first = self.runs.get(&block.id.line()).copied();
            if first.unwrap_or(block.id.line()) >= line {
                continue;
            }
            let run = first.and_then(|first| blocks.iter_mut().rfind(|run| run.id.line() == first));
            match (run.map(|run| &mut run.body), &block.body) {
                (Some(BlockBody::ToolRun(calls)), BlockBody::ToolRun(piece)) => calls.extend_from_slice(piece),
                _ => blocks.push(block.clone()),
            }
        }
        blocks
    }

    pub(super) fn document(&self) -> &Arc<ConversationDocument> {
        &self.document
    }

    /// The line of each later piece with the line of its first piece, as the messages have them.
    pub(super) fn runs(&self) -> &ConversationRunNumbers {
        &self.runs
    }

    pub(super) fn set_revision(&mut self, revision: u64) {
        if self.document.revision != revision {
            Arc::make_mut(&mut self.document).revision = revision;
        }
    }

    /// The next piece from the line `cut` on, when its run starts before that line.
    pub(super) fn open_run(&self, cut: u64) -> Option<(u64, u64)> {
        let (line, first) = self.runs.range(cut..).next()?;
        (*first < cut).then_some((*line, *first))
    }
}

/// The blocks to send for the change from `old` to `new`. A piece that has the same calls and
/// belongs to another run goes again.
pub(super) fn changed(old: &PublishedDocument, new: &PublishedDocument) -> BlockDelta {
    let mut delta = changed_blocks(old, new);
    if old.runs != new.runs {
        let is_sent = |block: &Block| delta.upsert.binary_search_by_key(&block.id, |sent| sent.id).is_ok();
        let other_run = |block: &&Block| old.runs.get(&block.id.line()) != new.runs.get(&block.id.line());
        let mut renumbered: Vec<Block> = new
            .blocks
            .iter()
            .filter(other_run)
            .filter(|block| !is_sent(block))
            .cloned()
            .collect();
        delta.upsert.append(&mut renumbered);
        delta.upsert.sort_by_key(|block| block.id);
    }
    delta
}

/// The lines of the pieces after the first one, for the run at the line `first` with the blocks
/// `after` it. The line of a piece is `first` plus the number of calls before the piece. The rows
/// of a call are never before that line, so it stays before the next block.
///
/// The pictures of a run are in one block after it, at the line of a call. Later pieces can come
/// after that block, and no piece starts at its line.
///
/// A run at the line `0` stays one block: a piece cannot name it, because `0` means no number.
fn later_pieces(first: u64, calls: &[ToolCall], after: &[Block]) -> Vec<u64> {
    if first == 0 {
        return Vec::new();
    }
    let pictures = after.first().filter(|block| has_only_pictures(block));
    let next = after.get(usize::from(pictures.is_some()));
    let pictures = pictures.map(|block| block.id.line());
    let mut lines = Vec::new();
    let mut bytes = 0;
    for (line, call) in (first..next.map_or(u64::MAX, |block| block.id.line())).zip(calls) {
        let call = call_bytes(call);
        if bytes > 0 && bytes + call > PART_BYTES && pictures != Some(line) {
            lines.push(line);
            bytes = 0;
        }
        bytes += call;
    }
    lines
}

fn has_only_pictures(block: &Block) -> bool {
    matches!(&block.body, BlockBody::Agent(nodes) if nodes.iter().all(|node| matches!(node, Node::Embed(_))))
}

/// Size of a call in the message of its block.
fn call_bytes(call: &ToolCall) -> usize {
    let field = |bytes: usize| 1 + varint_bytes(bytes as u64) + bytes;
    let texts = [&call.name, &call.argument].into_iter().filter(|text| !text.is_empty());
    field(texts.chain(&call.preview).map(|text| field(text.len())).sum())
}

#[cfg(test)]
mod tests;

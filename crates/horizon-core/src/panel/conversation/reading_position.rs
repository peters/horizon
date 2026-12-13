//! Reading position of a Conversation view that outlives the process.
//!
//! A [`BlockId`] is a line number of the terminal log of one process, so it
//! cannot name a message after a restart or in a new stream. A
//! [`ReadingPosition`] names the message by its content instead, and the offset
//! as a part of the height of the message, so no pixel value is stored.

use std::io;

use horizon_conversation::{Block, BlockId, ConversationDocument};
use serde::{Deserialize, Serialize};

use super::super::Panel;

/// Largest number of serialized bytes of one message that the fingerprint reads.
const FINGERPRINT_MAX_BYTES: usize = 64 * 1024;
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;
const OFFSET_SCALE: f32 = 1000.0;

/// Message and offset at the top of a Conversation view that does not follow
/// the live tail.
///
/// The value holds no text of the conversation: `message` and `before` are
/// fingerprints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ReadingPosition {
    /// Fingerprint of the message at the top of the view.
    pub message: u64,
    /// Fingerprint of the message before it, or zero for the first message. It
    /// selects between messages that have the same content.
    #[serde(default)]
    pub before: u64,
    /// Part of the height of the message above the top of the view, in
    /// thousandths.
    #[serde(default)]
    pub offset: u16,
}

/// Block and offset that a [`ReadingPosition`] names in one document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReadingTarget {
    pub block_id: BlockId,
    /// Part of the height of the block above the top of the view, `0.0..=1.0`.
    pub fraction: f32,
}

impl ReadingPosition {
    /// Name `block_id` of `doc` and the part `fraction` of its height.
    ///
    /// Returns `None` when `doc` does not hold `block_id`.
    #[must_use]
    pub fn capture(doc: &ConversationDocument, block_id: BlockId, fraction: f32) -> Option<Self> {
        let index = doc.blocks.iter().position(|block| block.id == block_id)?;
        Some(Self {
            message: fingerprint(&doc.blocks[index]),
            before: fingerprint_before(&doc.blocks, index),
            offset: offset_thousandths(fraction),
        })
    }

    /// The same message with the part `fraction` of its height above the top.
    #[must_use]
    pub fn with_fraction(mut self, fraction: f32) -> Self {
        self.offset = offset_thousandths(fraction);
        self
    }

    /// Part of the height of the message above the top of the view, `0.0..=1.0`.
    #[must_use]
    pub fn fraction(&self) -> f32 {
        (f32::from(self.offset) / OFFSET_SCALE).clamp(0.0, 1.0)
    }

    /// Find the message of this position in `doc`.
    ///
    /// When more than one message has the content, the newest message whose
    /// earlier message also agrees wins, then the newest message. Returns
    /// `None` when no message of `doc` has the content.
    #[must_use]
    pub fn resolve(&self, doc: &ConversationDocument) -> Option<ReadingTarget> {
        let mut newest = None;
        for (index, block) in doc.blocks.iter().enumerate().rev() {
            if fingerprint(block) != self.message {
                continue;
            }
            if fingerprint_before(&doc.blocks, index) == self.before {
                newest = Some(block.id);
                break;
            }
            newest.get_or_insert(block.id);
        }
        newest.map(|block_id| ReadingTarget {
            block_id,
            fraction: self.fraction(),
        })
    }
}

fn offset_thousandths(fraction: f32) -> u16 {
    let fraction = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (fraction * OFFSET_SCALE).round() as u16
    }
}

fn fingerprint_before(blocks: &[Block], index: usize) -> u64 {
    index
        .checked_sub(1)
        .and_then(|before| blocks.get(before))
        .map_or(0, fingerprint)
}

/// Stable FNV-1a fingerprint of the content of `block`. The block id is not
/// part of it.
fn fingerprint(block: &Block) -> u64 {
    let mut sink = FingerprintSink {
        hash: FNV_OFFSET,
        remaining: FINGERPRINT_MAX_BYTES,
    };
    // The sink stops the serializer at the byte limit with an error; the
    // fingerprint of the bytes before the limit is the result.
    let _ = serde_json::to_writer(&mut sink, &block.body);
    sink.hash.max(1)
}

struct FingerprintSink {
    hash: u64,
    remaining: usize,
}

impl io::Write for FingerprintSink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Err(io::Error::other("fingerprint byte limit"));
        }
        let take = bytes.len().min(self.remaining);
        for byte in &bytes[..take] {
            self.hash = (self.hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME);
        }
        self.remaining -= take;
        Ok(take)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Reading position of one panel: the live value from the view, and the saved
/// value that waits for the program that ran on through a restart.
#[derive(Debug, Default)]
pub(crate) struct ReadingState {
    current: Option<ReadingPosition>,
    /// Document revision and block of `current`, so the fingerprints are not
    /// computed again while only the offset changes.
    current_key: Option<(u64, BlockId)>,
    restored: Option<ReadingPosition>,
    /// Last document request of the terminal that the program replaced. A
    /// saved position is compared only with a later document.
    replaced_request_seq: Option<u64>,
}

impl ReadingState {
    fn restored(position: Option<ReadingPosition>) -> Self {
        Self {
            restored: position,
            ..Self::default()
        }
    }

    /// The start of the panel put its program in place. A program that did
    /// not run on through the restart has no saved position.
    pub(in crate::panel) fn terminal_replaced(&mut self, last_request_seq: u64, kept_through_restart: bool) {
        if kept_through_restart {
            self.replaced_request_seq = Some(last_request_seq);
        } else {
            self.restored = None;
        }
    }
}

impl Panel {
    /// Give the panel the reading position that the runtime state saved. Only
    /// an agent panel has a Conversation view to put it in.
    pub(crate) fn restore_reading_position(&mut self, position: Option<ReadingPosition>) {
        let position = position.filter(|_| self.kind.conversation_agent_kind().is_some());
        self.conversation.reading = ReadingState::restored(position);
    }

    /// Reading position to save for this panel: the live position, or a saved
    /// position that the view did not use yet. `None` at the live tail.
    #[must_use]
    pub const fn conversation_reading_position(&self) -> Option<ReadingPosition> {
        match self.conversation.reading.current {
            Some(position) => Some(position),
            None => self.conversation.reading.restored,
        }
    }

    /// Record the message at the top of the Conversation view and the part of
    /// its height above the top; `None` when the view follows the live tail.
    ///
    /// A saved position that the view did not use yet stays.
    pub fn record_conversation_reading_position(&mut self, doc: &ConversationDocument, top: Option<(BlockId, f32)>) {
        if self.conversation.reading.restored.is_some() {
            return;
        }
        let Some((block_id, fraction)) = top else {
            self.conversation.reading.current = None;
            self.conversation.reading.current_key = None;
            return;
        };
        let key = (doc.revision, block_id);
        if self.conversation.reading.current_key == Some(key)
            && let Some(current) = self.conversation.reading.current.as_mut()
        {
            *current = current.with_fraction(fraction);
            return;
        }
        self.conversation.reading.current = ReadingPosition::capture(doc, block_id, fraction);
        self.conversation.reading.current_key = self.conversation.reading.current.map(|_| key);
    }

    /// Give the saved reading position in `doc`, one time, for a panel whose
    /// agent program ran on through the restart.
    ///
    /// Returns `None` and keeps the saved position until the document of that
    /// program is there. Drops the saved position when the program is a new
    /// one, or when `doc` does not hold the message; the view then stays at
    /// the live tail.
    pub fn take_restored_reading_target(&mut self, doc: &ConversationDocument) -> Option<ReadingTarget> {
        let position = self.conversation.reading.restored?;
        let terminal = self.terminal()?;
        if terminal.is_starting_placeholder() || doc.blocks.is_empty() {
            return None;
        }
        if self
            .conversation
            .reading
            .replaced_request_seq
            .is_some_and(|replaced| self.conversation.last_applied_seq() <= replaced)
        {
            return None;
        }
        let kept = terminal.kept_through_restart();
        self.conversation.reading.restored = None;
        self.conversation.reading.replaced_request_seq = None;
        if kept { position.resolve(doc) } else { None }
    }
}

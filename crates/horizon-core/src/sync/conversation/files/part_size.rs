//! Size of the next part of one sent-file transfer.
//!
//! The hub sends a part to the subscriber as one message, so a new text waits until the part before
//! it is through. The home cannot see that link. It sees only the time from a part to its
//! acknowledgement, and it keeps the parts small while that time says that they are slow.

use std::collections::HashMap;
use std::time::Duration;

use horizon_sync_protocol::{EnvelopePayload, MAX_CONVERSATION_FILE_CHUNK_BYTES, MAX_CONVERSATION_FILE_CHUNKS};

/// Size of the first part of a large file, and the smallest size that a slow link gets.
const FIRST_PART_BYTES: usize = 32 * 1024;

/// [`FIRST_PART_BYTES`] of a file up to [`SMALL_FILE_BYTES`].
///
/// A person waits for a picture, and smaller parts make it arrive much later on a lossy link.
const SMALL_FILE_FIRST_PART_BYTES: usize = 64 * 1024;

/// Largest file that counts as small.
const SMALL_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Fewest bytes of other messages in one step that can change the time of a part on a slow link.
const LARGE_MESSAGE_BYTES: usize = 16 * 1024;

/// A part is slow when it needs this much longer than the quickest part of the same file.
///
/// The quickest part holds the delay of the link, so a long link with a good rate gets large parts.
pub(super) const SLOW_PART_EXTRA: Duration = Duration::from_millis(500);

/// Good parts in a row before the next larger size gets a try.
const GOOD_PARTS_BEFORE_TRY: u32 = 8;

/// Most good parts in a row that a failed try can ask for.
const MAX_GOOD_PARTS_BEFORE_TRY: u32 = 64;

/// Parts whose time a large message of the home can change: the part in flight, and the next part,
/// which can stand behind that message in the queue.
const PARTS_PER_DISTURBANCE: u8 = 2;

/// Time before the pace of a transfer says when it ends.
const FIRST_PACE_AFTER: Duration = Duration::from_mins(1);

/// The size rule of one transfer. It has no clock: the times come in as arguments.
#[derive(Debug)]
pub(super) struct PartSize {
    smallest: usize,
    largest: usize,
    size: usize,
    quickest: Option<Duration>,
    /// No part was slow yet, so each good part doubles the size.
    starting: bool,
    /// The size is a try that did not hold for [`GOOD_PARTS_BEFORE_TRY`] parts yet.
    trying: bool,
    good_in_a_row: u32,
    good_before_try: u32,
    disturbed_parts: u8,
}

impl PartSize {
    pub(super) fn new(largest: usize, total_size: u64) -> Self {
        let largest = largest.clamp(1, MAX_CONVERSATION_FILE_CHUNK_BYTES);
        let first_part = if total_size <= SMALL_FILE_BYTES {
            SMALL_FILE_FIRST_PART_BYTES
        } else {
            FIRST_PART_BYTES
        };
        let smallest = first_part.min(largest);
        Self {
            smallest,
            largest,
            size: smallest,
            quickest: None,
            starting: true,
            trying: false,
            good_in_a_row: 0,
            good_before_try: GOOD_PARTS_BEFORE_TRY,
            disturbed_parts: 0,
        }
    }

    /// Bytes of part `seq` when `remaining` bytes of the file are not sent yet.
    ///
    /// Never less than an equal share of the parts that are left, so that a large file does not
    /// need more than [`MAX_CONVERSATION_FILE_CHUNKS`] parts.
    pub(super) fn next_len(&self, remaining: u64, seq: u32) -> usize {
        let parts_left = u64::from(MAX_CONVERSATION_FILE_CHUNKS.saturating_sub(seq).max(1));
        let share = usize::try_from(remaining.div_ceil(parts_left)).unwrap_or(self.largest);
        let len = self.size.max(share).min(self.largest);
        usize::try_from(remaining).map_or(len, |remaining| remaining.min(len))
    }

    /// Bytes of the next part of a transfer that [`is_late`].
    pub(super) fn largest_len(&self, remaining: u64) -> usize {
        usize::try_from(remaining).map_or(self.largest, |remaining| remaining.min(self.largest))
    }

    /// The home sent another large message to the same subscriber.
    pub(super) fn note_large_message(&mut self) {
        self.disturbed_parts = PARTS_PER_DISTURBANCE;
    }

    /// Take the time from a part to its acknowledgement.
    pub(super) fn record(&mut self, elapsed: Duration) {
        if self.disturbed_parts > 0 {
            self.disturbed_parts -= 1;
            return;
        }
        let quickest = self.quickest.map_or(elapsed, |quickest| quickest.min(elapsed));
        self.quickest = Some(quickest);
        if elapsed > quickest + SLOW_PART_EXTRA {
            self.record_slow();
        } else {
            self.record_good();
        }
    }

    fn record_slow(&mut self) {
        if self.trying {
            self.good_before_try = (self.good_before_try * 2).min(MAX_GOOD_PARTS_BEFORE_TRY);
        }
        self.starting = false;
        self.trying = false;
        self.good_in_a_row = 0;
        self.size = (self.size / 2).max(self.smallest);
    }

    fn record_good(&mut self) {
        if self.starting {
            self.size = (self.size * 2).min(self.largest);
            return;
        }
        self.good_in_a_row = self.good_in_a_row.saturating_add(1);
        if self.trying && self.good_in_a_row >= GOOD_PARTS_BEFORE_TRY {
            self.trying = false;
            self.good_before_try = GOOD_PARTS_BEFORE_TRY;
        }
        if self.size < self.largest && self.good_in_a_row >= self.good_before_try {
            self.size = (self.size * 2).min(self.largest);
            self.trying = true;
            self.good_in_a_row = 0;
        }
    }
}

/// At its pace until now, the complete transfer needs more than 80 % of its time limit.
///
/// Small parts use more of a slow link for waiting. A transfer that would come near its time limit
/// gets the largest parts, because a complete file is worth more than a quick text beside a file
/// that fails. The aim is a fixed time before the limit: an aim at a share of the time that is left
/// would move to the limit itself.
pub(super) fn is_late(sent: u64, remaining: u64, used: Duration, limit: Duration) -> bool {
    let total = u128::from(sent) + u128::from(remaining);
    used >= FIRST_PACE_AFTER && used.as_millis() * total * 5 > limit.as_millis() * u128::from(sent) * 4
}

/// The subscribers whose conversation messages of one step can change the time of a part.
///
/// The messages to one subscriber count together, because a large change of a document goes in
/// several small messages. Terminal, browser and device frames name no subscriber, so
/// the home cannot know that they share the link. If they counted, a busy home would keep each file
/// at the smallest size. Parts of other files do not count, because the hub admits one file at a
/// time for each device.
pub(super) fn large_message_subscribers(sent: &[EnvelopePayload]) -> impl Iterator<Item = u64> {
    let mut bytes: HashMap<u64, usize> = HashMap::new();
    for payload in sent {
        let subscriber_id = match payload {
            EnvelopePayload::ConversationFull(msg) => msg.subscriber_id,
            EnvelopePayload::ConversationDelta(msg) => msg.subscriber_id,
            EnvelopePayload::ConversationHistoryPage(msg) => msg.subscriber_id,
            EnvelopePayload::ConversationPictureChunk(msg) => msg.subscriber_id,
            _ => continue,
        };
        *bytes.entry(subscriber_id).or_default() += payload.encoded_len();
    }
    bytes
        .into_iter()
        .filter(|(_, bytes)| *bytes >= LARGE_MESSAGE_BYTES)
        .map(|(id, _)| id)
}

#[cfg(test)]
#[path = "part_size_tests.rs"]
mod tests;

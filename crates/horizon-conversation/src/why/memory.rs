//! Keeps the messages and the lanes of a session after their rows leave the
//! reader input, while the lines of the terminal are one stream (CONV-291).

use super::{WHY_MAX_ASKS, WhyAsk, WhySummary, derive_asks};
use crate::lane::{KeptLanes, derive_lane_after};
use crate::model::{BlockBody, ConversationDocument};
use crate::reader::claude::history::CONVERSATION_CLEARED_LABEL;

/// Position of one tail document in the line stream of its terminal.
#[derive(Clone, Copy, Debug)]
pub struct WhyTail {
    /// First line that the reader parsed.
    pub start: u64,
    /// First line of the live screen. The lines above it cannot change.
    pub settled_end: u64,
    /// Line that proves the start of the newest agent session, if any.
    pub session_start: Option<u64>,
}

/// What the tail documents of one line stream said about the current session.
///
/// Holds at most [`WHY_MAX_ASKS`] messages and a fixed number of lanes. The
/// owner makes a new value when the line numbers start a new stream.
#[derive(Debug, Default)]
pub struct WhyMemory {
    /// Messages from `passed_start` on, newest first.
    asks: Vec<WhyAsk>,
    /// Lanes above the start of the last tail, from `passed_start` on.
    lanes: KeptLanes,
    /// Newest session start that left the reader input.
    passed_start: u64,
    /// Newest session start of the last tail. The next tail can withdraw it:
    /// a banner is no new session when the notice of a compaction follows it.
    tail_start: u64,
    settled_end: u64,
}

impl WhyMemory {
    /// Summary of `doc` with what scrolled out above it. `previous` is the
    /// last document of the same stream.
    #[must_use]
    pub fn summarize(
        &mut self,
        mut previous: Option<&ConversationDocument>,
        doc: &ConversationDocument,
        tail: WhyTail,
        agent_active: bool,
    ) -> WhySummary {
        if tail.start > self.settled_end {
            // Lines that no tail showed can hold the start of another session.
            *self = Self::default();
            previous = None;
        }
        if self.tail_start < tail.start {
            self.passed_start = self.passed_start.max(self.tail_start);
        }
        if let Some(previous) = previous {
            self.lanes.absorb(previous, &(self.passed_start..tail.start));
        }
        self.lanes.forget_before(self.passed_start);
        self.tail_start = tail.session_start.max(cleared_line(doc)).unwrap_or(0);
        let session_start = self.passed_start.max(self.tail_start);

        let (mut asks, asked) = derive_asks(doc, agent_active);
        self.join_asks(doc, tail.start, session_start, &mut asks);
        self.settled_end = tail.settled_end;
        if asks.is_empty() {
            return WhySummary::default();
        }
        let newest_above = asks.iter().map(|ask| ask.block).find(|block| block.0 < tail.start);
        let lane = derive_lane_after(doc, &self.lanes, session_start, newest_above);
        WhySummary { asks, asked, lane }
    }

    fn join_asks(&mut self, doc: &ConversationDocument, start: u64, session_start: u64, asks: &mut Vec<WhyAsk>) {
        for ask in asks.iter_mut().filter(|ask| ask.answers.is_none()) {
            // The question can leave the input before its short answer does.
            if let Some(known) = self.asks.iter().find(|known| known.block == ask.block) {
                ask.answers = known.answers.clone().filter(|_| known.text == ask.text);
            }
        }
        let mut above = std::mem::take(&mut self.asks);
        let is_rest_of_cut_message = asks.last().is_some_and(|oldest| {
            doc.blocks.first().is_some_and(|first| first.id == oldest.block)
                && oldest.block.0 < self.settled_end
                && above.iter().all(|known| known.block != oldest.block)
        });
        above.retain(|ask| (self.passed_start..start).contains(&ask.block.0));
        above.retain(|ask| asks.iter().all(|shown| shown.block != ask.block));
        if is_rest_of_cut_message && !above.is_empty() {
            asks.pop();
        }
        self.asks.clone_from(asks);
        self.asks.extend(above);
        self.asks.truncate(WHY_MAX_ASKS);
        let in_document = asks.len();
        let of_session = self.asks[in_document..]
            .iter()
            .filter(|ask| ask.block.0 >= session_start);
        asks.extend(of_session.cloned());
    }
}

fn cleared_line(doc: &ConversationDocument) -> Option<u64> {
    let cleared = |body: &BlockBody| matches!(body, BlockBody::Divider(label) if label == CONVERSATION_CLEARED_LABEL);
    let divider = doc.blocks.iter().rev().find(|block| cleared(&block.body))?;
    Some(divider.id.0)
}

#[cfg(test)]
mod tests;

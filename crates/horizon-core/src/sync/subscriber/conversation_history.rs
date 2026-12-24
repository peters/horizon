//! Away-side request state for older conversation history pages.
//!
//! One request per panel is alive at a time. A request that the home answers with a temporary
//! outcome (`Unavailable`, `StaleEpoch`), with a page that cannot be applied, or with no answer
//! stays alive: the subscriber sends it again after a bounded backoff, so a temporary cause never
//! ends the paging and the view does not have to ask again.
//!
//! A new request replaces the old one at the hub, so the answer to the old one is lost. Thus a
//! request waits longer while its parts arrive, and after a request without an answer the next
//! ones wait longer.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CONVERSATION_HISTORY_REQUEST_TIMEOUT_SECS, ConversationHistoryOutcome, ConversationHistoryPage,
    ConversationHistoryRequest, EnvelopePayload,
};

use super::PanelKey;
use crate::sync::conversation::RemoteConversationState;

/// Wait before the first retry of an older-history request that the home could not answer.
pub(super) const CONVERSATION_HISTORY_RETRY_INITIAL_BACKOFF: Duration = Duration::from_secs(1);

/// Maximum wait between retries of an older-history request. The retries do not stop while the
/// cause stays, so this value is also the steady request rate of a panel that cannot be answered.
pub(super) const CONVERSATION_HISTORY_RETRY_MAX_BACKOFF: Duration = Duration::from_secs(30);

/// How many times the answer time can double: 15, 30 and 60 seconds.
const MAX_ANSWER_TIME_DOUBLINGS: u32 = 2;

fn answer_time(doublings: u32) -> Duration {
    Duration::from_secs(CONVERSATION_HISTORY_REQUEST_TIMEOUT_SECS << doublings.min(MAX_ANSWER_TIME_DOUBLINGS))
}

fn retry_backoff_for_attempt(attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(16);
    CONVERSATION_HISTORY_RETRY_INITIAL_BACKOFF
        .saturating_mul(1u32 << shift)
        .min(CONVERSATION_HISTORY_RETRY_MAX_BACKOFF)
}

#[derive(Clone, Copy, Debug)]
struct HistoryWait {
    request_id: u64,
    stream_epoch: u64,
    before_line: u64,
    /// Requests sent in this episode.
    attempts: u32,
    /// `true` while the newest request can still be answered; `false` during a retry backoff.
    awaiting_answer: bool,
    /// Doublings of the answer time of this request.
    doublings: u32,
    /// When the next request goes out: at the end of the backoff, which follows the answer time
    /// while `awaiting_answer`. Until then, a late answer still counts.
    due_at: Instant,
}

impl HistoryWait {
    /// The request was sent, or a part of its answer arrived. A page has a limited number of parts
    /// and each part counts one time, so a request cannot wait for ever.
    fn wait_for_answer(&mut self, now: Instant) {
        self.due_at = now + answer_time(self.doublings) + retry_backoff_for_attempt(self.attempts);
    }
}

#[derive(Default)]
pub(super) struct ConversationHistorySubState {
    supported: bool,
    next_request_id: u64,
    /// Doublings of the answer time that this connection needs. Kept for the next pages, so a
    /// steady slow link does not load each page two times.
    doublings: u32,
    pending: VecDeque<ConversationHistoryRequest>,
    waits: HashMap<PanelKey, HistoryWait>,
}

impl ConversationHistorySubState {
    pub(super) fn supported(&self) -> bool {
        self.supported
    }

    /// A connection start or end: no request and no backoff survives it. Each panel that had a
    /// request gets a new history generation, so the view asks again on the next connection.
    pub(super) fn reset(&mut self, supported: bool, states: &mut HashMap<PanelKey, RemoteConversationState>) {
        self.supported = supported;
        self.doublings = 0;
        self.pending.clear();
        for (key, _) in self.waits.drain() {
            if let Some(state) = states.get_mut(&key) {
                state.note_history_request_dropped();
            }
        }
    }

    pub(super) fn retain_panels(&mut self, wanted: &HashSet<PanelKey>) {
        self.waits.retain(|key, _| wanted.contains(key));
        self.pending
            .retain(|req| wanted.contains(&(req.node_id.clone(), req.panel_id.clone())));
    }

    /// End the request and the backoff of one panel (new stream epoch, a tail with no history
    /// above it, fallback, page release).
    /// Returns `true` when the panel had a request.
    pub(super) fn cancel_panel(&mut self, key: &PanelKey) -> bool {
        self.pending.retain(|req| req.node_id != key.0 || req.panel_id != key.1);
        self.waits.remove(key).is_some()
    }

    /// A new full document of the same epoch can remove the cause of a failed request, so a
    /// retry in backoff becomes due now. The attempt count stays, so the backoff keeps its length
    /// if the request fails again.
    pub(super) fn full_applied(&mut self, key: &PanelKey, now: Instant) {
        if let Some(wait) = self.waits.get_mut(key)
            && !wait.awaiting_answer
        {
            wait.due_at = wait.due_at.min(now);
        }
    }

    pub(super) fn is_loading(&self, key: &PanelKey) -> bool {
        self.waits.contains_key(key)
    }

    pub(super) fn has_pending_outbound(&self, now: Instant) -> bool {
        self.supported && (!self.pending.is_empty() || self.waits.values().any(|wait| now >= wait.due_at))
    }

    pub(super) fn next_wait(&self, now: Instant) -> Option<Duration> {
        if !self.supported {
            return None;
        }
        self.waits
            .values()
            .map(|wait| wait.due_at.saturating_duration_since(now))
            .min()
    }

    /// The view asks for one older page. Returns `false` while the panel has a request:
    /// [`Self::take_outbound`] alone sends it again.
    pub(super) fn request(
        &mut self,
        key: &PanelKey,
        states: &mut HashMap<PanelKey, RemoteConversationState>,
        now: Instant,
    ) -> bool {
        self.supported && !self.waits.contains_key(key) && self.send(key, 0, states, now)
    }

    /// Queue one request built from the current panel state. Ends the episode when the state has
    /// nothing older to ask for.
    fn send(
        &mut self,
        key: &PanelKey,
        earlier_attempts: u32,
        states: &mut HashMap<PanelKey, RemoteConversationState>,
        now: Instant,
    ) -> bool {
        self.cancel_panel(key);
        let Some(state) = states.get_mut(key) else {
            return false;
        };
        state.clear_partial_history();
        let stream_epoch = state.stream_epoch();
        if stream_epoch == 0 || !state.has_more_above() {
            return false;
        }
        let Some(before_line) = state.oldest_loaded_line() else {
            return false;
        };
        self.next_request_id = self.next_request_id.saturating_add(1).max(1);
        let request_id = self.next_request_id;
        let mut wait = HistoryWait {
            request_id,
            stream_epoch,
            before_line,
            attempts: earlier_attempts.saturating_add(1),
            awaiting_answer: true,
            doublings: self.doublings,
            due_at: now,
        };
        wait.wait_for_answer(now);
        self.waits.insert(key.clone(), wait);
        self.pending.push_back(ConversationHistoryRequest {
            node_id: key.0.clone(),
            panel_id: key.1.clone(),
            subscriber_id: 0,
            request_id,
            stream_epoch,
            before_line,
        });
        true
    }

    /// Send again each request whose backoff ended, then drain the queue.
    pub(super) fn take_outbound(
        &mut self,
        states: &mut HashMap<PanelKey, RemoteConversationState>,
        sent: &HashSet<PanelKey>,
        now: Instant,
        out: &mut Vec<EnvelopePayload>,
    ) {
        if self.supported {
            let mut due = Vec::new();
            for (key, wait) in self.waits.iter().filter(|(_, wait)| now >= wait.due_at) {
                if wait.awaiting_answer {
                    let longer = wait.doublings.saturating_add(1).min(MAX_ANSWER_TIME_DOUBLINGS);
                    self.doublings = self.doublings.max(longer);
                }
                due.push((key.clone(), wait.attempts));
            }
            due.sort();
            for (key, attempts) in due {
                self.send(&key, attempts, states, now);
            }
        }
        while let Some(req) = self.pending.pop_front() {
            if self.supported && sent.contains(&(req.node_id.clone(), req.panel_id.clone())) {
                out.push(EnvelopePayload::ConversationHistoryRequest(req));
            }
        }
    }

    pub(super) fn apply_page(
        &mut self,
        msg: ConversationHistoryPage,
        states: &mut HashMap<PanelKey, RemoteConversationState>,
        now: Instant,
    ) {
        let key = (msg.node_id.clone(), msg.panel_id.clone());
        let Some(wait) = self.waits.get_mut(&key) else {
            return;
        };
        if !wait.awaiting_answer
            || msg.request_id != wait.request_id
            || msg.stream_epoch != wait.stream_epoch
            || msg.before_line != wait.before_line
        {
            return;
        }
        let Some(state) = states.get_mut(&key) else {
            self.waits.remove(&key);
            return;
        };
        match state.apply_history_page(msg) {
            Ok(None) => wait.wait_for_answer(now),
            Ok(Some(ConversationHistoryOutcome::Ok | ConversationHistoryOutcome::NoMoreHistory)) => {
                self.waits.remove(&key);
            }
            Ok(Some(ConversationHistoryOutcome::StaleEpoch | ConversationHistoryOutcome::Unavailable)) | Err(_) => {
                state.clear_partial_history();
                wait.awaiting_answer = false;
                wait.due_at = now + retry_backoff_for_attempt(wait.attempts);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument};
    use horizon_sync_protocol::{conversation_full_chunks_from_document, conversation_history_error_page};

    use super::*;

    #[test]
    fn sync_history_reply_for_another_line_cannot_end_or_repeat_the_request() {
        let now = Instant::now();
        let key = ("home".to_owned(), "panel".to_owned());
        let block = Block {
            id: BlockId::new(2_200),
            body: BlockBody::Divider("Earlier session".to_owned()),
        };
        let doc = ConversationDocument::from_parts(true, vec![block], None, 1, Vec::new());
        let mut full = conversation_full_chunks_from_document(&key.0, &key.1, 0, 10, &doc)
            .expect("full")
            .pop()
            .expect("one chunk");
        full.has_more_above = true;
        full.unloaded_older_rows = 2_200;
        let mut state = RemoteConversationState::new();
        assert!(state.apply_full(full).expect("apply full"));
        let before = state.snapshot();
        let mut states = HashMap::from([(key.clone(), state)]);
        let mut history = ConversationHistorySubState::default();
        history.reset(true, &mut states);
        assert!(history.request(&key, &mut states, now));
        let req = history.pending.pop_front().expect("one request");
        let answer = |line| {
            conversation_history_error_page(
                &key.0,
                &key.1,
                0,
                req.request_id,
                req.stream_epoch,
                line,
                ConversationHistoryOutcome::NoMoreHistory,
            )
        };
        for wrong in [0, req.before_line + 1] {
            history.apply_page(answer(wrong), &mut states, now);
            assert!(history.is_loading(&key));
            assert_eq!(states[&key].snapshot(), before);
            assert!(!history.request(&key, &mut states, now));
            assert!(!history.has_pending_outbound(now));
        }
        history.apply_page(answer(req.before_line), &mut states, now);
        assert!(!history.is_loading(&key));
        assert!(!states[&key].has_more_above());
        assert!(!history.request(&key, &mut states, now));
    }
}

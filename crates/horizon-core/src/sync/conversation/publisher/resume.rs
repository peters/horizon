//! A brief gap with no subscriber need not renumber an unchanged terminal.
//! Keep only identifiers and coordinates. The worker, documents, file positions
//! and all subscriber state still go away with the last subscription.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use horizon_conversation::{AgentKind, ConversationDocument};
use horizon_sync_protocol::ConversationSubscribe;

use super::{MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER, PanelConversationState, SentFallback};
use crate::panel::conversation::GridSnapshot;

const RESUME_LIMIT: Duration = Duration::from_secs(90);

/// A new history worker cannot answer an older file or picture request until
/// it sends that page to this subscriber. Reload such pages normally.
#[derive(Default)]
pub(super) enum ServedPages {
    #[default]
    None,
    Text,
    WithAssets,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Coordinates {
    base: u64,
    first: u64,
    tail: u64,
    end: u64,
}

impl From<&GridSnapshot> for Coordinates {
    fn from(snapshot: &GridSnapshot) -> Self {
        Self {
            base: snapshot.base_line,
            first: snapshot.min_surviving_hrow,
            tail: snapshot.tail_hist_start_hrow,
            end: snapshot.total_hist_rows_pushed,
        }
    }
}

pub(super) struct PreviousStream {
    node_id: String,
    panel_id: String,
    terminal: u64,
    generation: u64,
    kind: AgentKind,
    coordinates: Coordinates,
    first_block: u64,
    epoch: u64,
    revision: u64,
    stopped: Instant,
}

#[derive(Default)]
pub(super) struct RecentStreams(VecDeque<PreviousStream>);

impl RecentStreams {
    pub(super) fn remember(&mut self, node: &str, panel: &str, subscriber: u64, state: &PanelConversationState) {
        let Some(last) = state.subscribers.get(&subscriber) else {
            return;
        };
        let (Some(generation), Some(coordinates), Some(doc)) =
            (state.last_submitted_gen, state.coordinates, state.current_doc.as_ref())
        else {
            return;
        };
        if state.subscribers.len() != 1
            || !matches!(state.older_history.served, ServedPages::Text)
            || state.last_applied_seq != state.next_request_seq
            || state.alternate_screen
            || last.last_sent_revision != doc.revision
            || !state.tail_extent.effective_for_doc(doc).has_more_above
            || !doc.queued_previews.is_empty()
        {
            return;
        }
        let Some(first) = doc.blocks.first() else {
            return;
        };
        if self.0.len() == MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER {
            self.0.pop_front();
        }
        self.0.push_back(PreviousStream {
            node_id: node.to_owned(),
            panel_id: panel.to_owned(),
            terminal: state.term_id,
            generation,
            kind: state.agent_kind,
            coordinates,
            first_block: first.id.line(),
            epoch: state.stream_epoch,
            revision: doc.revision,
            stopped: Instant::now(),
        });
    }

    pub(super) fn take(&mut self, sub: &ConversationSubscribe) -> Option<PreviousStream> {
        let i = self
            .0
            .iter()
            .position(|old| old.panel_id == sub.panel_id && old.node_id == sub.node_id)?;
        let old = self.0.remove(i)?;
        (old.epoch == sub.stream_epoch && old.revision == sub.last_revision).then_some(old)
    }
}

impl PanelConversationState {
    pub(super) fn extract_tail(&mut self, term: &crate::SyncTerminalHandle, generation: u64) -> GridSnapshot {
        let mut snapshot = term.extract_conversation_snapshot(&mut self.scroll_tracker);
        if let Some(old) = &self.previous_stream
            && self.term_id == old.terminal
            && self.agent_kind == old.kind
            && generation == old.generation
            && old.stopped.elapsed() < RESUME_LIMIT
            && !snapshot.is_alternate_screen()
            && snapshot.min_surviving_hrow == old.coordinates.first
            && snapshot.total_hist_rows_pushed == old.coordinates.end
        {
            self.scroll_tracker.extend_reconnected_tail(
                &mut snapshot,
                term,
                generation,
                old.coordinates.tail,
                old.coordinates.base,
            );
        }
        snapshot
    }

    /// Decide once, after a fresh extraction and before assigning the first
    /// published revision. An untrusted resume base alone never sets an epoch.
    pub(super) fn resume_if_unchanged(&mut self, generation: u64, doc: &ConversationDocument) {
        let Some(old) = self.previous_stream.take() else {
            return;
        };
        if self.subscribers.len() != 1
            || self
                .subscribers
                .values()
                .any(|sub| sub.resume_base != Some((old.epoch, old.revision)) || sub.force_reply)
            || self.term_id != old.terminal
            || self.agent_kind != old.kind
            || generation != old.generation
            || self.last_submitted_gen != Some(old.generation)
            || self.last_applied_seq != self.next_request_seq
            || self.coordinates != Some(old.coordinates)
            || old.stopped.elapsed() >= RESUME_LIMIT
            || !self.tail_extent.effective_for_doc(doc).has_more_above
            || doc
                .blocks
                .first()
                .is_none_or(|first| first.id.line() != old.first_block)
            || SentFallback::for_document(doc).is_some()
            || !doc.queued_previews.is_empty()
        {
            return;
        }

        // There is no delta base in a new worker. The normal commit assigns
        // a strictly newer revision and sends a fresh full document.
        self.stream_epoch = old.epoch;
        self.published_revision = old.revision;
        self.older_history.served = ServedPages::Text;
    }
}

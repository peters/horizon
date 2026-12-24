//! A client that comes back gets only what changed (`conversation-resume-v1`).
//!
//! After the last unsubscribe the publisher holds the state of the panel for [`RESUME_LIMIT`]: the
//! stream epoch, the published revisions and the row tracker, which gives the same block lines to
//! the same rows. The worker, the history source and all subscriber state go away.
//!
//! Held state is a base for a comparison and never a document to send. After a return the
//! publisher sends no document before a new build of the live terminal gives one. Thus a change of
//! the source always wins: another terminal, another agent or a tracker restart starts a new
//! stream epoch. The held rows must also be equal to the rows of the terminal, because no
//! snapshot followed the output in the meantime. A request for a file or picture can name a held
//! revision. It gets the access checks of that moment, as in a live panel.

use std::collections::{HashSet, VecDeque};
use std::mem::size_of;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use horizon_conversation::AgentKind;
use horizon_sync_protocol::ConversationSubscribe;

use super::super::document_size::document_bytes;
use super::{
    CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher, PanelConversationState, PanelHistoryState, SentFallback,
};
use crate::panel::PanelId;
use crate::terminal::SyncTerminalHandle;

/// Time that the state of a panel stays after its last unsubscribe. A person starts work, lets the
/// screen of the away device go off and comes back some minutes later for the answer. A held panel
/// has no worker, so its cost is only the memory, which [`MAX_HELD_BYTES`] limits.
pub(super) const RESUME_LIMIT: Duration = Duration::from_mins(30);

/// Limit for the held state of all panels together. The oldest state goes first.
pub(super) const MAX_HELD_BYTES: usize = 16 * 1024 * 1024;

/// Limit for the held state of one panel. Its oldest revisions go first. The last one stays, also
/// when it alone is larger than this limit.
pub(super) const MAX_HELD_PANEL_BYTES: usize = 4 * 1024 * 1024;

/// A new history worker cannot answer an older file or picture request until
/// it sends that page to this subscriber. Reload such pages normally.
#[derive(Default)]
pub(super) enum ServedPages {
    #[default]
    None,
    Text,
    WithAssets,
}

struct HeldPanel {
    panel_id: String,
    state: PanelConversationState,
    bytes: usize,
    expires: Instant,
}

/// The held panels, oldest first.
#[derive(Default)]
pub(super) struct HeldPanels(VecDeque<HeldPanel>);

impl HeldPanels {
    /// Hold the state of a panel that lost its last subscriber.
    pub(super) fn hold(&mut self, panel_id: &str, mut state: PanelConversationState, now: Instant) {
        self.forget(panel_id);
        self.expire(now);
        let Some(bytes) = state.prepare_to_hold() else {
            return;
        };
        self.0.push_back(HeldPanel {
            panel_id: panel_id.to_owned(),
            state,
            bytes,
            expires: now + RESUME_LIMIT,
        });
        while self.bytes() > MAX_HELD_BYTES {
            self.0.pop_front();
        }
    }

    /// Give the held state of a panel back, one time. A cursor above the last published revision
    /// names a document that this stream epoch never had, so that state cannot continue.
    fn take(&mut self, sub: &ConversationSubscribe, now: Instant) -> Option<PanelConversationState> {
        self.expire(now);
        let index = self.0.iter().position(|held| held.panel_id == sub.panel_id)?;
        let state = self.0.remove(index)?.state;
        let unknown = sub.stream_epoch == state.stream_epoch && sub.last_revision > state.published_revision;
        (!unknown).then_some(state)
    }

    pub(super) fn forget(&mut self, panel_id: &str) {
        self.0.retain(|held| held.panel_id != panel_id);
    }

    /// Drop the state of each panel that closed or that nobody came back to in time.
    pub(super) fn prune(&mut self, live: &HashSet<&str>, now: Instant) {
        self.expire(now);
        self.0.retain(|held| live.contains(held.panel_id.as_str()));
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    fn expire(&mut self, now: Instant) {
        self.0.retain(|held| now < held.expires);
    }

    fn bytes(&self) -> usize {
        self.0.iter().map(|held| held.bytes).sum()
    }

    #[cfg(test)]
    pub(super) fn held_bytes(&self) -> (usize, usize) {
        (self.0.len(), self.bytes())
    }

    /// Let `by` pass for the held state.
    #[cfg(test)]
    pub(super) fn age(&mut self, by: Duration) {
        for held in &mut self.0 {
            held.expires -= by;
        }
    }
}

impl ConversationPublisher {
    /// Make the state of a panel that has no subscriber: continue the held state, or start a new
    /// stream epoch. `can_continue` compares the held state with the rows of the terminal. The next
    /// step compares the terminal and the agent.
    pub(super) fn open_panel(
        &mut self,
        sub: &ConversationSubscribe,
        agent_kind: AgentKind,
        term_id: u64,
        can_continue: impl FnOnce(&PanelConversationState) -> bool,
    ) {
        let worker_id = self.alloc_worker_id();
        let now = Instant::now();
        let held = self.held.take(sub, now).filter(can_continue);
        let state = if let Some(mut held) = held {
            held.continue_as(worker_id, self.pictures.issued_seq(), now);
            held
        } else {
            PanelConversationState::new(worker_id, agent_kind, term_id)
        };
        self.panels.insert(sub.panel_id.clone(), state);
        self.panel_order.push_back(sub.panel_id.clone());
    }
}

impl PanelConversationState {
    /// Drop what must not outlive the subscription and return the size of the rest. `None` when
    /// a client that comes back cannot use this state as a base.
    fn prepare_to_hold(&mut self) -> Option<usize> {
        let last = self.history.back()?;
        if self.alternate_screen
            || SentFallback::for_document(last).is_some()
            || matches!(self.older_history.served, ServedPages::WithAssets)
        {
            return None;
        }
        // Without a current document the publisher sends nothing until a new build.
        self.current_doc = None;
        self.source_doc = None;
        self.subscribers.clear();
        let served = std::mem::take(&mut self.older_history.served);
        self.older_history = PanelHistoryState::default();
        self.older_history.served = served;

        let sizes: Vec<usize> = self.history.iter().map(|doc| document_bytes(doc)).collect();
        let mut bytes = size_of::<HeldPanel>() + self.scroll_tracker.retained_bytes() + sizes.iter().sum::<usize>();
        for size in &sizes[..sizes.len() - 1] {
            if bytes <= MAX_HELD_PANEL_BYTES {
                break;
            }
            self.history.pop_front();
            bytes -= size;
        }
        Some(bytes)
    }

    /// Whether the terminal still has the rows that the next snapshot takes from this state.
    /// Without output since the last snapshot there is nothing to compare.
    pub(super) fn rows_match(&self, term: &SyncTerminalHandle) -> bool {
        self.last_submitted_gen == Some(term.output_wake.generation())
            || term.matches_conversation_rows(&self.scroll_tracker)
    }

    /// Continue the stream epoch of held state with a new worker. The first build commits the
    /// next revision, so a client gets the difference from the revision that it names.
    fn continue_as(&mut self, worker_id: PanelId, issued_seq: u64, now: Instant) {
        self.worker_id = worker_id;
        (self.reply_tx, self.reply_rx) = mpsc::channel();
        self.next_request_seq = 0;
        self.last_applied_seq = 0;
        self.last_submitted_gen = None;
        self.last_build_submitted_at = None;
        self.last_source_revision = None;
        self.stamps_unpublished = false;
        self.last_stamp_revision_at = None;
        self.pictures.restart_jobs(issued_seq, now);
    }

    /// The panel shows no live document after a return, and no build confirmed the held revisions.
    /// Give them up, so the next live document starts a new stream epoch.
    pub(super) fn drop_unconfirmed_revisions(&mut self) {
        if self.current_doc.is_none() && !self.history.is_empty() {
            self.rotate_epoch();
        }
    }

    /// Answer a client whose cursor is the current revision, as when it comes back before the
    /// home sees that its old session ended. A delta must name a newer revision than its base, so
    /// commit the same document one time more. A client that waits for its send interval waits
    /// here too, so repeated subscribes cannot use up the revision history.
    pub(super) fn answer_current_cursor(&mut self, now: Instant) {
        let Some(doc) = &self.current_doc else {
            return;
        };
        let cursor = Some((self.stream_epoch, doc.revision));
        let answer_due = self.subscribers.values().any(|sub| {
            sub.resume_base == cursor
                && !sub.force_reply
                && sub
                    .last_sent_at
                    .is_none_or(|at| now >= at + CONVERSATION_MIN_UPDATE_INTERVAL)
        });
        if answer_due {
            let doc = Arc::clone(doc);
            self.commit_published_document(doc, 0);
        }
    }
}

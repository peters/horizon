use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{AgentKind, ConversationDocument};
use horizon_sync_protocol::{ConversationFallbackReason, ConversationSubscribe, ConversationTail, EnvelopePayload};

use super::{
    ConversationPublisher, MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL, MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER,
    SubscriberSendState, emit_fallback_to_all, emit_panel_document, fallback_payload,
};
use crate::panel::conversation::ConversationWorker;

#[derive(Clone)]
pub(crate) enum SyntheticPanelState {
    Doc(Arc<ConversationDocument>),
    AlternateScreen,
    AgentExited,
}

impl ConversationPublisher {
    /// Time that the state of a panel stays after its last unsubscribe.
    pub(crate) const RESUME_LIMIT: Duration = super::resume::RESUME_LIMIT;

    pub(crate) fn worker_is_running(&self) -> bool {
        self.worker.as_ref().is_some_and(ConversationWorker::is_running)
    }

    pub(crate) fn panel_count(&self) -> usize {
        self.panels.len()
    }

    pub(crate) fn subscriber_subscription_count(&self, subscriber_id: u64) -> usize {
        self.subscriptions_per_subscriber
            .get(&subscriber_id)
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn panel_history_len(&self, panel_id: &str) -> usize {
        self.panels.get(panel_id).map_or(0, |st| st.history.len())
    }

    pub(crate) fn panel_subscriber_count(&self, panel_id: &str) -> usize {
        self.panels.get(panel_id).map_or(0, |st| st.subscribers.len())
    }

    pub(crate) fn panel_stream_epoch(&self, panel_id: &str) -> Option<u64> {
        self.panels.get(panel_id).map(|st| st.stream_epoch)
    }

    pub(crate) fn panel_published_revision(&self, panel_id: &str) -> Option<u64> {
        self.panels.get(panel_id).map(|st| st.published_revision)
    }

    /// The terminal has `rows` more rows above the live tail.
    pub(crate) fn set_tail_extent_synthetic(&mut self, panel_id: &str, rows: u32) {
        if let Some(state) = self.panels.get_mut(panel_id) {
            state.tail_extent = super::TailHistoryExtent {
                has_more_above: rows > 0,
                unloaded_older_rows: rows,
                loaded_history_rows: 0,
            };
        }
    }

    /// The next synthetic documents come with this suggestion.
    pub(crate) fn set_prompt_suggestion_synthetic(&mut self, panel_id: &str, text: &str) {
        if let Some(state) = self.panels.get_mut(panel_id) {
            state.prompt_suggestion = Some(text.to_owned());
        }
    }

    /// The next synthetic documents come from a screen that is (not) ready for a first message.
    pub(crate) fn set_start_page_synthetic(&mut self, panel_id: &str, ready: bool) {
        if let Some(state) = self.panels.get_mut(panel_id) {
            state.start_page = ready;
        }
    }

    /// The synthetic subscription of this device asked for the end of the conversation.
    pub(crate) fn set_tail_synthetic(
        &mut self,
        panel_id: &str,
        subscriber_id: u64,
        cursor: (u64, u64),
        tail: ConversationTail,
    ) {
        let request = ConversationSubscribe {
            stream_epoch: cursor.0,
            last_revision: cursor.1,
            tail: Some(tail),
            ..ConversationSubscribe::default()
        };
        let state = self.panels.get_mut(panel_id).expect("a panel");
        let subscriber = state.subscribers.get_mut(&subscriber_id).expect("a subscriber");
        subscriber.window = super::TailWindow::requested(&request);
    }

    /// Number of held panels and their estimated size in bytes.
    pub(crate) fn held_panels(&self) -> (usize, usize) {
        self.held.held_bytes()
    }

    /// Let `by` pass for the held panels.
    pub(crate) fn age_held_panels(&mut self, by: Duration) {
        self.held.age(by);
    }

    pub(crate) fn reset_panel_chain_synthetic(&mut self, panel_id: &str) {
        if let Some(state) = self.panels.get_mut(panel_id) {
            state.current_doc = None;
            state.source_doc = None;
            state.rotate_epoch();
        }
    }

    pub(crate) fn step_synthetic(
        &mut self,
        node_id: &str,
        live_panels: &HashMap<String, SyntheticPanelState>,
        now: Instant,
    ) -> (Vec<EnvelopePayload>, Option<Instant>) {
        if self.panels.is_empty() {
            return (Vec::new(), None);
        }
        if let Some(first) = self.panel_order.pop_front() {
            self.panel_order.push_back(first);
        }
        let order: Vec<String> = self.panel_order.iter().cloned().collect();
        let mut fallbacks_out = Vec::new();
        let mut data_out = Vec::new();
        let mut next_wake: Option<Instant> = None;
        let mut closed_panels = Vec::new();

        for pid in &order {
            let Some(state) = self.panels.get_mut(pid) else {
                continue;
            };
            let Some(synth) = live_panels.get(pid) else {
                closed_panels.push(pid.clone());
                continue;
            };
            match synth {
                SyntheticPanelState::AgentExited => {
                    emit_fallback_to_all(
                        node_id,
                        pid,
                        state,
                        ConversationFallbackReason::AgentExited,
                        now,
                        &mut fallbacks_out,
                        &mut next_wake,
                    );
                }
                SyntheticPanelState::AlternateScreen => {
                    state.alternate_screen = true;
                    emit_fallback_to_all(
                        node_id,
                        pid,
                        state,
                        ConversationFallbackReason::AlternateScreen,
                        now,
                        &mut fallbacks_out,
                        &mut next_wake,
                    );
                }
                SyntheticPanelState::Doc(doc) => {
                    state.alternate_screen = false;
                    let suggestion = state.prompt_suggestion.clone();
                    state.record_source_document(Arc::clone(doc), None, suggestion);
                    state.answer_current_cursor(now);
                    if let Some(current) = state.current_doc.clone() {
                        emit_panel_document(
                            node_id,
                            pid,
                            state,
                            &current,
                            now,
                            &mut fallbacks_out,
                            &mut data_out,
                            &mut next_wake,
                        );
                    }
                }
            }
        }
        for pid in closed_panels {
            self.remove_panel_and_notify(node_id, &pid, &mut fallbacks_out);
        }
        self.shutdown_worker_if_idle();
        fallbacks_out.extend(data_out);
        (fallbacks_out, next_wake)
    }

    pub(crate) fn subscribe_synthetic(
        &mut self,
        node_id: &str,
        panel_id: &str,
        subscriber_id: u64,
        stream_epoch: u64,
        last_revision: u64,
        panel_exists: bool,
    ) -> Vec<EnvelopePayload> {
        if subscriber_id == 0 {
            return Vec::new();
        }
        if !panel_exists {
            return vec![fallback_payload(
                node_id,
                panel_id,
                subscriber_id,
                0,
                ConversationFallbackReason::PanelClosed,
            )];
        }
        let is_existing = self
            .panels
            .get(panel_id)
            .is_some_and(|st| st.subscribers.contains_key(&subscriber_id));
        if !is_existing {
            if self.subscriber_subscription_count(subscriber_id) >= MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER {
                return vec![fallback_payload(
                    node_id,
                    panel_id,
                    subscriber_id,
                    0,
                    ConversationFallbackReason::Unavailable,
                )];
            }
            if let Some(st) = self.panels.get(panel_id)
                && st.subscribers.len() >= MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL
            {
                return vec![fallback_payload(
                    node_id,
                    panel_id,
                    subscriber_id,
                    0,
                    ConversationFallbackReason::Unavailable,
                )];
            }
        }
        if !self.panels.contains_key(panel_id) {
            let sub = ConversationSubscribe {
                node_id: node_id.to_owned(),
                panel_id: panel_id.to_owned(),
                last_revision,
                subscriber_id,
                stream_epoch,
                tail: None,
            };
            self.open_panel(&sub, AgentKind::Claude, 1, |_| true);
        }
        if !is_existing {
            self.record_sub(subscriber_id);
        }
        if let Some(state) = self.panels.get_mut(panel_id) {
            let prev_sent_at = state.subscribers.get(&subscriber_id).and_then(|s| s.last_sent_at);
            let resume_base = (stream_epoch > 0 && last_revision > 0).then_some((stream_epoch, last_revision));
            state.subscribers.insert(
                subscriber_id,
                SubscriberSendState {
                    needs_full: resume_base.is_none(),
                    resume_base,
                    last_sent_at: prev_sent_at,
                    ..SubscriberSendState::default()
                },
            );
        }
        Vec::new()
    }
}

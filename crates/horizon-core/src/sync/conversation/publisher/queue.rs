//! Home message-queue merging and subscriber update emission for [`ConversationPublisher`].

use std::time::Instant;

use horizon_sync_protocol::{ConversationFallbackReason, EnvelopePayload};

use super::fallback::{SentFallback, fallback_payload};
use super::history::{build_delta, build_full_payloads};
use super::pieces::PublishedDocument;
use super::{CONVERSATION_MIN_UPDATE_INTERVAL, PanelConversationState, without_unfound_guesses};
use crate::panel::conversation::{PanelMessageQueueHandle, document_with_home_queue};

impl PanelConversationState {
    pub(super) fn sync_home_queue(&mut self, queue: &PanelMessageQueueHandle) -> bool {
        let rev = queue.revision();
        if rev == self.last_queue_revision {
            return false;
        }
        self.last_queue_revision = rev;
        let next_previews = queue.previews();
        if next_previews == self.home_queued_previews {
            return false;
        }
        self.home_queued_previews = next_previews;
        true
    }

    pub(super) fn publish_home_queue_change(&mut self) {
        let Some(raw) = self.raw_source_doc.as_ref() else {
            return;
        };
        let mut merged = document_with_home_queue(raw, &self.home_queued_previews, None);
        self.pictures.stamp_document(&mut merged);
        let unchanged = self.source_doc.as_ref().is_some_and(|prev| {
            prev.queued_previews == merged.queued_previews && prev.has_conversation_form == merged.has_conversation_form
        });
        if unchanged {
            return;
        }
        let published = PublishedDocument::with_runs_in_pieces(without_unfound_guesses(&merged));
        self.source_doc = Some(merged);
        self.commit_published_document(published, 0);
    }
}

pub(super) fn emit_fallback_to_all(
    node_id: &str,
    panel_id: &str,
    state: &mut PanelConversationState,
    fallback: impl Into<SentFallback>,
    now: Instant,
    out: &mut Vec<EnvelopePayload>,
    next_wake: &mut Option<Instant>,
) {
    let fallback = fallback.into();
    state.drop_unconfirmed_revisions();
    state.older_history.served = super::resume::ServedPages::None;
    state.clear_history_access();
    let stream_epoch = state.stream_epoch;
    for (&subscriber_id, sub) in &mut state.subscribers {
        let state_changed = sub.last_sent_fallback != Some(fallback);
        if !state_changed && !sub.force_reply {
            continue;
        }
        if let Some(last_at) = sub.last_sent_at {
            let due = last_at + CONVERSATION_MIN_UPDATE_INTERVAL;
            if now < due {
                *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
                continue;
            }
        }
        out.push(fallback_payload(
            node_id,
            panel_id,
            subscriber_id,
            stream_epoch,
            fallback,
        ));
        sub.last_sent_fallback = Some(fallback);
        sub.last_sent_revision = 0;
        sub.needs_full = true;
        sub.force_reply = false;
        sub.resume_base = None;
        sub.last_sent_at = Some(now);
    }
}

pub(super) fn emit_document_updates(
    node_id: &str,
    panel_id: &str,
    state: &mut PanelConversationState,
    now: Instant,
    fallbacks_out: &mut Vec<EnvelopePayload>,
    data_out: &mut Vec<EnvelopePayload>,
    next_wake: &mut Option<Instant>,
) {
    let mut sub_ids: Vec<u64> = state.subscribers.keys().copied().collect();
    sub_ids.sort_unstable();
    for subscriber_id in sub_ids {
        let (Some(sub), Some(doc)) = (state.subscribers.get(&subscriber_id), &state.current_doc) else {
            continue;
        };
        let needs_send = sub.needs_full
            || sub.force_reply
            || sub.last_sent_fallback.is_some()
            || sub.resume_base.is_some()
            || sub.last_sent_revision != doc.revision;
        if !needs_send {
            continue;
        }
        if let Some(last_at) = sub.last_sent_at {
            let due = last_at + CONVERSATION_MIN_UPDATE_INTERVAL;
            if now < due {
                *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
                continue;
            }
        }

        let force_reply = sub.force_reply;
        let base_rev = if sub.needs_full || sub.last_sent_fallback.is_some() {
            None
        } else {
            sub.resume_base
                .or_else(|| (sub.last_sent_revision > 0).then_some((state.stream_epoch, sub.last_sent_revision)))
        };

        let sent = build_delta(node_id, panel_id, subscriber_id, base_rev, force_reply, state)
            .or_else(|| build_full_payloads(node_id, panel_id, subscriber_id, state));

        if let Some(payloads) = sent {
            let emitted = !payloads.is_empty();
            data_out.extend(payloads);
            state.history.mark_newest_sent();
            // A change that went in parts gave the document a new revision.
            if let (Some(sub_mut), Some(doc)) = (state.subscribers.get_mut(&subscriber_id), &state.current_doc) {
                sub_mut.last_sent_revision = doc.revision;
                sub_mut.last_sent_fallback = None;
                sub_mut.needs_full = false;
                sub_mut.force_reply = false;
                sub_mut.resume_base = None;
                if emitted {
                    if state.tail_extent.has_more_above {
                        sub_mut.record_history_base(doc.revision);
                    }
                    sub_mut.last_sent_at = Some(now);
                }
            }
        } else if let Some(sub_mut) = state.subscribers.get_mut(&subscriber_id)
            && (sub_mut.last_sent_fallback != Some(ConversationFallbackReason::Unavailable.into())
                || sub_mut.force_reply)
        {
            fallbacks_out.push(fallback_payload(
                node_id,
                panel_id,
                subscriber_id,
                state.stream_epoch,
                ConversationFallbackReason::Unavailable,
            ));
            state.older_history.forget_sent_files(subscriber_id);
            sub_mut.history_bases.clear();
            sub_mut.last_sent_fallback = Some(ConversationFallbackReason::Unavailable.into());
            sub_mut.last_sent_revision = 0;
            sub_mut.needs_full = true;
            sub_mut.force_reply = false;
            sub_mut.resume_base = None;
            sub_mut.last_sent_at = Some(now);
        }
    }
}

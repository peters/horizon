use std::collections::HashMap;

use horizon_sync_protocol::{ConversationFallbackReason, ConversationSubscribe, EnvelopePayload};

use super::{
    ConversationPublisher, MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL, MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER,
    fallback_payload,
};
use crate::sync::SyncPanelRegistration;

const MAX_DEFERRED_TOTAL: usize =
    MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER.saturating_mul(MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL);

/// Bounded buffer for `ConversationSubscribe` messages that arrive before the home
/// workstation has published its first board catalog.
#[derive(Default)]
pub(super) struct DeferredSubscribes {
    entries: HashMap<(u64, String), ConversationSubscribe>,
    per_subscriber: HashMap<u64, usize>,
}

impl DeferredSubscribes {
    pub(super) fn defer(&mut self, node_id: &str, sub: &ConversationSubscribe) -> Vec<EnvelopePayload> {
        if sub.node_id != node_id || sub.subscriber_id == 0 {
            return Vec::new();
        }
        let key = (sub.subscriber_id, sub.panel_id.clone());
        if let Some(existing) = self.entries.get_mut(&key) {
            *existing = sub.clone();
            return Vec::new();
        }
        let sub_count = self.per_subscriber.get(&sub.subscriber_id).copied().unwrap_or(0);
        if sub_count >= MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER || self.entries.len() >= MAX_DEFERRED_TOTAL {
            return vec![fallback_payload(
                node_id,
                &sub.panel_id,
                sub.subscriber_id,
                0,
                ConversationFallbackReason::Unavailable,
            )];
        }
        self.entries.insert(key, sub.clone());
        let entry = self.per_subscriber.entry(sub.subscriber_id).or_insert(0);
        *entry = entry.saturating_add(1);
        Vec::new()
    }

    pub(super) fn remove(&mut self, subscriber_id: u64, panel_id: &str) {
        if self.entries.remove(&(subscriber_id, panel_id.to_owned())).is_some()
            && let Some(count) = self.per_subscriber.get_mut(&subscriber_id)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.per_subscriber.remove(&subscriber_id);
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.per_subscriber.clear();
    }

    pub(super) fn take_sorted(&mut self) -> Vec<ConversationSubscribe> {
        if self.entries.is_empty() {
            return Vec::new();
        }
        let pending = std::mem::take(&mut self.entries);
        self.per_subscriber.clear();
        let mut subs: Vec<ConversationSubscribe> = pending.into_values().collect();
        subs.sort_by(|a, b| {
            a.subscriber_id
                .cmp(&b.subscriber_id)
                .then_with(|| a.panel_id.cmp(&b.panel_id))
        });
        subs
    }
}

impl ConversationPublisher {
    pub(crate) fn defer_subscribe(&mut self, node_id: &str, sub: &ConversationSubscribe) -> Vec<EnvelopePayload> {
        self.deferred.defer(node_id, sub)
    }

    pub(crate) fn flush_deferred_subscribes(
        &mut self,
        node_id: &str,
        panels: &[&SyncPanelRegistration],
    ) -> Vec<EnvelopePayload> {
        let pending = self.deferred.take_sorted();
        if pending.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for sub in pending {
            out.extend(self.handle_subscribe(node_id, &sub, panels));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::{
        ConversationFallbackReason, ConversationSubscribe, ConversationUnsubscribe, EnvelopePayload,
    };

    use super::{
        ConversationPublisher, DeferredSubscribes, MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL,
        MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER, MAX_DEFERRED_TOTAL,
    };

    fn make_sub(
        node_id: &str,
        panel_id: &str,
        subscriber_id: u64,
        stream_epoch: u64,
        last_revision: u64,
    ) -> ConversationSubscribe {
        ConversationSubscribe {
            node_id: node_id.to_owned(),
            panel_id: panel_id.to_owned(),
            subscriber_id,
            stream_epoch,
            last_revision,
            tail: None,
        }
    }

    fn assert_unavailable_fallback(payloads: &[EnvelopePayload], panel_id: &str, subscriber_id: u64) {
        assert_eq!(payloads.len(), 1);
        match &payloads[0] {
            EnvelopePayload::ConversationFallback(fb) => {
                assert_eq!(fb.node_id, "node-1");
                assert_eq!(fb.panel_id, panel_id);
                assert_eq!(fb.subscriber_id, subscriber_id);
                assert_eq!(fb.stream_epoch, 0);
                assert_eq!(fb.reason, ConversationFallbackReason::Unavailable as i32);
            }
            other => panic!("expected ConversationFallback, got {other:?}"),
        }
    }

    #[test]
    fn defer_enforces_per_device_limit_and_allows_replacement() {
        let mut deferred = DeferredSubscribes::default();
        for i in 0..MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER {
            let sub = make_sub("node-1", &format!("p-{i:03}"), 7, 1, i as u64);
            assert!(deferred.defer("node-1", &sub).is_empty());
        }

        // One more distinct panel for the same subscriber is rejected with Unavailable.
        let extra = make_sub("node-1", "p-overflow", 7, 1, 0);
        let rejected = deferred.defer("node-1", &extra);
        assert_unavailable_fallback(&rejected, "p-overflow", 7);

        // Replacing an already-deferred panel at the limit succeeds and updates the stored entry.
        let replacement = make_sub("node-1", "p-000", 7, 99, 42);
        assert!(deferred.defer("node-1", &replacement).is_empty());

        // Removing one panel frees capacity for another.
        deferred.remove(7, "p-001");
        assert!(deferred.defer("node-1", &extra).is_empty());

        let flushed = deferred.take_sorted();
        assert_eq!(flushed.len(), MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER);
        assert_eq!(flushed[0].panel_id, "p-000");
        assert_eq!(flushed[0].stream_epoch, 99);
        assert_eq!(flushed[0].last_revision, 42);
        assert!(flushed.iter().any(|s| s.panel_id == "p-overflow"));
        assert!(!flushed.iter().any(|s| s.panel_id == "p-001"));
    }

    #[test]
    fn defer_enforces_total_limit_across_subscribers() {
        let mut deferred = DeferredSubscribes::default();
        for sub_idx in 0..MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL {
            let subscriber_id = (sub_idx + 1) as u64;
            for panel_idx in 0..MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER {
                let sub = make_sub("node-1", &format!("p-{panel_idx:03}"), subscriber_id, 0, 0);
                assert!(deferred.defer("node-1", &sub).is_empty());
            }
        }
        assert_eq!(deferred.entries.len(), MAX_DEFERRED_TOTAL);

        // A brand-new subscriber cannot exceed the global cap.
        let fresh_subscriber = (MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL + 1) as u64;
        let overflow = make_sub("node-1", "p-000", fresh_subscriber, 0, 0);
        let rejected = deferred.defer("node-1", &overflow);
        assert_unavailable_fallback(&rejected, "p-000", fresh_subscriber);

        // Replacing an existing entry at the total limit still succeeds.
        let replace = make_sub("node-1", "p-000", 1, 5, 10);
        assert!(deferred.defer("node-1", &replace).is_empty());

        // Removing one entry frees a slot for the new subscriber.
        deferred.remove(1, "p-000");
        assert!(deferred.defer("node-1", &overflow).is_empty());
        assert_eq!(deferred.entries.len(), MAX_DEFERRED_TOTAL);
    }

    #[test]
    fn defer_replaces_repeated_subscribe_without_double_counting() {
        let mut deferred = DeferredSubscribes::default();
        assert!(deferred.defer("node-1", &make_sub("node-1", "p-1", 4, 1, 2)).is_empty());
        assert!(deferred.defer("node-1", &make_sub("node-1", "p-1", 4, 3, 8)).is_empty());
        assert_eq!(deferred.entries.len(), 1);
        assert_eq!(deferred.per_subscriber.get(&4).copied(), Some(1));

        let flushed = deferred.take_sorted();
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0].stream_epoch, 3);
        assert_eq!(flushed[0].last_revision, 8);
    }

    #[test]
    fn remove_on_unsubscribe_drops_entry_and_clears_zero_count() {
        let mut deferred = DeferredSubscribes::default();
        assert!(
            deferred
                .defer("node-1", &make_sub("node-1", "p-a", 10, 0, 0))
                .is_empty()
        );
        assert!(
            deferred
                .defer("node-1", &make_sub("node-1", "p-b", 10, 0, 0))
                .is_empty()
        );

        deferred.remove(10, "p-a");
        assert_eq!(deferred.per_subscriber.get(&10).copied(), Some(1));

        // Removing an absent entry is a no-op.
        deferred.remove(10, "p-missing");
        assert_eq!(deferred.per_subscriber.get(&10).copied(), Some(1));

        deferred.remove(10, "p-b");
        assert!(!deferred.per_subscriber.contains_key(&10));
        assert!(deferred.take_sorted().is_empty());
    }

    #[test]
    fn clear_on_reset_empties_entries_and_counts() {
        let mut deferred = DeferredSubscribes::default();
        for i in 0..MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER {
            assert!(
                deferred
                    .defer("node-1", &make_sub("node-1", &format!("p-{i}"), 3, 0, 0))
                    .is_empty()
            );
        }

        deferred.clear();
        assert!(deferred.entries.is_empty());
        assert!(deferred.per_subscriber.is_empty());

        // Subscriber can defer again after reset.
        assert!(
            deferred
                .defer("node-1", &make_sub("node-1", "p-after", 3, 0, 0))
                .is_empty()
        );
        let flushed = deferred.take_sorted();
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0].panel_id, "p-after");
    }

    #[test]
    fn take_sorted_flushes_in_deterministic_subscriber_and_panel_order() {
        let mut deferred = DeferredSubscribes::default();
        let inputs = [
            (20, "p-z"),
            (5, "p-b"),
            (20, "p-a"),
            (5, "p-a"),
            (12, "p-m"),
            (5, "p-c"),
        ];
        for (sub_id, panel_id) in inputs {
            assert!(
                deferred
                    .defer("node-1", &make_sub("node-1", panel_id, sub_id, 0, 0))
                    .is_empty()
            );
        }

        let flushed = deferred.take_sorted();
        let order: Vec<(u64, &str)> = flushed.iter().map(|s| (s.subscriber_id, s.panel_id.as_str())).collect();
        assert_eq!(
            order,
            vec![
                (5, "p-a"),
                (5, "p-b"),
                (5, "p-c"),
                (12, "p-m"),
                (20, "p-a"),
                (20, "p-z"),
            ]
        );
        assert!(deferred.take_sorted().is_empty());
    }

    #[test]
    fn defer_ignores_mismatched_node_or_zero_subscriber() {
        let mut deferred = DeferredSubscribes::default();
        assert!(
            deferred
                .defer("node-1", &make_sub("other-node", "p-1", 5, 0, 0))
                .is_empty()
        );
        assert!(deferred.defer("node-1", &make_sub("node-1", "p-1", 0, 0, 0)).is_empty());
        assert!(deferred.take_sorted().is_empty());
    }

    #[test]
    fn publisher_unsubscribe_removes_deferred_subscribe_before_flush() {
        let mut publisher = ConversationPublisher::default();
        assert!(
            publisher
                .defer_subscribe("node-1", &make_sub("node-1", "p-1", 11, 0, 0))
                .is_empty()
        );
        publisher.handle_unsubscribe(
            "node-1",
            &ConversationUnsubscribe {
                node_id: "node-1".to_owned(),
                panel_id: "p-1".to_owned(),
                subscriber_id: 11,
            },
        );
        assert!(publisher.flush_deferred_subscribes("node-1", &[]).is_empty());
        assert!(!publisher.has_active_subscriptions());
    }
}

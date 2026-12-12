use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use horizon_sync_protocol::{ConversationFallbackReason, EnvelopePayload, MAX_CONVERSATION_MESSAGE_BYTES};

use super::{
    CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher, NODE_ID, SyntheticPanelState, doc_with,
    sample_permission_prompt, text_block,
};

#[test]
fn approval_flag_changes_reach_each_subscriber_even_when_the_reason_stays_unavailable() {
    let mut publisher = ConversationPublisher::default();
    for subscriber in [7, 8] {
        assert!(
            publisher
                .subscribe_synthetic(NODE_ID, "p1", subscriber, 0, 0, true)
                .is_empty()
        );
    }
    // A block that cannot fit in one message also gives Unavailable, without the flag.
    let oversized = "z".repeat(MAX_CONVERSATION_MESSAGE_BYTES + 64);
    let mut last_sent = Instant::now();
    for (revision, open) in [(1, false), (2, true), (3, false)] {
        let mut doc = doc_with(revision, vec![text_block(1, &oversized)], None);
        Arc::make_mut(&mut doc).permission_prompt = open.then(sample_permission_prompt);
        let live = HashMap::from([("p1".into(), SyntheticPanelState::Doc(doc))]);
        let due = if revision > 1 {
            let next_due = last_sent + CONVERSATION_MIN_UPDATE_INTERVAL;
            let (early, wake) =
                publisher.step_synthetic(NODE_ID, &live, last_sent + CONVERSATION_MIN_UPDATE_INTERVAL / 2);
            assert!(early.is_empty());
            assert_eq!(wake, Some(next_due));
            next_due
        } else {
            last_sent
        };
        let (out, _) = publisher.step_synthetic(NODE_ID, &live, due);
        let mut subscribers = Vec::new();
        for frame in out {
            let EnvelopePayload::ConversationFallback(fallback) = frame else {
                panic!("expected an Unavailable fallback");
            };
            assert_eq!(fallback.reason, ConversationFallbackReason::Unavailable as i32);
            assert_eq!(fallback.approval_open, open);
            subscribers.push(fallback.subscriber_id);
        }
        subscribers.sort_unstable();
        assert_eq!(subscribers, [7, 8]);
        last_sent = due;
    }
}

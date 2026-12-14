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

#[test]
fn sync_question_fallback_keeps_the_epoch_and_only_flags_the_approval() {
    use horizon_conversation::{PermissionPrompt, PermissionPromptKind};

    let mut publisher = ConversationPublisher::default();
    for subscriber in [7, 8] {
        assert_eq!(publisher.subscribe_synthetic(NODE_ID, "p1", subscriber, 0, 0, true), []);
    }
    let question = PermissionPrompt {
        title: PermissionPrompt::TERMINAL_QUESTION_TITLE.into(),
        kind: PermissionPromptKind::Unknown,
        options: Vec::new(),
        target: None,
        default_option: None,
        ..sample_permission_prompt()
    };
    let approval = PermissionPrompt {
        title: question.title.clone(),
        ..sample_permission_prompt()
    };
    let mut now = Instant::now();
    let mut epoch = None;
    let mut unknown = question.clone();
    "Unrecognized prompt".clone_into(&mut unknown.title);
    let mut with_options = approval.clone();
    with_options.kind = PermissionPromptKind::Unknown;
    for (revision, prompt, flag) in [
        (1, Some(question.clone()), false),
        (2, Some(approval), true),
        (3, Some(question.clone()), false),
        (4, Some(unknown), true),
        (5, Some(question), false),
        (6, Some(with_options), true),
        (7, None, false),
    ] {
        let mut doc = doc_with(revision, vec![text_block(1, "Tide table")], None);
        Arc::make_mut(&mut doc).permission_prompt = prompt;
        let live = HashMap::from([("p1".into(), SyntheticPanelState::Doc(doc))]);
        let (out, _) = publisher.step_synthetic(NODE_ID, &live, now);
        let mut subscribers = Vec::new();
        for frame in out {
            let (subscriber, stream) = match frame {
                EnvelopePayload::ConversationFallback(fallback) if revision < 7 => {
                    assert_eq!(fallback.reason, ConversationFallbackReason::Unavailable as i32);
                    assert_eq!(fallback.approval_open, flag);
                    (fallback.subscriber_id, fallback.stream_epoch)
                }
                EnvelopePayload::ConversationFull(full) if revision == 7 => {
                    assert_eq!(full.revision, revision);
                    (full.subscriber_id, full.stream_epoch)
                }
                _ => panic!("expected a terminal fallback until the prompt closes"),
            };
            assert_eq!(stream, *epoch.get_or_insert(stream));
            subscribers.push(subscriber);
        }
        subscribers.sort_unstable();
        assert_eq!(subscribers, [7, 8]);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (repeat, _) = publisher.step_synthetic(NODE_ID, &live, now);
        assert_eq!(repeat, []);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
    }
}

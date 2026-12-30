//! The empty Conversation page of a new agent on an away device (SYNC-246).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use horizon_conversation::ConversationDocument;
use horizon_sync_protocol::{ConversationFallback, ConversationFallbackReason, EnvelopePayload};

use super::{
    CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher, NODE_ID, RemoteConversationState, SyntheticPanelState,
    doc_with, text_block,
};
use crate::sync::RemoteConversationStatus;

fn without_form(revision: u64) -> Arc<ConversationDocument> {
    Arc::new(ConversationDocument {
        revision,
        ..ConversationDocument::default()
    })
}

fn only_fallback(out: &[EnvelopePayload]) -> &ConversationFallback {
    match out {
        [EnvelopePayload::ConversationFallback(fallback)] => fallback,
        other => panic!("expected one fallback, got {other:?}"),
    }
}

#[test]
fn sync_start_page_goes_to_the_away_device_and_ends_with_a_sign_in_or_the_first_turn() {
    let mut home = ConversationPublisher::default();
    let mut away = RemoteConversationState::default();
    assert!(home.subscribe_synthetic(NODE_ID, "p1", 7, 0, 0, true).is_empty());
    let mut now = Instant::now();
    let mut step = |home: &mut ConversationPublisher, ready: bool, doc: Arc<ConversationDocument>| {
        home.set_start_page_synthetic("p1", ready);
        let live = HashMap::from([("p1".into(), SyntheticPanelState::Doc(doc))]);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        home.step_synthetic(NODE_ID, &live, now).0
    };

    let out = step(&mut home, true, without_form(1));
    let ready = only_fallback(&out);
    assert_eq!(ready.reason, ConversationFallbackReason::NoConversationForm as i32);
    assert!(ready.start_page && !ready.approval_open);
    away.apply_wire_fallback(ready);
    let page = away.document().expect("the page is a document");
    assert!(page.blocks.is_empty() && !page.has_conversation_form);
    assert_eq!((away.fallback_reason(), away.last_revision()), (None, 0));

    // The reason stays the same, so only the flag tells the away device to show the terminal.
    assert!(step(&mut home, true, without_form(2)).is_empty());
    let out = step(&mut home, false, without_form(3));
    away.apply_wire_fallback(only_fallback(&out));
    assert_eq!(
        away.fallback_reason(),
        Some(ConversationFallbackReason::NoConversationForm)
    );

    away.apply_wire_fallback(only_fallback(&step(&mut home, true, without_form(4))));
    assert!(away.document().is_some());
    let out = step(&mut home, false, doc_with(5, vec![text_block(1, "Tide table")], None));
    let [EnvelopePayload::ConversationFull(full)] = out.as_slice() else {
        panic!("the first turn must come as a full document, got {out:?}");
    };
    assert_eq!(away.apply_full(full.clone()), Ok(true));
    assert_eq!(away.document().expect("turn").blocks.len(), 1);
}

#[test]
fn sync_start_page_flag_counts_only_with_the_reason_without_a_conversation_form() {
    for reason in [
        ConversationFallbackReason::Unavailable,
        ConversationFallbackReason::AlternateScreen,
        ConversationFallbackReason::AgentExited,
    ] {
        let mut away = RemoteConversationState::default();
        away.apply_wire_fallback(&ConversationFallback {
            reason: reason as i32,
            start_page: true,
            ..ConversationFallback::default()
        });
        assert_eq!(away.snapshot().status, RemoteConversationStatus::Fallback(reason));
    }
}

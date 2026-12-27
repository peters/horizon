//! A divider of the home keeps its kind in the document of a mirrored panel.

use horizon_conversation::{DocumentLimits, derive_why_summary};
use horizon_sync_protocol::{
    ProtocolValidationError, conversation_delta_from_diff, conversation_full_chunks_from_document,
};

use super::*;
use crate::sync::conversation::receiver::DeltaApplyOutcome;

fn person_block(id: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Person(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])]),
    }
}

fn clear_divider(id: u64) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Divider("Conversation cleared".to_owned()),
    }
}

#[test]
fn sync_conversation_divider_keeps_its_kind_and_ends_the_session_on_a_mirror() {
    let before = doc_with(
        1,
        vec![person_block(1, "Sort the harbour list"), text_block(3, "Sorted.")],
        None,
    );
    let after = doc_with(
        2,
        vec![
            person_block(1, "Sort the harbour list"),
            text_block(3, "Sorted."),
            clear_divider(6),
            person_block(8, "Count the buoys"),
        ],
        None,
    );

    // The divider arrives in a delta.
    let mut mirror = RemoteConversationState::new();
    let chunks = conversation_full_chunks_from_document(NODE_ID, "p1", 0, 100, &before).expect("chunks");
    assert!(mirror.apply_full(chunks[0].clone()).expect("apply full"));
    let diff = horizon_conversation::changed_blocks(&before, &after);
    let delta = conversation_delta_from_diff(NODE_ID, "p1", 0, 100, &before, &after, &diff)
        .expect("delta valid")
        .expect("delta fits");
    assert_eq!(mirror.apply_delta(delta), Ok(DeltaApplyOutcome::Applied));
    let from_delta = mirror.document().expect("document");

    // The divider arrives in a full document.
    let mut mirror = RemoteConversationState::new();
    let chunks = conversation_full_chunks_from_document(NODE_ID, "p1", 0, 100, &after).expect("chunks");
    assert!(mirror.apply_full(chunks[0].clone()).expect("apply full"));
    let from_full = mirror.document().expect("document");

    // The why strip of the mirror reads the same session as the why strip of the home.
    let asks = |doc: &ConversationDocument| -> Vec<String> {
        derive_why_summary(doc, false)
            .asks
            .into_iter()
            .map(|ask| ask.text)
            .collect()
    };
    for received in [from_delta, from_full] {
        assert_eq!(received, after);
        assert!(received.has_clear_divider());
        assert_eq!(asks(&received), ["Count the buoys"]);
    }
}

#[test]
fn sync_conversation_divider_oversized_delta_leaves_the_last_good_document_in_place() {
    let before = doc_with(1, vec![text_block(1, "Conversation cleared")], None);
    let after = doc_with(2, vec![clear_divider(1)], None);
    let chunks = conversation_full_chunks_from_document(NODE_ID, "p1", 0, 100, &before).expect("chunks");
    let mut mirror = RemoteConversationState::new();
    assert!(mirror.apply_full(chunks[0].clone()).expect("apply full"));
    let original = mirror.document().expect("document");
    assert!(!original.has_clear_divider());

    let diff = horizon_conversation::changed_blocks(&before, &after);
    let mut delta = conversation_delta_from_diff(NODE_ID, "p1", 0, 100, &before, &after, &diff)
        .expect("delta valid")
        .expect("delta fits");
    delta.upsert_blocks[0].nodes[0].inlines[0].text = "x".repeat(DocumentLimits::MAX_STATUS_BYTES + 1);
    assert_eq!(
        mirror.apply_delta(delta),
        Err(ProtocolValidationError::FieldTooLong(
            "divider.label",
            DocumentLimits::MAX_STATUS_BYTES
        ))
    );
    assert!(mirror.needs_resync());
    assert!(Arc::ptr_eq(&original, &mirror.document().expect("last good document")));
}

#[test]
fn sync_conversation_divider_survives_a_terminal_clear_at_each_width() {
    use horizon_conversation::{AgentKind, document};

    use crate::{ConversationScrollTracker, extract_terminal_lines};

    let replay = concat!(
        " ▐▛███▛█   Claude Code v2.1.99\r\n",
        "▝▜██████▀  Opus 5.5 · Claude Max\r\n",
        " ▝▝   ▝▝   Orchard\r\n\r\n",
        "❯ Check\r\n\r\n● Ready\r\n",
    );
    for (cols, rows) in [
        (60, 48),
        (80, 48),
        (100, 48),
        (120, 48),
        (140, 48),
        (200, 48),
        (120, 41),
    ] {
        let terminal = Terminal::new_static(rows, cols, 100, false, b"", false);
        terminal.feed_static_bytes(terminal.clear_row_for_test().as_bytes());
        terminal.feed_static_bytes(b"\r\n");
        terminal.feed_static_bytes(replay.as_bytes());
        let lines = extract_terminal_lines(&terminal, &mut ConversationScrollTracker::default());
        let home = document::build(AgentKind::Claude, &lines, None);
        let [first, question, answer] = home.blocks.as_slice() else {
            panic!("expected a divider and a turn at {cols} x {rows}");
        };
        assert!(first.is_clear_divider());
        assert!(matches!(question.body, BlockBody::Person(_)));
        assert!(matches!(answer.body, BlockBody::Agent(_)));

        let mut mirror = RemoteConversationState::new();
        for chunk in conversation_full_chunks_from_document(NODE_ID, "p1", 0, 100, &home).expect("full") {
            mirror.apply_full(chunk).expect("apply chunk");
        }
        let received = mirror.document().expect("document");
        assert!(received.has_clear_divider(), "{cols} x {rows}");
        assert_eq!(*received, home, "{cols} x {rows}");
    }
}

//! A divider of the home keeps its kind in the document of a mirrored panel.

use horizon_conversation::{BlockBody, derive_why_summary};
use horizon_sync_protocol::{conversation_delta_from_diff, conversation_full_chunks_from_document};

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
    assert_eq!(
        from_delta.blocks, after.blocks,
        "the mirror must hold the divider block"
    );

    // The divider arrives in a full document.
    let mut mirror = RemoteConversationState::new();
    let chunks = conversation_full_chunks_from_document(NODE_ID, "p1", 0, 100, &after).expect("chunks");
    assert!(mirror.apply_full(chunks[0].clone()).expect("apply full"));
    let from_full = mirror.document().expect("document");
    assert_eq!(from_full.blocks, after.blocks, "the mirror must hold the divider block");

    // The why strip of the mirror reads the same session as the why strip of the home.
    let asks = |doc: &ConversationDocument| -> Vec<String> {
        derive_why_summary(doc, false)
            .asks
            .into_iter()
            .map(|ask| ask.text)
            .collect()
    };
    assert_eq!(asks(&from_full), asks(&after));
    assert_eq!(asks(&from_full), ["Count the buoys"]);
}

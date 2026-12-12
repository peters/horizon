//! A conversation divider on the wire: the home marks the block, and a peer that does not know
//! the mark still shows the label as an italic agent paragraph.

use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, DocumentLimits, Inline, InlineStyle, Node,
};
use horizon_sync_protocol::{
    ConversationBlock, ConversationBlockKind, ConversationHistoryPageReassembler, ConversationNode,
    ConversationNodeKind, ConversationQuestion, ConversationToolCall, EnvelopePayload, ProtocolValidationError,
    SyncEnvelope, conversation_block_from_model, conversation_block_into_model, conversation_block_to_model,
    conversation_delta_from_diff, conversation_full_chunks_from_document, conversation_history_page_chunks_from_blocks,
    decode_and_sanitize_envelope, encode_envelope,
};
use prost::Message as _;

const LABEL: &str = "Conversation cleared";

/// `ConversationBlock` as a peer built before the divider mark reads and writes it.
#[derive(Clone, PartialEq, prost::Message)]
struct OlderPeerBlock {
    #[prost(uint64, tag = "1")]
    id: u64,
    #[prost(int32, tag = "2")]
    kind: i32,
    #[prost(message, repeated, tag = "3")]
    nodes: Vec<ConversationNode>,
    #[prost(message, repeated, tag = "4")]
    tool_calls: Vec<ConversationToolCall>,
    #[prost(message, optional, tag = "5")]
    question: Option<ConversationQuestion>,
}

fn divider(id: u64) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Divider(LABEL.to_owned()),
    }
}

fn agent_text(id: u64, text: &str, style: InlineStyle) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style,
            link: None,
        }])]),
    }
}

fn document(revision: u64, blocks: Vec<Block>) -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: true,
        blocks,
        status: None,
        revision,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    }
}

fn sanitized(payload: EnvelopePayload) -> Result<SyncEnvelope, ProtocolValidationError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    decode_and_sanitize_envelope(&bytes).map_err(|err| match err {
        horizon_sync_protocol::WireCodecError::Validation(inner) => inner,
        other => panic!("unexpected codec error: {other:?}"),
    })
}

#[test]
fn sync_conversation_divider_arrives_as_a_divider_in_a_full_and_in_a_delta() {
    let before = document(1, vec![agent_text(1, LABEL, InlineStyle::ITALIC)]);
    let after = document(
        2,
        vec![
            agent_text(1, LABEL, InlineStyle::ITALIC),
            divider(5),
            agent_text(9, "second answer", InlineStyle::NONE),
        ],
    );

    let chunks = conversation_full_chunks_from_document("node-home", "panel-1", 0, 7, &after).expect("chunks");
    let full = sanitized(EnvelopePayload::ConversationFull(chunks[0].clone())).expect("a marked block is valid");
    let Some(EnvelopePayload::ConversationFull(full)) = full.payload else {
        panic!("full payload expected");
    };
    let blocks: Vec<Block> = full
        .blocks
        .iter()
        .map(|block| conversation_block_to_model(block).expect("block converts"))
        .collect();
    assert_eq!(blocks, after.blocks, "only the marked block becomes a divider");

    let diff = horizon_conversation::changed_blocks(&before, &after);
    let delta = conversation_delta_from_diff("node-home", "panel-1", 0, 7, &before, &after, &diff)
        .expect("delta valid")
        .expect("delta fits");
    let delta = sanitized(EnvelopePayload::ConversationDelta(delta)).expect("a marked block is valid");
    let Some(EnvelopePayload::ConversationDelta(delta)) = delta.payload else {
        panic!("delta payload expected");
    };
    let marked: Vec<&ConversationBlock> = delta.upsert_blocks.iter().filter(|block| block.divider).collect();
    assert_eq!(
        marked.len(),
        1,
        "the delta must carry the mark on the divider block only"
    );
    assert_eq!(conversation_block_to_model(marked[0]), Ok(divider(5)));
}

#[test]
fn sync_conversation_divider_from_a_new_home_is_an_italic_paragraph_on_an_older_client() {
    let wire = conversation_block_from_model(&divider(5));
    let older = OlderPeerBlock::decode(wire.encode_to_vec().as_slice()).expect("an older client decodes the block");
    assert_eq!(older.kind, ConversationBlockKind::Agent as i32);

    // Re-encoding with the old schema also models a relay that drops unknown fields.
    let as_older_client_sees_it =
        ConversationBlock::decode(older.encode_to_vec().as_slice()).expect("older bytes decode");
    assert!(!as_older_client_sees_it.divider);
    assert_eq!(
        conversation_block_to_model(&as_older_client_sees_it),
        Ok(agent_text(5, LABEL, InlineStyle::ITALIC)),
        "an older client must keep the row as an italic agent paragraph"
    );
}

#[test]
fn sync_conversation_divider_from_an_older_home_stays_an_italic_paragraph_on_a_new_client() {
    let paragraph = conversation_block_from_model(&agent_text(5, LABEL, InlineStyle::ITALIC));
    assert!(!paragraph.divider);
    let older = OlderPeerBlock {
        id: paragraph.id,
        kind: paragraph.kind,
        nodes: paragraph.nodes,
        tool_calls: Vec::new(),
        question: None,
    };
    let received = ConversationBlock::decode(older.encode_to_vec().as_slice()).expect("a new client decodes");
    assert!(!received.divider);
    assert_eq!(
        conversation_block_into_model(received.clone()),
        Ok(agent_text(5, LABEL, InlineStyle::ITALIC))
    );
    assert_eq!(
        conversation_block_to_model(&received),
        Ok(agent_text(5, LABEL, InlineStyle::ITALIC)),
        "italic agent text without the mark is agent text, also when it has the words of a divider"
    );
}

#[test]
fn sync_conversation_divider_mark_is_refused_on_a_block_that_cannot_be_a_divider() {
    let base = document(1, vec![divider(5)]);
    let chunk = conversation_full_chunks_from_document("node-home", "panel-1", 0, 7, &base).expect("chunks")[0].clone();
    let refuse = |change: &dyn Fn(&mut ConversationBlock)| {
        let mut full = chunk.clone();
        change(&mut full.blocks[0]);
        let block = &full.blocks[0];
        assert!(conversation_block_to_model(block).is_err());
        assert!(conversation_block_into_model(block.clone()).is_err());
        sanitized(EnvelopePayload::ConversationFull(full)).expect_err("the block must be refused")
    };

    let invalid_shapes: &[fn(&mut ConversationBlock)] = &[
        |block| block.kind = ConversationBlockKind::Person as i32,
        |block| block.nodes.push(block.nodes[0].clone()),
        |block| block.nodes.clear(),
        |block| {
            block.nodes[0].kind = ConversationNodeKind::Heading as i32;
            block.nodes[0].heading_level = 1;
        },
        |block| block.nodes[0].inlines.clear(),
        |block| {
            let node = &mut block.nodes[0];
            node.inlines.push(node.inlines[0].clone());
        },
        |block| block.nodes[0].inlines[0].style_bits = 0,
        |block| block.nodes[0].inlines[0].link = Some("https://example.com".into()),
    ];
    for change in invalid_shapes {
        assert_eq!(
            refuse(change),
            ProtocolValidationError::InvalidPayload("conversation_block.divider")
        );
    }
    assert_eq!(
        refuse(&|block| block.nodes[0].inlines[0].link = Some(String::new())),
        ProtocolValidationError::InvalidPayload("conversation_inline.link")
    );
    for kind in [ConversationBlockKind::ToolRun, ConversationBlockKind::Question] {
        assert_eq!(
            refuse(&|block| {
                block.kind = kind as i32;
                block.nodes.clear();
            }),
            ProtocolValidationError::InvalidPayload("conversation_block.unused_fields")
        );
    }
    for text in ["", "   ", "first\nsecond", "a\rb", "a\u{2028}b", "a\u{2029}b", "a\x1bb"] {
        assert_eq!(
            refuse(&|block| block.nodes[0].inlines[0].text = text.to_owned()),
            ProtocolValidationError::InvalidPayload("divider.label")
        );
    }
}

#[test]
fn sync_conversation_divider_checks_label_bytes_in_full_delta_and_history() {
    let before = document(1, Vec::new());
    let label = "é".repeat(DocumentLimits::MAX_STATUS_BYTES / 2);
    let after = document(
        2,
        vec![Block {
            id: BlockId::new(5),
            body: BlockBody::Divider(label),
        }],
    );
    let mut full = conversation_full_chunks_from_document("node-home", "panel-1", 0, 7, &after)
        .expect("label at the limit")[0]
        .clone();
    let diff = horizon_conversation::changed_blocks(&before, &after);
    let mut delta = conversation_delta_from_diff("node-home", "panel-1", 0, 7, &before, &after, &diff)
        .expect("valid delta")
        .expect("fits");
    let mut page =
        conversation_history_page_chunks_from_blocks("node-home", "panel-1", 0, 1, 7, 20, &after.blocks, false, 0, 10)
            .expect("history page")[0]
            .clone();

    let received = sanitized(EnvelopePayload::ConversationHistoryPage(page.clone())).expect("valid page");
    let Some(EnvelopePayload::ConversationHistoryPage(chunk)) = received.payload else {
        panic!("expected a history page");
    };
    let assembled = ConversationHistoryPageReassembler::new()
        .push(chunk)
        .expect("valid chunk")
        .expect("one page");
    assert_eq!(assembled.blocks, after.blocks);

    for block in [&mut full.blocks[0], &mut delta.upsert_blocks[0], &mut page.blocks[0]] {
        block.nodes[0].inlines[0].text.push('!');
    }
    for payload in [
        EnvelopePayload::ConversationFull(full),
        EnvelopePayload::ConversationDelta(delta),
        EnvelopePayload::ConversationHistoryPage(page),
    ] {
        assert_eq!(
            sanitized(payload),
            Err(ProtocolValidationError::FieldTooLong(
                "divider.label",
                DocumentLimits::MAX_STATUS_BYTES
            ))
        );
    }
}

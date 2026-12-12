//! A conversation divider on the wire: the home marks the block, and a peer that does not know
//! the mark still shows the label as an italic agent paragraph.

use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};
use horizon_sync_protocol::{
    ConversationBlock, ConversationBlockKind, ConversationNode, ConversationQuestion, ConversationToolCall,
    EnvelopePayload, ProtocolValidationError, SyncEnvelope, conversation_block_from_model, conversation_block_to_model,
    conversation_delta_from_diff, conversation_full_chunks_from_document, decode_and_sanitize_envelope,
    encode_envelope,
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
    let before = document(1, vec![agent_text(1, "first answer", InlineStyle::NONE)]);
    let after = document(
        2,
        vec![
            agent_text(1, "first answer", InlineStyle::NONE),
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
    assert_eq!(
        blocks, after.blocks,
        "a mirrored document must hold the divider, not agent text"
    );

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

    // The older client converts what it decoded: the same block without the field it does not know.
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
    let from_new_home = conversation_block_from_model(&divider(5));
    let older = OlderPeerBlock {
        id: from_new_home.id,
        kind: from_new_home.kind,
        nodes: from_new_home.nodes,
        tool_calls: Vec::new(),
        question: None,
    };
    let received = ConversationBlock::decode(older.encode_to_vec().as_slice()).expect("a new client decodes");
    assert!(!received.divider);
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
        sanitized(EnvelopePayload::ConversationFull(full)).expect_err("the block must be refused")
    };

    assert_eq!(
        refuse(&|block| block.kind = ConversationBlockKind::Person as i32),
        ProtocolValidationError::InvalidPayload("conversation_block.divider")
    );
    assert_eq!(
        refuse(&|block| block.nodes.push(block.nodes[0].clone())),
        ProtocolValidationError::InvalidPayload("conversation_block.divider")
    );
    assert_eq!(
        refuse(&|block| block.nodes.clear()),
        ProtocolValidationError::InvalidPayload("conversation_block.divider")
    );
    assert_eq!(
        refuse(&|block| {
            block.kind = ConversationBlockKind::ToolRun as i32;
            block.nodes.clear();
        }),
        ProtocolValidationError::InvalidPayload("conversation_block.unused_fields")
    );
}

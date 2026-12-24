//! The number that names the first piece of a tool run, on the wire (SYNC-205).
//! A peer that does not know the number shows several tool runs, with all their calls.

use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, ToolCall, changed_blocks};
use horizon_sync_protocol::{
    ConversationBlock, ConversationDelta, ConversationNode, ConversationQuestion, ConversationToolCall,
    EnvelopePayload, SyncEnvelope, conversation_block_from_model, conversation_block_into_model,
    conversation_block_to_model, conversation_delta_from_diff, conversation_full_chunks_from_document,
    decode_and_sanitize_envelope, encode_envelope, join_conversation_deltas,
};
use prost::Message as _;

/// `ConversationBlock` as a peer that does not know the run number reads and writes it.
#[derive(Clone, PartialEq, prost::Message)]
struct OlderBlock {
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
    #[prost(bool, tag = "6")]
    divider: bool,
    #[prost(uint32, tag = "7")]
    waiting_questions: u32,
}

fn run(id: u64, calls: std::ops::Range<u32>) -> Block {
    let calls = calls.map(|n| ToolCall {
        name: "Bash".to_owned(),
        argument: format!("step {n}"),
        preview: vec!["ok".to_owned()],
    });
    Block {
        id: BlockId::new(id),
        body: BlockBody::ToolRun(calls.collect()),
    }
}

fn document(revision: u64, blocks: Vec<Block>) -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: true,
        blocks,
        revision,
        ..ConversationDocument::default()
    }
}

fn received(payload: EnvelopePayload) -> EnvelopePayload {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    let envelope = decode_and_sanitize_envelope(&bytes).expect("a valid message");
    envelope.payload.expect("payload")
}

fn delta(old: &ConversationDocument, new: &ConversationDocument) -> ConversationDelta {
    let mut delta = conversation_delta_from_diff("node-home", "p1", 0, 7, old, new, &changed_blocks(old, new))
        .expect("a valid delta")
        .expect("a delta that fits in one message");
    for block in &mut delta.upsert_blocks {
        block.run = if block.id == 10 { 0 } else { 10 };
    }
    delta
}

#[test]
fn sync_the_number_of_a_tool_run_stays_in_each_message() {
    let first = document(1, vec![run(10, 0..2), run(12, 2..4)]);
    let mut full = conversation_full_chunks_from_document("node-home", "p1", 0, 7, &first)
        .expect("chunks")
        .remove(0);
    assert_eq!(
        full.blocks[1].run, 0,
        "a block has no number until the home divides a run"
    );
    full.blocks[1].run = 10;
    let EnvelopePayload::ConversationFull(full) = received(EnvelopePayload::ConversationFull(full)) else {
        panic!("full payload expected");
    };
    assert_eq!(full.blocks.iter().map(|block| block.run).collect::<Vec<_>>(), [0, 10]);

    let second = document(2, vec![run(10, 0..2), run(12, 2..5)]);
    let third = document(3, vec![run(10, 0..2), run(12, 2..5), run(15, 5..6)]);
    let joined = join_conversation_deltas(delta(&first, &second), delta(&second, &third)).expect("the deltas join");
    let EnvelopePayload::ConversationDelta(joined) = received(EnvelopePayload::ConversationDelta(joined)) else {
        panic!("delta payload expected");
    };
    let blocks: Vec<(u64, u64)> = joined.upsert_blocks.iter().map(|block| (block.id, block.run)).collect();
    assert_eq!(blocks, [(12, 10), (15, 10)]);
}

#[test]
fn sync_an_older_peer_shows_a_tool_run_in_pieces_as_several_runs() {
    let mut wire = conversation_block_from_model(&run(12, 2..4));
    wire.run = 10;
    let older = OlderBlock::decode(wire.encode_to_vec().as_slice()).expect("an older peer decodes the block");
    assert_eq!(older.tool_calls, wire.tool_calls);
    // The older schema also models a hub that removes the fields that it does not know.
    let seen = ConversationBlock::decode(older.encode_to_vec().as_slice()).expect("older bytes decode");
    assert_eq!(seen.run, 0);
    assert_eq!(conversation_block_to_model(&seen), Ok(run(12, 2..4)));
}

#[test]
fn sync_a_run_number_changes_no_text_on_any_block() {
    let text = Block {
        id: BlockId::new(12),
        body: BlockBody::Divider("context compacted".to_owned()),
    };
    for block in [run(12, 2..4), text] {
        for number in [1, 12, 13, u64::MAX] {
            let mut wire = conversation_block_from_model(&block);
            wire.run = number;
            assert_eq!(conversation_block_to_model(&wire).as_ref(), Ok(&block));
            assert_eq!(conversation_block_into_model(wire).as_ref(), Ok(&block));
        }
    }
}

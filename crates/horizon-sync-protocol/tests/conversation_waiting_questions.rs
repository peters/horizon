//! The notice that Codex shows only the count of its waiting questions, on the wire (CONV-127).
//! The home marks a divider block with the count. A peer that does not know the count shows the divider.
//! An away device can ask the home to open the question form, and never sends the key itself.

use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, DocumentLimits, questions_waiting_label};
use horizon_sync_protocol::{
    ClientInput, ClientInputPayload, ConversationBlock, ConversationNode, ConversationQuestion, ConversationToolCall,
    DeviceRole, EnvelopePayload, InputOutcome, OpenWaitingQuestions, ProtocolValidationError, SyncEnvelope,
    authorize_input_for_role, conversation_block_from_model, conversation_block_into_model,
    conversation_block_to_model, conversation_full_chunks_from_document, decode_and_sanitize_envelope, encode_envelope,
    evaluate_node_input,
};
use prost::Message as _;

/// `ConversationBlock` as a peer that knows the divider mark and not the count reads and writes it.
#[derive(Clone, PartialEq, prost::Message)]
struct DividerOnlyBlock {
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
}

/// `ClientInput` as a peer that does not know payload field 13 reads it.
#[derive(Clone, PartialEq, prost::Message)]
struct OlderClientInput {
    #[prost(string, tag = "1")]
    device_id: String,
    #[prost(uint64, tag = "2")]
    input_seq: u64,
    #[prost(string, tag = "3")]
    target_node_id: String,
    #[prost(string, tag = "4")]
    target_panel_id: String,
    #[prost(uint64, tag = "5")]
    created_at_ms: u64,
    #[prost(uint32, tag = "6")]
    ttl_ms: u32,
    #[prost(bytes = "vec", optional, tag = "7")]
    raw_bytes: Option<Vec<u8>>,
}

fn notice(count: u8) -> Block {
    Block {
        id: BlockId::new(5),
        body: BlockBody::QuestionsWaiting(count),
    }
}

fn sanitized(payload: EnvelopePayload) -> Result<SyncEnvelope, ProtocolValidationError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    decode_and_sanitize_envelope(&bytes).map_err(|err| match err {
        horizon_sync_protocol::WireCodecError::Validation(inner) => inner,
        other => panic!("unexpected codec error: {other:?}"),
    })
}

fn full_with(block: ConversationBlock) -> EnvelopePayload {
    let document = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![notice(1)],
        revision: 1,
        ..ConversationDocument::default()
    };
    let mut full =
        conversation_full_chunks_from_document("node-home", "panel-1", 0, 7, &document).expect("chunks")[0].clone();
    full.blocks = vec![block];
    EnvelopePayload::ConversationFull(full)
}

fn open(count: u32) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: 7,
        target_node_id: "home".into(),
        target_panel_id: "p1".into(),
        created_at_ms: 1_000,
        ttl_ms: 5_000,
        payload: Some(ClientInputPayload::OpenWaitingQuestions(OpenWaitingQuestions { count })),
        direct_terminal_input: false,
    }
}

#[test]
fn sync_waiting_questions_notice_keeps_its_count_on_the_wire() {
    for count in [1, 2, 64] {
        let wire = conversation_block_from_model(&notice(count));
        assert!(wire.divider);
        assert_eq!(wire.waiting_questions, u32::from(count));
        assert_eq!(wire.nodes[0].inlines[0].text, questions_waiting_label(count));
        assert_eq!(conversation_block_to_model(&wire), Ok(notice(count)));
        assert_eq!(conversation_block_into_model(wire.clone()), Ok(notice(count)));
        let Some(EnvelopePayload::ConversationFull(full)) = sanitized(full_with(wire)).expect("valid").payload else {
            panic!("full payload expected");
        };
        assert_eq!(conversation_block_to_model(&full.blocks[0]), Ok(notice(count)));
    }
}

#[test]
fn sync_waiting_questions_notice_is_a_divider_for_a_peer_that_does_not_know_the_count() {
    let wire = conversation_block_from_model(&notice(2));
    let older = DividerOnlyBlock::decode(wire.encode_to_vec().as_slice()).expect("an older peer decodes the block");
    // Re-encoding with the old schema also models a relay that drops unknown fields.
    let seen = ConversationBlock::decode(older.encode_to_vec().as_slice()).expect("older bytes decode");
    assert_eq!(seen.waiting_questions, 0);
    let divider = Block {
        id: BlockId::new(5),
        body: BlockBody::Divider("2 questions waiting. Use Shift+Left in Terminal.".to_owned()),
    };
    assert_eq!(
        conversation_block_to_model(&seen),
        Ok(divider),
        "the words of the notice alone never make the typed notice"
    );
}

#[test]
fn sync_waiting_questions_count_is_refused_outside_a_divider_and_above_the_form_limit() {
    let refuse = |change: &dyn Fn(&mut ConversationBlock)| {
        let mut block = conversation_block_from_model(&notice(2));
        change(&mut block);
        assert!(conversation_block_to_model(&block).is_err());
        assert!(conversation_block_into_model(block.clone()).is_err());
        sanitized(full_with(block)).expect_err("the block must be refused")
    };
    let too_many = u32::try_from(DocumentLimits::MAX_QUESTION_TABS).expect("limit") + 1;
    let invalid: &[&dyn Fn(&mut ConversationBlock)] = &[
        &|block| block.divider = false,
        &|block| block.waiting_questions = too_many,
        &|block| block.waiting_questions = 256 + 2,
        &|block| block.waiting_questions = u32::MAX,
    ];
    for change in invalid {
        assert_eq!(
            refuse(change),
            ProtocolValidationError::InvalidPayload("conversation_block.waiting_questions")
        );
    }
    assert_eq!(
        refuse(&|block| block.nodes[0].inlines[0].style_bits = 0),
        ProtocolValidationError::InvalidPayload("conversation_block.divider"),
        "a count does not excuse a block that is not a complete divider"
    );
}

#[test]
fn sync_open_waiting_questions_needs_a_count_that_fits_the_form() {
    let valid = sanitized(EnvelopePayload::ClientInput(open(3))).expect("valid input");
    let Some(EnvelopePayload::ClientInput(input)) = valid.payload else {
        panic!("client input expected");
    };
    assert_eq!(
        input.payload,
        Some(ClientInputPayload::OpenWaitingQuestions(OpenWaitingQuestions {
            count: 3
        }))
    );
    for count in [0, 65, u32::MAX] {
        assert_eq!(
            sanitized(EnvelopePayload::ClientInput(open(count))),
            Err(ProtocolValidationError::InvalidPayload("open_waiting_questions.count"))
        );
    }
}

#[test]
fn sync_open_waiting_questions_is_for_full_access_and_dies_at_a_peer_that_does_not_know_it() {
    assert_eq!(authorize_input_for_role(DeviceRole::Full, &open(1)), Ok(()));
    for role in [DeviceRole::ViewAndApprove, DeviceRole::Unspecified] {
        assert_eq!(
            authorize_input_for_role(role, &open(1)),
            Err(ProtocolValidationError::RoleDenied)
        );
        assert_eq!(
            evaluate_node_input(role, &open(1), 1_000, true, None),
            InputOutcome::RoleDenied
        );
    }
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &open(1), 1_000, true, None),
        InputOutcome::Delivered
    );
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &open(1), 1_000, false, None),
        InputOutcome::TargetMissing
    );

    let older = OlderClientInput::decode(open(1).encode_to_vec().as_slice()).expect("an older peer skips field 13");
    assert_eq!(older.raw_bytes, None, "the request never becomes terminal bytes");
    let relayed = ClientInput::decode(older.encode_to_vec().as_slice()).expect("older bytes decode");
    assert_eq!(
        sanitized(EnvelopePayload::ClientInput(relayed)),
        Err(ProtocolValidationError::InvalidPayload("client_input.payload"))
    );
}

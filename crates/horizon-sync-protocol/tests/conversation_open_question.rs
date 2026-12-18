//! The request that answers the open question form of Codex, on the wire (CONV-128).
//! An away device names the question card that it shows by a digest and never sends the key itself.

use horizon_sync_protocol::{
    AnswerOpenQuestion, ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, InputOutcome,
    MAX_OPEN_QUESTION_OPTION, OPEN_QUESTION_DIGEST_BYTES, ProtocolValidationError, SyncEnvelope,
    authorize_input_for_role, decode_and_sanitize_envelope, encode_envelope, evaluate_node_input,
};
use prost::Message as _;

/// `ClientInput` as a peer that does not know payload field 14 reads it.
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

fn sanitized(payload: EnvelopePayload) -> Result<SyncEnvelope, ProtocolValidationError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    decode_and_sanitize_envelope(&bytes).map_err(|err| match err {
        horizon_sync_protocol::WireCodecError::Validation(inner) => inner,
        other => panic!("unexpected codec error: {other:?}"),
    })
}

fn answer(digest_len: usize, option: u32) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: 7,
        target_node_id: "home".into(),
        target_panel_id: "p1".into(),
        created_at_ms: 1_000,
        ttl_ms: 5_000,
        payload: Some(ClientInputPayload::AnswerOpenQuestion(AnswerOpenQuestion {
            digest: vec![7; digest_len],
            option,
        })),
        direct_terminal_input: false,
    }
}

#[test]
fn sync_answer_open_question_needs_a_whole_digest_and_a_one_digit_choice() {
    for option in [1, MAX_OPEN_QUESTION_OPTION] {
        let request = answer(OPEN_QUESTION_DIGEST_BYTES, option);
        let valid = sanitized(EnvelopePayload::ClientInput(request.clone())).expect("valid input");
        let Some(EnvelopePayload::ClientInput(input)) = valid.payload else {
            panic!("client input expected");
        };
        assert_eq!(input.payload, request.payload);
    }
    for option in [0, MAX_OPEN_QUESTION_OPTION + 1, u32::MAX] {
        assert_eq!(
            sanitized(EnvelopePayload::ClientInput(answer(OPEN_QUESTION_DIGEST_BYTES, option))),
            Err(ProtocolValidationError::InvalidPayload("answer_open_question.option"))
        );
    }
    for len in [0, OPEN_QUESTION_DIGEST_BYTES - 1, OPEN_QUESTION_DIGEST_BYTES + 1] {
        assert_eq!(
            sanitized(EnvelopePayload::ClientInput(answer(len, 1))),
            Err(ProtocolValidationError::InvalidPayload("answer_open_question.digest"))
        );
    }
}

#[test]
fn sync_answer_open_question_is_for_full_access_and_dies_at_a_peer_that_does_not_know_it() {
    let request = answer(OPEN_QUESTION_DIGEST_BYTES, 2);
    assert_eq!(authorize_input_for_role(DeviceRole::Full, &request), Ok(()));
    for role in [DeviceRole::ViewAndApprove, DeviceRole::Unspecified] {
        assert_eq!(
            authorize_input_for_role(role, &request),
            Err(ProtocolValidationError::RoleDenied)
        );
        assert_eq!(
            evaluate_node_input(role, &request, 1_000, true, None),
            InputOutcome::RoleDenied
        );
    }
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &request, 1_000, true, None),
        InputOutcome::Delivered
    );
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &request, 1_000, false, None),
        InputOutcome::TargetMissing
    );

    let older = OlderClientInput::decode(request.encode_to_vec().as_slice()).expect("an older peer skips field 14");
    assert_eq!(older.raw_bytes, None, "the request never becomes terminal bytes");
    let relayed = ClientInput::decode(older.encode_to_vec().as_slice()).expect("older bytes decode");
    assert_eq!(
        sanitized(EnvelopePayload::ClientInput(relayed)),
        Err(ProtocolValidationError::InvalidPayload("client_input.payload"))
    );
}

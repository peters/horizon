use prost::Message;

use horizon_sync_protocol::{
    AgentLane, AgentLaneState, AgentQuestion, AgentWhy, ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload,
    InputOutcome, MAX_AGENT_QUESTION_ID_BYTES, MAX_PROMPT_REPLY_BYTES, NodePublish, PanelKind, PanelSummary,
    ProtocolValidationError, QuestionReply, SyncEnvelope, WireCodecError, authorize_input_for_role,
    decode_and_sanitize_envelope, encode_envelope, evaluate_node_input,
};

#[derive(Clone, PartialEq, Message)]
struct LegacyAgentWhy {
    #[prost(string, tag = "1")]
    first_ask: String,
    #[prost(string, tag = "2")]
    newest_ask: String,
    #[prost(uint32, tag = "3")]
    ask_count: u32,
}

#[derive(Clone, PartialEq, Message)]
struct LegacyClientInput {
    #[prost(string, tag = "1")]
    device_id: String,
    #[prost(uint64, tag = "2")]
    input_seq: u64,
    #[prost(string, tag = "3")]
    target_node_id: String,
    #[prost(string, tag = "4")]
    target_panel_id: String,
    #[prost(bytes = "vec", optional, tag = "7")]
    raw_bytes: Option<Vec<u8>>,
}

fn reply_input(question_id: &str, text: &str) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: 9,
        target_node_id: "home-1".into(),
        target_panel_id: "panel-1".into(),
        created_at_ms: 1_000,
        ttl_ms: 5_000,
        payload: Some(ClientInputPayload::QuestionReply(QuestionReply {
            question_id: question_id.into(),
            text: text.into(),
        })),
        ..ClientInput::default()
    }
}

fn roundtrip(payload: EnvelopePayload) -> Result<EnvelopePayload, WireCodecError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
    Ok(decode_and_sanitize_envelope(&bytes)?.payload.expect("payload"))
}

#[test]
fn sync_agent_question_wire_compat_old_and_new() {
    let why = AgentWhy {
        first_ask: "Check example/board".into(),
        newest_ask: "Merge when ready".into(),
        ask_count: 2,
        lane: Some(AgentLane {
            slug: "harbor".into(),
            state: AgentLaneState::NeedsYou as i32,
            waits: "your yes".into(),
            ..AgentLane::default()
        }),
        question: Some(AgentQuestion {
            id: "0123456789abcdef".into(),
            text: "Should I \x1b[1mmerge\x1b[0m #218?\n".into(),
        }),
    };
    let panel = PanelSummary {
        node_id: "home-1".into(),
        panel_id: "panel-1".into(),
        workspace_id: "ws-1".into(),
        name: "Agent".into(),
        kind: PanelKind::Claude as i32,
        agent_why: Some(why),
        ..PanelSummary::default()
    };
    let EnvelopePayload::NodePublish(clean) = roundtrip(EnvelopePayload::NodePublish(NodePublish {
        node_id: "home-1".into(),
        catalog_rev: 1,
        panels: vec![panel],
        ..NodePublish::default()
    }))
    .expect("roundtrip") else {
        panic!("expected NodePublish");
    };
    let clean_why = clean.panels[0].agent_why.as_ref().expect("agent why");
    let question = clean_why.question.as_ref().expect("question stays");
    assert_eq!(
        (question.id.as_str(), question.text.as_str()),
        ("0123456789abcdef", "Should I merge #218?")
    );

    let legacy = LegacyAgentWhy::decode(clean_why.encode_to_vec().as_slice()).expect("old reader decodes");
    assert_eq!(
        (legacy.newest_ask.as_str(), legacy.first_ask.as_str()),
        ("Merge when ready", "Check example/board")
    );
    let decoded = AgentWhy::decode(legacy.encode_to_vec().as_slice()).expect("new reader decodes old");
    assert_eq!(
        (decoded.newest_ask.as_str(), decoded.question),
        ("Merge when ready", None)
    );
}

#[test]
fn sync_question_reply_sanitizes_text_checks_limits_and_clears_raw_marks() {
    let mut dirty = reply_input("0123456789abcdef", "Yes,\x07\x1b merge\t#218\nnow");
    (dirty.submit, dirty.direct_terminal_input) = (true, true);
    let EnvelopePayload::ClientInput(clean) = roundtrip(EnvelopePayload::ClientInput(dirty)).expect("sanitized") else {
        panic!("expected ClientInput");
    };
    assert!(!clean.submit && !clean.direct_terminal_input);
    assert_eq!(
        clean.payload,
        Some(ClientInputPayload::QuestionReply(QuestionReply {
            question_id: "0123456789abcdef".into(),
            text: "Yes, merge\t#218\nnow".into(),
        }))
    );

    let oversized = "a".repeat(MAX_PROMPT_REPLY_BYTES + 1);
    let long_id = "a".repeat(MAX_AGENT_QUESTION_ID_BYTES + 1);
    for (id, text) in [
        ("", "yes"),
        ("UPPER", "yes"),
        ("bad_id", "yes"),
        (long_id.as_str(), "yes"),
        ("0123456789abcdef", ""),
        ("0123456789abcdef", " \t\n "),
        ("0123456789abcdef", "\x1b\x07"),
        ("0123456789abcdef", oversized.as_str()),
    ] {
        let err = roundtrip(EnvelopePayload::ClientInput(reply_input(id, text))).expect_err("must reject");
        assert!(matches!(err, WireCodecError::Validation(_)), "{id:?} {text:?}: {err:?}");
    }
}

#[test]
fn sync_question_reply_decodes_empty_in_older_peer_and_types_nothing() {
    let encoded = reply_input("0123456789abcdef", "Yes, merge #218").encode_to_vec();
    let legacy = LegacyClientInput::decode(encoded.as_slice()).expect("old peer skips tag 16");
    assert_eq!(legacy.raw_bytes, None);
    let forwarded = ClientInput::decode(legacy.encode_to_vec().as_slice()).expect("decode");
    assert_eq!(forwarded.payload, None);
    assert!(matches!(
        roundtrip(EnvelopePayload::ClientInput(forwarded)),
        Err(WireCodecError::Validation(ProtocolValidationError::InvalidPayload(
            "client_input.payload"
        )))
    ));
}

#[test]
fn sync_question_reply_requires_full_role_and_evaluates_correctly() {
    let valid = reply_input("0123456789abcdef", "Yes");
    assert_eq!(authorize_input_for_role(DeviceRole::Full, &valid), Ok(()));
    for role in [DeviceRole::ViewAndApprove, DeviceRole::Unspecified] {
        assert_eq!(
            authorize_input_for_role(role, &valid),
            Err(ProtocolValidationError::RoleDenied)
        );
        assert_eq!(
            evaluate_node_input(role, &valid, 1_500, true, None),
            InputOutcome::RoleDenied
        );
    }
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &valid, 1_500, true, None),
        InputOutcome::Delivered
    );
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &valid, 7_000, true, None),
        InputOutcome::Expired
    );
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &valid, 1_500, false, None),
        InputOutcome::TargetMissing
    );
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &reply_input("", "Yes"), 1_500, true, None),
        InputOutcome::Unspecified
    );
    assert_eq!(
        evaluate_node_input(
            DeviceRole::Full,
            &reply_input("0123456789abcdef", "  "),
            1_500,
            true,
            None
        ),
        InputOutcome::Unspecified
    );
}

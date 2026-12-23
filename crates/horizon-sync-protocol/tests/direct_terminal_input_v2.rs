use prost::Message;

use horizon_sync_protocol::{
    ClientInput, ClientInputPayload, EnvelopePayload, PromptAction, SyncEnvelope, decode_and_sanitize_envelope,
    encode_envelope,
};

/// `ClientInput` as a peer that does not know field 12 encodes and decodes it.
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
    #[prost(uint64, tag = "5")]
    created_at_ms: u64,
    #[prost(uint32, tag = "6")]
    ttl_ms: u32,
    #[prost(bytes = "vec", optional, tag = "7")]
    raw_bytes: Option<Vec<u8>>,
}

fn input(payload: ClientInputPayload, direct_terminal_input: bool) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: 7,
        target_node_id: "home".into(),
        target_panel_id: "p1".into(),
        created_at_ms: 1_000,
        ttl_ms: 5_000,
        payload: Some(payload),
        direct_terminal_input,
        ..ClientInput::default()
    }
}

fn sanitized(input: ClientInput) -> ClientInput {
    let bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::ClientInput(input)),
    })
    .expect("encode");
    match decode_and_sanitize_envelope(&bytes).expect("decode").payload {
        Some(EnvelopePayload::ClientInput(input)) => input,
        other => panic!("expected ClientInput, got {other:?}"),
    }
}

#[test]
fn sync_direct_terminal_input_mark_survives_the_wire_on_raw_bytes() {
    let paste = ClientInputPayload::RawBytes(b"\x1b[200~code#state\x1b[201~".to_vec());
    assert!(sanitized(input(paste.clone(), true)).direct_terminal_input);
    assert!(!sanitized(input(paste, false)).direct_terminal_input);
}

#[test]
fn sync_direct_terminal_input_mark_is_cleared_on_other_payloads() {
    let reply = ClientInputPayload::PromptAction(PromptAction::approve("prompt-1"));
    let clean = sanitized(input(reply, true));
    assert!(!clean.direct_terminal_input, "the mark applies only to raw_bytes");
    assert!(matches!(clean.payload, Some(ClientInputPayload::PromptAction(_))));
}

#[test]
fn sync_direct_terminal_input_is_optional_for_older_peers() {
    let paste = b"\x1b[200~code#state\x1b[201~".to_vec();
    let marked = input(ClientInputPayload::RawBytes(paste.clone()), true).encode_to_vec();
    let legacy = LegacyClientInput::decode(marked.as_slice()).expect("an older home skips field 12");
    assert_eq!(legacy.raw_bytes.as_deref(), Some(paste.as_slice()));

    let from_older_client = LegacyClientInput {
        device_id: "away-1".into(),
        input_seq: 8,
        target_node_id: "home".into(),
        target_panel_id: "p1".into(),
        created_at_ms: 1_000,
        ttl_ms: 5_000,
        raw_bytes: Some(paste),
    }
    .encode_to_vec();
    let decoded = ClientInput::decode(from_older_client.as_slice()).expect("decode");
    assert!(
        !decoded.direct_terminal_input,
        "an older client keeps the byte classification"
    );
}

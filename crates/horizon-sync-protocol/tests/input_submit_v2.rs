use prost::Message;

use horizon_sync_protocol::{
    ClientInput, ClientInputPayload, EnvelopePayload, InputOutcome, InputStatus, PromptAction, SyncEnvelope,
    decode_and_sanitize_envelope, encode_envelope,
};

const PASTE: &[u8] = b"\x1b[200~first line\nsecond line\x1b[201~";

/// `ClientInput` as a peer that knows fields 1 to 12 encodes and decodes it.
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
    #[prost(bool, tag = "12")]
    direct_terminal_input: bool,
}

fn message(payload: ClientInputPayload) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: 7,
        target_node_id: "home".into(),
        target_panel_id: "p1".into(),
        created_at_ms: 1_000,
        ttl_ms: 5_000,
        payload: Some(payload),
        submit: true,
        ..ClientInput::default()
    }
}

fn over_the_wire(payload: EnvelopePayload) -> EnvelopePayload {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    decode_and_sanitize_envelope(&bytes)
        .expect("decode")
        .payload
        .expect("payload")
}

fn sanitized(input: ClientInput) -> ClientInput {
    match over_the_wire(EnvelopePayload::ClientInput(input)) {
        EnvelopePayload::ClientInput(input) => input,
        other => panic!("expected ClientInput, got {other:?}"),
    }
}

#[test]
fn sync_submit_survives_the_wire_on_raw_bytes_and_replaces_the_direct_mark() {
    let text = ClientInputPayload::RawBytes(PASTE.to_vec());
    let clean = sanitized(message(text.clone()));
    assert!(clean.submit);
    assert_eq!(clean.payload, Some(text.clone()));

    // Direct terminal input passes each check of the home. A message with its Enter must never do that.
    let both = sanitized(ClientInput {
        direct_terminal_input: true,
        ..message(text)
    });
    assert!(both.submit && !both.direct_terminal_input);
}

#[test]
fn sync_submit_is_cleared_on_other_payloads() {
    let clean = sanitized(message(ClientInputPayload::PromptAction(PromptAction::approve(
        "prompt-1",
    ))));
    assert!(!clean.submit, "only raw_bytes hold a message");
    assert!(matches!(clean.payload, Some(ClientInputPayload::PromptAction(_))));
}

#[test]
fn sync_submit_is_lost_at_an_older_peer_and_absent_from_an_older_client() {
    let marked = message(ClientInputPayload::RawBytes(PASTE.to_vec())).encode_to_vec();
    let legacy = LegacyClientInput::decode(marked.as_slice()).expect("an older hub skips field 14");
    assert_eq!(legacy.raw_bytes.as_deref(), Some(PASTE));

    // An older hub sends the text on without the field. That is why a device needs the capability first.
    let forwarded = ClientInput::decode(legacy.encode_to_vec().as_slice()).expect("decode");
    assert!(!forwarded.submit, "without the field the home types the text only");
}

#[test]
fn sync_submit_outcomes_survive_the_wire_with_their_detail() {
    for (outcome, number) in [
        (InputOutcome::NotSubmitted, 7),
        (InputOutcome::SubmitUnavailable, 8),
        (InputOutcome::SubmitUnsupported, 9),
    ] {
        assert_eq!(outcome as i32, number);
        let sent = InputStatus {
            device_id: "away-1".into(),
            input_seq: 7,
            outcome: outcome as i32,
            detail: "The text is in the input field.".into(),
        };
        assert_eq!(
            over_the_wire(EnvelopePayload::InputStatus(sent.clone())),
            EnvelopePayload::InputStatus(sent)
        );
    }
}

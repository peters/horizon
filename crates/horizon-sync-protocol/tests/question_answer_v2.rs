//! The question that a digit names, on the wire (SYNC-190).
use horizon_conversation::DocumentLimits;
use horizon_sync_protocol::{
    ClientInput, ClientInputPayload, EnvelopePayload, PromptAction, ProtocolValidationError, QuestionAnswer,
    SyncEnvelope, WireCodecError, decode_and_sanitize_envelope, encode_envelope,
};
use prost::Message;

/// `ClientInput` as a peer without field 15 encodes and decodes it.
#[derive(Clone, PartialEq, Message)]
struct OlderClientInput {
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

fn digit() -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: 7,
        target_node_id: "home".into(),
        target_panel_id: "p1".into(),
        created_at_ms: 1_000,
        ttl_ms: 5_000,
        payload: Some(ClientInputPayload::RawBytes(b"1".to_vec())),
        question_answer: Some(QuestionAnswer {
            title: "Which color?".into(),
            active_tab: Some(0),
            option_label: Some("Red".into()),
        }),
        ..ClientInput::default()
    }
}

fn received(input: ClientInput) -> Result<ClientInput, WireCodecError> {
    let sent = SyncEnvelope {
        payload: Some(EnvelopePayload::ClientInput(input)),
    };
    match decode_and_sanitize_envelope(&encode_envelope(&sent)?)?.payload {
        Some(EnvelopePayload::ClientInput(input)) => Ok(input),
        other => panic!("expected an input, got {other:?}"),
    }
}

#[test]
fn sync_question_of_a_digit_survives_the_wire() {
    // The first tab is not "no tab", and an empty label is not the row for an own answer.
    for active_tab in [None, Some(0), Some(2)] {
        for option_label in [None, Some(String::new()), Some("Rød 🔴".into())] {
            let mut input = digit();
            input.question_answer = Some(QuestionAnswer {
                title: "Hvilken farge?\nVelg én.".into(),
                active_tab,
                option_label,
            });
            assert_eq!(received(input.clone()).expect("a valid input"), input);
        }
    }
}

#[test]
fn sync_question_of_a_digit_has_these_bytes() {
    let name = QuestionAnswer {
        title: "Q?".into(),
        active_tab: Some(0),
        option_label: Some("A".into()),
    };
    assert_eq!(name.encode_to_vec(), b"\x0a\x02Q?\x10\x00\x1a\x01A");
    let input = ClientInput {
        question_answer: Some(name),
        ..ClientInput::default()
    };
    assert_eq!(input.encode_to_vec(), b"\x7a\x09\x0a\x02Q?\x10\x00\x1a\x01A");
}

#[test]
fn sync_question_is_cleared_where_no_digit_can_answer_it() {
    let other_inputs = [
        ClientInput {
            payload: Some(ClientInputPayload::PromptAction(PromptAction::approve("prompt-1"))),
            ..digit()
        },
        ClientInput {
            submit: true,
            ..digit()
        },
        ClientInput {
            direct_terminal_input: true,
            ..digit()
        },
    ];
    for input in other_inputs {
        let without = ClientInput {
            question_answer: None,
            ..input.clone()
        };
        assert_eq!(received(input).expect("a valid input"), without);
    }
}

#[test]
fn sync_digit_stays_an_ordinary_key_at_an_older_peer() {
    let older = OlderClientInput::decode(digit().encode_to_vec().as_slice()).expect("an older peer skips field 15");
    assert_eq!(older.raw_bytes.as_deref(), Some(b"1".as_slice()));

    let forwarded = ClientInput::decode(older.encode_to_vec().as_slice()).expect("decode");
    assert_eq!(forwarded.question_answer, None);
}

#[test]
fn sync_question_of_a_digit_has_the_limit_of_a_question() {
    const LIMIT: usize = DocumentLimits::MAX_TEXT_BYTES;

    let named = |title: usize, label: usize| {
        let mut input = digit();
        input.question_answer = Some(QuestionAnswer {
            title: "q".repeat(title),
            active_tab: None,
            option_label: Some("a".repeat(label)),
        });
        received(input)
    };
    assert!(named(LIMIT, LIMIT).is_ok());
    for (title, label) in [(LIMIT + 1, 1), (1, LIMIT + 1)] {
        assert!(matches!(
            named(title, label),
            Err(WireCodecError::Validation(ProtocolValidationError::FieldTooLong(
                "question_answer",
                LIMIT
            )))
        ));
    }
}

use horizon_sync_protocol::{
    EnvelopePayload, MAX_FRAME_BYTES, MAX_PULL_REQUEST_PICTURE_BYTES, PullRequestPictureReply,
    PullRequestPictureRequest, PullRequestPictureStatus, SyncEnvelope, WireCodecError, decode_and_sanitize_envelope,
    encode_envelope, pull_request_picture_error_reply,
};

const JPEG_START: [u8; 3] = [0xff, 0xd8, 0xff];

fn roundtrip(payload: EnvelopePayload) -> Result<(), WireCodecError> {
    let env = SyncEnvelope { payload: Some(payload) };
    let bytes = encode_envelope(&env)?;
    assert_eq!(decode_and_sanitize_envelope(&bytes)?, env);
    Ok(())
}

fn request() -> PullRequestPictureRequest {
    PullRequestPictureRequest {
        node_id: "n".into(),
        request_id: 9,
        repository: "a/b".into(),
        number: 1,
    }
}

fn reply(status: PullRequestPictureStatus, jpeg: Vec<u8>) -> PullRequestPictureReply {
    PullRequestPictureReply {
        node_id: "n".into(),
        request_id: 9,
        status: status as i32,
        jpeg,
    }
}

#[test]
fn sync_pull_requests_picture_v1_wire_bytes_are_fixed() {
    let cases: [(EnvelopePayload, &[u8]); 2] = [
        // Field 121, length 12.
        (
            EnvelopePayload::PullRequestPictureRequest(request()),
            b"\xca\x07\x0c\x0a\x01n\x10\x09\x1a\x03a/b\x20\x01",
        ),
        // Field 122, length 12.
        (
            EnvelopePayload::PullRequestPictureReply(reply(PullRequestPictureStatus::Ok, JPEG_START.into())),
            b"\xd2\x07\x0c\x0a\x01n\x10\x09\x18\x01\x22\x03\xff\xd8\xff",
        ),
    ];
    for (payload, expected) in cases {
        let env = SyncEnvelope { payload: Some(payload) };
        assert_eq!(encode_envelope(&env).expect("encode"), expected);
        assert_eq!(decode_and_sanitize_envelope(expected).expect("decode"), env);
    }
}

#[test]
fn sync_pull_requests_picture_v1_rejects_invalid_requests() {
    type Change = fn(&mut PullRequestPictureRequest);
    let cases: [(&str, Change); 5] = [
        ("node", |r| r.node_id = "bad node".into()),
        ("request", |r| r.request_id = 0),
        ("repository", |r| r.repository = "acme".into()),
        ("repository path", |r| r.repository = "acme/../web".into()),
        ("number", |r| r.number = 0),
    ];
    for (name, change) in cases {
        let mut bad = request();
        change(&mut bad);
        assert!(
            roundtrip(EnvelopePayload::PullRequestPictureRequest(bad)).is_err(),
            "{name}"
        );
    }
}

#[test]
fn sync_pull_requests_picture_v1_sends_bytes_only_with_a_picture() {
    let send = |reply| roundtrip(EnvelopePayload::PullRequestPictureReply(reply));
    for status in [
        PullRequestPictureStatus::Loading,
        PullRequestPictureStatus::None,
        PullRequestPictureStatus::Failed,
        PullRequestPictureStatus::RoleDenied,
        PullRequestPictureStatus::Unavailable,
    ] {
        assert!(
            send(pull_request_picture_error_reply("n", 9, status)).is_ok(),
            "{status:?}"
        );
        assert!(send(reply(status, JPEG_START.into())).is_err(), "{status:?}");
    }
    assert!(send(reply(PullRequestPictureStatus::Unspecified, Vec::new())).is_err());
    assert!(send(reply(PullRequestPictureStatus::Ok, Vec::new())).is_err());
    assert!(send(reply(PullRequestPictureStatus::Ok, b"<svg/>".into())).is_err());

    let mut largest = JPEG_START.to_vec();
    largest.resize(MAX_PULL_REQUEST_PICTURE_BYTES, 0);
    let mut over = largest.clone();
    over.push(0);
    const { assert!(MAX_PULL_REQUEST_PICTURE_BYTES < MAX_FRAME_BYTES / 2) };
    assert!(send(reply(PullRequestPictureStatus::Ok, largest)).is_ok());
    assert!(send(reply(PullRequestPictureStatus::Ok, over)).is_err());
}

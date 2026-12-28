use horizon_sync_protocol::{
    CAPABILITY_STORY_FILMS_V1, EnvelopePayload, MAX_STORY_FILM_BYTES, MAX_STORY_FILM_CHUNK_BYTES,
    MAX_STORY_FILM_GIF_BYTES, STORY_FILM_MIME_GIF, STORY_FILM_MIME_MP4, STORY_FILM_SHA256_BYTES, StoryFilmFace,
    StoryFilmReply, StoryFilmRequest, StoryFilmStatus, SyncEnvelope, WireCodecError, decode_and_sanitize_envelope,
    encode_envelope, has_story_films_capability, story_film_error_reply,
};

fn decoded(payload: EnvelopePayload) -> Result<EnvelopePayload, WireCodecError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
    Ok(decode_and_sanitize_envelope(&bytes)?.payload.expect("payload"))
}

fn sample_request() -> StoryFilmRequest {
    StoryFilmRequest {
        node_id: "home-1".into(),
        request_id: 7,
        film_key: "0123456789abcdef0123456789abcdef".into(),
        face: StoryFilmFace::Unspecified as i32,
        offset: 0,
        known_sha256: Vec::new(),
    }
}

fn sample_mp4_reply() -> StoryFilmReply {
    StoryFilmReply {
        node_id: "home-1".into(),
        request_id: 7,
        status: StoryFilmStatus::Ok as i32,
        total_bytes: 512 * 1024,
        offset: 0,
        data: vec![0x42; MAX_STORY_FILM_CHUNK_BYTES],
        sha256: vec![0xAB; STORY_FILM_SHA256_BYTES],
        mime: STORY_FILM_MIME_MP4.into(),
        width: 1280,
        height: 720,
        duration_ms: 4_500,
    }
}

#[test]
fn sync_story_films_v1_wire_bytes_are_fixed() {
    let req = SyncEnvelope {
        payload: Some(EnvelopePayload::StoryFilmRequest(StoryFilmRequest {
            node_id: "n".into(),
            request_id: 1,
            film_key: "k".into(),
            face: StoryFilmFace::Closed as i32,
            offset: 256,
            known_sha256: vec![0xAA; STORY_FILM_SHA256_BYTES],
        })),
    };
    let req_bytes = encode_envelope(&req).expect("encode request");
    // Field 135, wire type 2 (length-delimited): (135 << 3) | 2 = 1082 = 0xba 0x08.
    assert_eq!(&req_bytes[..2], &[0xba, 0x08]);
    assert_eq!(decode_and_sanitize_envelope(&req_bytes).expect("decode request"), req);

    let reply = SyncEnvelope {
        payload: Some(EnvelopePayload::StoryFilmReply(story_film_error_reply(
            "n",
            1,
            StoryFilmStatus::Loading,
        ))),
    };
    let reply_bytes = encode_envelope(&reply).expect("encode reply");
    // Field 136, wire type 2 (length-delimited): (136 << 3) | 2 = 1090 = 0xc2 0x08.
    assert_eq!(&reply_bytes[..2], &[0xc2, 0x08]);
    assert_eq!(decode_and_sanitize_envelope(&reply_bytes).expect("decode reply"), reply);
    assert!(has_story_films_capability([CAPABILITY_STORY_FILMS_V1]));
    assert!(!has_story_films_capability(["stories-v1"]));
}

#[test]
fn sync_story_films_v1_round_trips_all_statuses_and_faces() {
    for face in [StoryFilmFace::Unspecified, StoryFilmFace::Closed, StoryFilmFace::Open] {
        let mut req = sample_request();
        req.face = face as i32;
        req.offset = MAX_STORY_FILM_CHUNK_BYTES as u64;
        req.known_sha256 = vec![0x11; STORY_FILM_SHA256_BYTES];
        assert_eq!(
            decoded(EnvelopePayload::StoryFilmRequest(req.clone())).expect("valid request"),
            EnvelopePayload::StoryFilmRequest(req)
        );
    }

    let ok_mp4 = sample_mp4_reply();
    assert_eq!(
        decoded(EnvelopePayload::StoryFilmReply(ok_mp4.clone())).expect("valid mp4"),
        EnvelopePayload::StoryFilmReply(ok_mp4)
    );

    let ok_gif_end = StoryFilmReply {
        node_id: "home-1".into(),
        request_id: 9,
        status: StoryFilmStatus::Ok as i32,
        total_bytes: MAX_STORY_FILM_GIF_BYTES,
        offset: MAX_STORY_FILM_GIF_BYTES - 128,
        data: vec![0x01; 128],
        sha256: vec![0xCD; STORY_FILM_SHA256_BYTES],
        mime: STORY_FILM_MIME_GIF.into(),
        width: 640,
        height: 480,
        duration_ms: 1_200,
    };
    assert_eq!(
        decoded(EnvelopePayload::StoryFilmReply(ok_gif_end.clone())).expect("valid gif end chunk"),
        EnvelopePayload::StoryFilmReply(ok_gif_end)
    );

    for status in [
        StoryFilmStatus::Loading,
        StoryFilmStatus::NotFound,
        StoryFilmStatus::TooLarge,
        StoryFilmStatus::Unsupported,
        StoryFilmStatus::RoleDenied,
        StoryFilmStatus::Unavailable,
        StoryFilmStatus::Changed,
    ] {
        let reply = story_film_error_reply("home-1", 4, status);
        assert_eq!(
            decoded(EnvelopePayload::StoryFilmReply(reply.clone())).expect("error status"),
            EnvelopePayload::StoryFilmReply(reply)
        );
    }
}

#[test]
fn sync_story_films_v1_rejects_invalid_requests() {
    let mut bad = sample_request();
    bad.node_id.clear();
    assert!(decoded(EnvelopePayload::StoryFilmRequest(bad)).is_err());

    let mut bad = sample_request();
    bad.request_id = 0;
    assert!(decoded(EnvelopePayload::StoryFilmRequest(bad)).is_err());

    for key in [
        "",
        "../secret.mp4",
        "/etc/passwd",
        "dir/file.mp4",
        "https://example/a.mp4",
    ] {
        let mut bad = sample_request();
        bad.film_key = key.into();
        assert!(decoded(EnvelopePayload::StoryFilmRequest(bad)).is_err(), "{key}");
    }

    let mut bad = sample_request();
    bad.face = 99;
    assert!(decoded(EnvelopePayload::StoryFilmRequest(bad)).is_err());

    let mut bad = sample_request();
    bad.offset = MAX_STORY_FILM_BYTES;
    assert!(decoded(EnvelopePayload::StoryFilmRequest(bad)).is_err());

    let mut bad = sample_request();
    bad.known_sha256 = vec![0xAA; 31];
    assert!(decoded(EnvelopePayload::StoryFilmRequest(bad)).is_err());
}

#[test]
fn sync_story_films_v1_rejects_invalid_replies() {
    for bad_status in [0, 99] {
        let mut bad = story_film_error_reply("home-1", 1, StoryFilmStatus::Loading);
        bad.status = bad_status;
        assert!(decoded(EnvelopePayload::StoryFilmReply(bad)).is_err());
    }

    let mut bad_err = story_film_error_reply("home-1", 1, StoryFilmStatus::NotFound);
    bad_err.data = vec![1];
    assert!(decoded(EnvelopePayload::StoryFilmReply(bad_err)).is_err());

    let mut bad_err = story_film_error_reply("home-1", 1, StoryFilmStatus::TooLarge);
    bad_err.total_bytes = 99;
    assert!(decoded(EnvelopePayload::StoryFilmReply(bad_err)).is_err());

    let mut bad = sample_mp4_reply();
    bad.mime = "video/webm".into();
    assert!(decoded(EnvelopePayload::StoryFilmReply(bad)).is_err());

    let mut bad = sample_mp4_reply();
    bad.total_bytes = MAX_STORY_FILM_BYTES + 1;
    assert!(decoded(EnvelopePayload::StoryFilmReply(bad)).is_err());

    let mut bad = sample_mp4_reply();
    bad.mime = STORY_FILM_MIME_GIF.into();
    bad.total_bytes = MAX_STORY_FILM_GIF_BYTES + 1;
    assert!(decoded(EnvelopePayload::StoryFilmReply(bad)).is_err());

    let mut bad = sample_mp4_reply();
    bad.data = vec![0x11; MAX_STORY_FILM_CHUNK_BYTES + 1];
    assert!(decoded(EnvelopePayload::StoryFilmReply(bad)).is_err());

    let mut bad = sample_mp4_reply();
    bad.data.clear();
    assert!(decoded(EnvelopePayload::StoryFilmReply(bad)).is_err());

    let mut bad = sample_mp4_reply();
    bad.offset = bad.total_bytes - 10;
    assert!(decoded(EnvelopePayload::StoryFilmReply(bad)).is_err());

    let mut bad = sample_mp4_reply();
    bad.sha256 = vec![0xAA; 16];
    assert!(decoded(EnvelopePayload::StoryFilmReply(bad)).is_err());

    let mut bad = sample_mp4_reply();
    bad.width = 0;
    assert!(decoded(EnvelopePayload::StoryFilmReply(bad)).is_err());

    let mut bad = sample_mp4_reply();
    bad.height = 0;
    assert!(decoded(EnvelopePayload::StoryFilmReply(bad)).is_err());
}

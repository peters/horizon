use horizon_sync_protocol::{
    CAPABILITY_REPO_CLONE_V1, DeviceRole, EnvelopePayload, Hello, MAX_FRAME_BYTES, MAX_LABEL_CHARS, MAX_PATH_BYTES,
    MAX_REPO_CLONE_ERROR_DETAIL_CHARS, MAX_REPO_CLONE_PERCENT, MAX_REPO_DESCRIPTION_CHARS, MAX_REPO_HOST_LEN,
    MAX_REPO_NAME_LEN, MAX_REPO_OWNER_LEN, MAX_REPO_SEARCH_QUERY_BYTES, MAX_REPO_SEARCH_RESULTS,
    MAX_REPO_SOURCE_INPUT_BYTES, PROTOCOL_VERSION, ProtocolValidationError, RepoCloneCancel, RepoCloneDestinationState,
    RepoCloneErrorKind, RepoCloneEvent, RepoClonePhase, RepoCloneProbeOutcome, RepoCloneProbeReply,
    RepoCloneProbeRequest, RepoCloneRefusal, RepoCloneStart, RepoCloneState, RepoSearchReply, RepoSearchRequest,
    RepoSearchRow, RepoSearchStatus, SyncEnvelope, Welcome, WireCodecError, decode_and_sanitize_envelope,
    decode_envelope, encode_envelope, has_repo_clone_capability, repo_clone_probe_error_reply,
    repo_clone_refused_event, repo_search_error_reply,
};

fn roundtrip(payload: EnvelopePayload) -> Result<EnvelopePayload, WireCodecError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
    let env = decode_and_sanitize_envelope(&bytes)?;
    Ok(env.payload.expect("payload"))
}

fn assert_roundtrip_eq(label: &str, payload: EnvelopePayload) {
    let expected = payload.clone();
    assert_eq!(roundtrip(payload).expect(label), expected);
}

fn assert_golden(name: &str, payload: EnvelopePayload, expected: &[u8]) {
    let env = SyncEnvelope { payload: Some(payload) };
    let encoded = encode_envelope(&env).expect("encode golden");
    assert_eq!(encoded.as_slice(), expected, "golden bytes drifted for {name}");
    let decoded = decode_and_sanitize_envelope(expected).expect("decode golden");
    assert_eq!(decoded, env, "decoded golden mismatch for {name}");
}

fn row(name_with_owner: &str, description: &str, local_path: &str) -> RepoSearchRow {
    RepoSearchRow {
        name_with_owner: name_with_owner.into(),
        description: description.into(),
        is_private: false,
        is_fork: false,
        local_path: local_path.into(),
    }
}

fn search_reply(status: RepoSearchStatus, rows: Vec<RepoSearchRow>) -> RepoSearchReply {
    RepoSearchReply {
        node_id: "home-1".into(),
        request_id: 1,
        status: status as i32,
        rows,
        truncated: false,
    }
}

fn ok_probe_reply(host: &str, dest_state: RepoCloneDestinationState) -> RepoCloneProbeReply {
    RepoCloneProbeReply {
        node_id: "home-1".into(),
        request_id: 2,
        outcome: RepoCloneProbeOutcome::Ok as i32,
        host: host.into(),
        name_with_owner: "acme/parking-web".into(),
        destination: "/home/dev/parking-web".into(),
        destination_state: dest_state as i32,
    }
}

fn base_event(state: RepoCloneState) -> RepoCloneEvent {
    RepoCloneEvent {
        node_id: "home-1".into(),
        request_id: 6,
        state: state as i32,
        ..Default::default()
    }
}

fn roundtrip_handshake_and_search() {
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: "dev-away".into(),
        node_id: String::new(),
        display_name: "Away".into(),
        color_idx: 0,
        role: DeviceRole::Full as i32,
        capabilities: vec![CAPABILITY_REPO_CLONE_V1.into()],
        known_store_id: String::new(),
        ..Default::default()
    };
    assert!(has_repo_clone_capability(&hello.capabilities));
    assert!(!has_repo_clone_capability(["folder-list-v1"]));
    assert_roundtrip_eq("hello", EnvelopePayload::Hello(hello));
    assert_roundtrip_eq(
        "welcome",
        EnvelopePayload::Welcome(Welcome {
            protocol_version: PROTOCOL_VERSION,
            store_id: "store-1".into(),
            role: DeviceRole::Full as i32,
            capabilities: vec![CAPABILITY_REPO_CLONE_V1.into()],
            server_time_ms: 1_000,
            acked_input_seq: 0,
        }),
    );
    assert_roundtrip_eq(
        "search_req",
        EnvelopePayload::RepoSearchRequest(RepoSearchRequest {
            node_id: "home-1".into(),
            request_id: 1,
            query: "parking".into(),
        }),
    );
    let mut r1 = row("acme/parking-web", "Parking web portal", "/home/dev/github/parking-web");
    r1.is_private = true;
    let mut r2 = row("acme/parking-api", "", "");
    r2.is_fork = true;
    assert_roundtrip_eq(
        "search_reply",
        EnvelopePayload::RepoSearchReply(RepoSearchReply {
            truncated: true,
            ..search_reply(RepoSearchStatus::Ok, vec![r1, r2])
        }),
    );
    for status in [
        RepoSearchStatus::Loading,
        RepoSearchStatus::GhMissing,
        RepoSearchStatus::GhSignedOut,
        RepoSearchStatus::GhFailed,
        RepoSearchStatus::RoleDenied,
        RepoSearchStatus::Unavailable,
        RepoSearchStatus::Invalid,
    ] {
        assert_roundtrip_eq(
            "search_err",
            EnvelopePayload::RepoSearchReply(repo_search_error_reply("home-1", 2, status)),
        );
    }
}

fn roundtrip_probe_start_events_and_cancel() {
    for (req_id, src, dest) in [
        (3, "https://github.com/acme/parking-web", ""),
        (4, "acme/parking-web", "/home/dev/github/parking-web"),
    ] {
        assert_roundtrip_eq(
            "probe_req",
            EnvelopePayload::RepoCloneProbeRequest(RepoCloneProbeRequest {
                node_id: "home-1".into(),
                request_id: req_id,
                source: src.into(),
                destination: dest.into(),
            }),
        );
    }
    for dest_state in [
        RepoCloneDestinationState::Free,
        RepoCloneDestinationState::EmptyFolder,
        RepoCloneDestinationState::ExistingSameRepo,
        RepoCloneDestinationState::ExistingOtherRepo,
        RepoCloneDestinationState::Occupied,
        RepoCloneDestinationState::InvalidPath,
    ] {
        assert_roundtrip_eq(
            "probe_reply",
            EnvelopePayload::RepoCloneProbeReply(ok_probe_reply("github.com", dest_state)),
        );
    }
    for outcome in [
        RepoCloneProbeOutcome::InvalidSource,
        RepoCloneProbeOutcome::RoleDenied,
        RepoCloneProbeOutcome::Unavailable,
        RepoCloneProbeOutcome::Invalid,
    ] {
        assert_roundtrip_eq(
            "probe_err",
            EnvelopePayload::RepoCloneProbeReply(repo_clone_probe_error_reply("home-1", 5, outcome)),
        );
    }
    assert_roundtrip_eq(
        "start",
        EnvelopePayload::RepoCloneStart(RepoCloneStart {
            node_id: "home-1".into(),
            request_id: 6,
            source: "https://github.com/acme/parking-web.git".into(),
            destination: "/home/dev/github/parking-web".into(),
            workspace_name: "parking-web".into(),
            color_idx: 3,
        }),
    );
}

fn roundtrip_events_and_cancel() {
    let events = vec![
        RepoCloneEvent {
            destination: "/home/dev/github/parking-web".into(),
            ..base_event(RepoCloneState::Started)
        },
        RepoCloneEvent {
            phase: RepoClonePhase::ReceivingObjects as i32,
            percent: Some(42),
            destination: "/home/dev/github/parking-web".into(),
            ..base_event(RepoCloneState::Progress)
        },
        RepoCloneEvent {
            stalled: true,
            ..base_event(RepoCloneState::Progress)
        },
        RepoCloneEvent {
            destination: "/home/dev/github/parking-web".into(),
            workspace_id: "ws-42".into(),
            ..base_event(RepoCloneState::Done)
        },
        RepoCloneEvent {
            error: RepoCloneErrorKind::AuthRequired as i32,
            ..base_event(RepoCloneState::Failed)
        },
        RepoCloneEvent {
            error: RepoCloneErrorKind::Other as i32,
            error_detail: "git is not installed".into(),
            ..base_event(RepoCloneState::Failed)
        },
        RepoCloneEvent {
            destination: "/home/dev/github/parking-web".into(),
            ..base_event(RepoCloneState::Cancelled)
        },
        repo_clone_refused_event(
            "home-1",
            7,
            RepoCloneRefusal::Destination,
            RepoCloneDestinationState::Occupied,
            "/home/dev/github/parking-web",
        ),
        repo_clone_refused_event(
            "home-1",
            8,
            RepoCloneRefusal::RoleDenied,
            RepoCloneDestinationState::Unspecified,
            "",
        ),
    ];
    for event in events {
        assert_roundtrip_eq("event", EnvelopePayload::RepoCloneEvent(event));
    }
    assert_roundtrip_eq(
        "cancel",
        EnvelopePayload::RepoCloneCancel(RepoCloneCancel {
            node_id: "home-1".into(),
            request_id: 6,
        }),
    );
}

#[test]
fn repo_clone_messages_and_capability_round_trip() {
    roundtrip_handshake_and_search();
    roundtrip_probe_start_events_and_cancel();
    roundtrip_events_and_cancel();
}

#[test]
fn repo_clone_messages_match_golden_bytes() {
    assert_golden(
        "RepoSearchRequest",
        EnvelopePayload::RepoSearchRequest(RepoSearchRequest {
            node_id: "n".into(),
            request_id: 1,
            query: "web".into(),
        }),
        b"\xa2\x06\x0a\x0a\x01n\x10\x01\x1a\x03web",
    );
    let mut golden_row = row("a/b", "d", "/r");
    golden_row.is_private = true;
    assert_golden(
        "RepoSearchReply",
        EnvelopePayload::RepoSearchReply(RepoSearchReply {
            node_id: "n".into(),
            request_id: 1,
            status: RepoSearchStatus::Ok as i32,
            rows: vec![golden_row],
            truncated: false,
        }),
        b"\xaa\x06\x17\x0a\x01n\x10\x01\x18\x01\x22\x0e\x0a\x03a/b\x12\x01d\x18\x01\x2a\x02/r",
    );
    assert_golden(
        "RepoCloneProbeRequest",
        EnvelopePayload::RepoCloneProbeRequest(RepoCloneProbeRequest {
            node_id: "n".into(),
            request_id: 2,
            source: "a/b".into(),
            destination: "/d".into(),
        }),
        b"\xb2\x06\x0e\x0a\x01n\x10\x02\x1a\x03a/b\x22\x02/d",
    );
    assert_golden(
        "RepoCloneProbeReply",
        EnvelopePayload::RepoCloneProbeReply(RepoCloneProbeReply {
            node_id: "n".into(),
            request_id: 2,
            outcome: RepoCloneProbeOutcome::Ok as i32,
            host: "g.co".into(),
            name_with_owner: "a/b".into(),
            destination: "/d".into(),
            destination_state: RepoCloneDestinationState::Free as i32,
        }),
        b"\xba\x06\x18\x0a\x01n\x10\x02\x18\x01\x22\x04g.co\x2a\x03a/b\x32\x02/d\x38\x01",
    );
    assert_golden(
        "RepoCloneStart",
        EnvelopePayload::RepoCloneStart(RepoCloneStart {
            node_id: "n".into(),
            request_id: 3,
            source: "a/b".into(),
            destination: "/d".into(),
            workspace_name: "w".into(),
            color_idx: 2,
        }),
        b"\xc2\x06\x13\x0a\x01n\x10\x03\x1a\x03a/b\x22\x02/d\x2a\x01w\x30\x02",
    );
    assert_golden(
        "RepoCloneEvent",
        EnvelopePayload::RepoCloneEvent(RepoCloneEvent {
            node_id: "n".into(),
            request_id: 3,
            state: RepoCloneState::Done as i32,
            destination: "/d".into(),
            workspace_id: "w1".into(),
            ..Default::default()
        }),
        b"\xca\x06\x0f\x0a\x01n\x10\x03\x18\x03\x5a\x02/d\x62\x02w1",
    );
    assert_golden(
        "RepoCloneCancel",
        EnvelopePayload::RepoCloneCancel(RepoCloneCancel {
            node_id: "n".into(),
            request_id: 3,
        }),
        b"\xd2\x06\x05\x0a\x01n\x10\x03",
    );
}

fn check_search_bounds() {
    let req = |len| RepoSearchRequest {
        node_id: "home-1".into(),
        request_id: 1,
        query: "a".repeat(len),
    };
    assert!(roundtrip(EnvelopePayload::RepoSearchRequest(req(MAX_REPO_SEARCH_QUERY_BYTES))).is_ok());
    assert_eq!(
        roundtrip(EnvelopePayload::RepoSearchRequest(req(MAX_REPO_SEARCH_QUERY_BYTES + 1))),
        Err(WireCodecError::Validation(ProtocolValidationError::FieldTooLong(
            "repo_search_request.query",
            MAX_REPO_SEARCH_QUERY_BYTES,
        )))
    );

    let make_rows = |n| (0..n).map(|i| row(&format!("acme/repo-{i}"), "", "")).collect();
    assert!(
        roundtrip(EnvelopePayload::RepoSearchReply(search_reply(
            RepoSearchStatus::Ok,
            make_rows(MAX_REPO_SEARCH_RESULTS)
        )))
        .is_ok()
    );
    assert!(
        roundtrip(EnvelopePayload::RepoSearchReply(search_reply(
            RepoSearchStatus::Ok,
            make_rows(MAX_REPO_SEARCH_RESULTS + 1)
        )))
        .is_err()
    );

    let max_name = format!("{}/{}", "o".repeat(MAX_REPO_OWNER_LEN), "r".repeat(MAX_REPO_NAME_LEN));
    let long_desc = format!("hello\x07\n{}", "d".repeat(MAX_REPO_DESCRIPTION_CHARS + 30));
    let max_path = format!("/{}", "p".repeat(MAX_PATH_BYTES - 1));
    let EnvelopePayload::RepoSearchReply(sanitized) = roundtrip(EnvelopePayload::RepoSearchReply(search_reply(
        RepoSearchStatus::Ok,
        vec![row(&max_name, &long_desc, &max_path)],
    )))
    .expect("max row ok") else {
        panic!("expected RepoSearchReply");
    };
    assert_eq!(
        sanitized.rows[0].description.chars().count(),
        MAX_REPO_DESCRIPTION_CHARS
    );
    assert!(!sanitized.rows[0].description.chars().any(char::is_control));

    for bad in [
        format!("{}/repo", "o".repeat(MAX_REPO_OWNER_LEN + 1)),
        format!("owner/{}", "r".repeat(MAX_REPO_NAME_LEN + 1)),
    ] {
        assert!(
            roundtrip(EnvelopePayload::RepoSearchReply(search_reply(
                RepoSearchStatus::Ok,
                vec![row(&bad, "", "")]
            )))
            .is_err()
        );
    }
}

fn check_probe_start_and_event_bounds() {
    let probe = |source: String, destination: String| RepoCloneProbeRequest {
        node_id: "home-1".into(),
        request_id: 2,
        source,
        destination,
    };
    assert!(
        roundtrip(EnvelopePayload::RepoCloneProbeRequest(probe(
            "s".repeat(MAX_REPO_SOURCE_INPUT_BYTES),
            format!("/{}", "d".repeat(MAX_PATH_BYTES - 1)),
        )))
        .is_ok()
    );
    assert!(
        roundtrip(EnvelopePayload::RepoCloneProbeRequest(probe(
            "s".repeat(MAX_REPO_SOURCE_INPUT_BYTES + 1),
            String::new(),
        )))
        .is_err()
    );
    assert!(
        roundtrip(EnvelopePayload::RepoCloneProbeRequest(probe(
            "acme/parking-web".into(),
            format!("/{}", "d".repeat(MAX_PATH_BYTES)),
        )))
        .is_err()
    );

    let max_host = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(61)
    );
    assert_eq!(max_host.len(), MAX_REPO_HOST_LEN);
    assert!(
        roundtrip(EnvelopePayload::RepoCloneProbeReply(ok_probe_reply(
            &max_host,
            RepoCloneDestinationState::Free
        )))
        .is_ok()
    );
    let over_host = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(62)
    );
    assert!(
        roundtrip(EnvelopePayload::RepoCloneProbeReply(ok_probe_reply(
            &over_host,
            RepoCloneDestinationState::Free
        )))
        .is_err()
    );

    let EnvelopePayload::RepoCloneStart(clean_start) = roundtrip(EnvelopePayload::RepoCloneStart(RepoCloneStart {
        node_id: "home-1".into(),
        request_id: 3,
        source: "acme/parking-web".into(),
        destination: "/home/dev/parking-web".into(),
        workspace_name: format!("ws\x07\n{}", "x".repeat(MAX_LABEL_CHARS + 20)),
        color_idx: u32::MAX,
    }))
    .expect("start") else {
        panic!("expected RepoCloneStart");
    };
    assert_eq!(clean_start.workspace_name.chars().count(), MAX_LABEL_CHARS);

    let pct_event = |percent| RepoCloneEvent {
        phase: RepoClonePhase::UpdatingFiles as i32,
        percent: Some(percent),
        ..base_event(RepoCloneState::Progress)
    };
    assert!(roundtrip(EnvelopePayload::RepoCloneEvent(pct_event(MAX_REPO_CLONE_PERCENT))).is_ok());
    assert!(roundtrip(EnvelopePayload::RepoCloneEvent(pct_event(MAX_REPO_CLONE_PERCENT + 1))).is_err());

    let EnvelopePayload::RepoCloneEvent(clean_event) = roundtrip(EnvelopePayload::RepoCloneEvent(RepoCloneEvent {
        error: RepoCloneErrorKind::Other as i32,
        error_detail: format!("err\x1b[31m\n{}", "e".repeat(MAX_REPO_CLONE_ERROR_DETAIL_CHARS + 25)),
        ..base_event(RepoCloneState::Failed)
    }))
    .expect("failed detail") else {
        panic!("expected RepoCloneEvent");
    };
    assert_eq!(
        clean_event.error_detail.chars().count(),
        MAX_REPO_CLONE_ERROR_DETAIL_CHARS
    );
    assert!(!clean_event.error_detail.chars().any(char::is_control));
}

#[test]
fn repo_clone_bounds_at_limit_and_one_over() {
    check_search_bounds();
    check_probe_start_and_event_bounds();
}

fn check_bad_ids_and_inputs() {
    let cases: Vec<EnvelopePayload> = vec![
        EnvelopePayload::RepoSearchRequest(RepoSearchRequest {
            node_id: "home-1".into(),
            request_id: 0,
            query: String::new(),
        }),
        EnvelopePayload::RepoSearchRequest(RepoSearchRequest {
            node_id: "-bad".into(),
            request_id: 1,
            query: String::new(),
        }),
        EnvelopePayload::RepoSearchRequest(RepoSearchRequest {
            node_id: "home-1".into(),
            request_id: 1,
            query: "bad\nquery".into(),
        }),
        EnvelopePayload::RepoSearchReply(repo_search_error_reply("home-1", 0, RepoSearchStatus::Unavailable)),
        EnvelopePayload::RepoSearchReply(repo_search_error_reply("", 1, RepoSearchStatus::Unavailable)),
        EnvelopePayload::RepoSearchReply(search_reply(
            RepoSearchStatus::Ok,
            vec![row("acme/parking-web", "", "relative/path")],
        )),
        EnvelopePayload::RepoSearchReply(search_reply(
            RepoSearchStatus::Ok,
            vec![row(".acme/parking-web", "", "")],
        )),
        EnvelopePayload::RepoCloneProbeRequest(RepoCloneProbeRequest {
            node_id: "home-1".into(),
            request_id: 0,
            source: "acme/parking-web".into(),
            destination: String::new(),
        }),
        EnvelopePayload::RepoCloneProbeRequest(RepoCloneProbeRequest {
            node_id: "bad node".into(),
            request_id: 1,
            source: "acme/parking-web".into(),
            destination: String::new(),
        }),
        EnvelopePayload::RepoCloneProbeRequest(RepoCloneProbeRequest {
            node_id: "home-1".into(),
            request_id: 1,
            source: "acme/parking-web\0".into(),
            destination: String::new(),
        }),
        EnvelopePayload::RepoCloneProbeRequest(RepoCloneProbeRequest {
            node_id: "home-1".into(),
            request_id: 1,
            source: "   ".into(),
            destination: String::new(),
        }),
        EnvelopePayload::RepoCloneProbeRequest(RepoCloneProbeRequest {
            node_id: "home-1".into(),
            request_id: 1,
            source: "acme/parking-web".into(),
            destination: "relative/dest".into(),
        }),
    ];
    for case in cases {
        assert!(roundtrip(case).is_err());
    }
}

fn check_bad_start_event_and_cancel() {
    let cases: Vec<EnvelopePayload> = vec![
        EnvelopePayload::RepoCloneProbeReply(repo_clone_probe_error_reply(
            "home-1",
            0,
            RepoCloneProbeOutcome::Unavailable,
        )),
        EnvelopePayload::RepoCloneStart(RepoCloneStart {
            node_id: "home-1".into(),
            request_id: 0,
            source: "acme/parking-web".into(),
            destination: "/home/dev/parking-web".into(),
            workspace_name: "parking-web".into(),
            color_idx: 0,
        }),
        EnvelopePayload::RepoCloneStart(RepoCloneStart {
            node_id: "home-1".into(),
            request_id: 1,
            source: "acme/parking-web".into(),
            destination: String::new(),
            workspace_name: "parking-web".into(),
            color_idx: 0,
        }),
        EnvelopePayload::RepoCloneStart(RepoCloneStart {
            node_id: "home-1".into(),
            request_id: 1,
            source: "acme/parking-web".into(),
            destination: "/home/dev/parking-web".into(),
            workspace_name: "\x07\n   ".into(),
            color_idx: 0,
        }),
        EnvelopePayload::RepoCloneEvent(RepoCloneEvent {
            request_id: 0,
            ..base_event(RepoCloneState::Cancelled)
        }),
        EnvelopePayload::RepoCloneEvent(RepoCloneEvent {
            destination: "/home/dev/parking-web".into(),
            workspace_id: "-bad-ws".into(),
            ..base_event(RepoCloneState::Done)
        }),
        EnvelopePayload::RepoCloneCancel(RepoCloneCancel {
            node_id: "home-1".into(),
            request_id: 0,
        }),
        EnvelopePayload::RepoCloneCancel(RepoCloneCancel {
            node_id: "-bad".into(),
            request_id: 1,
        }),
    ];
    for case in cases {
        assert!(roundtrip(case).is_err());
    }
}

fn check_bad_enums_and_shapes() {
    let cases: Vec<EnvelopePayload> = vec![
        EnvelopePayload::RepoSearchReply(search_reply(RepoSearchStatus::Unspecified, Vec::new())),
        EnvelopePayload::RepoSearchReply(RepoSearchReply {
            status: 99,
            ..search_reply(RepoSearchStatus::Ok, Vec::new())
        }),
        EnvelopePayload::RepoSearchReply(search_reply(
            RepoSearchStatus::GhMissing,
            vec![row("acme/parking-web", "", "")],
        )),
        EnvelopePayload::RepoCloneProbeReply(repo_clone_probe_error_reply(
            "home-1",
            1,
            RepoCloneProbeOutcome::Unspecified,
        )),
        EnvelopePayload::RepoCloneProbeReply(ok_probe_reply("github.com", RepoCloneDestinationState::Unspecified)),
        EnvelopePayload::RepoCloneProbeReply(RepoCloneProbeReply {
            host: "github.com".into(),
            ..repo_clone_probe_error_reply("home-1", 1, RepoCloneProbeOutcome::InvalidSource)
        }),
        EnvelopePayload::RepoCloneEvent(base_event(RepoCloneState::Unspecified)),
        EnvelopePayload::RepoCloneEvent(base_event(RepoCloneState::Progress)),
        EnvelopePayload::RepoCloneEvent(RepoCloneEvent {
            percent: Some(50),
            stalled: true,
            ..base_event(RepoCloneState::Progress)
        }),
        EnvelopePayload::RepoCloneEvent(base_event(RepoCloneState::Failed)),
        EnvelopePayload::RepoCloneEvent(RepoCloneEvent {
            error: RepoCloneErrorKind::AuthRequired as i32,
            error_detail: "unexpected detail".into(),
            ..base_event(RepoCloneState::Failed)
        }),
        EnvelopePayload::RepoCloneEvent(base_event(RepoCloneState::Refused)),
        EnvelopePayload::RepoCloneEvent(RepoCloneEvent {
            refusal: RepoCloneRefusal::Destination as i32,
            ..base_event(RepoCloneState::Refused)
        }),
        EnvelopePayload::RepoCloneEvent(RepoCloneEvent {
            refusal: RepoCloneRefusal::Busy as i32,
            destination_state: RepoCloneDestinationState::Occupied as i32,
            ..base_event(RepoCloneState::Refused)
        }),
        EnvelopePayload::RepoCloneEvent(RepoCloneEvent {
            destination: "/home/dev/parking-web".into(),
            workspace_id: "ws-1".into(),
            ..base_event(RepoCloneState::Started)
        }),
    ];
    for case in cases {
        assert!(roundtrip(case).is_err());
    }
}

#[test]
fn repo_clone_validation_rejects_bad_ids_paths_controls_and_enums() {
    check_bad_ids_and_inputs();
    check_bad_start_event_and_cancel();
    check_bad_enums_and_shapes();
}

#[test]
fn repo_clone_fuzz_truncated_oversized_and_random_payloads_never_panic() {
    let valid_payloads = vec![
        EnvelopePayload::RepoSearchRequest(RepoSearchRequest {
            node_id: "home-1".into(),
            request_id: 1,
            query: "parking".into(),
        }),
        EnvelopePayload::RepoSearchReply(search_reply(
            RepoSearchStatus::Ok,
            vec![row("acme/parking-web", "Parking web", "/home/dev/parking-web")],
        )),
        EnvelopePayload::RepoCloneProbeRequest(RepoCloneProbeRequest {
            node_id: "home-1".into(),
            request_id: 2,
            source: "acme/parking-web".into(),
            destination: "/home/dev/parking-web".into(),
        }),
        EnvelopePayload::RepoCloneProbeReply(ok_probe_reply("github.com", RepoCloneDestinationState::Free)),
        EnvelopePayload::RepoCloneStart(RepoCloneStart {
            node_id: "home-1".into(),
            request_id: 3,
            source: "acme/parking-web".into(),
            destination: "/home/dev/parking-web".into(),
            workspace_name: "parking-web".into(),
            color_idx: 1,
        }),
        EnvelopePayload::RepoCloneEvent(RepoCloneEvent {
            phase: RepoClonePhase::ReceivingObjects as i32,
            percent: Some(50),
            ..base_event(RepoCloneState::Progress)
        }),
        EnvelopePayload::RepoCloneCancel(RepoCloneCancel {
            node_id: "home-1".into(),
            request_id: 3,
        }),
    ];

    for payload in valid_payloads {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
        for len in 0..bytes.len() {
            let _ = decode_and_sanitize_envelope(&bytes[..len]);
        }
    }

    let oversized = vec![0xA2; MAX_FRAME_BYTES + 1];
    assert_eq!(
        decode_and_sanitize_envelope(&oversized),
        Err(WireCodecError::FrameTooLarge(MAX_FRAME_BYTES + 1, MAX_FRAME_BYTES))
    );

    let tags: [[u8; 2]; 7] = [
        [0xa2, 0x06],
        [0xaa, 0x06],
        [0xb2, 0x06],
        [0xba, 0x06],
        [0xc2, 0x06],
        [0xca, 0x06],
        [0xd2, 0x06],
    ];
    let mut seed: u64 = 0xC10E_5EED_9876_5432;
    let mut next_byte = || -> u8 {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 56) as u8
    };
    for case in 0..280usize {
        let len = (case % 96) + 1;
        let mut buf = Vec::with_capacity(len + 2);
        buf.extend_from_slice(&tags[case % tags.len()]);
        for _ in 0..len {
            buf.push(next_byte());
        }
        let _ = decode_and_sanitize_envelope(&buf);
    }
}

#[test]
fn repo_clone_old_peer_unknown_envelope_fields_decode_empty_envelope() {
    let unknown_field_199 = [0xba, 0x0c, 0x05, 0x0a, 0x01, b'n', 0x10, 0x01];
    assert_eq!(decode_envelope(&unknown_field_199), Err(WireCodecError::EmptyEnvelope));
    assert_eq!(
        decode_and_sanitize_envelope(&unknown_field_199),
        Err(WireCodecError::EmptyEnvelope)
    );
}

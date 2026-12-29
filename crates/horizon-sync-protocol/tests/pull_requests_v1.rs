use horizon_sync_protocol::{
    CAPABILITY_PULL_REQUESTS_V1, CAPABILITY_REPO_CLONE_V1, EnvelopePayload, MAX_FINISHED_PULL_REQUESTS,
    MAX_FRAME_BYTES, MAX_ID_BYTES, MAX_OPEN_PULL_REQUESTS, MAX_PULL_REQUEST_BRANCH_CHARS, MAX_PULL_REQUEST_ROWS,
    MAX_PULL_REQUEST_SUMMARY_CHARS, MAX_PULL_REQUEST_TEST_BUILD_BYTES, MAX_PULL_REQUEST_TITLE_CHARS, MAX_REPO_NAME_LEN,
    MAX_REPO_OWNER_LEN, PullRequestChecks, PullRequestListReply, PullRequestListRequest, PullRequestListStatus,
    PullRequestMerge, PullRequestReach, PullRequestReview, PullRequestRow, PullRequestState, SyncEnvelope,
    WireCodecError, decode_and_sanitize_envelope, encode_envelope, has_pull_requests_capability,
    pull_request_list_error_reply,
};
use prost::Message as _;

fn roundtrip(payload: EnvelopePayload) -> Result<EnvelopePayload, WireCodecError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
    let env = decode_and_sanitize_envelope(&bytes)?;
    Ok(env.payload.expect("payload"))
}

fn roundtrip_reply(reply: PullRequestListReply) -> Result<PullRequestListReply, WireCodecError> {
    match roundtrip(EnvelopePayload::PullRequestListReply(reply))? {
        EnvelopePayload::PullRequestListReply(reply) => Ok(reply),
        other => panic!("unexpected payload: {other:?}"),
    }
}

fn row(state: PullRequestState) -> PullRequestRow {
    let finished = matches!(state, PullRequestState::Merged | PullRequestState::Closed);
    PullRequestRow {
        repository: "acme/parking-web".into(),
        number: 7,
        title: "Fix the gate".into(),
        head_branch: "fix/gate".into(),
        state: state as i32,
        checks: PullRequestChecks::Passing as i32,
        review: PullRequestReview::Approved as i32,
        updated_ms: 300,
        finished_ms: if finished { 200 } else { 0 },
        summary: "The gate opens again.".into(),
        has_picture: true,
        merge: match state {
            PullRequestState::Open => PullRequestMerge::Ready,
            PullRequestState::Draft => PullRequestMerge::Conflict,
            _ => PullRequestMerge::None,
        } as i32,
        panel_id: "panel-7".into(),
        reach: if state == PullRequestState::Merged {
            PullRequestReach::InTestBuild as i32
        } else {
            PullRequestReach::Unspecified as i32
        },
        test_build: if state == PullRequestState::Merged {
            "2026.12-1".into()
        } else {
            String::new()
        },
    }
}

fn reply(rows: Vec<PullRequestRow>) -> PullRequestListReply {
    PullRequestListReply {
        node_id: "home-1".into(),
        request_id: 1,
        status: PullRequestListStatus::Ok as i32,
        rows,
        truncated: false,
    }
}

fn assert_golden(payload: EnvelopePayload, expected: &[u8]) {
    let env = SyncEnvelope { payload: Some(payload) };
    assert_eq!(encode_envelope(&env).expect("encode"), expected);
    assert_eq!(decode_and_sanitize_envelope(expected).expect("decode"), env);
}

#[test]
fn sync_pull_requests_v1_wire_bytes_are_fixed() {
    let request = PullRequestListRequest {
        node_id: "n".into(),
        request_id: 9,
    };
    // Field 119, length 5: node_id "n", request_id 9.
    assert_golden(
        EnvelopePayload::PullRequestListRequest(request),
        b"\xba\x07\x05\x0a\x01n\x10\x09",
    );
    let mut reply = PullRequestListReply {
        node_id: "n".into(),
        request_id: 9,
        status: PullRequestListStatus::Ok as i32,
        rows: vec![PullRequestRow {
            repository: "a/b".into(),
            number: 1,
            title: "t".into(),
            head_branch: "h".into(),
            state: PullRequestState::Merged as i32,
            checks: PullRequestChecks::Failing as i32,
            review: PullRequestReview::Required as i32,
            updated_ms: 6,
            finished_ms: 5,
            summary: "s".into(),
            has_picture: true,
            merge: 0,
            panel_id: String::new(),
            reach: 0,
            test_build: String::new(),
        }],
        truncated: true,
    };
    // Field 120, length 39, with one row of 28 bytes. An older home sends no `merge` or `panel_id`.
    assert_golden(
        EnvelopePayload::PullRequestListReply(reply.clone()),
        b"\xc2\x07\x27\x0a\x01n\x10\x09\x18\x01\x22\x1c\x0a\x03a/b\x10\x01\x1a\x01t\x22\x01h\x28\x03\x30\x04\x38\x02\x40\x06\x48\x05\x52\x01s\x58\x01\x28\x01",
    );
    // The same reply with `merge` in field 12 of the row: two bytes more.
    reply.rows[0].merge = PullRequestMerge::None as i32;
    assert_golden(
        EnvelopePayload::PullRequestListReply(reply.clone()),
        b"\xc2\x07\x29\x0a\x01n\x10\x09\x18\x01\x22\x1e\x0a\x03a/b\x10\x01\x1a\x01t\x22\x01h\x28\x03\x30\x04\x38\x02\x40\x06\x48\x05\x52\x01s\x58\x01\x60\x01\x28\x01",
    );
    // The same reply with `panel_id` in field 13 of the row: five bytes more.
    reply.rows[0].panel_id = "p-1".into();
    assert_golden(
        EnvelopePayload::PullRequestListReply(reply.clone()),
        b"\xc2\x07\x2e\x0a\x01n\x10\x09\x18\x01\x22\x23\x0a\x03a/b\x10\x01\x1a\x01t\x22\x01h\x28\x03\x30\x04\x38\x02\x40\x06\x48\x05\x52\x01s\x58\x01\x60\x01\x6a\x03p-1\x28\x01",
    );
    // The same reply with `reach` in field 14 and `test_build` in field 15: six bytes more.
    reply.rows[0].reach = PullRequestReach::InTestBuild as i32;
    reply.rows[0].test_build = "42".into();
    assert_golden(
        EnvelopePayload::PullRequestListReply(reply),
        b"\xc2\x07\x34\x0a\x01n\x10\x09\x18\x01\x22\x29\x0a\x03a/b\x10\x01\x1a\x01t\x22\x01h\x28\x03\x30\x04\x38\x02\x40\x06\x48\x05\x52\x01s\x58\x01\x60\x01\x6a\x03p-1\x70\x02\x7a\x0242\x28\x01",
    );
}

#[test]
fn sync_pull_requests_v1_roundtrips_each_state() {
    let rows = [
        PullRequestState::Open,
        PullRequestState::Draft,
        PullRequestState::Merged,
        PullRequestState::Closed,
    ]
    .map(row);
    let sent = reply(rows.into());
    assert_eq!(roundtrip_reply(sent.clone()).expect("reply"), sent);
    assert!(has_pull_requests_capability([CAPABILITY_PULL_REQUESTS_V1]));
    assert!(!has_pull_requests_capability([CAPABILITY_REPO_CLONE_V1]));
}

#[test]
fn sync_pull_requests_v1_removes_controls_and_bounds_text() {
    let mut dirty = row(PullRequestState::Open);
    dirty.title = format!(
        "\u{1b}[31mred\u{7}\nnext\u{9b}{}",
        "æ".repeat(MAX_PULL_REQUEST_TITLE_CHARS)
    );
    dirty.head_branch = format!("a\u{0}{}", "b".repeat(MAX_PULL_REQUEST_BRANCH_CHARS));
    dirty.summary = format!("a\n\u{1b}b{}", "c".repeat(MAX_PULL_REQUEST_SUMMARY_CHARS));
    let clean = roundtrip_reply(reply(vec![dirty])).expect("reply").rows.remove(0);
    assert!(clean.title.starts_with("[31mred nextæ"), "{}", clean.title);
    assert_eq!(clean.title.chars().count(), MAX_PULL_REQUEST_TITLE_CHARS);
    assert_eq!(clean.head_branch.chars().count(), MAX_PULL_REQUEST_BRANCH_CHARS);
    assert!(!clean.head_branch.contains('\0'));
    assert!(clean.summary.starts_with("a bc"), "{}", clean.summary);
    assert_eq!(clean.summary.chars().count(), MAX_PULL_REQUEST_SUMMARY_CHARS);
}

#[test]
fn sync_pull_requests_v1_rejects_invalid_rows() {
    type Change = fn(&mut PullRequestRow);
    let cases: [(&str, Change); 11] = [
        ("repository", |r| r.repository = "acme".into()),
        ("repository path", |r| r.repository = "acme/../web".into()),
        ("number", |r| r.number = 0),
        ("no state", |r| r.state = 0),
        ("unknown state", |r| r.state = 99),
        ("checks", |r| r.checks = 0),
        ("review", |r| r.review = 99),
        ("open with a finish time", |r| r.finished_ms = 1),
        ("merged without a finish time", |r| {
            r.state = PullRequestState::Merged as i32;
        }),
        ("ready draft", |r| r.state = PullRequestState::Draft as i32),
        ("merged with a conflict", |r| {
            r.state = PullRequestState::Merged as i32;
            r.finished_ms = 200;
            r.merge = PullRequestMerge::Conflict as i32;
        }),
    ];
    for (name, change) in cases {
        let mut bad = row(PullRequestState::Open);
        change(&mut bad);
        assert!(roundtrip_reply(reply(vec![bad])).is_err(), "{name}");
    }
}

#[test]
fn sync_pull_requests_v1_reads_an_unknown_merge_state_as_not_said() {
    let mut newer = row(PullRequestState::Open);
    newer.merge = 99;
    let read = roundtrip_reply(reply(vec![newer])).expect("reply").rows.remove(0);
    assert_eq!(read.merge, PullRequestMerge::Unspecified as i32);
}

#[test]
fn sync_pull_requests_v1_rejects_invalid_envelopes() {
    for (node_id, request_id) in [("", 1), ("home-1", 0), ("bad node", 1)] {
        let request = PullRequestListRequest {
            node_id: node_id.into(),
            request_id,
        };
        assert!(roundtrip(EnvelopePayload::PullRequestListRequest(request)).is_err());
        let mut bad = reply(Vec::new());
        bad.node_id = node_id.into();
        bad.request_id = request_id;
        assert!(roundtrip_reply(bad).is_err());
    }
    for status in [0, 99] {
        let mut bad = reply(Vec::new());
        bad.status = status;
        assert!(roundtrip_reply(bad).is_err(), "status {status}");
    }
    let loading = pull_request_list_error_reply("home-1", 1, PullRequestListStatus::Loading);
    assert_eq!(roundtrip_reply(loading.clone()).expect("loading"), loading);
    let mut with_rows = loading.clone();
    with_rows.rows = vec![row(PullRequestState::Open)];
    assert!(roundtrip_reply(with_rows).is_err());
    let mut truncated = loading;
    truncated.truncated = true;
    assert!(roundtrip_reply(truncated).is_err());
}

#[test]
fn sync_pull_requests_v1_panel_id_compat_and_sanitization() {
    #[derive(Clone, PartialEq, prost::Message)]
    struct LegacyPullRequestRow {
        #[prost(string, tag = "1")]
        repository: String,
        #[prost(uint64, tag = "2")]
        number: u64,
        #[prost(string, tag = "3")]
        title: String,
        #[prost(string, tag = "4")]
        head_branch: String,
        #[prost(int32, tag = "5")]
        state: i32,
        #[prost(int32, tag = "6")]
        checks: i32,
        #[prost(int32, tag = "7")]
        review: i32,
        #[prost(uint64, tag = "8")]
        updated_ms: u64,
        #[prost(uint64, tag = "9")]
        finished_ms: u64,
        #[prost(string, tag = "10")]
        summary: String,
        #[prost(bool, tag = "11")]
        has_picture: bool,
        #[prost(int32, tag = "12")]
        merge: i32,
    }

    let current = row(PullRequestState::Open);
    let legacy = LegacyPullRequestRow::decode(current.encode_to_vec().as_slice()).expect("old peer skips field 13");
    assert_eq!(legacy.repository, current.repository);
    assert_eq!(legacy.number, current.number);
    assert_eq!(legacy.title, current.title);
    assert_eq!(legacy.merge, current.merge);

    let from_old = PullRequestRow::decode(legacy.encode_to_vec().as_slice()).expect("new peer decodes old bytes");
    assert!(from_old.panel_id.is_empty());
    assert_eq!(from_old.repository, current.repository);
    assert_eq!(from_old.number, current.number);

    let oversized = "p".repeat(MAX_ID_BYTES + 1);
    for bad in ["bad id", "-dash", "a/b", "p\n1", oversized.as_str()] {
        let mut dirty = row(PullRequestState::Open);
        dirty.panel_id = bad.into();
        let clean = roundtrip_reply(reply(vec![dirty])).expect("bad panel_id keeps the row");
        assert_eq!(clean.rows.len(), 1);
        assert!(clean.rows[0].panel_id.is_empty(), "{bad:?}");
        assert_eq!(clean.rows[0].number, 7);
    }
}

#[test]
fn sync_pull_requests_v1_reach_compat_and_sanitization() {
    use PullRequestReach as R;
    use PullRequestState as S;

    #[derive(Clone, PartialEq, prost::Message)]
    struct RowWithoutReach {
        #[prost(string, tag = "1")]
        repository: String,
        #[prost(uint64, tag = "2")]
        number: u64,
        #[prost(string, tag = "13")]
        panel_id: String,
    }
    let clean = |state, reach: i32, test_build: &str| {
        let mut r = row(state);
        r.reach = reach;
        r.test_build = test_build.into();
        roundtrip_reply(reply(vec![r])).expect("keeps row").rows.remove(0)
    };

    let current = row(S::Merged);
    let legacy = RowWithoutReach::decode(current.encode_to_vec().as_slice()).expect("old peer skips 14 and 15");
    assert_eq!(legacy.repository, current.repository);
    assert_eq!(legacy.number, current.number);
    assert_eq!(legacy.panel_id, current.panel_id);
    let from_old = PullRequestRow::decode(legacy.encode_to_vec().as_slice()).expect("new peer decodes old bytes");
    assert_eq!((from_old.reach(), from_old.test_build.as_str()), (R::Unspecified, ""));

    for unknown in [99, -1] {
        let r = clean(S::Merged, unknown, "42");
        assert_eq!((r.reach(), r.test_build.as_str(), r.number), (R::Unspecified, "", 7));
    }
    for state in [S::Open, S::Draft, S::Closed] {
        for reach in [R::WaitsForTestBuild, R::InTestBuild, R::WaitsForHome, R::OnHome] {
            let r = clean(state, reach as i32, "42");
            assert_eq!((r.reach(), r.test_build.as_str()), (R::Unspecified, ""));
        }
    }
    for reach in [R::Unspecified, R::WaitsForTestBuild, R::WaitsForHome, R::OnHome] {
        let r = clean(S::Merged, reach as i32, "42");
        assert_eq!((r.reach(), r.test_build.as_str()), (reach, ""));
    }
    let max_build = "A".repeat(MAX_PULL_REQUEST_TEST_BUILD_BYTES);
    for valid in ["1", "09AZaz.-", max_build.as_str()] {
        let r = clean(S::Merged, R::InTestBuild as i32, valid);
        assert_eq!((r.reach(), r.test_build.as_str()), (R::InTestBuild, valid));
    }
    let too_long = "1".repeat(MAX_PULL_REQUEST_TEST_BUILD_BYTES + 1);
    for bad in ["", "bad id", "a_b", "a/b", "42!", "1\n2", "ø", too_long.as_str()] {
        let r = clean(S::Merged, R::InTestBuild as i32, bad);
        assert_eq!((r.reach(), r.test_build.as_str(), r.number), (R::Unspecified, "", 7));
    }
}

#[test]
fn sync_pull_requests_v1_largest_reply_fits_one_frame() {
    assert_eq!(
        MAX_PULL_REQUEST_ROWS,
        MAX_OPEN_PULL_REQUESTS + MAX_FINISHED_PULL_REQUESTS
    );
    let largest = PullRequestRow {
        repository: format!("{}/{}", "o".repeat(MAX_REPO_OWNER_LEN), "r".repeat(MAX_REPO_NAME_LEN)),
        number: u64::MAX,
        title: "🚗".repeat(MAX_PULL_REQUEST_TITLE_CHARS),
        head_branch: "🚗".repeat(MAX_PULL_REQUEST_BRANCH_CHARS),
        summary: "🚗".repeat(MAX_PULL_REQUEST_SUMMARY_CHARS),
        updated_ms: u64::MAX,
        finished_ms: u64::MAX,
        panel_id: "p".repeat(MAX_ID_BYTES),
        reach: PullRequestReach::InTestBuild as i32,
        test_build: "9".repeat(MAX_PULL_REQUEST_TEST_BUILD_BYTES),
        ..row(PullRequestState::Merged)
    };
    let full = reply(vec![largest.clone(); MAX_PULL_REQUEST_ROWS]);
    let bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::PullRequestListReply(full.clone())),
    })
    .expect("encode");
    assert!(bytes.len() < MAX_FRAME_BYTES / 2, "{}", bytes.len());
    assert_eq!(roundtrip_reply(full.clone()).expect("reply"), full);
    let mut over = full;
    over.rows.push(largest);
    assert!(roundtrip_reply(over).is_err());
}

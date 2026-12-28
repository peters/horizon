use horizon_sync_protocol::{
    EnvelopePayload, GithubItem, GithubItemState, GithubReferenceFound, GithubReferenceReply, GithubReferenceRequest,
    GithubReferenceStatus, GithubReferenceTarget, MAX_GITHUB_NUMBER, PullRequestChecks, PullRequestReview,
    PullRequestRow, PullRequestState, SyncEnvelope, WireCodecError, decode_and_sanitize_envelope, encode_envelope,
    github_reference_error_reply,
};

fn decoded(payload: EnvelopePayload) -> Result<EnvelopePayload, WireCodecError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
    Ok(decode_and_sanitize_envelope(&bytes)?.payload.expect("payload"))
}

fn request(target: Option<GithubReferenceTarget>) -> GithubReferenceRequest {
    GithubReferenceRequest {
        node_id: "n".into(),
        request_id: 9,
        repository: "a/b".into(),
        target,
    }
}

fn item() -> GithubItem {
    GithubItem {
        repository: "a/b".into(),
        title: "T".into(),
        summary: String::new(),
        state: GithubItemState::Open as i32,
        updated_ms: 1,
    }
}

fn reply(status: GithubReferenceStatus, found: Option<GithubReferenceFound>) -> GithubReferenceReply {
    GithubReferenceReply {
        found,
        ..github_reference_error_reply("n", 9, status)
    }
}

#[test]
fn sync_github_references_v1_wire_bytes_are_fixed() {
    let cases: [(EnvelopePayload, &[u8]); 5] = [
        // Field 123.
        (
            EnvelopePayload::GithubReferenceRequest(request(Some(GithubReferenceTarget::Number(1)))),
            b"\xda\x07\x0c\x0a\x01n\x10\x09\x1a\x03a/b\x20\x01",
        ),
        (
            EnvelopePayload::GithubReferenceRequest(request(Some(GithubReferenceTarget::Commit("abcdef1".into())))),
            b"\xda\x07\x13\x0a\x01n\x10\x09\x1a\x03a/b\x2a\x07abcdef1",
        ),
        (
            EnvelopePayload::GithubReferenceRequest(request(Some(GithubReferenceTarget::WorkflowRun(5)))),
            b"\xda\x07\x0c\x0a\x01n\x10\x09\x1a\x03a/b\x30\x05",
        ),
        // Field 124.
        (
            EnvelopePayload::GithubReferenceReply(reply(
                GithubReferenceStatus::Ok,
                Some(GithubReferenceFound::Item(item())),
            )),
            b"\xe2\x07\x15\x0a\x01n\x10\x09\x18\x01\x2a\x0c\x0a\x03a/b\x12\x01T\x20\x01\x28\x01",
        ),
        (
            EnvelopePayload::GithubReferenceReply(reply(GithubReferenceStatus::NotFound, None)),
            b"\xe2\x07\x07\x0a\x01n\x10\x09\x18\x03",
        ),
    ];
    for (payload, expected) in cases {
        let env = SyncEnvelope { payload: Some(payload) };
        assert_eq!(encode_envelope(&env).expect("encode"), expected);
        assert_eq!(decode_and_sanitize_envelope(expected).expect("decode"), env);
    }
}

type Change = fn(&mut GithubReferenceRequest);

#[test]
fn sync_github_references_v1_rejects_invalid_requests() {
    use GithubReferenceTarget::{Commit, Number, WorkflowRun};
    let send = |req| decoded(EnvelopePayload::GithubReferenceRequest(req));

    for target in [
        Number(MAX_GITHUB_NUMBER),
        Commit("aBcDeF0123".into()),
        Commit("a".repeat(40)),
        WorkflowRun(1),
    ] {
        assert!(send(request(Some(target.clone()))).is_ok(), "{target:?}");
    }
    for target in [
        None,
        Some(Number(0)),
        Some(Number(MAX_GITHUB_NUMBER + 1)),
        Some(Commit("abcdef".into())),
        Some(Commit("a".repeat(41))),
        Some(Commit("main~1..".into())),
        Some(Commit("../../user".into())),
        Some(WorkflowRun(0)),
    ] {
        assert!(send(request(target.clone())).is_err(), "{target:?}");
    }

    let cases: [(&str, Change); 4] = [
        ("node", |r| r.node_id = "bad node".into()),
        ("request", |r| r.request_id = 0),
        ("repository", |r| r.repository = "acme".into()),
        ("repository path", |r| r.repository = "acme/../web".into()),
    ];
    for (name, change) in cases {
        let mut bad = request(Some(Number(1)));
        change(&mut bad);
        assert!(send(bad).is_err(), "{name}");
    }
}

#[test]
fn sync_github_references_v1_has_an_item_only_with_ok_and_bounds_its_text() {
    let relay = |reply| decoded(EnvelopePayload::GithubReferenceReply(reply));
    for status in [
        GithubReferenceStatus::Loading,
        GithubReferenceStatus::NotFound,
        GithubReferenceStatus::GhMissing,
        GithubReferenceStatus::GhSignedOut,
        GithubReferenceStatus::GhFailed,
        GithubReferenceStatus::RoleDenied,
        GithubReferenceStatus::Unavailable,
    ] {
        assert!(relay(reply(status, None)).is_ok(), "{status:?}");
        let with_item = reply(status, Some(GithubReferenceFound::Item(item())));
        assert!(relay(with_item).is_err(), "{status:?}");
    }
    assert!(relay(reply(GithubReferenceStatus::Unspecified, None)).is_err());
    assert!(relay(reply(GithubReferenceStatus::Ok, None)).is_err());

    let mut long = item();
    long.title = format!("Fix\u{1b}[31m the\n{}", "x".repeat(400));
    long.summary = "y".repeat(400);
    long.state = 99;
    let sent = relay(reply(GithubReferenceStatus::Ok, Some(GithubReferenceFound::Item(long)))).expect("valid");
    let EnvelopePayload::GithubReferenceReply(GithubReferenceReply {
        found: Some(GithubReferenceFound::Item(kept)),
        ..
    }) = sent
    else {
        panic!("not an item: {sent:?}");
    };
    assert_eq!(kept.title.chars().count(), 256);
    assert!(!kept.title.contains(['\u{1b}', '\n']));
    assert_eq!(kept.summary.chars().count(), 240);
    assert_eq!(
        kept.state(),
        GithubItemState::Unspecified,
        "an unknown state is not said"
    );

    let mut foreign = item();
    foreign.repository = "https://evil.example/a".into();
    assert!(
        relay(reply(
            GithubReferenceStatus::Ok,
            Some(GithubReferenceFound::Item(foreign))
        ))
        .is_err()
    );
}

#[test]
fn sync_github_references_v1_checks_a_pull_request_like_a_list_row() {
    let row = PullRequestRow {
        repository: "a/b".into(),
        number: 1,
        title: "Fix the gate".into(),
        state: PullRequestState::Merged as i32,
        checks: PullRequestChecks::None as i32,
        review: PullRequestReview::None as i32,
        updated_ms: 2,
        finished_ms: 1,
        ..PullRequestRow::default()
    };
    let send = |row| {
        decoded(EnvelopePayload::GithubReferenceReply(reply(
            GithubReferenceStatus::Ok,
            Some(GithubReferenceFound::PullRequest(row)),
        )))
    };
    assert!(send(row.clone()).is_ok());
    assert!(send(PullRequestRow { finished_ms: 0, ..row }).is_err());
}

use horizon_sync_protocol::{
    CAPABILITY_STORIES_V1, CAPABILITY_STORY_ACTIONS_V1, DeviceRole, EnvelopePayload, Hello, MAX_AGENT_CONTEXT_TOKENS,
    MAX_CAPABILITIES, MAX_FRAME_BYTES, MAX_STORY_AGENTS, MAX_STORY_DETAIL_CHARS, MAX_STORY_HELPER_NAME_CHARS,
    MAX_STORY_HELPERS, MAX_STORY_LIST_REPLY_BYTES, MAX_STORY_LOOSE_AGENTS, MAX_STORY_NUMBER_CHARS, MAX_STORY_PIECES,
    MAX_STORY_PULL_REQUESTS, MAX_STORY_ROWS, MAX_STORY_SENTENCE_CHARS, MAX_STORY_STEP_CHARS, MAX_STORY_STEPS,
    MAX_STORY_TITLE_CHARS, MAX_STORY_WORDS_CHARS, MAX_WELCOME_CAPABILITIES, PROTOCOL_VERSION, PanelKind,
    PullRequestChecks, PullRequestMerge, PullRequestReview, PullRequestRow, PullRequestState, StoryActionHandOver,
    StoryActionKind, StoryActionMakeFromPanel, StoryActionReply, StoryActionRequest, StoryActionSettings,
    StoryActionStart, StoryActionStatus, StoryAgent, StoryAgentNote, StoryHelper, StoryHelperState, StoryListReply,
    StoryListRequest, StoryListStatus, StoryLooseAgent, StoryPiece, StoryPieceFilm, StoryPieceKind, StoryPieceNumber,
    StoryPullRequest, StoryPullRequestMatch, StoryRow, StorySettings, StoryState, StoryStep, StoryStepMark,
    StoryTokens, SyncEnvelope, Welcome, WireCodecError, build_fitted_story_list_reply, decode_and_sanitize_envelope,
    decode_hello_frame, encode_envelope, fit_story_list_reply, fit_story_list_reply_to, has_stories_capability,
    hello_capabilities, split_hello_capabilities, story_action_error_reply, story_list_error_reply,
    validate_and_sanitize_hello, validate_story_action_request,
};
use prost::Message as _;

fn decoded(payload: EnvelopePayload) -> Result<EnvelopePayload, WireCodecError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
    Ok(decode_and_sanitize_envelope(&bytes)?.payload.expect("payload"))
}

fn pr_row() -> PullRequestRow {
    PullRequestRow {
        repository: "example/board".into(),
        number: 12,
        title: "Add story list wire contract".into(),
        head_branch: "feat/stories-wire".into(),
        state: PullRequestState::Open as i32,
        checks: PullRequestChecks::Passing as i32,
        review: PullRequestReview::Approved as i32,
        updated_ms: 1_700_000_002_000,
        finished_ms: 0,
        summary: "Adds read-only story list frames.".into(),
        has_picture: false,
        merge: PullRequestMerge::Ready as i32,
    }
}

fn sample_piece() -> StoryPiece {
    StoryPiece {
        id: "piece-1".into(),
        title: "Wire schema".into(),
        sentence: "Fields 131 and 132 encode cleanly.".into(),
        kind: StoryPieceKind::Film as i32,
        finished_ms: 1_700_000_003_000,
        pr_keys: vec!["example/board#12".into()],
        tokens: Some(StoryTokens {
            known: true,
            input: 1_000,
            cache_write: 200,
            cache_read: 5_000,
            output: 450,
            complete: true,
        }),
        film: Some(StoryPieceFilm {
            key: "film-token-1".into(),
            has_closed: true,
            has_open: false,
        }),
        number: Some(StoryPieceNumber {
            before: "140".into(),
            after: "28".into(),
            unit: "ms".into(),
        }),
        try_address: "http://localhost:5173/demo?tab=1".into(),
    }
}

fn full_row(id: &str) -> StoryRow {
    StoryRow {
        id: id.into(),
        title: "Build the stories protocol".into(),
        words: "First line of request.\nSecond line stays.".into(),
        newest_words: "Keep line breaks.\nCheck limits too.".into(),
        words_cut: false,
        state: StoryState::Working as i32,
        next: "Run the hub relay tests".into(),
        waits: String::new(),
        created_ms: 1_700_000_000_000,
        updated_ms: 1_700_000_005_000,
        finished_ms: 0,
        steps: vec![
            StoryStep {
                text: "Define wire schema".into(),
                mark: StoryStepMark::Done as i32,
                waits: String::new(),
            },
            StoryStep {
                text: "Relay through hub".into(),
                mark: StoryStepMark::Working as i32,
                waits: "waiting for check".into(),
            },
        ],
        pieces: vec![sample_piece()],
        prs: vec![StoryPullRequest {
            row: Some(pr_row()),
            piece_id: "piece-1".into(),
            match_kind: StoryPullRequestMatch::Opened as i32,
        }],
        agents: vec![StoryAgent {
            panel_id: "panel-1".into(),
            agent: PanelKind::Claude as i32,
            model: "claude-sonnet-4-6".into(),
            effort: "high".into(),
            is_live: true,
            started_ms: 1_700_000_000_100,
            ended_ms: 0,
            context_tokens: 45_000,
            tokens: Some(StoryTokens {
                known: true,
                input: 2_000,
                cache_write: 500,
                cache_read: 10_000,
                output: 900,
                complete: false,
            }),
            helpers: vec![StoryHelper {
                name: "Test runner".into(),
                model: "claude-haiku-4-5".into(),
                state: StoryHelperState::Running as i32,
                last_activity_ms: 1_700_000_004_900,
                tokens: Some(StoryTokens {
                    known: false,
                    input: 0,
                    cache_write: 0,
                    cache_read: 0,
                    output: 0,
                    complete: false,
                }),
            }],
            note: StoryAgentNote::Waiting as i32,
        }],
        tokens: Some(StoryTokens {
            known: true,
            input: 2_000,
            cache_write: 500,
            cache_read: 10_000,
            output: 900,
            complete: false,
        }),
        settings: Some(StorySettings {
            agent: PanelKind::Codex as i32,
            model: "gpt-5.4".into(),
            effort: "medium".into(),
            speed: "fast".into(),
            may_merge: false,
            runpod_usd: 10,
            may_install_phone: false,
            may_restart_home: false,
        }),
        place: "board".into(),
    }
}

fn ok_reply(rows: Vec<StoryRow>, loose: Vec<StoryLooseAgent>) -> StoryListReply {
    StoryListReply {
        node_id: "node-1".into(),
        request_id: 7,
        status: StoryListStatus::Ok as i32,
        rows,
        truncated: false,
        revision: 42,
        unchanged: false,
        home_now_ms: 1_700_000_006_000,
        loose,
    }
}

#[test]
fn sync_stories_v1_wire_bytes_are_fixed() {
    let unchanged = StoryListReply {
        node_id: "n".into(),
        request_id: 9,
        status: StoryListStatus::Ok as i32,
        rows: Vec::new(),
        truncated: false,
        revision: 5,
        unchanged: true,
        home_now_ms: 10,
        loose: Vec::new(),
    };
    let cases: [(EnvelopePayload, &[u8]); 3] = [
        // Field 131.
        (
            EnvelopePayload::StoryListRequest(StoryListRequest {
                node_id: "n".into(),
                request_id: 9,
                known_revision: 5,
            }),
            b"\x9a\x08\x07\x0a\x01n\x10\x09\x18\x05",
        ),
        // Field 132 (OK, unchanged).
        (
            EnvelopePayload::StoryListReply(unchanged),
            b"\xa2\x08\x0d\x0a\x01n\x10\x09\x18\x01\x30\x05\x38\x01\x40\x0a",
        ),
        // Field 132 (UNAVAILABLE).
        (
            EnvelopePayload::StoryListReply(story_list_error_reply("n", 9, StoryListStatus::Unavailable)),
            b"\xa2\x08\x07\x0a\x01n\x10\x09\x18\x04",
        ),
    ];
    for (payload, expected) in cases {
        let env = SyncEnvelope { payload: Some(payload) };
        assert_eq!(encode_envelope(&env).expect("encode"), expected);
        assert_eq!(decode_and_sanitize_envelope(expected).expect("decode"), env);
    }
    assert!(has_stories_capability([CAPABILITY_STORIES_V1]));
    assert!(!has_stories_capability(["line_log_v2"]));

    // StoryPiece field 10 (`try_address`) has fixed protobuf wire bytes (tag 0x52).
    let try_piece = StoryPiece {
        id: "p".into(),
        try_address: "http://localhost:80".into(),
        ..Default::default()
    };
    let expected_piece_bytes = b"\x0a\x01p\x52\x13http://localhost:80";
    assert_eq!(try_piece.encode_to_vec(), expected_piece_bytes);
    assert_eq!(
        StoryPiece::decode(expected_piece_bytes.as_slice()).expect("decode"),
        try_piece
    );
}

#[test]
fn sync_stories_v1_validates_piece_try_address_and_clears_invalid_hosts() {
    let send_with_try = |addr: &str| {
        let mut row = full_row("story-try");
        row.pieces[0].kind = StoryPieceKind::Try as i32;
        row.pieces[0].try_address = addr.to_owned();
        let EnvelopePayload::StoryListReply(clean) =
            decoded(EnvelopePayload::StoryListReply(ok_reply(vec![row], Vec::new()))).expect("decode")
        else {
            panic!("expected StoryListReply");
        };
        clean.rows[0].pieces[0].try_address.clone()
    };

    for valid in [
        "http://localhost:3000",
        "https://127.0.0.1:8443/app?tab=2",
        "http://[::1]:5173/demo",
    ] {
        assert_eq!(send_with_try(valid), valid);
    }

    let over_512 = format!("http://localhost:3000/{}", "a".repeat(512));
    for invalid in [
        "http://example.com:3000",
        "http://127.0.0.2:3000",
        "http://user@localhost:3000",
        "http://localhost",
        "http://localhost:0",
        "ftp://localhost:21",
        "http://localhost:3000/a\x07b",
        over_512.as_str(),
    ] {
        assert_eq!(
            send_with_try(invalid),
            "",
            "bad try_address must become empty: {invalid}"
        );
    }
}

#[test]
fn sync_stories_v1_full_row_round_trips() {
    let reply = ok_reply(
        vec![full_row("story-01")],
        vec![StoryLooseAgent {
            panel_id: "panel-loose".into(),
            name: "Scratch session".into(),
            agent: PanelKind::Codex as i32,
            updated_ms: 1_700_000_004_000,
        }],
    );
    let sent = decoded(EnvelopePayload::StoryListReply(reply.clone())).expect("round trip");
    assert_eq!(sent, EnvelopePayload::StoryListReply(reply));
}

#[test]
fn sync_stories_v1_welcome_allows_up_to_64_capabilities_while_hello_stays_at_32() {
    let caps = |count: usize| -> Vec<String> { (0..count).map(|i| format!("cap-{i}")).collect() };
    let welcome = |count: usize| {
        decoded(EnvelopePayload::Welcome(Welcome {
            protocol_version: PROTOCOL_VERSION,
            store_id: "store-1".into(),
            role: DeviceRole::Full as i32,
            capabilities: caps(count),
            server_time_ms: 10,
            acked_input_seq: 0,
        }))
    };
    assert!(welcome(MAX_CAPABILITIES).is_ok());
    assert!(welcome(MAX_CAPABILITIES + 1).is_ok());
    assert!(welcome(MAX_WELCOME_CAPABILITIES).is_ok());
    assert!(welcome(MAX_WELCOME_CAPABILITIES + 1).is_err());

    let hello = |count: usize| {
        let env = SyncEnvelope {
            payload: Some(EnvelopePayload::Hello(Hello {
                protocol_version: PROTOCOL_VERSION,
                device_id: "dev-1".into(),
                display_name: "Away".into(),
                role: DeviceRole::Full as i32,
                capabilities: caps(count),
                ..Default::default()
            })),
        };
        let bytes = encode_envelope(&env).expect("encode hello");
        decode_hello_frame(&bytes)
    };
    assert!(hello(MAX_CAPABILITIES).is_ok());
    assert!(hello(MAX_CAPABILITIES + 1).is_err());
}

#[test]
fn sync_stories_v1_enforces_request_and_reply_invariants() {
    let send_req = |req| decoded(EnvelopePayload::StoryListRequest(req));
    assert!(
        send_req(StoryListRequest {
            node_id: "node-1".into(),
            request_id: 1,
            known_revision: 0,
        })
        .is_ok()
    );
    assert!(
        send_req(StoryListRequest {
            node_id: "bad node".into(),
            request_id: 1,
            known_revision: 0,
        })
        .is_err()
    );
    assert!(
        send_req(StoryListRequest {
            node_id: "node-1".into(),
            request_id: 0,
            known_revision: 0,
        })
        .is_err()
    );

    let send_reply = |reply| decoded(EnvelopePayload::StoryListReply(reply));
    for status in [
        StoryListStatus::Loading,
        StoryListStatus::RoleDenied,
        StoryListStatus::Unavailable,
    ] {
        assert!(send_reply(story_list_error_reply("node-1", 1, status)).is_ok());
        let mut with_row = story_list_error_reply("node-1", 1, status);
        with_row.rows.push(full_row("story-1"));
        assert!(send_reply(with_row).is_err());

        let mut with_loose = story_list_error_reply("node-1", 1, status);
        with_loose.loose.push(StoryLooseAgent {
            panel_id: "p1".into(),
            name: "Loose".into(),
            agent: PanelKind::Claude as i32,
            updated_ms: 1,
        });
        assert!(send_reply(with_loose).is_err());

        let mut with_unchanged = story_list_error_reply("node-1", 1, status);
        with_unchanged.unchanged = true;
        assert!(send_reply(with_unchanged).is_err());
    }
    assert!(send_reply(story_list_error_reply("node-1", 1, StoryListStatus::Unspecified)).is_err());

    let mut unknown_status = story_list_error_reply("node-1", 1, StoryListStatus::Unavailable);
    unknown_status.status = 99;
    assert!(send_reply(unknown_status).is_err());

    // `unchanged = true` must carry no rows, no loose agents, and `truncated = false`.
    let mut unchanged = ok_reply(Vec::new(), Vec::new());
    unchanged.unchanged = true;
    assert!(send_reply(unchanged.clone()).is_ok());

    let mut unchanged_with_row = unchanged.clone();
    unchanged_with_row.rows.push(full_row("story-1"));
    assert!(send_reply(unchanged_with_row).is_err());

    let mut unchanged_with_loose = unchanged.clone();
    unchanged_with_loose.loose.push(StoryLooseAgent {
        panel_id: "p1".into(),
        name: "Loose".into(),
        agent: PanelKind::Claude as i32,
        updated_ms: 1,
    });
    assert!(send_reply(unchanged_with_loose).is_err());

    let mut unchanged_truncated = unchanged;
    unchanged_truncated.truncated = true;
    assert!(send_reply(unchanged_truncated).is_err());
}

#[test]
fn sync_stories_v1_enforces_every_count_limit() {
    let send_reply = |reply| decoded(EnvelopePayload::StoryListReply(reply));

    // Row count > 200.
    let too_many_rows: Vec<StoryRow> = (0..=MAX_STORY_ROWS)
        .map(|i| StoryRow {
            id: format!("s-{i}"),
            ..Default::default()
        })
        .collect();
    assert!(send_reply(ok_reply(too_many_rows, Vec::new())).is_err());

    // Loose count > 64.
    let too_many_loose: Vec<StoryLooseAgent> = (0..=MAX_STORY_LOOSE_AGENTS)
        .map(|i| StoryLooseAgent {
            panel_id: format!("p-{i}"),
            name: "a".into(),
            agent: PanelKind::Codex as i32,
            updated_ms: 1,
        })
        .collect();
    assert!(send_reply(ok_reply(Vec::new(), too_many_loose)).is_err());

    // Steps > 10.
    let mut bad_steps = full_row("s-steps");
    bad_steps.steps = vec![StoryStep::default(); MAX_STORY_STEPS + 1];
    assert!(send_reply(ok_reply(vec![bad_steps], Vec::new())).is_err());

    // Pieces > 64.
    let mut bad_pieces = full_row("s-pieces");
    bad_pieces.pieces = (0..=MAX_STORY_PIECES)
        .map(|i| StoryPiece {
            id: format!("pc-{i}"),
            ..Default::default()
        })
        .collect();
    assert!(send_reply(ok_reply(vec![bad_pieces], Vec::new())).is_err());

    // PRs > 64.
    let mut bad_prs = full_row("s-prs");
    bad_prs.prs = (0..=MAX_STORY_PULL_REQUESTS)
        .map(|_| StoryPullRequest {
            row: Some(pr_row()),
            piece_id: String::new(),
            match_kind: StoryPullRequestMatch::Opened as i32,
        })
        .collect();
    assert!(send_reply(ok_reply(vec![bad_prs], Vec::new())).is_err());

    // Agents > 16.
    let mut bad_agents = full_row("s-agents");
    bad_agents.agents = vec![StoryAgent::default(); MAX_STORY_AGENTS + 1];
    assert!(send_reply(ok_reply(vec![bad_agents], Vec::new())).is_err());

    // Helpers > 32 across agents in one row.
    let mut bad_helpers = full_row("s-helpers");
    bad_helpers.agents = vec![
        StoryAgent {
            helpers: vec![StoryHelper::default(); 20],
            ..Default::default()
        },
        StoryAgent {
            helpers: vec![StoryHelper::default(); MAX_STORY_HELPERS - 19],
            ..Default::default()
        },
    ];
    assert!(send_reply(ok_reply(vec![bad_helpers], Vec::new())).is_err());

    // Missing PR row inside StoryPullRequest is rejected.
    let mut missing_pr_row = full_row("s-no-pr");
    missing_pr_row.prs = vec![StoryPullRequest {
        row: None,
        piece_id: String::new(),
        match_kind: StoryPullRequestMatch::Linked as i32,
    }];
    assert!(send_reply(ok_reply(vec![missing_pr_row], Vec::new())).is_err());
}

#[test]
fn sync_stories_v1_enforces_every_text_and_value_limit() {
    let send_reply = |reply| decoded(EnvelopePayload::StoryListReply(reply));

    // Text bounds, multi-line preservation, folder path stripping, unknown token clearing, and bad model clearing.
    let mut dirty = full_row("s-dirty");
    dirty.title = format!("Title\n\x07\u{202e}{}", "t".repeat(200));
    dirty.words = format!("Line 1\r\n\x1b[31mLine 2\x1b[0m\x07\n{}", "w".repeat(2_500));
    dirty.newest_words = "First\r\nSecond\u{202e}Line".into();
    dirty.words_cut = false;
    dirty.next = format!("\u{2066}{}", "n".repeat(500));
    dirty.waits = "q".repeat(500);
    dirty.place = "/home/alice/repos/example-board/".into();
    dirty.steps[0].text = format!("\u{200b}{}", "s".repeat(200));
    dirty.steps[0].waits = "z".repeat(500);
    dirty.pieces[0].title = "p".repeat(200);
    dirty.pieces[0].sentence = format!("\u{202e}{}", "x".repeat(300));
    if let Some(num) = dirty.pieces[0].number.as_mut() {
        num.before = "1".repeat(50);
        num.after = "2".repeat(50);
        num.unit = "u".repeat(50);
    }
    dirty.agents[0].model = "--bad-flag".into();
    dirty.agents[0].effort = "BAD EFFORT".into();
    dirty.agents[0].context_tokens = MAX_AGENT_CONTEXT_TOKENS + 1;
    dirty.agents[0].helpers[0].name = format!("Helper\u{202e}{}", "h".repeat(120));
    dirty.agents[0].helpers[0].tokens = Some(StoryTokens {
        known: false,
        input: 99,
        cache_write: 88,
        cache_read: 77,
        output: 66,
        complete: true,
    });
    if let Some(settings) = dirty.settings.as_mut() {
        settings.speed = "--fast".into();
    }

    let EnvelopePayload::StoryListReply(clean_reply) =
        send_reply(ok_reply(vec![dirty], Vec::new())).expect("sanitized row")
    else {
        panic!("expected StoryListReply");
    };
    let kept = &clean_reply.rows[0];
    assert_eq!(kept.title.chars().count(), MAX_STORY_TITLE_CHARS);
    assert!(!kept.title.contains(['\n', '\x07', '\u{202e}']));
    assert!(!kept.next.contains('\u{2066}'));
    assert!(!kept.steps[0].text.contains('\u{200b}'));
    assert!(!kept.pieces[0].sentence.contains('\u{202e}'));
    assert!(kept.words.contains('\n'), "words keeps line breaks");
    assert!(!kept.words.contains(['\r', '\x1b', '\x07']));
    assert_eq!(kept.words.chars().count(), MAX_STORY_WORDS_CHARS);
    assert!(kept.words_cut);
    assert_eq!(kept.newest_words, "First\nSecondLine");
    assert_eq!(kept.next.chars().count(), MAX_STORY_DETAIL_CHARS);
    assert_eq!(kept.waits.chars().count(), MAX_STORY_DETAIL_CHARS);
    assert_eq!(kept.place, "example-board", "full path never crosses the wire");
    assert_eq!(kept.steps[0].text.chars().count(), MAX_STORY_STEP_CHARS);
    assert_eq!(kept.steps[0].waits.chars().count(), MAX_STORY_DETAIL_CHARS);
    assert_eq!(kept.pieces[0].title.chars().count(), MAX_STORY_TITLE_CHARS);
    assert_eq!(kept.pieces[0].sentence.chars().count(), MAX_STORY_SENTENCE_CHARS);
    let num = kept.pieces[0].number.as_ref().expect("number");
    assert_eq!(num.before.chars().count(), MAX_STORY_NUMBER_CHARS);
    assert_eq!(num.after.chars().count(), MAX_STORY_NUMBER_CHARS);
    assert_eq!(num.unit.chars().count(), MAX_STORY_NUMBER_CHARS);
    assert!(kept.agents[0].model.is_empty());
    assert!(kept.agents[0].effort.is_empty());
    assert_eq!(kept.agents[0].context_tokens, 0);
    assert_eq!(
        kept.agents[0].helpers[0].name.chars().count(),
        MAX_STORY_HELPER_NAME_CHARS
    );
    assert!(!kept.agents[0].helpers[0].name.contains('\u{202e}'));
    assert_eq!(
        kept.agents[0].helpers[0].tokens,
        Some(StoryTokens {
            known: false,
            input: 0,
            cache_write: 0,
            cache_read: 0,
            output: 0,
            complete: false,
        })
    );
    assert!(kept.settings.as_ref().expect("settings").speed.is_empty());
}

#[test]
fn sync_stories_v1_unknown_enum_values_become_unspecified() {
    let mut row = full_row("story-enums");
    row.state = 99;
    row.steps[0].mark = 99;
    row.pieces[0].kind = 99;
    row.prs[0].match_kind = 99;
    let pr = row.prs[0].row.as_mut().expect("pr");
    (pr.state, pr.merge, pr.finished_ms) = (99, 99, 0);
    row.agents[0].agent = 99;
    row.agents[0].helpers[0].state = 99;
    row.settings.as_mut().expect("settings").agent = 99;
    let loose = StoryLooseAgent {
        panel_id: "p-loose".into(),
        name: "Loose".into(),
        agent: 99,
        updated_ms: 1,
    };

    let EnvelopePayload::StoryListReply(kept) =
        decoded(EnvelopePayload::StoryListReply(ok_reply(vec![row], vec![loose]))).expect("unknown enums allowed")
    else {
        panic!("expected StoryListReply");
    };
    let r = &kept.rows[0];
    assert_eq!(r.state(), StoryState::Unspecified);
    assert_eq!(r.steps[0].mark(), StoryStepMark::Unspecified);
    assert_eq!(r.pieces[0].kind(), StoryPieceKind::Unspecified);
    assert_eq!(r.prs[0].match_kind(), StoryPullRequestMatch::Unspecified);
    let pr = r.prs[0].row.as_ref().expect("pr");
    assert_eq!((pr.state, pr.merge()), (0, PullRequestMerge::Unspecified));
    assert_eq!(r.agents[0].agent(), PanelKind::Unspecified);
    assert_eq!(r.agents[0].helpers[0].state(), StoryHelperState::Unspecified);
    assert_eq!(r.settings.as_ref().expect("settings").agent(), PanelKind::Unspecified);
    assert_eq!(kept.loose[0].agent(), PanelKind::Unspecified);
}

#[test]
fn sync_stories_v1_refuses_reply_above_768_kib_and_largest_reply_fits_one_frame() {
    // Build a reply exceeding 768 KiB (within 1 MiB frame limit) and verify receive refuses it.
    let big_words = "a".repeat(MAX_STORY_WORDS_CHARS);
    let oversized_rows: Vec<StoryRow> = (0..MAX_STORY_ROWS)
        .map(|i| StoryRow {
            id: format!("story-{i:03}"),
            title: "t".repeat(MAX_STORY_TITLE_CHARS),
            words: big_words.clone(),
            newest_words: big_words.clone(),
            state: StoryState::Done as i32,
            finished_ms: 1_000 + i as u64,
            updated_ms: 1_000 + i as u64,
            ..Default::default()
        })
        .collect();
    let mut reply = ok_reply(oversized_rows, Vec::new());
    assert!(reply.encoded_len() > MAX_STORY_LIST_REPLY_BYTES);
    assert!(reply.encoded_len() < MAX_FRAME_BYTES);
    let err = decoded(EnvelopePayload::StoryListReply(reply.clone())).expect_err("must refuse > 768 KiB");
    assert!(matches!(err, WireCodecError::Validation(_)), "got {err:?}");

    // Fitting brings the reply at or below 768 KiB, sets `truncated`, and fits one frame.
    fit_story_list_reply(&mut reply);
    assert!(reply.truncated);
    assert!(reply.encoded_len() <= MAX_STORY_LIST_REPLY_BYTES);
    let env = SyncEnvelope {
        payload: Some(EnvelopePayload::StoryListReply(reply)),
    };
    let wire = encode_envelope(&env).expect("fits one frame");
    assert!(wire.len() <= MAX_FRAME_BYTES);
    assert_eq!(decode_and_sanitize_envelope(&wire).expect("decode fitted"), env);
}

#[test]
fn sync_stories_v1_fitted_reply_stays_valid_with_the_longest_request_id() {
    // Build a reply of exactly 768 KiB under the short relay identifier of the hub.
    let rows: Vec<StoryRow> = (0..196)
        .map(|i| StoryRow {
            id: format!("story-{i:03}"),
            words: "w".repeat(MAX_STORY_WORDS_CHARS),
            newest_words: "n".repeat(MAX_STORY_WORDS_CHARS - 100),
            state: StoryState::Done as i32,
            finished_ms: 1_000 + i,
            updated_ms: 1_000 + i,
            ..Default::default()
        })
        .collect();
    let mut reply = ok_reply(rows, Vec::new());
    reply.request_id = 1;
    let mut gap = MAX_STORY_LIST_REPLY_BYTES - reply.encoded_len();
    for row in &mut reply.rows {
        let more = gap.min(100);
        row.newest_words.push_str(&"n".repeat(more));
        gap -= more;
    }
    assert_eq!(reply.encoded_len(), MAX_STORY_LIST_REPLY_BYTES);

    // Without the fit, the reply is valid at the hub and too large after the hub restores the identifier.
    let restored = |reply: &StoryListReply| {
        decoded(EnvelopePayload::StoryListReply(StoryListReply {
            request_id: u64::MAX,
            ..reply.clone()
        }))
    };
    assert!(decoded(EnvelopePayload::StoryListReply(reply.clone())).is_ok());
    assert!(restored(&reply).is_err());

    // The fit leaves room for the longest identifier, and the borrowed builder matches it exactly.
    let built = build_fitted_story_list_reply(
        reply.node_id.clone(),
        reply.request_id,
        reply.revision,
        reply.home_now_ms,
        &reply.rows,
        &reply.loose,
    );
    fit_story_list_reply(&mut reply);
    assert_eq!(built, reply);
    assert!(reply.truncated);
    assert_eq!(reply.rows.len(), 195);
    assert!(restored(&reply).is_ok());
}

fn make_fit_row(id: &str, state: StoryState, updated_ms: u64, finished_ms: u64, live: bool) -> StoryRow {
    StoryRow {
        id: id.into(),
        title: format!("Story {id}"),
        words: "w".repeat(400),
        newest_words: "n".repeat(400),
        state: state as i32,
        created_ms: updated_ms.saturating_sub(10),
        updated_ms,
        finished_ms,
        pieces: vec![
            StoryPiece {
                id: format!("{id}-p1"),
                title: "Old piece".into(),
                sentence: "s".repeat(200),
                kind: StoryPieceKind::Try as i32,
                finished_ms: 100,
                ..Default::default()
            },
            StoryPiece {
                id: format!("{id}-p2"),
                title: "New piece".into(),
                sentence: "s".repeat(200),
                kind: StoryPieceKind::Try as i32,
                finished_ms: 200,
                ..Default::default()
            },
        ],
        agents: vec![StoryAgent {
            panel_id: format!("panel-{id}"),
            agent: PanelKind::Claude as i32,
            is_live: live,
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[test]
fn sync_stories_v1_fit_evicts_in_order_and_never_drops_live_row() {
    let base = ok_reply(
        vec![
            make_fit_row("fin-old", StoryState::Done, 300, 100, false),
            make_fit_row("fin-new", StoryState::Done, 400, 200, false),
            make_fit_row("idle-old", StoryState::Waits, 150, 0, false),
            make_fit_row("idle-new", StoryState::Parked, 250, 0, false),
            make_fit_row("live-1", StoryState::Working, 50, 0, true),
        ],
        Vec::new(),
    );

    // Budget for 4 rows: oldest finished leaves first.
    let four_row_size = {
        let mut r = base.clone();
        r.rows.remove(0);
        r.truncated = true;
        r.encoded_len()
    };
    let mut step1 = base.clone();
    fit_story_list_reply_to(&mut step1, four_row_size);
    let ids1: Vec<&str> = step1.rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids1, vec!["fin-new", "idle-old", "idle-new", "live-1"]);
    assert!(step1.truncated);

    // Budget for 3 rows: both finished rows leave before any non-finished row.
    let three_row_size = {
        let mut r = step1.clone();
        r.rows.remove(0);
        r.encoded_len()
    };
    let mut step2 = base.clone();
    fit_story_list_reply_to(&mut step2, three_row_size);
    let ids2: Vec<&str> = step2.rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids2, vec!["idle-old", "idle-new", "live-1"]);

    // Budget for 2 rows: oldest non-live row leaves next.
    let two_row_size = {
        let mut r = step2.clone();
        r.rows.remove(0);
        r.encoded_len()
    };
    let mut step3 = base.clone();
    fit_story_list_reply_to(&mut step3, two_row_size);
    let ids3: Vec<&str> = step3.rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids3, vec!["idle-new", "live-1"]);

    // Budget smaller than the single live row: live row stays, `newest_words` shortens first, then finished pieces.
    let live_only_size = {
        let mut r = base.clone();
        r.rows.retain(|row| row.id == "live-1");
        r.truncated = true;
        r.encoded_len()
    };
    let mut step4 = base.clone();
    fit_story_list_reply_to(&mut step4, live_only_size.saturating_sub(250));
    assert_eq!(step4.rows.len(), 1);
    assert_eq!(step4.rows[0].id, "live-1");
    assert!(step4.rows[0].newest_words.len() < 400);
    assert!(step4.rows[0].words_cut);
    assert_eq!(
        step4.rows[0].pieces.len(),
        2,
        "pieces stay while newest_words absorbs the cut"
    );

    let mut step5 = base;
    fit_story_list_reply_to(&mut step5, live_only_size.saturating_sub(650));
    assert_eq!(step5.rows.len(), 1, "live row never leaves for size");
    assert_eq!(step5.rows[0].id, "live-1");
    assert!(step5.rows[0].newest_words.is_empty());
    let total_piece_sentence_bytes: usize = step5.rows[0].pieces.iter().map(|p| p.sentence.len()).sum();
    assert!(
        total_piece_sentence_bytes < 400,
        "finished pieces shortened after newest_words"
    );
}

#[test]
fn sync_stories_v1_action_wire_bytes_and_round_trip() {
    let action_id = [0x42_u8; 16].to_vec();
    let req = StoryActionRequest {
        node_id: "home-1".into(),
        request_id: 9,
        action_id: action_id.clone(),
        action: Some(StoryActionKind::Start(StoryActionStart {
            words: "Build the checkout test\nKeep it fast".into(),
            workspace_id: "ws-1".into(),
            cwd: "/example/board".into(),
            settings: Some(StorySettings {
                agent: PanelKind::Claude as i32,
                model: "claude-sonnet-4-6".into(),
                effort: "high".into(),
                speed: "NORMAL".into(),
                may_merge: true,
                runpod_usd: 25,
                may_install_phone: false,
                may_restart_home: true,
            }),
        })),
    };
    let req_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::StoryActionRequest(req.clone())),
    })
    .expect("encode action req");
    // Envelope field 133 length-delimited tag: (133 << 3) | 2 = 1066 = [0xaa, 0x08].
    assert_eq!(&req_bytes[..2], &[0xaa, 0x08]);
    let decoded_req = decode_and_sanitize_envelope(&req_bytes).expect("decode action req");
    assert_eq!(
        decoded_req.payload,
        Some(EnvelopePayload::StoryActionRequest(req.clone()))
    );
    assert_eq!(validate_story_action_request(&req), Ok(()));

    let reply = StoryActionReply {
        node_id: "home-1".into(),
        request_id: 9,
        action_id: action_id.clone(),
        status: StoryActionStatus::Ok as i32,
        story_id: "0123456789abcdef0123456789abcdef".into(),
        panel_id: "panel-7".into(),
    };
    let reply_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::StoryActionReply(reply.clone())),
    })
    .expect("encode action reply");
    // Envelope field 134 length-delimited tag: (134 << 3) | 2 = 1074 = [0xb2, 0x08].
    assert_eq!(&reply_bytes[..2], &[0xb2, 0x08]);
    let decoded_reply = decode_and_sanitize_envelope(&reply_bytes).expect("decode action reply");
    assert_eq!(decoded_reply.payload, Some(EnvelopePayload::StoryActionReply(reply)));

    let settings_req = StoryActionRequest {
        node_id: "home-1".into(),
        request_id: 10,
        action_id: action_id.clone(),
        action: Some(StoryActionKind::Settings(StoryActionSettings {
            story_id: "story-1".into(),
            settings: Some(StorySettings {
                agent: PanelKind::Codex as i32,
                model: "gpt-6.2-sol".into(),
                effort: "medium".into(),
                speed: "normal".into(),
                may_merge: false,
                runpod_usd: 0,
                may_install_phone: false,
                may_restart_home: false,
            }),
        })),
    };
    assert_eq!(validate_story_action_request(&settings_req), Ok(()));
    assert!(decoded(EnvelopePayload::StoryActionRequest(settings_req)).is_ok());

    let make_req = StoryActionRequest {
        node_id: "home-1".into(),
        request_id: 11,
        action_id: action_id.clone(),
        action: Some(StoryActionKind::MakeFromPanel(StoryActionMakeFromPanel {
            panel_id: "panel-2".into(),
        })),
    };
    assert_eq!(validate_story_action_request(&make_req), Ok(()));
    assert!(decoded(EnvelopePayload::StoryActionRequest(make_req)).is_ok());

    let hand_over_req = StoryActionRequest {
        node_id: "home-1".into(),
        request_id: 12,
        action_id,
        action: Some(StoryActionKind::HandOver(StoryActionHandOver {
            story_id: "story-1".into(),
            piece_id: "piece-1".into(),
            step: String::new(),
            words: "- take over piece 1\x1b[31m\x1b[201~ cleanly".into(),
            settings: None,
        })),
    };
    let EnvelopePayload::StoryActionRequest(clean_hand_over) =
        decoded(EnvelopePayload::StoryActionRequest(hand_over_req)).expect("hand_over round trip")
    else {
        panic!("expected StoryActionRequest");
    };
    assert_eq!(validate_story_action_request(&clean_hand_over), Ok(()));
    let Some(StoryActionKind::HandOver(inner)) = clean_hand_over.action else {
        panic!("expected hand_over");
    };
    assert_eq!(inner.words, "- take over piece 1 cleanly");
}

#[test]
fn sync_stories_v1_action_statuses_and_note_enum() {
    let action_id = [0x42_u8; 16].to_vec();

    // Unknown StoryAgent.note enum value maps to NONE without rejecting the row.
    let mut row = full_row("note-unknown");
    row.agents[0].note = 99;
    let EnvelopePayload::StoryListReply(decoded_list) =
        decoded(EnvelopePayload::StoryListReply(ok_reply(vec![row], Vec::new())))
            .expect("unknown note enum maps to NONE")
    else {
        panic!("expected StoryListReply");
    };
    assert_eq!(decoded_list.rows[0].agents[0].note, StoryAgentNote::None as i32);

    // Every StoryActionStatus round trips cleanly; non-OK replies reject non-empty panel_id.
    for status in [
        StoryActionStatus::Ok,
        StoryActionStatus::Loading,
        StoryActionStatus::NotFound,
        StoryActionStatus::AgentMissing,
        StoryActionStatus::BadFolder,
        StoryActionStatus::RoleDenied,
        StoryActionStatus::Unavailable,
        StoryActionStatus::Invalid,
    ] {
        let rep = StoryActionReply {
            node_id: "home-1".into(),
            request_id: 1,
            action_id: action_id.clone(),
            status: status as i32,
            story_id: "story-1".into(),
            panel_id: if status == StoryActionStatus::Ok {
                "panel-1".into()
            } else {
                String::new()
            },
        };
        assert!(decoded(EnvelopePayload::StoryActionReply(rep)).is_ok());
    }
    let bad_err_with_panel = StoryActionReply {
        node_id: "home-1".into(),
        request_id: 1,
        action_id,
        status: StoryActionStatus::AgentMissing as i32,
        story_id: "story-1".into(),
        panel_id: "panel-1".into(),
    };
    assert!(decoded(EnvelopePayload::StoryActionReply(bad_err_with_panel)).is_err());
}

#[test]
fn sync_stories_v1_action_validation_rejects_bad_bounds() {
    let ok_id = vec![1_u8; 16];
    let make_start = |action_id: Vec<u8>, words: String, runpod_usd: u32| StoryActionRequest {
        node_id: "home-1".into(),
        request_id: 1,
        action_id,
        action: Some(StoryActionKind::Start(StoryActionStart {
            words,
            workspace_id: String::new(),
            cwd: "/example/board".into(),
            settings: Some(StorySettings {
                agent: PanelKind::Claude as i32,
                runpod_usd,
                ..Default::default()
            }),
        })),
    };

    // Action ID length != 16 fails validation (so hub returns INVALID before relay).
    for bad_len in [0, 15, 17] {
        let req = make_start(vec![9_u8; bad_len], "hello".into(), 0);
        let decoded_req = decoded(EnvelopePayload::StoryActionRequest(req)).expect("wire decode");
        let EnvelopePayload::StoryActionRequest(sanitized) = decoded_req else {
            panic!("expected request");
        };
        assert!(validate_story_action_request(&sanitized).is_err());
        let err_reply = story_action_error_reply("home-1", 1, &sanitized.action_id, StoryActionStatus::Invalid);
        assert!(err_reply.action_id.is_empty());
        assert!(decoded(EnvelopePayload::StoryActionReply(err_reply)).is_ok());
    }

    // Words empty (or empty after stripping ANSI/controls) or > 2000 chars fail validation.
    for bad_words in [String::new(), "   \x1b[31m\x07  ".into(), "a".repeat(2_001)] {
        let req = make_start(ok_id.clone(), bad_words, 0);
        let decoded_req = decoded(EnvelopePayload::StoryActionRequest(req)).expect("wire decode");
        let EnvelopePayload::StoryActionRequest(sanitized) = decoded_req else {
            panic!("expected request");
        };
        assert!(validate_story_action_request(&sanitized).is_err());
    }

    // Exactly 2000 chars passes.
    let max_words = make_start(ok_id.clone(), "a".repeat(2_000), 1_000);
    assert_eq!(validate_story_action_request(&max_words), Ok(()));

    // runpod_usd > 1000 fails.
    let too_expensive = make_start(ok_id.clone(), "hello".into(), 1_001);
    assert!(validate_story_action_request(&too_expensive).is_err());

    // Relative cwd fails.
    let mut bad_cwd = make_start(ok_id.clone(), "hello".into(), 0);
    if let Some(StoryActionKind::Start(s)) = &mut bad_cwd.action {
        s.cwd = "relative/path".into();
    }
    assert!(validate_story_action_request(&bad_cwd).is_err());

    // Both piece_id and step set on hand_over fails.
    let both_targets = StoryActionRequest {
        node_id: "home-1".into(),
        request_id: 2,
        action_id: ok_id,
        action: Some(StoryActionKind::HandOver(StoryActionHandOver {
            story_id: "story-1".into(),
            piece_id: "piece-1".into(),
            step: "step one".into(),
            words: "continue".into(),
            settings: None,
        })),
    };
    assert!(validate_story_action_request(&both_targets).is_err());
    assert_eq!(CAPABILITY_STORY_ACTIONS_V1, "story-actions-v1");
}

#[test]
fn sync_hello_more_capabilities_splits_round_trips_and_validates() {
    #[derive(Clone, PartialEq, prost::Message)]
    struct LegacyHello {
        #[prost(uint32, tag = "1")]
        protocol_version: u32,
        #[prost(string, tag = "2")]
        device_id: String,
        #[prost(string, tag = "3")]
        node_id: String,
        #[prost(string, tag = "4")]
        display_name: String,
        #[prost(uint32, tag = "5")]
        color_idx: u32,
        #[prost(int32, tag = "6")]
        role: i32,
        #[prost(string, repeated, tag = "7")]
        capabilities: Vec<String>,
        #[prost(string, tag = "8")]
        known_store_id: String,
    }

    // 32 names leave `more_capabilities` empty.
    let names_32: Vec<String> = (0..MAX_CAPABILITIES).map(|i| format!("cap-{i:02}")).collect();
    let (first_32, more_32) = split_hello_capabilities(names_32.clone());
    assert_eq!(first_32.len(), MAX_CAPABILITIES);
    assert!(more_32.is_empty());

    // 40 names split into 32 + 8, keep both lists unchanged through validation, and decode cleanly.
    let names_40: Vec<String> = (0..40).map(|i| format!("cap-{i:02}")).collect();
    let (first_40, more_40) = split_hello_capabilities(names_40.clone());
    assert_eq!(first_40.len(), MAX_CAPABILITIES);
    assert_eq!(more_40.len(), 8);

    let hello_40 = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: "home-dev".into(),
        node_id: "home-node".into(),
        display_name: "Home".into(),
        role: DeviceRole::Full as i32,
        capabilities: first_40.clone(),
        more_capabilities: more_40.clone(),
        ..Default::default()
    };
    let validated = validate_and_sanitize_hello(hello_40.clone()).expect("validate 40");
    assert_eq!(validated.capabilities, first_40);
    assert_eq!(validated.more_capabilities, more_40);
    let all: Vec<&str> = hello_capabilities(&validated).collect();
    let expected_refs: Vec<&str> = names_40.iter().map(String::as_str).collect();
    assert_eq!(all, expected_refs);

    let wire = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::Hello(hello_40.clone())),
    })
    .expect("encode 40");
    let decoded_40 = decode_hello_frame(&wire).expect("decode 40");
    assert_eq!(decoded_40.capabilities, first_40);
    assert_eq!(decoded_40.more_capabilities, more_40);

    // An older peer that does not know field 13 ignores `more_capabilities` and sees a valid 32-name first list.
    let raw_hello_bytes = hello_40.encode_to_vec();
    let legacy = LegacyHello::decode(raw_hello_bytes.as_slice()).expect("legacy decode");
    assert_eq!(legacy.capabilities, first_40);
    let legacy_hello = Hello {
        protocol_version: legacy.protocol_version,
        device_id: legacy.device_id,
        node_id: legacy.node_id,
        display_name: legacy.display_name,
        color_idx: legacy.color_idx,
        role: legacy.role,
        capabilities: legacy.capabilities,
        known_store_id: legacy.known_store_id,
        ..Default::default()
    };
    assert!(validate_and_sanitize_hello(legacy_hello).is_ok());

    // More than 32 in `more_capabilities` is refused.
    let mut too_many_more = hello_40.clone();
    too_many_more.more_capabilities = (0..=MAX_CAPABILITIES).map(|i| format!("extra-{i:02}")).collect();
    assert!(validate_and_sanitize_hello(too_many_more).is_err());

    // Duplicate across `capabilities` and `more_capabilities` is refused.
    let mut dup_across = hello_40.clone();
    dup_across.more_capabilities.push("cap-00".into());
    assert!(validate_and_sanitize_hello(dup_across).is_err());

    // A repeat inside the first list stays accepted, as before field 13.
    let mut dup_first = hello_40.clone();
    dup_first.capabilities[1] = "cap-00".into();
    dup_first.more_capabilities.clear();
    assert!(validate_and_sanitize_hello(dup_first).is_ok());

    // Duplicate within `more_capabilities` is refused.
    let mut dup_more = hello_40.clone();
    dup_more.more_capabilities.push("cap-35".into());
    assert!(validate_and_sanitize_hello(dup_more).is_err());

    // Bad capability name in `more_capabilities` is refused.
    let mut bad_name = hello_40;
    bad_name.more_capabilities.push("bad cap!".into());
    assert!(validate_and_sanitize_hello(bad_name).is_err());
}

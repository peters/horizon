use prost::Message;

use horizon_sync_protocol::{
    Attention, BoardSummary, ClientInput, ClientInputPayload, DEFAULT_INPUT_TTL_MS, DeviceRole, EnvelopePayload, Hello,
    InputAck, InputOutbox, InputOutcome, InputStatus, MAX_FRAME_BYTES, MAX_HELLO_BYTES, MAX_PROMPT_DETAIL_BYTES,
    MAX_PROMPT_DETAIL_CHARS, MAX_PROMPT_DETAIL_LINES, MAX_PROMPT_TOOL_CHARS, MAX_SYNC_LINE_BYTES,
    MAX_SYNC_SCROLLBACK_LINES, NodePublish, NodeSummary, PROTOCOL_VERSION, PROTOCOL_VERSION_V2, PanelKind,
    PanelMirrorState, PanelPublisherState, PanelSummary, PendingRestart, PromptAction, RedactedToken, RetentionPolicy,
    ScrollbackPageRequest, SyncEnvelope, Welcome, WireCodecError, WorkspaceSummary, decode_and_sanitize_envelope,
    decode_envelope, decode_hello_frame, encode_envelope, evaluate_node_input, sanitize_ansi_sgr_line, token_matches,
};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9e37_79b9_7f4a_7c15)
    }

    fn range(&mut self, upper: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let hi = usize::try_from(self.0 >> 32).unwrap_or(0);
        hi.checked_rem(upper).unwrap_or(0)
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.range(100) < percent
    }
}

fn roundtrip_wire(payload: EnvelopePayload) -> EnvelopePayload {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode frame");
    let dec = decode_and_sanitize_envelope(&bytes).expect("decode frame");
    dec.payload.expect("payload")
}

fn apply_payload(mirror: &mut PanelMirrorState, payload: EnvelopePayload) {
    match payload {
        EnvelopePayload::LineLogBatch(b) => _ = mirror.apply_line_log_batch(&b),
        EnvelopePayload::ScreenSnapshot(s) => _ = mirror.apply_screen_snapshot(&s),
        _ => unreachable!("unexpected payload"),
    }
}

fn push_with_chaos(queue: &mut Vec<EnvelopePayload>, rng: &mut Rng, payload: EnvelopePayload) {
    if !rng.chance(35) {
        let checked = roundtrip_wire(payload);
        if rng.chance(25) {
            queue.push(checked.clone());
        }
        queue.push(checked);
    }
}

fn drain_shuffled(queue: &mut Vec<EnvelopePayload>, rng: &mut Rng, mirror: &mut PanelMirrorState) {
    while !queue.is_empty() {
        apply_payload(mirror, queue.swap_remove(rng.range(queue.len())));
    }
}

#[test]
fn randomized_loss_duplication_reorder_overflow_and_epoch_resets_converge() {
    for seed in 0..250u64 {
        let mut rng = Rng::new(seed);
        let retention = RetentionPolicy::new(12 + rng.range(48), 4_096 + rng.range(8_192));
        let mut publisher = PanelPublisherState::with_retention("node-a", "panel-1", retention);
        let mut mirror = PanelMirrorState::with_retention("node-a", "panel-1", retention);
        let init = publisher.update_screen((24, 80), (0, 0), true, &["prompt$ ".into()]);
        let mut in_flight = Vec::new();
        push_with_chaos(&mut in_flight, &mut rng, EnvelopePayload::ScreenSnapshot(init));

        for step in 0..240u32 {
            let rows = u32::try_from(8 + rng.range(24)).unwrap_or(24);
            let cols = u32::try_from(40 + rng.range(70)).unwrap_or(80);
            match rng.range(10) {
                0..=4 => {
                    let lines: Vec<String> = (0..=rng.range(16))
                        .map(|i| format!("\x1b[1;3{}mseed-{seed}-step-{step}-line-{i}\x1b]52;c;bad\x07", i % 7))
                        .collect();
                    for batch in publisher.push_scrollback_lines(&lines) {
                        push_with_chaos(&mut in_flight, &mut rng, EnvelopePayload::LineLogBatch(batch));
                    }
                }
                5..=7 => {
                    let fmt_row = |r| format!("\x1b[38:2:10:200:90mr{r}-{step}\x1b[0m");
                    let scr: Vec<String> = (0..rows).map(fmt_row).collect();
                    let snap =
                        publisher.update_screen((rows, cols), (step % rows, step % cols), step.is_multiple_of(2), &scr);
                    push_with_chaos(&mut in_flight, &mut rng, EnvelopePayload::ScreenSnapshot(snap));
                }
                8 => {
                    let snap =
                        publisher.bump_epoch((rows, cols), (0, 0), true, &[format!("resized-{rows}x{cols}-{step}")]);
                    push_with_chaos(&mut in_flight, &mut rng, EnvelopePayload::ScreenSnapshot(snap));
                }
                _ => {
                    drain_shuffled(&mut in_flight, &mut rng, &mut mirror);
                    if let Some(cursor) = mirror.needs_catch_up() {
                        let plan = publisher.catch_up_for_cursor(&cursor, 1 + rng.range(9));
                        for batch in plan.log_batches {
                            push_with_chaos(&mut in_flight, &mut rng, EnvelopePayload::LineLogBatch(batch));
                        }
                        if let Some(snap) = plan.screen_snapshot {
                            push_with_chaos(&mut in_flight, &mut rng, EnvelopePayload::ScreenSnapshot(snap));
                        }
                    }
                }
            }
            if step.is_multiple_of(7) {
                drain_shuffled(&mut in_flight, &mut rng, &mut mirror);
            }
        }

        drain_shuffled(&mut in_flight, &mut rng, &mut mirror);
        let plan = publisher.catch_up_for_cursor(&mirror.sync_cursor(), 7);
        for batch in plan.log_batches {
            apply_payload(&mut mirror, roundtrip_wire(EnvelopePayload::LineLogBatch(batch)));
        }
        if let Some(snap) = plan.screen_snapshot {
            apply_payload(&mut mirror, roundtrip_wire(EnvelopePayload::ScreenSnapshot(snap)));
        }
        assert_eq!(&*mirror, &publisher, "seed {seed} state mismatch");
        assert_eq!(mirror.needs_catch_up(), None, "seed {seed} catch-up clean");
    }
}

#[test]
fn forward_compatibility_preserves_summary_with_unknown_fields_and_enums() {
    let ext = |b: &mut Vec<u8>, t, d: &[u8]| prost::encoding::bytes::encode(t, &d.to_vec(), b);
    let mut panel_bytes = PanelSummary {
        node_id: "n1".into(),
        panel_id: "p-fut".into(),
        workspace_id: "w1".into(),
        kind: 777,
        attention: 888,
        ..Default::default()
    }
    .encode_to_vec();
    prost::encoding::uint64::encode(90, &123_456, &mut panel_bytes);
    ext(&mut panel_bytes, 91, b"future-panel-metadata");

    let mut summary_bytes = Vec::new();
    prost::encoding::string::encode(1, &"store-v2".to_string(), &mut summary_bytes);
    let ws = WorkspaceSummary {
        node_id: "n1".into(),
        workspace_id: "w1".into(),
        ..Default::default()
    };
    ext(&mut summary_bytes, 4, &ws.encode_to_vec());
    ext(&mut summary_bytes, 5, &panel_bytes);
    ext(&mut summary_bytes, 95, b"future-board-extension");

    let mut env_bytes = Vec::new();
    ext(&mut env_bytes, 10, &summary_bytes);
    prost::encoding::uint64::encode(99, &1, &mut env_bytes);

    let un_board = |res: Result<SyncEnvelope, WireCodecError>| match res.expect("ok").payload {
        Some(EnvelopePayload::BoardSummary(b)) => b,
        _ => panic!("expected board"),
    };
    let raw = un_board(decode_envelope(&env_bytes));
    assert!(raw.panels[0].kind() == PanelKind::Unspecified && raw.panels[0].attention() == Attention::Unspecified);
    let b = un_board(decode_and_sanitize_envelope(&env_bytes));
    assert_eq!((b.workspaces.len(), b.panels[0].panel_id.as_str()), (1, "p-fut"));
    assert_eq!([b.panels[0].kind, b.panels[0].attention], [0, 0]);

    let st_in = InputStatus {
        device_id: "d1".into(),
        input_seq: 3,
        outcome: 999,
        detail: "fut\nst".into(),
    };
    let st = roundtrip_wire(EnvelopePayload::InputStatus(st_in));
    assert!(matches!(st, EnvelopePayload::InputStatus(s) if (s.outcome, s.detail.as_str()) == (0, "fut st")));
}

#[test]
fn sync_osc8_wire_lines_keep_only_complete_bounded_uri_sequences() {
    use horizon_sync_protocol::osc8::{CLOSE, MAX_URI_BYTES, PREFIX, ST};

    let clean = |uri: &str| sanitize_ansi_sgr_line(&format!("{PREFIX}{uri}{ST}Label{CLOSE}."));
    let prefix = "https://example.com/";
    let uri = format!("{prefix}{}", "é".repeat((MAX_URI_BYTES - prefix.len()) / 2));
    assert_eq!(uri.len(), MAX_URI_BYTES);
    assert_eq!(clean(&uri), format!("{PREFIX}{uri}{ST}Label{CLOSE}."));
    assert_eq!(clean(&format!("{uri}x")), "Label.");
    assert_eq!(
        clean("https://exa\rmple.com/\x1bdoc\u{85}\u{7f}"),
        clean("https://example.com/doc")
    );
    assert_eq!(clean("-option"), "Label.");
    assert_eq!(sanitize_ansi_sgr_line(&format!("plain{PREFIX}{uri}")), "plain");
    let with_id = format!("\x1b]8;id=outside;{uri}{ST}text{CLOSE}");
    assert_eq!(sanitize_ansi_sgr_line(&with_id), "text");
}

#[test]
fn sync_osc8_wire_truncation_closes_the_link_before_the_sgr_reset() {
    use horizon_sync_protocol::osc8::{CLOSE, PREFIX, ST};

    let open = format!("{PREFIX}https://example.com/doc{ST}");
    let line = sanitize_ansi_sgr_line(&format!("\x1b[1m{open}{}", "é".repeat(MAX_SYNC_LINE_BYTES)));
    assert!(line.starts_with(&format!("\x1b[1m{open}é")));
    assert!(line.ends_with(&format!("{CLOSE}\x1b[0m")));
    assert!(line.len() <= MAX_SYNC_LINE_BYTES);
    assert_eq!(sanitize_ansi_sgr_line(&line), line);

    let invalid = format!("{open}A{PREFIX}-invalid{ST}B{CLOSE}");
    assert_eq!(sanitize_ansi_sgr_line(&invalid), format!("{open}A{CLOSE}B"));
}

#[test]
fn sanitization_bounds_roles_and_outbox_hold() {
    let hostile = "\x1b(B\x1b[1;38:2:255:128:0mOK\x1bé\x1b[?\x1b]52;c;cHduZWR=\x07\u{9d}52;c;cHdu\u{9c}\x1b[6n\x00";
    assert_eq!(sanitize_ansi_sgr_line(hostile), "\x1b[1;38:2:255:128:0mOKé\x1b[0m");
    let truncated = sanitize_ansi_sgr_line(&format!("\x1b[32m{}", "a".repeat(MAX_SYNC_LINE_BYTES + 128)));
    assert!(truncated.len() <= MAX_SYNC_LINE_BYTES && truncated.ends_with("\x1b[0m"));

    let f_err = WireCodecError::FrameTooLarge(MAX_FRAME_BYTES + 1, MAX_FRAME_BYTES);
    assert_eq!(decode_envelope(&vec![0u8; MAX_FRAME_BYTES + 1]), Err(f_err));
    let h_err = WireCodecError::FrameTooLarge(MAX_HELLO_BYTES + 1, MAX_HELLO_BYTES);
    assert_eq!(decode_hello_frame(&vec![0u8; MAX_HELLO_BYTES + 1]), Err(h_err));

    let bad_h = Hello {
        protocol_version: PROTOCOL_VERSION_V2,
        device_id: "d1".into(),
        node_id: "n1".into(),
        role: 2,
        ..Default::default()
    };
    let bad_env = EnvelopePayload::Hello(bad_h);
    let bad_bytes = encode_envelope(&SyncEnvelope { payload: Some(bad_env) }).expect("enc");
    assert!(decode_hello_frame(&bad_bytes).is_err());

    let secret = "0123456789abcdef-shared-bearer";
    let tok = RedactedToken::parse(secret).expect("valid token");
    assert!(!format!("{tok:?}").contains(secret) && tok.matches(secret) && !token_matches(secret, "short"));

    let mut outbox = InputOutbox::new("dev-1");
    let welcome = |s: &str, r: DeviceRole| Welcome {
        protocol_version: PROTOCOL_VERSION,
        store_id: s.into(),
        role: r as i32,
        ..Default::default()
    };
    let mk_in = |payload: ClientInputPayload, created_at_ms: u64, ttl_ms: u32| ClientInput {
        target_node_id: "n1".into(),
        target_panel_id: "p1".into(),
        created_at_ms,
        ttl_ms,
        payload: Some(payload),
        ..Default::default()
    };
    let (va, full) = (DeviceRole::ViewAndApprove, DeviceRole::Full);
    let eval = |r, i, now, pr| evaluate_node_input(r, i, now, true, pr);
    assert!(!outbox.observe_welcome(&welcome("store-1", va)));
    let raw_in = mk_in(ClientInputPayload::RawBytes(b"ls\n".to_vec()), 1_000, 0);
    let raw = outbox.enqueue(raw_in).expect("raw");
    assert_eq!(raw.ttl_ms, DEFAULT_INPUT_TTL_MS);
    assert_eq!(eval(va, &raw, 1_100, None), InputOutcome::RoleDenied);
    assert_eq!(eval(full, &raw, 1_100, None), InputOutcome::Delivered);

    let ap = ClientInputPayload::PromptAction(PromptAction::approve("p-7"));
    let act = outbox.enqueue(mk_in(ap, 2_000, 5_000)).expect("act");
    assert_eq!(eval(va, &act, 2_500, Some("p-7")), InputOutcome::Delivered);
    assert_eq!(eval(va, &act, 2_500, Some("p-8")), InputOutcome::PromptStale);
    assert_eq!(eval(va, &act, 8_000, Some("p-7")), InputOutcome::Expired);

    outbox.apply_ack(&InputAck {
        device_id: "dev-1".into(),
        acked_input_seq: 1,
    });
    assert_eq!(outbox.prune_and_collect_replay(8_000), (vec![2], Vec::new()));
    let _ = outbox.enqueue(mk_in(ClientInputPayload::RawBytes(b"pwd\n".to_vec()), 8_100, 0));
    assert!(outbox.observe_welcome(&welcome("store-2", full)) && outbox.acked_input_seq() == 0);
    assert_eq!(outbox.prune_and_collect_replay(8_200), (Vec::new(), Vec::new()));
}

#[test]
fn paged_scrollback_and_u64_max_wire_boundaries_never_panic() {
    let mut pub_panel = PanelPublisherState::new("n1", "p1");
    let _ = pub_panel.push_scrollback_lines(&(0..30).map(|i| format!("row-{i}")).collect::<Vec<_>>());
    let _ = pub_panel.update_screen((24, 80), (0, 0), true, &["active".into()]);
    let mut paged = PanelMirrorState::new("n1", "p1");
    let mut cur = paged.sync_cursor();
    cur.max_catchup_lines = 10;
    let batches = pub_panel.catch_up_for_cursor(&cur, 10).log_batches;
    for batch in &batches {
        let _ = paged.apply_line_log_batch(batch);
    }
    assert_eq!((paged.base_line_no(), paged.tail_line_no()), (20, 30));

    let req = ScrollbackPageRequest {
        node_id: "n1".into(),
        panel_id: "p1".into(),
        epoch: 1,
        end_line_no_exclusive: 20,
        limit: 20,
        request_id: 1,
    };
    let page = pub_panel.page_scrollback(&req).expect("page");
    let wire_max_page = |base| {
        let mut pg = page.clone();
        (pg.base_line_no, pg.start_line_no, pg.lines) = (base, u64::MAX, Vec::new());
        match roundtrip_wire(EnvelopePayload::ScrollbackPageResponse(pg)) {
            EnvelopePayload::ScrollbackPageResponse(c) => c,
            _ => panic!("expected page"),
        }
    };
    assert!(!paged.prepend_scrollback_page(&wire_max_page(20)) && !paged.prepend_scrollback_page(&wire_max_page(0)));
    assert!(!page.has_more_older && paged.prepend_scrollback_page(&page));
    assert_eq!(paged.scrollback(), pub_panel.scrollback());
    assert!(!paged.prepend_scrollback_page(&wire_max_page(0)));

    let mut max_batch = batches[0].clone();
    (max_batch.base_line_no, max_batch.start_line_no, max_batch.lines) = (0, u64::MAX, Vec::new());
    apply_payload(&mut paged, roundtrip_wire(EnvelopePayload::LineLogBatch(max_batch)));
}

#[test]
fn sort_order_roundtrips_through_sanitization_and_unknown_fields() {
    let ws_zeta = WorkspaceSummary {
        node_id: "n1".into(),
        workspace_id: "ws-zeta".into(),
        name: "Zeta\n".into(),
        position_x: 0.0,
        position_y: 0.0,
        sort_order: 2,
        ..Default::default()
    };
    let ws_alpha = WorkspaceSummary {
        node_id: "n1".into(),
        workspace_id: "ws-alpha".into(),
        name: "Alpha".into(),
        position_x: 1_500.0,
        position_y: 800.0,
        sort_order: 0,
        ..Default::default()
    };
    let panel_a = PanelSummary {
        node_id: "n1".into(),
        panel_id: "p-scroll".into(),
        workspace_id: "ws-zeta".into(),
        name: "scroll\x07".into(),
        kind: PanelKind::Command as i32,
        position_x: 940.0,
        position_y: 60.0,
        width: 420.0,
        height: 600.0,
        sort_order: 5,
        ..Default::default()
    };
    let panel_dev = PanelSummary {
        node_id: "n1".into(),
        panel_id: "p-vnc".into(),
        workspace_id: "ws-alpha".into(),
        name: "lab-vnc".into(),
        kind: PanelKind::Device as i32,
        position_x: 20.0,
        position_y: 860.0,
        width: 700.0,
        height: 360.0,
        sort_order: 1,
        ..Default::default()
    };

    let pub_msg = NodePublish {
        node_id: "n1".into(),
        catalog_rev: 4,
        workspaces: vec![ws_zeta.clone(), ws_alpha.clone()],
        panels: vec![panel_a.clone(), panel_dev.clone()],
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
    };
    let EnvelopePayload::NodePublish(clean_pub) = roundtrip_wire(EnvelopePayload::NodePublish(pub_msg)) else {
        panic!("expected node publish");
    };
    assert_eq!(
        clean_pub
            .workspaces
            .iter()
            .map(|w| (w.workspace_id.as_str(), w.name.as_str(), w.sort_order))
            .collect::<Vec<_>>(),
        vec![("ws-zeta", "Zeta", 2), ("ws-alpha", "Alpha", 0)]
    );
    assert_eq!(
        clean_pub
            .panels
            .iter()
            .map(|p| (p.panel_id.as_str(), p.name.as_str(), p.sort_order, p.kind))
            .collect::<Vec<_>>(),
        vec![
            ("p-scroll", "scroll", 5, PanelKind::Command as i32),
            ("p-vnc", "lab-vnc", 1, PanelKind::Device as i32),
        ]
    );

    let board = BoardSummary {
        store_id: "store-sort".into(),
        board_rev: 7,
        nodes: Vec::new(),
        workspaces: vec![ws_zeta, ws_alpha],
        panels: vec![panel_a, panel_dev],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let EnvelopePayload::BoardSummary(clean_board) = roundtrip_wire(EnvelopePayload::BoardSummary(board)) else {
        panic!("expected board summary");
    };
    assert_eq!(clean_board.workspaces[0].sort_order, 2);
    assert_eq!(clean_board.workspaces[1].sort_order, 0);
    assert_eq!(clean_board.panels[0].sort_order, 5);
    assert_eq!(clean_board.panels[1].sort_order, 1);
}

#[test]
fn sort_order_coexists_with_unknown_fields_and_legacy_zero_default() {
    // Unknown future fields alongside sort_order decode cleanly and preserve sort_order;
    // omitted sort_order from older peers defaults to 0.
    let mut ws_bytes = WorkspaceSummary {
        node_id: "n1".into(),
        workspace_id: "ws-fut".into(),
        name: "Future".into(),
        sort_order: 9,
        ..Default::default()
    }
    .encode_to_vec();
    prost::encoding::uint64::encode(88, &42, &mut ws_bytes);

    let mut panel_bytes = PanelSummary {
        node_id: "n1".into(),
        panel_id: "p-fut".into(),
        workspace_id: "ws-fut".into(),
        name: "FutPanel".into(),
        sort_order: 11,
        ..Default::default()
    }
    .encode_to_vec();
    prost::encoding::bytes::encode(92, &b"future-ext".to_vec(), &mut panel_bytes);

    let mut legacy_ws_bytes = Vec::new();
    prost::encoding::string::encode(1, &"n1".to_string(), &mut legacy_ws_bytes);
    prost::encoding::string::encode(2, &"ws-old".to_string(), &mut legacy_ws_bytes);
    prost::encoding::string::encode(3, &"Legacy".to_string(), &mut legacy_ws_bytes);

    let mut sum_bytes = Vec::new();
    prost::encoding::string::encode(1, &"store-compat".to_string(), &mut sum_bytes);
    prost::encoding::bytes::encode(4, &ws_bytes, &mut sum_bytes);
    prost::encoding::bytes::encode(4, &legacy_ws_bytes, &mut sum_bytes);
    prost::encoding::bytes::encode(5, &panel_bytes, &mut sum_bytes);

    let mut env_bytes = Vec::new();
    prost::encoding::bytes::encode(10, &sum_bytes, &mut env_bytes);

    let EnvelopePayload::BoardSummary(decoded) = decode_and_sanitize_envelope(&env_bytes)
        .expect("decode")
        .payload
        .expect("payload")
    else {
        panic!("expected board summary");
    };
    assert_eq!(decoded.workspaces[0].sort_order, 9);
    assert_eq!(decoded.workspaces[1].sort_order, 0);
    assert_eq!(decoded.panels[0].sort_order, 11);
}

#[test]
fn panel_summary_scrollback_limit_and_history_lines_roundtrip_and_clamp() {
    const { assert!(MAX_SYNC_SCROLLBACK_LINES >= 24_000) };
    let make_panel = |pid: &str, limit: u32, hist: u64| PanelSummary {
        node_id: "n1".into(),
        panel_id: pid.into(),
        workspace_id: "w1".into(),
        name: pid.into(),
        scrollback_limit: limit,
        history_lines: hist,
        ..Default::default()
    };
    let board = BoardSummary {
        store_id: "store-sb".into(),
        board_rev: 1,
        panels: vec![
            make_panel("normal", 24_000, 2_968),
            make_panel("over-limit", u32::MAX, u64::MAX),
            make_panel("over-panel-cap", 500, 9_999),
            make_panel("legacy-zero", 0, 1_234),
        ],
        ..Default::default()
    };
    let EnvelopePayload::BoardSummary(clean) = roundtrip_wire(EnvelopePayload::BoardSummary(board)) else {
        panic!("expected BoardSummary");
    };
    let max_sb_u32 = u32::try_from(MAX_SYNC_SCROLLBACK_LINES).expect("u32");
    assert_eq!(
        (clean.panels[0].scrollback_limit, clean.panels[0].history_lines),
        (24_000, 2_968)
    );
    assert_eq!(
        (clean.panels[1].scrollback_limit, clean.panels[1].history_lines),
        (max_sb_u32, MAX_SYNC_SCROLLBACK_LINES as u64)
    );
    assert_eq!(
        (clean.panels[2].scrollback_limit, clean.panels[2].history_lines),
        (500, 500)
    );
    assert_eq!(
        (clean.panels[3].scrollback_limit, clean.panels[3].history_lines),
        (0, 1_234)
    );
}

fn panel_with_owner(pid: &str, owner: &str, updated_at_ms: u64) -> PanelSummary {
    PanelSummary {
        node_id: "n1".into(),
        panel_id: pid.into(),
        workspace_id: "w1".into(),
        name: pid.into(),
        kind: PanelKind::Browser as i32,
        owner_panel_id: owner.into(),
        owner_updated_at_ms: updated_at_ms,
        ..Default::default()
    }
}

#[test]
fn panel_summary_owner_fields_roundtrip_and_normalize_empty_timestamp() {
    let owned = panel_with_owner("p-browser", "p-agent", 1_700_000_555);
    let unowned_stale_ts = panel_with_owner("p-device", "", 9_999_999);
    let pub_msg = NodePublish {
        node_id: "n1".into(),
        catalog_rev: 2,
        workspaces: Vec::new(),
        panels: vec![owned.clone(), unowned_stale_ts.clone()],
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
    };
    let EnvelopePayload::NodePublish(clean_pub) = roundtrip_wire(EnvelopePayload::NodePublish(pub_msg)) else {
        panic!("expected NodePublish");
    };
    assert_eq!(
        (
            clean_pub.panels[0].owner_panel_id.as_str(),
            clean_pub.panels[0].owner_updated_at_ms
        ),
        ("p-agent", 1_700_000_555)
    );
    assert_eq!(
        (
            clean_pub.panels[1].owner_panel_id.as_str(),
            clean_pub.panels[1].owner_updated_at_ms
        ),
        ("", 0)
    );

    let board = BoardSummary {
        store_id: "store-own".into(),
        board_rev: 3,
        panels: vec![owned, unowned_stale_ts],
        ..Default::default()
    };
    let EnvelopePayload::BoardSummary(clean_board) = roundtrip_wire(EnvelopePayload::BoardSummary(board)) else {
        panic!("expected BoardSummary");
    };
    assert_eq!(
        (
            clean_board.panels[0].owner_panel_id.as_str(),
            clean_board.panels[0].owner_updated_at_ms
        ),
        ("p-agent", 1_700_000_555)
    );
    assert_eq!(
        (
            clean_board.panels[1].owner_panel_id.as_str(),
            clean_board.panels[1].owner_updated_at_ms
        ),
        ("", 0)
    );
}

#[test]
fn panel_summary_owner_fields_reject_invalid_self_and_decode_legacy() {
    use horizon_sync_protocol::{MAX_ID_BYTES, ProtocolValidationError};

    let too_long = "a".repeat(MAX_ID_BYTES + 1);
    for bad_owner in ["bad space", "-leading-dash", "ctrl\x07char", too_long.as_str()] {
        let bad_board = BoardSummary {
            store_id: "store-own".into(),
            board_rev: 4,
            panels: vec![panel_with_owner("p-browser", bad_owner, 1_700_000_000)],
            ..Default::default()
        };
        let bytes = encode_envelope(&SyncEnvelope {
            payload: Some(EnvelopePayload::BoardSummary(bad_board)),
        })
        .expect("encode");
        assert_eq!(
            decode_and_sanitize_envelope(&bytes),
            Err(WireCodecError::Validation(ProtocolValidationError::InvalidId(
                "panel_summary.owner_panel_id"
            ))),
            "bad owner_panel_id {bad_owner:?} must be rejected"
        );
    }

    let self_owned = BoardSummary {
        store_id: "store-own".into(),
        board_rev: 5,
        panels: vec![panel_with_owner("p-self", "p-self", 1_700_000_000)],
        ..Default::default()
    };
    let self_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::BoardSummary(self_owned)),
    })
    .expect("encode");
    assert_eq!(
        decode_and_sanitize_envelope(&self_bytes),
        Err(WireCodecError::Validation(ProtocolValidationError::IdentityConflict(
            "panel_summary.owner_panel_id"
        )))
    );

    let mut legacy_panel_bytes = Vec::new();
    prost::encoding::string::encode(1, &"n1".to_string(), &mut legacy_panel_bytes);
    prost::encoding::string::encode(2, &"p-legacy".to_string(), &mut legacy_panel_bytes);
    prost::encoding::string::encode(3, &"w1".to_string(), &mut legacy_panel_bytes);
    prost::encoding::string::encode(4, &"Legacy".to_string(), &mut legacy_panel_bytes);
    let mut legacy_board_bytes = Vec::new();
    prost::encoding::string::encode(1, &"store-legacy".to_string(), &mut legacy_board_bytes);
    prost::encoding::bytes::encode(5, &legacy_panel_bytes, &mut legacy_board_bytes);
    let mut legacy_env_bytes = Vec::new();
    prost::encoding::bytes::encode(10, &legacy_board_bytes, &mut legacy_env_bytes);

    let EnvelopePayload::BoardSummary(decoded_legacy) = decode_and_sanitize_envelope(&legacy_env_bytes)
        .expect("decode legacy")
        .payload
        .expect("payload")
    else {
        panic!("expected BoardSummary");
    };
    assert_eq!(decoded_legacy.panels.len(), 1);
    assert_eq!(
        (
            decoded_legacy.panels[0].panel_id.as_str(),
            decoded_legacy.panels[0].owner_panel_id.as_str(),
            decoded_legacy.panels[0].owner_updated_at_ms
        ),
        ("p-legacy", "", 0)
    );
}

#[test]
fn panel_summary_brief_fields_roundtrip_and_old_peer_ignores_fields_29_to_31() {
    use horizon_sync_protocol::{MAX_BRIEF_BYTES, MAX_BRIEF_CHARS};

    #[derive(prost::Message)]
    struct LegacyPanelSummary {
        #[prost(string, tag = "1")]
        node_id: String,
        #[prost(string, tag = "2")]
        panel_id: String,
        #[prost(string, tag = "3")]
        workspace_id: String,
        #[prost(string, tag = "4")]
        name: String,
        #[prost(string, tag = "27")]
        agent_model: String,
        #[prost(string, tag = "28")]
        agent_effort: String,
    }

    let noisy_goal = format!("\x1b[33mShip\x1b[0m\n\t{}", "brief ".repeat(35));
    let noisy_now = "  \x1b[32mEdit\x1b[0m   catalog.rs\x07\nignored";
    let noisy_result = "All 42 tests passed.\r\n";

    let panel = PanelSummary {
        node_id: "n1".into(),
        panel_id: "p-agent".into(),
        workspace_id: "w1".into(),
        name: "Claude".into(),
        kind: PanelKind::Claude as i32,
        agent_model: "claude-opus-4-6".into(),
        agent_effort: "high".into(),
        brief_goal: noisy_goal,
        brief_now: noisy_now.into(),
        brief_result: noisy_result.into(),
        ..Default::default()
    };

    let EnvelopePayload::NodePublish(clean_pub) = roundtrip_wire(EnvelopePayload::NodePublish(NodePublish {
        node_id: "n1".into(),
        catalog_rev: 1,
        panels: vec![panel.clone()],
        ..Default::default()
    })) else {
        panic!("expected NodePublish");
    };
    let clean = &clean_pub.panels[0];
    assert_eq!(clean.agent_model, "claude-opus-4-6");
    assert_eq!(clean.agent_effort, "high");
    assert!(clean.brief_goal.starts_with("Ship brief"));
    assert!(clean.brief_goal.ends_with('\u{2026}'));
    assert!(clean.brief_goal.chars().count() <= MAX_BRIEF_CHARS);
    assert!(clean.brief_goal.len() <= MAX_BRIEF_BYTES);
    assert!(!clean.brief_goal.contains('\x1b'));
    assert_eq!(clean.brief_now, "Edit catalog.rs ignored");
    assert_eq!(clean.brief_result, "All 42 tests passed.");

    // Simulate an older peer that only knows fields 1..=28: decoding a PanelSummary
    // with fields 29..=31 into a legacy struct preserves fields 27..=28 and ignores
    // unknown tags 29..=31, and decoding a legacy PanelSummary without fields 29..=31
    // produces empty brief strings while keeping agent_model and agent_effort intact.
    let wire_panel = clean.encode_to_vec();
    let old_peer = LegacyPanelSummary::decode(wire_panel.as_slice()).expect("old peer decodes");
    assert_eq!(old_peer.panel_id, "p-agent");
    assert_eq!(old_peer.name, "Claude");
    assert_eq!(old_peer.agent_model, "claude-opus-4-6");
    assert_eq!(old_peer.agent_effort, "high");

    let legacy_wire = old_peer.encode_to_vec();
    let new_peer = PanelSummary::decode(legacy_wire.as_slice()).expect("new peer decodes legacy");
    assert_eq!(new_peer.agent_model, "claude-opus-4-6");
    assert_eq!(new_peer.agent_effort, "high");
    assert_eq!(
        (
            new_peer.brief_goal.as_str(),
            new_peer.brief_now.as_str(),
            new_peer.brief_result.as_str()
        ),
        ("", "", "")
    );
}

#[test]
fn panel_summary_agent_why_roundtrips_sanitized_and_old_peer_ignores_field_39() {
    use horizon_sync_protocol::{AgentLane, AgentLaneMark, AgentLaneState, AgentLaneStep, AgentWhy};

    #[derive(prost::Message)]
    struct LegacyPanelSummary {
        #[prost(string, tag = "2")]
        panel_id: String,
        #[prost(string, tag = "29")]
        brief_goal: String,
    }

    let why = AgentWhy {
        first_ask: "Add the reason to the board".into(),
        newest_ask: "\x1b[1mAlso\x1b[0m show\tthe plan\n".into(),
        ask_count: 2,
        lane: Some(AgentLane {
            slug: "why-sync".into(),
            state: AgentLaneState::Waits as i32,
            title: "Show the reason on each device".into(),
            steps: vec![
                AgentLaneStep {
                    text: "Wire field".into(),
                    mark: AgentLaneMark::Done as i32,
                    note: String::new(),
                },
                AgentLaneStep {
                    text: "Run the checks".into(),
                    mark: 42,
                    note: "on a build machine".into(),
                },
            ],
            next: String::new(),
            waits: "the review".into(),
            stale: true,
        }),
        question: None,
    };
    let panel = PanelSummary {
        node_id: "n1".into(),
        panel_id: "p-agent".into(),
        workspace_id: "w1".into(),
        name: "Agent".into(),
        kind: PanelKind::Codex as i32,
        brief_goal: "Add the reason to the board".into(),
        agent_why: Some(why),
        ..Default::default()
    };
    let EnvelopePayload::NodePublish(clean_pub) = roundtrip_wire(EnvelopePayload::NodePublish(NodePublish {
        node_id: "n1".into(),
        catalog_rev: 1,
        panels: vec![panel],
        ..Default::default()
    })) else {
        panic!("expected NodePublish");
    };
    let clean = &clean_pub.panels[0];
    let why = clean.agent_why.as_ref().expect("agent why stays");
    assert_eq!(why.newest_ask, "Also show the plan");
    assert_eq!(why.first_ask, "Add the reason to the board");
    let lane = why.lane.as_ref().expect("lane stays");
    assert_eq!(lane.state, AgentLaneState::Waits as i32);
    assert_eq!(lane.steps[1].mark, AgentLaneMark::None as i32);
    assert_eq!(lane.waits, "the review");
    assert!(lane.stale);

    let old_peer = LegacyPanelSummary::decode(clean.encode_to_vec().as_slice()).expect("old peer decodes");
    assert_eq!(old_peer.panel_id, "p-agent");
    assert_eq!(old_peer.brief_goal, "Add the reason to the board");
    let new_peer = PanelSummary::decode(old_peer.encode_to_vec().as_slice()).expect("new peer decodes legacy");
    assert_eq!(new_peer.agent_why, None);
}

#[test]
fn pending_restart_is_bounded_and_dropped_without_a_deadline() {
    let publish = |deadline_ms: u64, reason: &str| NodePublish {
        node_id: "n1".into(),
        pending_restart: Some(PendingRestart {
            deadline_ms,
            reason: reason.into(),
        }),
        ..Default::default()
    };
    let clean = |payload| match roundtrip_wire(payload) {
        EnvelopePayload::NodePublish(m) => m.pending_restart,
        EnvelopePayload::BoardSummary(b) => b.nodes[0].pending_restart.clone(),
        _ => panic!("unexpected payload"),
    };
    let long = format!("move\nto\u{7}the {}", "x".repeat(400));
    let restart = clean(EnvelopePayload::NodePublish(publish(42, &long))).expect("kept");
    assert_eq!(restart.deadline_ms, 42);
    assert!(restart.reason.starts_with("move to"), "{:?}", restart.reason);
    assert!(restart.reason.chars().count() <= 200 && !restart.reason.contains(['\n', '\u{7}']));
    assert_eq!(clean(EnvelopePayload::NodePublish(publish(0, "none"))), None);
    let board = BoardSummary {
        store_id: "s1".into(),
        nodes: vec![NodeSummary {
            node_id: "n1".into(),
            pending_restart: Some(PendingRestart {
                deadline_ms: 0,
                reason: "stale".into(),
            }),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(clean(EnvelopePayload::BoardSummary(board)), None);
}

#[test]
fn panel_summary_prompt_detail_fields_roundtrip_and_old_peer_ignores_fields_32_to_34() {
    #[derive(Clone, PartialEq, prost::Message)]
    struct LegacyPanelSummary {
        #[prost(string, tag = "1")]
        node_id: String,
        #[prost(string, tag = "2")]
        panel_id: String,
        #[prost(string, tag = "3")]
        workspace_id: String,
        #[prost(string, tag = "4")]
        name: String,
        #[prost(string, tag = "8")]
        active_prompt_id: String,
        #[prost(string, tag = "9")]
        active_prompt_label: String,
        #[prost(string, tag = "29")]
        brief_goal: String,
        #[prost(string, tag = "30")]
        brief_now: String,
        #[prost(string, tag = "31")]
        brief_result: String,
    }

    let noisy_detail = format!(
        "\x1b[33mcargo test\x1b[0m -p horizon-core\r\nline 2\x07\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13 {}",
        "extra ".repeat(90)
    );
    let noisy_tool = format!("  \x1b[32mBash\x1b[0m\n{}", "x".repeat(50));

    let panel = PanelSummary {
        node_id: "n1".into(),
        panel_id: "p-agent".into(),
        workspace_id: "w1".into(),
        name: "Claude".into(),
        kind: PanelKind::Claude as i32,
        active_prompt_id: "prompt:p-agent:1".into(),
        active_prompt_label: "Approve agent action?".into(),
        brief_goal: "Ship prompt detail".into(),
        prompt_detail: noisy_detail,
        prompt_tool: noisy_tool,
        prompt_harmless: true,
        ..Default::default()
    };

    let EnvelopePayload::NodePublish(clean_pub) = roundtrip_wire(EnvelopePayload::NodePublish(NodePublish {
        node_id: "n1".into(),
        catalog_rev: 1,
        panels: vec![panel],
        ..Default::default()
    })) else {
        panic!("expected NodePublish");
    };
    let clean = &clean_pub.panels[0];
    assert!(clean.prompt_detail.starts_with("cargo test -p horizon-core\nline 2"));
    assert!(clean.prompt_detail.ends_with('\u{2026}'));
    assert!(clean.prompt_detail.lines().count() <= MAX_PROMPT_DETAIL_LINES);
    assert!(clean.prompt_detail.chars().count() <= MAX_PROMPT_DETAIL_CHARS);
    assert!(clean.prompt_detail.len() <= MAX_PROMPT_DETAIL_BYTES);
    assert!(!clean.prompt_detail.contains('\x1b'));
    assert!(!clean.prompt_detail.contains('\x07'));
    assert!(clean.prompt_tool.starts_with("Bash"));
    assert!(clean.prompt_tool.ends_with('\u{2026}'));
    assert!(clean.prompt_tool.chars().count() <= MAX_PROMPT_TOOL_CHARS);
    assert!(!clean.prompt_tool.contains('\n'));
    assert!(clean.prompt_harmless);

    // Without an active_prompt_id, sanitization clears all three prompt detail fields.
    let cleared_panel = PanelSummary {
        node_id: "n1".into(),
        panel_id: "p-idle".into(),
        workspace_id: "w1".into(),
        name: "Claude".into(),
        kind: PanelKind::Claude as i32,
        prompt_detail: "cargo test".into(),
        prompt_tool: "Bash".into(),
        prompt_harmless: true,
        ..Default::default()
    };
    let EnvelopePayload::NodePublish(cleared_pub) = roundtrip_wire(EnvelopePayload::NodePublish(NodePublish {
        node_id: "n1".into(),
        catalog_rev: 2,
        panels: vec![cleared_panel],
        ..Default::default()
    })) else {
        panic!("expected NodePublish");
    };
    let cleared = &cleared_pub.panels[0];
    assert_eq!(cleared.prompt_detail, "");
    assert_eq!(cleared.prompt_tool, "");
    assert!(!cleared.prompt_harmless);

    // Older peers that only know fields 1..=31 ignore tags 32..=34 and decode cleanly.
    let wire_panel = clean.encode_to_vec();
    let old_peer = LegacyPanelSummary::decode(wire_panel.as_slice()).expect("old peer decodes");
    assert_eq!(old_peer.panel_id, "p-agent");
    assert_eq!(old_peer.active_prompt_id, "prompt:p-agent:1");
    assert_eq!(old_peer.brief_goal, "Ship prompt detail");

    let legacy_wire = old_peer.encode_to_vec();
    let new_peer = PanelSummary::decode(legacy_wire.as_slice()).expect("new peer decodes legacy");
    assert_eq!(new_peer.active_prompt_id, "prompt:p-agent:1");
    assert_eq!(new_peer.brief_goal, "Ship prompt detail");
    assert_eq!(new_peer.prompt_detail, "");
    assert_eq!(new_peer.prompt_tool, "");
    assert!(!new_peer.prompt_harmless);
}

#[test]
fn panel_summary_prompt_detail_question_options_roundtrip() {
    // A 10-line question with 9 options roundtrips intact within 12 lines and 512 bytes.
    let question_menu = "Pick one\n1. A\n2. B\n3. C\n4. D\n5. E\n6. F\n7. G\n8. H\n9. I";
    let question_panel = PanelSummary {
        node_id: "n1".into(),
        panel_id: "p-question".into(),
        workspace_id: "w1".into(),
        name: "Claude".into(),
        kind: PanelKind::Claude as i32,
        active_prompt_id: "prompt:p-question:1".into(),
        active_prompt_label: "Agent asks a question".into(),
        prompt_detail: question_menu.into(),
        prompt_tool: "AskUserQuestion".into(),
        prompt_harmless: false,
        ..Default::default()
    };
    let EnvelopePayload::NodePublish(question_pub) = roundtrip_wire(EnvelopePayload::NodePublish(NodePublish {
        node_id: "n1".into(),
        catalog_rev: 3,
        panels: vec![question_panel],
        ..Default::default()
    })) else {
        panic!("expected NodePublish");
    };
    let clean_question = &question_pub.panels[0];
    assert_eq!(clean_question.prompt_detail, question_menu);
    assert_eq!(clean_question.prompt_tool, "AskUserQuestion");
    assert!(!clean_question.prompt_harmless);
}

#[test]
fn device_self_revoke_messages_roundtrip_and_capability_validates() {
    use horizon_sync_protocol::{CAPABILITY_DEVICE_SELF_REVOKE_V1, DeviceSelfRevoke, DeviceSelfRevokeResult};

    #[derive(Clone, PartialEq, prost::Message)]
    struct LegacyEnvelope {
        #[prost(oneof = "LegacyPayload", tags = "1")]
        payload: Option<LegacyPayload>,
    }
    #[derive(Clone, PartialEq, prost::Oneof)]
    enum LegacyPayload {
        #[prost(message, tag = "1")]
        Hello(Hello),
    }

    let req = EnvelopePayload::DeviceSelfRevoke(DeviceSelfRevoke {});
    let req_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(req.clone()),
    })
    .expect("encode DeviceSelfRevoke");
    // Field 70 length-delimited empty message: tag = (70 << 3) | 2 = 562 = 0xb2 0x04, len = 0x00.
    assert_eq!(req_bytes, vec![0xb2, 0x04, 0x00]);
    assert_eq!(
        decode_and_sanitize_envelope(&req_bytes)
            .expect("decode DeviceSelfRevoke")
            .payload,
        Some(req)
    );

    for revoked in [true, false] {
        let reply = EnvelopePayload::DeviceSelfRevokeResult(DeviceSelfRevokeResult { revoked });
        let reply_bytes = encode_envelope(&SyncEnvelope {
            payload: Some(reply.clone()),
        })
        .expect("encode DeviceSelfRevokeResult");
        assert_eq!(
            decode_and_sanitize_envelope(&reply_bytes)
                .expect("decode DeviceSelfRevokeResult")
                .payload,
            Some(reply)
        );
    }

    // An older peer that does not know field 70 decodes an empty envelope and rejects it.
    let old_env = LegacyEnvelope::decode(req_bytes.as_slice()).expect("old peer skips unknown tag");
    assert!(old_env.payload.is_none());

    // Capability string uses hyphenated wire format and passes Welcome validation.
    assert_eq!(CAPABILITY_DEVICE_SELF_REVOKE_V1, "device-self-revoke-v1");
    let welcome = Welcome {
        protocol_version: PROTOCOL_VERSION,
        store_id: "store-1".into(),
        role: DeviceRole::ViewAndApprove as i32,
        capabilities: vec![CAPABILITY_DEVICE_SELF_REVOKE_V1.into()],
        server_time_ms: 1,
        acked_input_seq: 0,
    };
    let EnvelopePayload::Welcome(clean_welcome) = roundtrip_wire(EnvelopePayload::Welcome(welcome)) else {
        panic!("expected Welcome");
    };
    assert!(
        clean_welcome
            .capabilities
            .contains(&CAPABILITY_DEVICE_SELF_REVOKE_V1.to_string())
    );
}

#[test]
fn panel_summary_last_activity_roundtrips_clamps_future_and_old_peer_ignores_field_35() {
    use std::time::{SystemTime, UNIX_EPOCH};

    use horizon_sync_protocol::MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS;

    #[derive(prost::Message)]
    struct LegacyPanelSummary {
        #[prost(string, tag = "1")]
        node_id: String,
        #[prost(string, tag = "2")]
        panel_id: String,
        #[prost(string, tag = "3")]
        workspace_id: String,
        #[prost(string, tag = "4")]
        name: String,
        #[prost(uint64, tag = "19")]
        attention_updated_at_ms: u64,
    }

    let now_ms = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_millis(),
    )
    .expect("u64 ms");
    let panel = |panel_id: &str, last_activity_at_ms| PanelSummary {
        node_id: "n1".into(),
        panel_id: panel_id.into(),
        workspace_id: "w1".into(),
        name: "Shell".into(),
        attention_updated_at_ms: 1_700_000_000_000,
        last_activity_at_ms,
        ..Default::default()
    };
    let recent = now_ms.saturating_sub(120_000);
    // A home rounds up to a full minute, so a value a short time in the future is normal.
    let rounded_up = now_ms.saturating_add(59_000);
    let far_future = now_ms.saturating_add(MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS + 60_000);
    let panels = vec![
        panel("p-recent", recent),
        panel("p-rounded", rounded_up),
        panel("p-future", far_future),
        panel("p-unknown", 0),
    ];
    let expected = [recent, rounded_up, 0, 0];

    let EnvelopePayload::NodePublish(published) = roundtrip_wire(EnvelopePayload::NodePublish(NodePublish {
        node_id: "n1".into(),
        catalog_rev: 1,
        panels: panels.clone(),
        ..Default::default()
    })) else {
        panic!("expected NodePublish");
    };
    let published_times: Vec<u64> = published.panels.iter().map(|p| p.last_activity_at_ms).collect();
    assert_eq!(published_times, expected);

    let EnvelopePayload::BoardSummary(board) = roundtrip_wire(EnvelopePayload::BoardSummary(BoardSummary {
        store_id: "store-activity".into(),
        board_rev: 1,
        panels,
        ..Default::default()
    })) else {
        panic!("expected BoardSummary");
    };
    let board_times: Vec<u64> = board.panels.iter().map(|p| p.last_activity_at_ms).collect();
    assert_eq!(board_times, expected);

    // An older peer ignores field 35 and keeps the fields that it knows.
    let wire_panel = published.panels[0].encode_to_vec();
    let old_peer = LegacyPanelSummary::decode(wire_panel.as_slice()).expect("old peer decodes");
    assert_eq!(old_peer.panel_id, "p-recent");
    assert_eq!(old_peer.attention_updated_at_ms, 1_700_000_000_000);

    // A panel from an older peer decodes with an unknown activity time.
    let from_old_peer = PanelSummary::decode(old_peer.encode_to_vec().as_slice()).expect("new peer decodes");
    assert_eq!(from_old_peer.last_activity_at_ms, 0);
    assert_eq!(from_old_peer.attention_updated_at_ms, 1_700_000_000_000);

    // The field is omitted from the wire when it is zero.
    assert_eq!(
        panel("p-unknown", 0).encode_to_vec(),
        PanelSummary {
            last_activity_at_ms: 0,
            ..panel("p-unknown", 7)
        }
        .encode_to_vec()
    );
}

#[test]
fn panel_summary_agent_turn_keeps_known_values_and_maps_unknown_ones_to_none() {
    use horizon_sync_protocol::AgentTurn;

    let sent = [0, 1, 2, 3, 4, -1];
    let panels = sent
        .iter()
        .enumerate()
        .map(|(index, turn)| PanelSummary {
            node_id: "n1".into(),
            panel_id: format!("p-{index}"),
            workspace_id: "w1".into(),
            name: "Grok".into(),
            agent_turn: *turn,
            ..Default::default()
        })
        .collect();
    let EnvelopePayload::NodePublish(published) = roundtrip_wire(EnvelopePayload::NodePublish(NodePublish {
        node_id: "n1".into(),
        catalog_rev: 1,
        panels,
        ..Default::default()
    })) else {
        panic!("another payload");
    };
    let turns: Vec<i32> = published.panels.iter().map(|panel| panel.agent_turn).collect();
    let known = [AgentTurn::Works, AgentTurn::Asks, AgentTurn::Rests].map(|turn| turn as i32);
    assert_eq!(turns, [&[0], &known[..], &[0, 0]].concat());
}

#[test]
fn panel_summary_agent_update_wait_roundtrips_maps_unknown_to_none_and_old_peer_ignores_field_36() {
    use horizon_sync_protocol::AgentUpdateWait;

    #[derive(prost::Message)]
    struct LegacyPanelSummary {
        #[prost(string, tag = "1")]
        node_id: String,
        #[prost(string, tag = "2")]
        panel_id: String,
        #[prost(string, tag = "3")]
        workspace_id: String,
        #[prost(string, tag = "4")]
        name: String,
        #[prost(uint64, tag = "35")]
        last_activity_at_ms: u64,
    }

    let panel = |panel_id: &str, agent_update_wait: i32| PanelSummary {
        node_id: "n1".into(),
        panel_id: panel_id.into(),
        workspace_id: "w1".into(),
        name: "Claude".into(),
        last_activity_at_ms: 1_700_000_000_000,
        agent_update_wait,
        ..Default::default()
    };

    let panels = vec![
        panel("p-none", AgentUpdateWait::None as i32),
        panel("p-working", AgentUpdateWait::Working as i32),
        panel("p-needs", AgentUpdateWait::NeedsYou as i32),
        panel("p-bg", AgentUpdateWait::BackgroundWork as i32),
        panel("p-idle", AgentUpdateWait::IdleTooShort as i32),
        panel("p-focused", AgentUpdateWait::Focused as i32),
        panel("p-unknown-pos", 99),
        panel("p-unknown-neg", -1),
    ];
    let expected = [
        AgentUpdateWait::None as i32,
        AgentUpdateWait::Working as i32,
        AgentUpdateWait::NeedsYou as i32,
        AgentUpdateWait::BackgroundWork as i32,
        AgentUpdateWait::IdleTooShort as i32,
        AgentUpdateWait::Focused as i32,
        AgentUpdateWait::None as i32,
        AgentUpdateWait::None as i32,
    ];

    let EnvelopePayload::NodePublish(published) = roundtrip_wire(EnvelopePayload::NodePublish(NodePublish {
        node_id: "n1".into(),
        catalog_rev: 1,
        panels: panels.clone(),
        ..Default::default()
    })) else {
        panic!("expected NodePublish");
    };
    let published_waits: Vec<i32> = published.panels.iter().map(|p| p.agent_update_wait).collect();
    assert_eq!(published_waits, expected);

    let EnvelopePayload::BoardSummary(board) = roundtrip_wire(EnvelopePayload::BoardSummary(BoardSummary {
        store_id: "store-wait".into(),
        board_rev: 1,
        panels,
        ..Default::default()
    })) else {
        panic!("expected BoardSummary");
    };
    let board_waits: Vec<i32> = board.panels.iter().map(|p| p.agent_update_wait).collect();
    assert_eq!(board_waits, expected);

    // An older peer ignores field 36 and keeps the fields that it knows.
    let wire_panel = published.panels[1].encode_to_vec();
    let old_peer = LegacyPanelSummary::decode(wire_panel.as_slice()).expect("old peer decodes");
    assert_eq!(old_peer.panel_id, "p-working");
    assert_eq!(old_peer.last_activity_at_ms, 1_700_000_000_000);

    // A panel from an older home decodes with AGENT_UPDATE_WAIT_NONE (0).
    let from_old_peer = PanelSummary::decode(old_peer.encode_to_vec().as_slice()).expect("new peer decodes");
    assert_eq!(from_old_peer.agent_update_wait, AgentUpdateWait::None as i32);
    assert_eq!(from_old_peer.last_activity_at_ms, 1_700_000_000_000);
}

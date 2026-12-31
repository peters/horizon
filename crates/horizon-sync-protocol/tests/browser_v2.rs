use prost::Message;

use horizon_sync_protocol::{
    BROWSER_ACTION_MAX_TTL_MS, BrowserAction, BrowserActionKind, BrowserDirtyRect, BrowserEngine, BrowserFrame,
    BrowserFrameAck, BrowserFrameFormat, BrowserHandoff, BrowserHostRef, BrowserKeyEvent, BrowserPanelMeta,
    BrowserPointerEvent, BrowserScrollOverlay, BrowserViewportControl, BrowserViewportResize, BrowserWatch,
    BrowserWatchTarget, BrowserWheelEvent, CAPABILITY_BROWSER_ENGINE_V1, CAPABILITY_BROWSER_FRAMES_V1,
    CAPABILITY_BROWSER_HOST_REF_V1, CAPABILITY_BROWSER_VIDEO_V1, ClientInput, ClientInputPayload, DeviceRole,
    EnvelopePayload, InputOutbox, InputOutcome, MAX_BROWSER_AVAILABLE_ENGINES, MAX_BROWSER_FPS,
    MAX_BROWSER_FRAME_BYTES, MAX_BROWSER_QUALITY, MAX_BROWSER_URL_LEN, MAX_BROWSER_VIEWPORT_WIDTH,
    MAX_BROWSER_WATCH_TARGETS, MIN_BROWSER_FPS, MIN_BROWSER_QUALITY, MIN_BROWSER_VIEWPORT_HEIGHT,
    MIN_BROWSER_VIEWPORT_WIDTH, PanelKind, PanelSummary, ProtocolValidationError, SyncEnvelope, WireCodecError,
    aggregate_browser_watch_demand, decode_and_sanitize_envelope, decode_envelope, encode_envelope,
    evaluate_node_input, validate_browser_navigation_url,
};

fn roundtrip(payload: EnvelopePayload) -> Result<EnvelopePayload, WireCodecError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
    let dec = decode_and_sanitize_envelope(&bytes)?;
    Ok(dec.payload.expect("payload"))
}

fn sample_jpeg(size: usize) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
    bytes.resize(size.max(4), 0xAB);
    bytes
}

fn sample_webp(size: usize) -> Vec<u8> {
    let mut bytes = b"RIFF\x24\x00\x00\x00WEBPVP8 ".to_vec();
    bytes.resize(size.max(16), 0xCD);
    bytes
}

#[test]
fn browser_watch_demand_and_frame_roundtrip_and_clamping() {
    assert_eq!(CAPABILITY_BROWSER_FRAMES_V1, "browser-frames-v1");
    assert_eq!(CAPABILITY_BROWSER_HOST_REF_V1, "browser-host-ref-v1");

    let watch = BrowserWatch {
        targets: vec![BrowserWatchTarget {
            node_id: "node-a".into(),
            panel_id: "br-1".into(),
            max_width: 99_999,
            max_height: 10,
            max_fps: 60,
            quality: 5,
            preferred_format: 999,
            key_frame_epoch: 0,
        }],
    };
    let EnvelopePayload::BrowserWatch(clean) = roundtrip(EnvelopePayload::BrowserWatch(watch)).expect("watch") else {
        panic!("expected BrowserWatch");
    };
    let t = &clean.targets[0];
    assert_eq!(t.max_width, MAX_BROWSER_VIEWPORT_WIDTH);
    assert_eq!(t.max_height, MIN_BROWSER_VIEWPORT_HEIGHT);
    assert_eq!(t.max_fps, MAX_BROWSER_FPS);
    assert_eq!(MAX_BROWSER_FPS, 20, "the documented frame rate bound");
    assert_eq!(t.quality, MIN_BROWSER_QUALITY);
    assert_eq!(t.preferred_format, BrowserFrameFormat::Unspecified as i32);

    // Duplicate target rejected
    let dup = BrowserWatch {
        targets: vec![t.clone(), t.clone()],
    };
    assert!(matches!(
        roundtrip(EnvelopePayload::BrowserWatch(dup)),
        Err(WireCodecError::Validation(ProtocolValidationError::IdentityConflict(_)))
    ));

    // Too many targets rejected
    let too_many = BrowserWatch {
        targets: (0..=MAX_BROWSER_WATCH_TARGETS)
            .map(|i| BrowserWatchTarget {
                node_id: "node-a".into(),
                panel_id: format!("br-{i}"),
                max_width: 800,
                max_height: 600,
                max_fps: 5,
                quality: 70,
                preferred_format: BrowserFrameFormat::Jpeg as i32,
                key_frame_epoch: 0,
            })
            .collect(),
    };
    assert!(matches!(
        roundtrip(EnvelopePayload::BrowserWatch(too_many)),
        Err(WireCodecError::Validation(ProtocolValidationError::CountExceeded(
            _,
            _,
            _
        )))
    ));

    // Demand aggregation takes max across watchers and returns zeroed demand when empty
    let empty = aggregate_browser_watch_demand("node-a", "br-1", []);
    assert_eq!(empty.active_watchers, 0);
    let demand = aggregate_browser_watch_demand(
        "node-a",
        "br-1",
        &[
            BrowserWatchTarget {
                node_id: "node-a".into(),
                panel_id: "br-1".into(),
                max_width: 800,
                max_height: 600,
                max_fps: 4,
                quality: 50,
                preferred_format: BrowserFrameFormat::Webp as i32,
                key_frame_epoch: 0,
            },
            BrowserWatchTarget {
                node_id: "node-a".into(),
                panel_id: "br-1".into(),
                max_width: 1_280,
                max_height: 720,
                max_fps: 8,
                quality: 80,
                preferred_format: BrowserFrameFormat::Webp as i32,
                key_frame_epoch: 0,
            },
        ],
    );
    assert_eq!(
        (
            demand.active_watchers,
            demand.max_width,
            demand.max_height,
            demand.max_fps,
            demand.quality,
            demand.format
        ),
        (2, 1_280, 720, 8, 80, BrowserFrameFormat::Webp as i32)
    );
    let EnvelopePayload::BrowserWatchDemand(d_wire) =
        roundtrip(EnvelopePayload::BrowserWatchDemand(demand)).expect("demand")
    else {
        panic!("expected demand");
    };
    assert_eq!(d_wire.active_watchers, 2);
}

#[test]
fn browser_frame_jpeg_webp_dirty_rect_and_ack_roundtrip() {
    let jpeg = BrowserFrame {
        node_id: "node-a".into(),
        panel_id: "br-1".into(),
        frame_rev: 1,
        viewport_width: 1_280,
        viewport_height: 720,
        format: BrowserFrameFormat::Jpeg as i32,
        data: sample_jpeg(4_096),
        captured_at_ms: 12_345,
        dirty_rect: Some(BrowserDirtyRect {
            x: 10,
            y: 20,
            width: 300,
            height: 200,
        }),
        key_frame: false,
        stream_id: 0,
        scroll_overlay: None,
        field_focus: 0,
    };
    assert!(roundtrip(EnvelopePayload::BrowserFrame(jpeg.clone())).is_ok());

    let webp = BrowserFrame {
        format: BrowserFrameFormat::Webp as i32,
        data: sample_webp(2_048),
        dirty_rect: None,
        ..jpeg.clone()
    };
    assert!(roundtrip(EnvelopePayload::BrowserFrame(webp)).is_ok());

    let ack = BrowserFrameAck {
        node_id: "node-a".into(),
        panel_id: "br-1".into(),
        frame_rev: 1,
    };
    assert!(roundtrip(EnvelopePayload::BrowserFrameAck(ack)).is_ok());
}

#[test]
fn browser_frame_bounds_magic_and_dirty_rect_are_enforced() {
    let base = BrowserFrame {
        node_id: "node-a".into(),
        panel_id: "br-1".into(),
        frame_rev: 1,
        viewport_width: 800,
        viewport_height: 600,
        format: BrowserFrameFormat::Jpeg as i32,
        data: sample_jpeg(128),
        captured_at_ms: 100,
        dirty_rect: None,
        key_frame: false,
        stream_id: 0,
        scroll_overlay: None,
        field_focus: 0,
    };

    // Oversized frame (> 512 KiB)
    let mut big = base.clone();
    big.data = sample_jpeg(MAX_BROWSER_FRAME_BYTES + 1);
    assert!(matches!(
        roundtrip(EnvelopePayload::BrowserFrame(big)),
        Err(WireCodecError::Validation(ProtocolValidationError::FieldTooLong(_, _)))
    ));

    // Wrong magic bytes (PNG disguised as JPEG)
    let mut bad_magic = base.clone();
    bad_magic.data = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    assert!(roundtrip(EnvelopePayload::BrowserFrame(bad_magic)).is_err());

    // Dirty rect out of viewport bounds or u32 overflow
    for rect in [
        BrowserDirtyRect {
            x: 700,
            y: 0,
            width: 101,
            height: 50,
        },
        BrowserDirtyRect {
            x: u32::MAX,
            y: 0,
            width: 10,
            height: 10,
        },
        BrowserDirtyRect {
            x: 0,
            y: 0,
            width: 0,
            height: 10,
        },
    ] {
        let mut f = base.clone();
        f.dirty_rect = Some(rect);
        assert!(roundtrip(EnvelopePayload::BrowserFrame(f)).is_err());
    }

    // Zero frame_rev rejected on frame and ack
    let mut zero_rev = base;
    zero_rev.frame_rev = 0;
    assert!(roundtrip(EnvelopePayload::BrowserFrame(zero_rev)).is_err());
    assert!(
        roundtrip(EnvelopePayload::BrowserFrameAck(BrowserFrameAck {
            node_id: "node-a".into(),
            panel_id: "br-1".into(),
            frame_rev: 0,
        }))
        .is_err()
    );
}

fn browser_input(action: BrowserActionKind, ttl_ms: u32) -> ClientInput {
    ClientInput {
        device_id: "dev-1".into(),
        input_seq: 1,
        target_node_id: "node-a".into(),
        target_panel_id: "br-1".into(),
        created_at_ms: 10_000,
        ttl_ms,
        payload: Some(ClientInputPayload::BrowserAction(BrowserAction {
            action: Some(action),
        })),
        ..ClientInput::default()
    }
}

#[test]
fn browser_action_url_coordinates_ttl_and_role_enforcement() {
    assert_eq!(
        validate_browser_navigation_url("https://example.com/path?a=1").expect("https"),
        "https://example.com/path?a=1"
    );
    assert_eq!(
        validate_browser_navigation_url("http://127.0.0.1:3000/").expect("http"),
        "http://127.0.0.1:3000/"
    );
    for bad in [
        "",
        "http://",
        "https://",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "chrome://settings",
        "about:blank",
        "data:text/html,<h1>hi</h1>",
        "https://example.com/\nnewline",
        &format!("https://example.com/{}", "a".repeat(MAX_BROWSER_URL_LEN)),
    ] {
        assert!(validate_browser_navigation_url(bad).is_err(), "must reject {bad}");
    }

    // Valid actions roundtrip and clamp TTL to BROWSER_ACTION_MAX_TTL_MS (5000 ms)
    let click = browser_input(
        BrowserActionKind::Pointer(BrowserPointerEvent {
            norm_x: 0.5,
            norm_y: 0.25,
            button: 0,
            phase: 4,
            modifiers: 0,
        }),
        60_000,
    );
    let EnvelopePayload::ClientInput(clean_click) = roundtrip(EnvelopePayload::ClientInput(click)).expect("click")
    else {
        panic!("expected ClientInput");
    };
    assert_eq!(clean_click.ttl_ms, BROWSER_ACTION_MAX_TTL_MS);

    // Role enforcement: ViewAndApprove is RoleDenied; Full is Delivered within TTL and Expired past 5s
    assert_eq!(
        evaluate_node_input(DeviceRole::ViewAndApprove, &clean_click, 11_000, true, None),
        InputOutcome::RoleDenied
    );
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &clean_click, 14_999, true, None),
        InputOutcome::Delivered
    );
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &clean_click, 15_001, true, None),
        InputOutcome::Expired
    );
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &clean_click, 11_000, false, None),
        InputOutcome::TargetMissing
    );

    // Outbox enforces 5s TTL on browser actions
    let mut outbox = InputOutbox::new("dev-1");
    let queued = outbox
        .enqueue(browser_input(
            BrowserActionKind::NavigateUrl("https://horizon.dev".into()),
            0,
        ))
        .expect("enqueue");
    assert_eq!(queued.ttl_ms, BROWSER_ACTION_MAX_TTL_MS);
    assert_eq!(outbox.prune_and_collect_replay(15_001), (vec![1], Vec::new()));
}

#[test]
fn sync_browser_action_hand_back_checks_token_role_and_expiry() {
    let done = browser_input(BrowserActionKind::HandBack(73), 60_000);
    let EnvelopePayload::ClientInput(done) = roundtrip(EnvelopePayload::ClientInput(done)).expect("hand back") else {
        panic!("expected ClientInput");
    };
    assert_eq!(done.ttl_ms, BROWSER_ACTION_MAX_TTL_MS);
    assert_eq!(
        evaluate_node_input(DeviceRole::ViewAndApprove, &done, 11_000, true, None),
        InputOutcome::RoleDenied
    );
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &done, 11_000, true, None),
        InputOutcome::Delivered
    );
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &done, 15_001, true, None),
        InputOutcome::Expired
    );
    assert!(matches!(
        done.payload,
        Some(ClientInputPayload::BrowserAction(BrowserAction {
            action: Some(BrowserActionKind::HandBack(73))
        }))
    ));
}

#[test]
fn browser_action_rejects_invalid_and_accepts_valid_variants() {
    // Invalid pointer / wheel / key / resize / false bool flags are rejected
    let invalid_actions = [
        BrowserActionKind::Pointer(BrowserPointerEvent {
            norm_x: f32::NAN,
            norm_y: 0.5,
            button: 0,
            phase: 4,
            modifiers: 0,
        }),
        BrowserActionKind::Pointer(BrowserPointerEvent {
            norm_x: 1.01,
            norm_y: 0.5,
            button: 0,
            phase: 4,
            modifiers: 0,
        }),
        BrowserActionKind::Pointer(BrowserPointerEvent {
            norm_x: 0.5,
            norm_y: 0.5,
            button: 9,
            phase: 4,
            modifiers: 0,
        }),
        BrowserActionKind::Wheel(BrowserWheelEvent {
            norm_x: -0.1,
            norm_y: 0.5,
            delta_x: 0.0,
            delta_y: 120.0,
        }),
        BrowserActionKind::Key(BrowserKeyEvent {
            key: String::new(),
            modifiers: 0,
            down: true,
            text: String::new(),
        }),
        BrowserActionKind::NavigateUrl("javascript:alert(1)".into()),
        BrowserActionKind::GoBack(false),
        BrowserActionKind::HandBack(0),
        BrowserActionKind::Resize(BrowserViewportResize { width: 50, height: 600 }),
    ];
    for act in invalid_actions {
        assert!(roundtrip(EnvelopePayload::ClientInput(browser_input(act, 1_000))).is_err());
    }

    // Valid resize, wheel, key, insert_text, reload
    for act in [
        BrowserActionKind::Wheel(BrowserWheelEvent {
            norm_x: 0.5,
            norm_y: 0.5,
            delta_x: 0.0,
            delta_y: -120.0,
        }),
        BrowserActionKind::Key(BrowserKeyEvent {
            key: "Enter".into(),
            modifiers: 0,
            down: true,
            text: "\r".into(),
        }),
        BrowserActionKind::InsertText("hello\tworld".into()),
        BrowserActionKind::GoBack(true),
        BrowserActionKind::GoForward(true),
        BrowserActionKind::Reload(true),
        BrowserActionKind::Resize(BrowserViewportResize {
            width: MIN_BROWSER_VIEWPORT_WIDTH,
            height: MIN_BROWSER_VIEWPORT_HEIGHT,
        }),
    ] {
        assert!(roundtrip(EnvelopePayload::ClientInput(browser_input(act, 2_000))).is_ok());
    }
    assert_eq!(MIN_BROWSER_FPS, 1);
    assert_eq!(MAX_BROWSER_QUALITY, 85);
}

#[test]
fn sync_browser_panel_meta_handoff_round_trip_and_legacy_peer() {
    #[derive(Clone, PartialEq, Message)]
    struct LegacyBrowserMeta {
        #[prost(string, tag = "1")]
        url: String,
    }

    for token in [0, u64::MAX] {
        let handoff = BrowserHandoff { token, failed: true };
        let local = PanelSummary {
            node_id: "node-a".into(),
            panel_id: "br-1".into(),
            workspace_id: "ws-1".into(),
            kind: PanelKind::Browser as i32,
            browser_meta: Some(BrowserPanelMeta {
                handoff: Some(handoff),
                ..Default::default()
            }),
            ..Default::default()
        };
        let publish = horizon_sync_protocol::NodePublish {
            node_id: "node-a".into(),
            catalog_rev: 1,
            panels: vec![local],
            ..Default::default()
        };
        let EnvelopePayload::NodePublish(clean) = roundtrip(EnvelopePayload::NodePublish(publish)).expect("local")
        else {
            panic!("expected NodePublish");
        };
        let kept = clean.panels[0].browser_meta.as_ref().expect("browser").handoff;
        assert_eq!(kept, (token != 0).then_some(handoff));
    }

    let current = BrowserPanelMeta {
        url: "https://example.test/".into(),
        handoff: Some(BrowserHandoff {
            token: 42,
            failed: false,
        }),
        ..Default::default()
    };
    let old = LegacyBrowserMeta::decode(current.encode_to_vec().as_slice()).expect("legacy reader");
    assert_eq!(old.url, current.url);
    let relayed = BrowserPanelMeta::decode(old.encode_to_vec().as_slice()).expect("current reader");
    assert!(relayed.handoff.is_none());
}

#[test]
fn browser_panel_meta_and_backward_compat_with_older_peers() {
    let summary = PanelSummary {
        node_id: "node-a".into(),
        panel_id: "br-1".into(),
        workspace_id: "ws-1".into(),
        name: "Browser".into(),
        title: "Docs".into(),
        kind: PanelKind::Browser as i32,
        browser_meta: Some(BrowserPanelMeta {
            url: "https://example.com\x07/docs".into(),
            page_title: "Example\nDocs".into(),
            loading: true,
            viewport_width: 9_999,
            viewport_height: 800,
            can_go_back: true,
            can_go_forward: false,
            browser_host_ref: Some(BrowserHostRef {
                ssh_target: "peters@browser-vm".into(),
                profile: "work-1".into(),
                page_id: "page-42".into(),
            }),
            engine: 0,
            available_engines: Vec::new(),
            viewport_control: 0,
            handoff: Some(BrowserHandoff {
                token: 42,
                failed: false,
            }),
        }),
        ..Default::default()
    };

    let env = EnvelopePayload::NodePublish(horizon_sync_protocol::NodePublish {
        node_id: "node-a".into(),
        catalog_rev: 1,
        workspaces: Vec::new(),
        panels: vec![summary.clone()],
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
    });
    let EnvelopePayload::NodePublish(clean) = roundtrip(env).expect("publish") else {
        panic!("expected NodePublish");
    };
    let meta = clean.panels[0].browser_meta.as_ref().expect("browser_meta");
    assert_eq!(meta.url, "https://example.com/docs");
    assert_eq!(meta.page_title, "Example Docs");
    assert_eq!(meta.viewport_width, MAX_BROWSER_VIEWPORT_WIDTH);
    assert_eq!(meta.viewport_height, 800);
    assert!(meta.handoff.is_none(), "a browser host cannot offer hand-back");
    let host_ref = meta.browser_host_ref.as_ref().expect("host_ref");
    assert_eq!(
        (
            host_ref.ssh_target.as_str(),
            host_ref.profile.as_str(),
            host_ref.page_id.as_str()
        ),
        ("peters@browser-vm", "work-1", "page-42")
    );

    // Reject SSH option injection in BrowserHostRef
    let mut hostile = summary;
    hostile.browser_meta.as_mut().expect("meta").browser_host_ref = Some(BrowserHostRef {
        ssh_target: "-oProxyCommand=id".into(),
        profile: String::new(),
        page_id: "page-1".into(),
    });
    let bad_env = EnvelopePayload::NodePublish(horizon_sync_protocol::NodePublish {
        node_id: "node-a".into(),
        catalog_rev: 1,
        workspaces: Vec::new(),
        panels: vec![hostile],
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
    });
    assert!(roundtrip(bad_env).is_err());

    // Older peers without browser_meta field still decode identically
    let legacy = PanelSummary {
        node_id: "node-a".into(),
        panel_id: "term-1".into(),
        workspace_id: "ws-1".into(),
        kind: PanelKind::Shell as i32,
        ..Default::default()
    };
    let raw = legacy.encode_to_vec();
    let decoded = PanelSummary::decode(raw.as_slice()).expect("decode legacy");
    assert!(decoded.browser_meta.is_none());

    // Unknown envelope tag 32 decoded by an older peer yields empty/unknown payload without panic
    let env_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::BrowserFrameAck(BrowserFrameAck {
            node_id: "node-a".into(),
            panel_id: "br-1".into(),
            frame_rev: 9,
        })),
    })
    .expect("encode");
    assert!(decode_envelope(&env_bytes).is_ok());
}

#[test]
fn sync_browser_panel_meta_keeps_a_known_viewport_control_and_drops_an_unknown_one() {
    let unspecified = BrowserViewportControl::Unspecified as i32;
    for (sent, kept) in [
        (unspecified, unspecified),
        (
            BrowserViewportControl::Resizable as i32,
            BrowserViewportControl::Resizable as i32,
        ),
        (
            BrowserViewportControl::Fixed as i32,
            BrowserViewportControl::Fixed as i32,
        ),
        (77, unspecified),
    ] {
        let publish = EnvelopePayload::NodePublish(horizon_sync_protocol::NodePublish {
            node_id: "node-a".into(),
            catalog_rev: 1,
            workspaces: Vec::new(),
            panels: vec![PanelSummary {
                node_id: "node-a".into(),
                panel_id: "br-1".into(),
                workspace_id: "ws-1".into(),
                name: "Browser".into(),
                kind: PanelKind::Browser as i32,
                browser_meta: Some(BrowserPanelMeta {
                    viewport_width: 390,
                    viewport_height: 844,
                    viewport_control: sent,
                    ..Default::default()
                }),
                ..Default::default()
            }],
            machines: Vec::new(),
            agent_models: Vec::new(),
            pending_restart: None,
            health: None,
            desktops: Vec::new(),
            ..Default::default()
        });
        let EnvelopePayload::NodePublish(clean) = roundtrip(publish).expect("valid browser meta") else {
            panic!("expected NodePublish");
        };
        let meta = clean.panels[0].browser_meta.as_ref().expect("browser_meta");
        assert_eq!(
            (meta.viewport_width, meta.viewport_height, meta.viewport_control),
            (390, 844, kept)
        );
    }
}

#[test]
fn sync_browser_panel_meta_engine_and_available_engines_validation() {
    assert_eq!(CAPABILITY_BROWSER_ENGINE_V1, "browser-engine-v1");
    assert_eq!(MAX_BROWSER_AVAILABLE_ENGINES, 4);

    let publish_meta = |meta: BrowserPanelMeta| {
        EnvelopePayload::NodePublish(horizon_sync_protocol::NodePublish {
            node_id: "node-a".into(),
            catalog_rev: 1,
            workspaces: Vec::new(),
            panels: vec![PanelSummary {
                node_id: "node-a".into(),
                panel_id: "br-1".into(),
                workspace_id: "ws-1".into(),
                name: "Browser".into(),
                kind: PanelKind::Browser as i32,
                browser_meta: Some(meta),
                ..Default::default()
            }],
            machines: Vec::new(),
            agent_models: Vec::new(),
            pending_restart: None,
            health: None,
            desktops: Vec::new(),
            ..Default::default()
        })
    };

    // Valid engine and deduplicated available_engines round-trip cleanly.
    let EnvelopePayload::NodePublish(clean) = roundtrip(publish_meta(BrowserPanelMeta {
        url: "https://example.com".into(),
        engine: BrowserEngine::Firefox as i32,
        available_engines: vec![
            BrowserEngine::Chromium as i32,
            BrowserEngine::Firefox as i32,
            BrowserEngine::Chromium as i32,
            99,
        ],
        ..Default::default()
    }))
    .expect("valid browser meta") else {
        panic!("expected NodePublish");
    };
    let meta = clean.panels[0].browser_meta.as_ref().expect("browser_meta");
    assert_eq!(meta.engine, BrowserEngine::Firefox as i32);
    assert_eq!(
        meta.available_engines,
        vec![BrowserEngine::Chromium as i32, BrowserEngine::Firefox as i32]
    );

    // Unknown engine maps to Unspecified on read.
    let EnvelopePayload::NodePublish(unknown_clean) = roundtrip(publish_meta(BrowserPanelMeta {
        engine: 77,
        available_engines: vec![BrowserEngine::Unspecified as i32, 88],
        ..Default::default()
    }))
    .expect("unknown engine sanitized") else {
        panic!("expected NodePublish");
    };
    let meta = unknown_clean.panels[0].browser_meta.as_ref().expect("browser_meta");
    assert_eq!(meta.engine, BrowserEngine::Unspecified as i32);
    assert!(meta.available_engines.is_empty());

    // More than MAX_BROWSER_AVAILABLE_ENGINES entries are rejected.
    let err = roundtrip(publish_meta(BrowserPanelMeta {
        engine: BrowserEngine::Chromium as i32,
        available_engines: vec![1, 2, 1, 2, 1],
        ..Default::default()
    }))
    .expect_err("too many available_engines");
    assert!(matches!(
        err,
        WireCodecError::Validation(ProtocolValidationError::CountExceeded(
            "browser_meta.available_engines",
            5,
            4
        ))
    ));
}

#[test]
fn browser_h264_frame_validation_and_watch_roundtrip() {
    assert_eq!(CAPABILITY_BROWSER_VIDEO_V1, "browser-video-v1");

    let valid_4byte = BrowserFrame {
        node_id: "node-a".into(),
        panel_id: "br-1".into(),
        frame_rev: 1,
        viewport_width: 1_280,
        viewport_height: 720,
        format: BrowserFrameFormat::H264 as i32,
        data: vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E],
        captured_at_ms: 12_345,
        dirty_rect: None,
        key_frame: true,
        stream_id: 7,
        scroll_overlay: None,
        field_focus: 0,
    };
    let EnvelopePayload::BrowserFrame(clean_kf) =
        roundtrip(EnvelopePayload::BrowserFrame(valid_4byte.clone())).expect("4-byte start code")
    else {
        panic!("expected BrowserFrame");
    };
    assert!(clean_kf.key_frame);
    assert_eq!(clean_kf.stream_id, 7);

    // 3-byte Annex B start code delta passes.
    let valid_3byte = BrowserFrame {
        frame_rev: 2,
        data: vec![0x00, 0x00, 0x01, 0x41, 0x9A],
        key_frame: false,
        ..valid_4byte.clone()
    };
    assert!(roundtrip(EnvelopePayload::BrowserFrame(valid_3byte)).is_ok());

    // Missing Annex B start code rejected.
    let bad_start = BrowserFrame {
        data: vec![0x00, 0x00, 0x02, 0x65],
        ..valid_4byte.clone()
    };
    assert!(matches!(
        roundtrip(EnvelopePayload::BrowserFrame(bad_start)),
        Err(WireCodecError::Validation(ProtocolValidationError::InvalidPayload(
            "browser_frame.format"
        )))
    ));

    // Zero stream_id rejected for H.264.
    let zero_stream = BrowserFrame {
        stream_id: 0,
        ..valid_4byte.clone()
    };
    assert!(matches!(
        roundtrip(EnvelopePayload::BrowserFrame(zero_stream)),
        Err(WireCodecError::Validation(ProtocolValidationError::InvalidPayload(
            "browser_frame.stream_id"
        )))
    ));

    // H.264 with dirty_rect rejected.
    let with_dirty_rect = BrowserFrame {
        dirty_rect: Some(BrowserDirtyRect {
            x: 0,
            y: 0,
            width: 100,
            height: 100,
        }),
        ..valid_4byte.clone()
    };
    assert!(matches!(
        roundtrip(EnvelopePayload::BrowserFrame(with_dirty_rect)),
        Err(WireCodecError::Validation(ProtocolValidationError::InvalidPayload(
            "browser_frame.dirty_rect"
        )))
    ));

    // Zero frame_rev and oversized payload rejected for H.264.
    assert!(
        roundtrip(EnvelopePayload::BrowserFrame(BrowserFrame {
            frame_rev: 0,
            ..valid_4byte.clone()
        }))
        .is_err()
    );
    let mut big_h264 = valid_4byte;
    big_h264.data.resize(MAX_BROWSER_FRAME_BYTES + 1, 0x11);
    assert!(matches!(
        roundtrip(EnvelopePayload::BrowserFrame(big_h264)),
        Err(WireCodecError::Validation(ProtocolValidationError::FieldTooLong(_, _)))
    ));
}

#[test]
fn browser_jpeg_and_webp_reject_h264_metadata() {
    let jpeg_base = BrowserFrame {
        node_id: "node-a".into(),
        panel_id: "br-1".into(),
        frame_rev: 1,
        viewport_width: 1_280,
        viewport_height: 720,
        format: BrowserFrameFormat::Jpeg as i32,
        data: sample_jpeg(64),
        captured_at_ms: 1,
        dirty_rect: None,
        key_frame: false,
        stream_id: 0,
        scroll_overlay: None,
        field_focus: 0,
    };
    let webp_base = BrowserFrame {
        format: BrowserFrameFormat::Webp as i32,
        data: sample_webp(64),
        ..jpeg_base.clone()
    };
    for base in [jpeg_base, webp_base] {
        assert!(
            roundtrip(EnvelopePayload::BrowserFrame(BrowserFrame {
                key_frame: true,
                ..base.clone()
            }))
            .is_err()
        );
        assert!(roundtrip(EnvelopePayload::BrowserFrame(BrowserFrame { stream_id: 1, ..base })).is_err());
    }
}

#[test]
fn browser_h264_watch_demand_and_key_frame_epoch() {
    let t1 = BrowserWatchTarget {
        node_id: "node-a".into(),
        panel_id: "br-1".into(),
        max_width: 1_280,
        max_height: 720,
        max_fps: 20,
        quality: 75,
        preferred_format: BrowserFrameFormat::H264 as i32,
        key_frame_epoch: 3,
    };
    let t2 = BrowserWatchTarget {
        key_frame_epoch: 0,
        ..t1.clone()
    };
    let EnvelopePayload::BrowserWatch(w) = roundtrip(EnvelopePayload::BrowserWatch(BrowserWatch {
        targets: vec![t1.clone()],
    }))
    .expect("watch") else {
        panic!("expected BrowserWatch");
    };
    assert_eq!(w.targets[0].preferred_format, BrowserFrameFormat::H264 as i32);
    assert_eq!(w.targets[0].key_frame_epoch, 3);

    // All H.264 watchers aggregate to H.264 with key_frame_epoch == 0.
    let all_h264 = aggregate_browser_watch_demand("node-a", "br-1", [&t1, &t2]);
    assert_eq!(all_h264.format, BrowserFrameFormat::H264 as i32);
    assert_eq!(all_h264.key_frame_epoch, 0);
    let mut demand_with_epoch = all_h264;
    demand_with_epoch.key_frame_epoch = 4;
    let EnvelopePayload::BrowserWatchDemand(d_clean) =
        roundtrip(EnvelopePayload::BrowserWatchDemand(demand_with_epoch)).expect("demand")
    else {
        panic!("expected BrowserWatchDemand");
    };
    assert_eq!(d_clean.format, BrowserFrameFormat::H264 as i32);
    assert_eq!(d_clean.key_frame_epoch, 4);

    // Mixed H.264 + JPEG or H.264 + WebP watchers aggregate to JPEG.
    let t_jpeg = BrowserWatchTarget {
        preferred_format: BrowserFrameFormat::Jpeg as i32,
        ..t2.clone()
    };
    assert_eq!(
        aggregate_browser_watch_demand("node-a", "br-1", [&t1, &t_jpeg]).format,
        BrowserFrameFormat::Jpeg as i32
    );
    let t_webp = BrowserWatchTarget {
        preferred_format: BrowserFrameFormat::Webp as i32,
        ..t2
    };
    assert_eq!(
        aggregate_browser_watch_demand("node-a", "br-1", [&t1, &t_webp]).format,
        BrowserFrameFormat::Jpeg as i32
    );
}

#[test]
fn browser_frame_scroll_overlay_roundtrip_and_validation() {
    let overlay = BrowserScrollOverlay {
        scroll_x: 0.0,
        scroll_y: 320.0,
        viewport_width: 390.0,
        viewport_height: 700.0,
        client_width: 378.0,
        client_height: 700.0,
        content_width: 378.0,
        content_height: 3_200.0,
    };
    let frame = BrowserFrame {
        node_id: "node-a".into(),
        panel_id: "br-1".into(),
        frame_rev: 1,
        viewport_width: 390,
        viewport_height: 700,
        format: BrowserFrameFormat::H264 as i32,
        data: vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E],
        captured_at_ms: 100,
        dirty_rect: None,
        key_frame: true,
        stream_id: 1,
        scroll_overlay: Some(overlay),
        field_focus: 0,
    };
    let EnvelopePayload::BrowserFrame(decoded) =
        roundtrip(EnvelopePayload::BrowserFrame(frame.clone())).expect("valid scroll overlay")
    else {
        panic!("expected BrowserFrame");
    };
    assert_eq!(decoded.scroll_overlay, Some(overlay));

    for invalid in [
        BrowserScrollOverlay {
            scroll_y: -1.0,
            ..overlay
        },
        BrowserScrollOverlay {
            scroll_y: horizon_sync_protocol::MAX_COORDINATE_MAGNITUDE + 1.0,
            ..overlay
        },
        BrowserScrollOverlay {
            viewport_width: 0.0,
            ..overlay
        },
        BrowserScrollOverlay {
            content_height: 3e38,
            ..overlay
        },
        BrowserScrollOverlay {
            content_height: f32::NAN,
            ..overlay
        },
    ] {
        assert!(matches!(
            roundtrip(EnvelopePayload::BrowserFrame(BrowserFrame {
                scroll_overlay: Some(invalid),
                ..frame.clone()
            })),
            Err(WireCodecError::Validation(ProtocolValidationError::InvalidGeometry(
                "browser_frame.scroll_overlay"
            )))
        ));
    }
}

use prost::Message;

use horizon_sync_protocol::{
    CAPABILITY_DEVICE_FRAMES_V1, CAPABILITY_DEVICE_VIDEO_V1, ClientInput, ClientInputPayload,
    DEFAULT_DEVICE_ACTION_TTL_MS, DeviceAction, DeviceActionKind, DeviceFrame, DeviceFrameAck, DeviceFrameFormat,
    DeviceKeyAction, DevicePanelMeta, DevicePointerAction, DeviceRole, DeviceScrollAction, DeviceTextAction,
    DeviceWatch, DeviceWatchTarget, EnvelopePayload, InputOutbox, InputOutcome, MAX_DEVICE_ACTION_TTL_MS,
    MAX_DEVICE_FPS, MAX_DEVICE_FRAME_BYTES, MAX_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_WIDTH,
    MAX_DEVICE_PIXELS, MAX_DEVICE_QUALITY, MAX_DEVICE_SCROLL_DELTA, MAX_DEVICE_TEXT_BYTES, MAX_DEVICE_WATCH_TARGETS,
    MAX_LABEL_CHARS, MIN_DEVICE_FPS, MIN_DEVICE_FRAMEBUFFER_HEIGHT, MIN_DEVICE_FRAMEBUFFER_WIDTH, MIN_DEVICE_QUALITY,
    NodePublish, PanelKind, PanelSummary, ProtocolValidationError, SyncEnvelope, WireCodecError,
    aggregate_device_watch_demand, decode_and_sanitize_envelope, decode_envelope, encode_envelope, evaluate_node_input,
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

fn mk_device_input(action: Option<DeviceActionKind>, ttl_ms: u32) -> ClientInput {
    ClientInput {
        device_id: "dev-client-1".into(),
        input_seq: 1,
        target_node_id: "node-a".into(),
        target_panel_id: "dev-1".into(),
        created_at_ms: 10_000,
        ttl_ms,
        payload: Some(ClientInputPayload::DeviceAction(DeviceAction { action })),
        ..ClientInput::default()
    }
}

#[test]
fn device_watch_clamping_and_target_limits() {
    assert_eq!(CAPABILITY_DEVICE_FRAMES_V1, "device-frames-v1");
    assert_eq!(MAX_DEVICE_PIXELS, 8_294_400);
    assert_eq!(MAX_DEVICE_FRAME_BYTES, 524_288);

    let watch = DeviceWatch {
        targets: vec![DeviceWatchTarget {
            node_id: "node-a".into(),
            panel_id: "dev-1".into(),
            max_width: 99_999,
            max_height: 10,
            max_fps: 60,
            quality: 5,
            preferred_format: 999,
            key_frame_epoch: 0,
        }],
    };
    let EnvelopePayload::DeviceWatch(clean) = roundtrip(EnvelopePayload::DeviceWatch(watch)).expect("watch") else {
        panic!("expected DeviceWatch");
    };
    let t = &clean.targets[0];
    assert_eq!(t.max_width, MAX_DEVICE_FRAMEBUFFER_WIDTH);
    assert_eq!(t.max_height, MIN_DEVICE_FRAMEBUFFER_HEIGHT);
    assert_eq!(t.max_fps, MAX_DEVICE_FPS);
    assert_eq!(t.quality, MIN_DEVICE_QUALITY);
    assert_eq!(t.preferred_format, DeviceFrameFormat::Unspecified as i32);

    // Duplicate target rejected.
    let dup = DeviceWatch {
        targets: vec![t.clone(), t.clone()],
    };
    assert!(matches!(
        roundtrip(EnvelopePayload::DeviceWatch(dup)),
        Err(WireCodecError::Validation(ProtocolValidationError::IdentityConflict(_)))
    ));

    // Too many targets rejected.
    let too_many = DeviceWatch {
        targets: (0..=MAX_DEVICE_WATCH_TARGETS)
            .map(|i| DeviceWatchTarget {
                node_id: "node-a".into(),
                panel_id: format!("dev-{i}"),
                max_width: 1_280,
                max_height: 720,
                max_fps: 5,
                quality: 70,
                preferred_format: DeviceFrameFormat::Jpeg as i32,
                key_frame_epoch: 0,
            })
            .collect(),
    };
    assert!(matches!(
        roundtrip(EnvelopePayload::DeviceWatch(too_many)),
        Err(WireCodecError::Validation(ProtocolValidationError::CountExceeded(
            _,
            _,
            _
        )))
    ));
}

#[test]
fn device_watch_demand_aggregation_roundtrip() {
    // Empty aggregation yields zeroed demand.
    let empty = aggregate_device_watch_demand("node-a", "dev-1", []);
    assert_eq!(empty.active_watchers, 0);
    assert_eq!(empty.format, DeviceFrameFormat::Unspecified as i32);
    let EnvelopePayload::DeviceWatchDemand(empty_wire) =
        roundtrip(EnvelopePayload::DeviceWatchDemand(empty)).expect("empty demand")
    else {
        panic!("expected DeviceWatchDemand");
    };
    assert_eq!(empty_wire.active_watchers, 0);

    // Multi-watcher aggregation takes max of clamped fields and selects JPEG.
    let demand = aggregate_device_watch_demand(
        "node-a",
        "dev-1",
        &[
            DeviceWatchTarget {
                node_id: "node-a".into(),
                panel_id: "dev-1".into(),
                max_width: 800,
                max_height: 600,
                max_fps: 4,
                quality: 50,
                preferred_format: DeviceFrameFormat::Jpeg as i32,
                key_frame_epoch: 0,
            },
            DeviceWatchTarget {
                node_id: "node-a".into(),
                panel_id: "dev-1".into(),
                max_width: 5_000,
                max_height: 1_080,
                max_fps: 99,
                quality: 99,
                preferred_format: DeviceFrameFormat::Unspecified as i32,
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
            demand.format,
        ),
        (
            2,
            MAX_DEVICE_FRAMEBUFFER_WIDTH,
            1_080,
            MAX_DEVICE_FPS,
            MAX_DEVICE_QUALITY,
            DeviceFrameFormat::Jpeg as i32,
        )
    );
    let EnvelopePayload::DeviceWatchDemand(d_wire) =
        roundtrip(EnvelopePayload::DeviceWatchDemand(demand)).expect("demand")
    else {
        panic!("expected DeviceWatchDemand");
    };
    assert_eq!(d_wire.active_watchers, 2);
    assert_eq!(MIN_DEVICE_FRAMEBUFFER_WIDTH, 160);
    assert_eq!(MIN_DEVICE_FPS, 1);
}

#[test]
fn device_frame_and_ack_roundtrip_and_bounds() {
    let valid = DeviceFrame {
        node_id: "node-a".into(),
        panel_id: "dev-1".into(),
        frame_rev: 1,
        framebuffer_width: 1_920,
        framebuffer_height: 1_080,
        encoded_width: 1_280,
        encoded_height: 720,
        format: DeviceFrameFormat::Jpeg as i32,
        data: sample_jpeg(4_096),
        captured_at_ms: 12_345,
        key_frame: false,
        stream_id: 0,
    };
    assert!(roundtrip(EnvelopePayload::DeviceFrame(valid.clone())).is_ok());

    // Maximum 3840x2160 framebuffer at full size passes.
    let max_4k = DeviceFrame {
        framebuffer_width: MAX_DEVICE_FRAMEBUFFER_WIDTH,
        framebuffer_height: MAX_DEVICE_FRAMEBUFFER_HEIGHT,
        encoded_width: MAX_DEVICE_FRAMEBUFFER_WIDTH,
        encoded_height: MAX_DEVICE_FRAMEBUFFER_HEIGHT,
        ..valid.clone()
    };
    assert!(roundtrip(EnvelopePayload::DeviceFrame(max_4k)).is_ok());

    let ack = DeviceFrameAck {
        node_id: "node-a".into(),
        panel_id: "dev-1".into(),
        frame_rev: 1,
    };
    assert!(roundtrip(EnvelopePayload::DeviceFrameAck(ack)).is_ok());

    // Oversized frame (> 512 KiB) rejected.
    let mut big = valid.clone();
    big.data = sample_jpeg(MAX_DEVICE_FRAME_BYTES + 1);
    assert!(matches!(
        roundtrip(EnvelopePayload::DeviceFrame(big)),
        Err(WireCodecError::Validation(ProtocolValidationError::FieldTooLong(_, _)))
    ));

    // Empty data rejected.
    let mut empty_data = valid.clone();
    empty_data.data = Vec::new();
    assert!(roundtrip(EnvelopePayload::DeviceFrame(empty_data)).is_err());

    // Wrong magic bytes (PNG disguised as JPEG) and unspecified format rejected.
    let mut bad_magic = valid.clone();
    bad_magic.data = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    assert!(roundtrip(EnvelopePayload::DeviceFrame(bad_magic)).is_err());

    let mut short_magic = valid.clone();
    short_magic.data = vec![0xFF, 0xD8];
    assert!(roundtrip(EnvelopePayload::DeviceFrame(short_magic)).is_err());

    let mut unspecified_fmt = valid.clone();
    unspecified_fmt.format = DeviceFrameFormat::Unspecified as i32;
    assert!(roundtrip(EnvelopePayload::DeviceFrame(unspecified_fmt)).is_err());

    // Invalid framebuffer or encoded geometry rejected.
    for (fb_w, fb_h, enc_w, enc_h) in [
        (0, 1_080, 640, 480),
        (1_920, 0, 640, 480),
        (1_920, 1_080, 0, 480),
        (1_920, 1_080, 640, 0),
        (3_841, 2_160, 1_280, 720),
        (3_840, 2_161, 1_280, 720),
        (1_280, 720, 1_281, 720),
        (1_280, 720, 1_280, 721),
    ] {
        let bad_geom = DeviceFrame {
            framebuffer_width: fb_w,
            framebuffer_height: fb_h,
            encoded_width: enc_w,
            encoded_height: enc_h,
            ..valid.clone()
        };
        assert!(
            matches!(
                roundtrip(EnvelopePayload::DeviceFrame(bad_geom)),
                Err(WireCodecError::Validation(ProtocolValidationError::InvalidGeometry(_)))
            ),
            "must reject geometry ({fb_w}x{fb_h} -> {enc_w}x{enc_h})"
        );
    }

    // Zero frame_rev rejected on frame and ack.
    let zero_rev = DeviceFrame { frame_rev: 0, ..valid };
    assert!(roundtrip(EnvelopePayload::DeviceFrame(zero_rev)).is_err());
    assert!(
        roundtrip(EnvelopePayload::DeviceFrameAck(DeviceFrameAck {
            node_id: "node-a".into(),
            panel_id: "dev-1".into(),
            frame_rev: 0,
        }))
        .is_err()
    );
}

#[test]
fn device_action_ttl_and_role_enforcement() {
    // Valid actions roundtrip and clamp TTL to MAX_DEVICE_ACTION_TTL_MS (5000 ms).
    let click = mk_device_input(
        Some(DeviceActionKind::Pointer(DevicePointerAction {
            x: 0.5,
            y: 0.25,
            button_mask: 1,
        })),
        60_000,
    );
    let EnvelopePayload::ClientInput(clean_click) = roundtrip(EnvelopePayload::ClientInput(click)).expect("click")
    else {
        panic!("expected ClientInput");
    };
    assert_eq!(clean_click.ttl_ms, MAX_DEVICE_ACTION_TTL_MS);

    // Role enforcement: ViewAndApprove and Unspecified are RoleDenied; Full is Delivered within 5s.
    assert_eq!(
        evaluate_node_input(DeviceRole::ViewAndApprove, &clean_click, 11_000, true, None),
        InputOutcome::RoleDenied
    );
    assert_eq!(
        evaluate_node_input(DeviceRole::Unspecified, &clean_click, 11_000, true, None),
        InputOutcome::RoleDenied
    );
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &clean_click, 15_000, true, None),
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

    // Outbox enforces DEFAULT_DEVICE_ACTION_TTL_MS (5000 ms) when ttl_ms == 0.
    let mut outbox = InputOutbox::new("dev-client-1");
    let queued = outbox
        .enqueue(mk_device_input(
            Some(DeviceActionKind::Key(DeviceKeyAction {
                keysym: 0xff0d,
                down: true,
            })),
            0,
        ))
        .expect("enqueue");
    assert_eq!(queued.ttl_ms, DEFAULT_DEVICE_ACTION_TTL_MS);
    assert_eq!(outbox.prune_and_collect_replay(15_001), (vec![1], Vec::new()));
}

#[test]
fn device_action_rejects_invalid_and_accepts_valid_variants() {
    // All valid action variants pass.
    for act in [
        DeviceActionKind::Pointer(DevicePointerAction {
            x: 0.0,
            y: 1.0,
            button_mask: 0xFF,
        }),
        DeviceActionKind::Scroll(DeviceScrollAction {
            x: 0.5,
            y: 0.5,
            delta_x: 0,
            delta_y: -MAX_DEVICE_SCROLL_DELTA,
        }),
        DeviceActionKind::Scroll(DeviceScrollAction {
            x: 1.0,
            y: 0.0,
            delta_x: MAX_DEVICE_SCROLL_DELTA,
            delta_y: 0,
        }),
        DeviceActionKind::Key(DeviceKeyAction {
            keysym: 0x0061,
            down: false,
        }),
        DeviceActionKind::Text(DeviceTextAction {
            text: "hello\nworld\t!".into(),
        }),
        DeviceActionKind::Text(DeviceTextAction {
            text: "a".repeat(MAX_DEVICE_TEXT_BYTES),
        }),
    ] {
        assert!(roundtrip(EnvelopePayload::ClientInput(mk_device_input(Some(act), 1_500))).is_ok());
    }

    // Invalid action variants are rejected.
    let ptr = |x, y, button_mask| Some(DeviceActionKind::Pointer(DevicePointerAction { x, y, button_mask }));
    let scr = |x, y, delta_x, delta_y| Some(DeviceActionKind::Scroll(DeviceScrollAction { x, y, delta_x, delta_y }));
    let invalid_actions = [
        None,
        ptr(f32::NAN, 0.5, 0),
        ptr(f32::INFINITY, 0.5, 0),
        ptr(-0.01, 0.5, 0),
        ptr(0.5, 1.01, 0),
        ptr(0.5, 0.5, 0x100),
        scr(f32::NEG_INFINITY, 0.5, 0, 1),
        scr(0.5, 1.5, 0, 1),
        scr(0.5, 0.5, 0, 0),
        scr(0.5, 0.5, MAX_DEVICE_SCROLL_DELTA + 1, 0),
        scr(0.5, 0.5, 0, -(MAX_DEVICE_SCROLL_DELTA + 1)),
        Some(DeviceActionKind::Key(DeviceKeyAction { keysym: 0, down: true })),
        Some(DeviceActionKind::Text(DeviceTextAction { text: String::new() })),
        Some(DeviceActionKind::Text(DeviceTextAction {
            text: "bad\0nul".into(),
        })),
    ];
    for act in invalid_actions {
        assert!(roundtrip(EnvelopePayload::ClientInput(mk_device_input(act, 1_000))).is_err());
    }

    // Oversized text (> 4096 bytes) rejected with FieldTooLong.
    let long_text = mk_device_input(
        Some(DeviceActionKind::Text(DeviceTextAction {
            text: "x".repeat(MAX_DEVICE_TEXT_BYTES + 1),
        })),
        1_000,
    );
    assert!(matches!(
        roundtrip(EnvelopePayload::ClientInput(long_text)),
        Err(WireCodecError::Validation(ProtocolValidationError::FieldTooLong(_, _)))
    ));

    // Empty target_panel_id rejected for DeviceAction.
    let mut missing_panel = mk_device_input(
        Some(DeviceActionKind::Key(DeviceKeyAction {
            keysym: 0xff0d,
            down: true,
        })),
        1_000,
    );
    missing_panel.target_panel_id = String::new();
    assert!(roundtrip(EnvelopePayload::ClientInput(missing_panel)).is_err());
}

#[test]
fn device_panel_meta_and_backward_compat_with_older_peers() {
    let summary = PanelSummary {
        node_id: "node-a".into(),
        panel_id: "dev-1".into(),
        workspace_id: "ws-1".into(),
        name: "Device".into(),
        title: "Desktop".into(),
        kind: PanelKind::Device as i32,
        device_meta: Some(DevicePanelMeta {
            framebuffer_width: 9_999,
            framebuffer_height: 4_000,
            connected: true,
            desktop_name: format!("Lab\x07\u{202e}\nDesktop {}", "a".repeat(MAX_LABEL_CHARS)),
            view_only: true,
            desktop_control: false,
        }),
        ..Default::default()
    };

    let env = EnvelopePayload::NodePublish(NodePublish {
        node_id: "node-a".into(),
        catalog_rev: 1,
        workspaces: Vec::new(),
        panels: vec![summary.clone()],
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
    });
    let EnvelopePayload::NodePublish(clean) = roundtrip(env).expect("publish") else {
        panic!("expected NodePublish");
    };
    let meta = clean.panels[0].device_meta.as_ref().expect("device_meta");
    assert_eq!(meta.framebuffer_width, MAX_DEVICE_FRAMEBUFFER_WIDTH);
    assert_eq!(meta.framebuffer_height, MAX_DEVICE_FRAMEBUFFER_HEIGHT);
    assert!(meta.connected);
    assert!(meta.view_only);
    assert_eq!(meta.desktop_name.chars().count(), MAX_LABEL_CHARS);
    assert!(!meta.desktop_name.contains('\x07'));
    assert!(!meta.desktop_name.contains('\u{202e}'));
    assert!(meta.desktop_name.starts_with("Lab  Desktop "));

    // Older peers without device_meta field decode cleanly with device_meta == None.
    let legacy = PanelSummary {
        node_id: "node-a".into(),
        panel_id: "term-1".into(),
        workspace_id: "ws-1".into(),
        kind: PanelKind::Shell as i32,
        ..Default::default()
    };
    let raw_legacy = legacy.encode_to_vec();
    let decoded_legacy = PanelSummary::decode(raw_legacy.as_slice()).expect("decode legacy");
    assert!(decoded_legacy.device_meta.is_none());

    // PanelSummary with unknown tags 24 and 25 alongside device_meta (tag 26) still decodes cleanly.
    let mut with_owner_tags = summary.encode_to_vec();
    // Append synthetic varint field 25 (key = (25 << 3) | 0 = 200 = [0xC8, 0x01], value = 42).
    with_owner_tags.extend_from_slice(&[0xC8, 0x01, 42]);
    let decoded = PanelSummary::decode(with_owner_tags.as_slice()).expect("decode with unknown tag 25");
    assert!(decoded.device_meta.is_some());

    // Envelope tags 50-53 encode and decode cleanly.
    let ack_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::DeviceFrameAck(DeviceFrameAck {
            node_id: "node-a".into(),
            panel_id: "dev-1".into(),
            frame_rev: 9,
        })),
    })
    .expect("encode");
    assert!(decode_envelope(&ack_bytes).is_ok());

    // Simulated older peer receiving an unknown top-level envelope tag yields EmptyEnvelope without panic.
    let unknown_envelope_tag = [0xD2, 0x03, 0x00]; // field 58, length-delimited, empty
    assert!(matches!(
        decode_envelope(&unknown_envelope_tag),
        Err(WireCodecError::EmptyEnvelope)
    ));
}

#[test]
fn device_h264_frame_validation_and_watch_roundtrip() {
    assert_eq!(CAPABILITY_DEVICE_VIDEO_V1, "device-video-v1");

    let valid_4byte = DeviceFrame {
        node_id: "node-a".into(),
        panel_id: "dev-1".into(),
        frame_rev: 1,
        framebuffer_width: 1_920,
        framebuffer_height: 1_080,
        encoded_width: 1_280,
        encoded_height: 720,
        format: DeviceFrameFormat::H264 as i32,
        data: vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E],
        captured_at_ms: 12_345,
        key_frame: true,
        stream_id: 7,
    };
    let EnvelopePayload::DeviceFrame(clean_kf) =
        roundtrip(EnvelopePayload::DeviceFrame(valid_4byte.clone())).expect("4-byte start code")
    else {
        panic!("expected DeviceFrame");
    };
    assert!(clean_kf.key_frame);
    assert_eq!(clean_kf.stream_id, 7);

    // 3-byte Annex B start code delta passes.
    let valid_3byte = DeviceFrame {
        frame_rev: 2,
        data: vec![0x00, 0x00, 0x01, 0x41, 0x9A],
        key_frame: false,
        ..valid_4byte.clone()
    };
    assert!(roundtrip(EnvelopePayload::DeviceFrame(valid_3byte)).is_ok());

    // Missing Annex B start code rejected.
    let bad_start = DeviceFrame {
        data: vec![0x00, 0x00, 0x02, 0x65],
        ..valid_4byte.clone()
    };
    assert!(matches!(
        roundtrip(EnvelopePayload::DeviceFrame(bad_start)),
        Err(WireCodecError::Validation(ProtocolValidationError::InvalidPayload(
            "device_frame.format"
        )))
    ));

    // Zero stream_id rejected for H.264.
    let zero_stream = DeviceFrame {
        stream_id: 0,
        ..valid_4byte.clone()
    };
    assert!(matches!(
        roundtrip(EnvelopePayload::DeviceFrame(zero_stream)),
        Err(WireCodecError::Validation(ProtocolValidationError::InvalidPayload(
            "device_frame.stream_id"
        )))
    ));

    // Zero frame_rev and oversized payload rejected for H.264.
    assert!(
        roundtrip(EnvelopePayload::DeviceFrame(DeviceFrame {
            frame_rev: 0,
            ..valid_4byte.clone()
        }))
        .is_err()
    );
    let mut big_h264 = valid_4byte;
    big_h264.data.resize(MAX_DEVICE_FRAME_BYTES + 1, 0x11);
    assert!(matches!(
        roundtrip(EnvelopePayload::DeviceFrame(big_h264)),
        Err(WireCodecError::Validation(ProtocolValidationError::FieldTooLong(_, _)))
    ));

    // JPEG rejects non-default key_frame or stream_id.
    let jpeg_with_kf = DeviceFrame {
        node_id: "node-a".into(),
        panel_id: "dev-1".into(),
        frame_rev: 1,
        framebuffer_width: 1_920,
        framebuffer_height: 1_080,
        encoded_width: 1_280,
        encoded_height: 720,
        format: DeviceFrameFormat::Jpeg as i32,
        data: sample_jpeg(64),
        captured_at_ms: 1,
        key_frame: true,
        stream_id: 0,
    };
    assert!(roundtrip(EnvelopePayload::DeviceFrame(jpeg_with_kf.clone())).is_err());
    assert!(
        roundtrip(EnvelopePayload::DeviceFrame(DeviceFrame {
            key_frame: false,
            stream_id: 1,
            ..jpeg_with_kf
        }))
        .is_err()
    );
}

#[test]
fn device_h264_watch_demand_and_key_frame_epoch() {
    // DeviceWatchTarget and DeviceWatchDemand roundtrip key_frame_epoch and H.264 aggregation.
    let t1 = DeviceWatchTarget {
        node_id: "node-a".into(),
        panel_id: "dev-1".into(),
        max_width: 1_280,
        max_height: 720,
        max_fps: 15,
        quality: 75,
        preferred_format: DeviceFrameFormat::H264 as i32,
        key_frame_epoch: 3,
    };
    let t2 = DeviceWatchTarget {
        key_frame_epoch: 0,
        ..t1.clone()
    };
    let EnvelopePayload::DeviceWatch(w) = roundtrip(EnvelopePayload::DeviceWatch(DeviceWatch {
        targets: vec![t1.clone()],
    }))
    .expect("watch") else {
        panic!("expected DeviceWatch");
    };
    assert_eq!(w.targets[0].preferred_format, DeviceFrameFormat::H264 as i32);
    assert_eq!(w.targets[0].key_frame_epoch, 3);

    let all_h264 = aggregate_device_watch_demand("node-a", "dev-1", [&t1, &t2]);
    assert_eq!(all_h264.format, DeviceFrameFormat::H264 as i32);
    let mut demand_with_epoch = all_h264;
    demand_with_epoch.key_frame_epoch = 4;
    let EnvelopePayload::DeviceWatchDemand(d_clean) =
        roundtrip(EnvelopePayload::DeviceWatchDemand(demand_with_epoch)).expect("demand")
    else {
        panic!("expected DeviceWatchDemand");
    };
    assert_eq!(d_clean.format, DeviceFrameFormat::H264 as i32);
    assert_eq!(d_clean.key_frame_epoch, 4);

    // Mixed H.264 + JPEG watchers aggregate to JPEG.
    let t_jpeg = DeviceWatchTarget {
        preferred_format: DeviceFrameFormat::Jpeg as i32,
        ..t2
    };
    let mixed = aggregate_device_watch_demand("node-a", "dev-1", [&t1, &t_jpeg]);
    assert_eq!(mixed.format, DeviceFrameFormat::Jpeg as i32);
}

const ATTENDED: &str = "desktop-stream-0aef348b-2395-4513-bab8-c987123456ef";

#[test]
fn sync_attended_desktop_id_requires_the_exact_prefix_and_canonical_uuid_shape() {
    use horizon_sync_protocol::is_attended_desktop_id;

    assert!(is_attended_desktop_id(ATTENDED));
    for other in [
        horizon_sync_protocol::DESKTOP_STREAM_PANEL_ID,
        "0aef348b-2395-4513-bab8-c987123456ef",
        "desktop-stream-",
        "desktop-stream-0AEF348B-2395-4513-BAB8-C987123456EF",
        "desktop-stream-0aef348b-2395-4513-bab8-c987123456eg",
        "desktop-stream-0aef348-b2395-4513-bab8-c987123456ef",
        "desktop-stream-0aef348b_2395-4513-bab8-c987123456ef",
        "desktop-stream-0aef348b-2395-4513-bab8-c987123456e",
        "desktop-stream-0aef348b-2395-4513-bab8-c987123456eff",
        "desktop-stream-0aef348b-2395-4513-bab8-c987123456ø",
    ] {
        assert!(!is_attended_desktop_id(other), "{other}");
    }
}

#[test]
fn sync_desktop_control_requires_an_explicit_live_grant_on_the_reserved_panel() {
    for panel_id in [
        horizon_sync_protocol::DESKTOP_STREAM_PANEL_ID,
        ATTENDED,
        "desktop-direct-0aef348b-2395-4513-bab8-c987123456ef",
    ] {
        for (connected, view_only, grant, expected) in [
            (true, false, false, false),
            (false, false, true, false),
            (true, true, true, false),
            (true, false, true, true),
        ] {
            let clean = desktop_meta(panel_id, connected, view_only, grant);
            assert_eq!(clean.desktop_control, expected, "{panel_id}");
            assert_eq!(clean.view_only, !expected, "{panel_id}");
        }
    }
}

#[test]
fn sync_attended_desktop_lookalikes_keep_normal_device_policy() {
    for panel_id in ["regular", "desktop-stream-0aef348b-2395-4513-bab8-c987123456eg"] {
        for view_only in [true, false] {
            let clean = desktop_meta(panel_id, true, view_only, true);
            assert!(!clean.desktop_control, "{panel_id}");
            assert_eq!(clean.view_only, view_only, "{panel_id}");
        }
    }
}

#[test]
fn sync_attended_desktop_grant_cannot_override_the_viewer_role() {
    let mut input = mk_device_input(
        Some(DeviceActionKind::Key(DeviceKeyAction {
            keysym: 0xff0d,
            down: true,
        })),
        DEFAULT_DEVICE_ACTION_TTL_MS,
    );
    input.target_panel_id = ATTENDED.into();
    let EnvelopePayload::ClientInput(clean) = roundtrip(EnvelopePayload::ClientInput(input)).expect("input") else {
        panic!("expected client input");
    };
    let grant = desktop_meta(ATTENDED, true, false, true);
    assert!(grant.desktop_control);
    for role in [DeviceRole::Unspecified, DeviceRole::ViewAndApprove] {
        assert_eq!(
            evaluate_node_input(role, &clean, 11_000, grant.connected, None),
            InputOutcome::RoleDenied
        );
    }
    assert_eq!(
        evaluate_node_input(DeviceRole::Full, &clean, 11_000, grant.connected, None),
        InputOutcome::Delivered
    );
}

fn desktop_meta(panel_id: &str, connected: bool, view_only: bool, grant: bool) -> DevicePanelMeta {
    let payload = EnvelopePayload::NodePublish(NodePublish {
        node_id: "sender".into(),
        catalog_rev: 1,
        panels: vec![PanelSummary {
            node_id: "sender".into(),
            panel_id: panel_id.into(),
            workspace_id: "workspace".into(),
            kind: PanelKind::Device as i32,
            device_meta: Some(DevicePanelMeta {
                connected,
                view_only,
                desktop_control: grant,
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    });
    let EnvelopePayload::NodePublish(clean) = roundtrip(payload).expect("publish") else {
        panic!("expected NodePublish");
    };
    clean
        .panels
        .into_iter()
        .next()
        .expect("device")
        .device_meta
        .expect("metadata")
}

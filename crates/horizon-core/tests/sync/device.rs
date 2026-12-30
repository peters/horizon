use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_core::sync::{
    DeviceFrameDecodeError, SyncDeviceAction, SyncDeviceActionKind, SyncDeviceFrame, SyncDeviceFrameFormat,
    SyncDeviceKeyAction, SyncDeviceRole, SyncDeviceWatchTarget, SyncInputOutcome, SyncNodeCatalog,
    SyncPanelRegistration, SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth,
    SyncSubscriberConfig, SyncWorkspaceSummary, decode_device_frame_rgb,
};
use horizon_core::{DeviceFrame, DeviceInput, DeviceInputCommand, DevicePanelState, DeviceViewTarget};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{MAX_DEVICE_FRAME_BYTES, MAX_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_WIDTH};
use tempfile::TempDir;

fn solid_rgba(w: u32, h: u32, color: [u8; 4]) -> Vec<u8> {
    color.repeat((w as usize) * (h as usize))
}

fn noisy_rgba(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width as usize) * (height as usize) * 4);
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    for _ in 0..(width as usize) * (height as usize) {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let [.., blue, green, red] = state.to_le_bytes();
        rgba.extend_from_slice(&[red, green, blue, 255]);
    }
    rgba
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    pred()
}

fn sqlite_footprint_bytes(db_path: &Path) -> u64 {
    let main_len = std::fs::metadata(db_path).map_or(0, |m| m.len());
    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    main_len.saturating_add(std::fs::metadata(&wal).map_or(0, |m| m.len()))
}

struct DeviceSyncFixture {
    tmp: TempDir,
    hub: horizon_hub::HubHandle,
    live_frame: Arc<Mutex<DeviceFrame>>,
    reader_calls: Arc<AtomicU64>,
    received_inputs: Arc<Mutex<Vec<DeviceInputCommand>>>,
    ro_inputs: Arc<Mutex<Vec<DeviceInputCommand>>>,
    publisher: SyncPublisher,
    sub_full: SyncSubscriber,
    sub_view: SyncSubscriber,
}

impl DeviceSyncFixture {
    fn shutdown(&mut self) {
        assert!(self.sub_full.shutdown(Duration::from_secs(2)));
        assert!(self.sub_view.shutdown(Duration::from_secs(2)));
        assert!(self.publisher.shutdown(Duration::from_secs(2)));
    }
}

fn build_device_reg(
    id: &str,
    title: &str,
    desktop: &str,
    input: DeviceInput,
    live_frame: &Arc<Mutex<DeviceFrame>>,
    reader_calls: &Arc<AtomicU64>,
    received: &Arc<Mutex<Vec<DeviceInputCommand>>>,
) -> SyncPanelRegistration {
    let (frame_cb, calls_cb, recv_cb) = (Arc::clone(live_frame), Arc::clone(reader_calls), Arc::clone(received));
    let mut state = DevicePanelState::new(DeviceViewTarget::parse("127.0.0.1:5900").expect("target"));
    state.input = input;
    state.bridge().attach_live_source(
        Arc::new(move || {
            calls_cb.fetch_add(1, Ordering::AcqRel);
            Some(frame_cb.lock().expect("frame").clone())
        }),
        Arc::new(|| true),
    );
    state.bridge().set_input_dispatcher(Some(Arc::new(move |cmd| {
        recv_cb.lock().expect("inputs").push(cmd);
        true
    })));
    SyncPanelRegistration::new_device(
        id,
        "ws-1",
        title,
        state.sync_device_meta(Some((640, 360)), true, Some(desktop)),
        state.sync_handle(),
    )
}

fn start_sub(url: &str, token: &str, db: std::path::PathBuf, dev: &str, role: SyncDeviceRole) -> SyncSubscriber {
    let mut cfg = SyncSubscriberConfig::new(url, SyncSubscriberAuth::bearer(token), db, dev, dev, role);
    (cfg.poll_interval, cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(100));
    SyncSubscriber::start(cfg).expect("sub")
}

fn start_test_hub(tmp: &TempDir) -> (horizon_hub::HubHandle, String, String, String) {
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    hub_cfg.flush_interval = Duration::from_millis(30);
    let hub = start_hub(&hub_cfg).expect("hub");
    let now = unix_now_ms();
    let (p, f, v) = hub.with_store(|s| {
        let mut issue = |id, name, role, node| {
            s.issue_device(id, name, role, node, now)
                .expect(id)
                .bearer_token
                .to_string()
        };
        (
            issue("dev-node-a", "Studio", SyncDeviceRole::Full, "node-a"),
            issue("dev-full", "Laptop", SyncDeviceRole::Full, ""),
            issue("dev-view", "Tablet", SyncDeviceRole::ViewAndApprove, ""),
        )
    });
    (hub, p, f, v)
}

fn watch_target(max_width: u32, max_height: u32, max_fps: u32, quality: u32) -> SyncDeviceWatchTarget {
    SyncDeviceWatchTarget {
        node_id: "node-a".into(),
        panel_id: "dev-1".into(),
        max_width,
        max_height,
        max_fps,
        quality,
        preferred_format: SyncDeviceFrameFormat::Jpeg as i32,
        key_frame_epoch: 0,
    }
}

fn setup_device_sync_fixture() -> DeviceSyncFixture {
    let tmp = TempDir::new().expect("tmp");
    let (hub, tok_pub, tok_full, tok_view) = start_test_hub(&tmp);
    let url = format!("ws://{}/sync", hub.local_addr());
    let live_frame = Arc::new(Mutex::new(
        DeviceFrame::new(640, 360, solid_rgba(640, 360, [210, 50, 40, 255]), 1).expect("frame"),
    ));
    let (reader_calls, received_inputs, ro_inputs) = (
        Arc::new(AtomicU64::new(0)),
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
    );
    let mut pub_cfg = SyncPublisherConfig::new(&url, &tok_pub, "dev-node-a", "node-a", "Studio");
    (pub_cfg.poll_interval, pub_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(100));
    let publisher = SyncPublisher::start(pub_cfg).expect("pub");
    let ws = SyncWorkspaceSummary {
        workspace_id: "ws-1".into(),
        name: "Lab".into(),
        ..Default::default()
    };
    let reg = |id, title, desktop, input, calls: &Arc<AtomicU64>, recv| {
        build_device_reg(id, title, desktop, input, &live_frame, calls, recv)
    };
    let rw = reg(
        "dev-1",
        "Workstation",
        "Lab Desktop",
        DeviceInput::Accepted,
        &reader_calls,
        &received_inputs,
    );
    let ro = reg(
        "dev-ro",
        "ReadOnly",
        "Kiosk",
        DeviceInput::ViewOnly,
        &Arc::new(AtomicU64::new(0)),
        &ro_inputs,
    );
    publisher.set_catalog(SyncNodeCatalog {
        workspaces: vec![ws],
        panels: vec![rw, ro],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    });

    let sub_full = start_sub(
        &url,
        &tok_full,
        tmp.path().join("sub-full.sqlite"),
        "dev-full",
        SyncDeviceRole::Full,
    );
    let sub_view = start_sub(
        &url,
        &tok_view,
        tmp.path().join("sub-view.sqlite"),
        "dev-view",
        SyncDeviceRole::ViewAndApprove,
    );
    assert!(wait_until(Duration::from_secs(3), || {
        sub_full.hub_supports_device_frames()
            && sub_full.board_summary().is_some_and(|b| {
                b.panels
                    .iter()
                    .any(|p| p.panel_id == "dev-1" && p.device_meta.is_some())
            })
    }));
    DeviceSyncFixture {
        tmp,
        hub,
        live_frame,
        reader_calls,
        received_inputs,
        ro_inputs,
        publisher,
        sub_full,
        sub_view,
    }
}

#[test]
fn device_frames_stream_on_demand_deduplicate_and_stay_ram_only() {
    let mut fx = setup_device_sync_fixture();

    std::thread::sleep(Duration::from_millis(160));
    assert_eq!(fx.reader_calls.load(Ordering::Acquire), 0);
    assert_eq!(fx.hub.device_frame_cache_bytes(), 0);

    let (mirror_panel, mirror_handle) = DevicePanelState::synced_mirror(None, SyncDeviceRole::Full);
    assert!(mirror_panel.is_sync_mirror() && !mirror_handle.interactive_enabled() && !mirror_handle.can_interact());
    fx.sub_full.register_device_mirror("node-a", "dev-1", &mirror_handle);
    let slot = mirror_panel.bridge().frame_slot();
    let meta = mirror_handle.meta().expect("synced meta");
    assert_eq!((meta.framebuffer_width, meta.framebuffer_height), (640, 360));
    assert_eq!(meta.desktop_name, "Lab Desktop");

    let (hub_db, sub_db) = (fx.tmp.path().join("hub.sqlite"), fx.tmp.path().join("sub-full.sqlite"));
    let (hub_before, sub_before) = (sqlite_footprint_bytes(&hub_db), sqlite_footprint_bytes(&sub_db));
    fx.sub_full.set_device_watches(vec![watch_target(320, 240, 12, 75)]);

    assert!(wait_until(Duration::from_secs(4), || slot.latest().is_some()));
    let first = slot.latest().expect("first frame");
    assert_eq!((first.width, first.height), (320, 180));
    let first_seq = first.seq;

    // Identical pixels with bumped seq are skipped via content hash.
    *fx.live_frame.lock().expect("frame") =
        DeviceFrame::new(640, 360, solid_rgba(640, 360, [210, 50, 40, 255]), 2).expect("same");
    std::thread::sleep(Duration::from_millis(180));
    assert_eq!(slot.latest_seq(), first_seq);

    // Distinct frames stream via DeviceFrameAck with zero SQLite growth.
    for step in 0..3u8 {
        let prev_seq = slot.latest_seq();
        let color = [30 + step * 50, 180 - step * 30, 90 + step * 20, 255];
        *fx.live_frame.lock().expect("frame") =
            DeviceFrame::new(640, 360, solid_rgba(640, 360, color), u64::from(step) + 3).expect("next");
        assert!(wait_until(Duration::from_secs(3), || slot.latest_seq() > prev_seq));
    }
    assert_eq!(sqlite_footprint_bytes(&hub_db), hub_before);
    assert_eq!(sqlite_footprint_bytes(&sub_db), sub_before);

    // High-entropy 1920x1080 frame at quality 90 steps down to stay within 512 KiB.
    let seq_before_noisy = slot.latest_seq();
    *fx.live_frame.lock().expect("frame") = DeviceFrame::new(1_920, 1_080, noisy_rgba(1_920, 1_080), 9).expect("noisy");
    fx.sub_full.set_device_watches(vec![watch_target(
        MAX_DEVICE_FRAMEBUFFER_WIDTH,
        MAX_DEVICE_FRAMEBUFFER_HEIGHT,
        5,
        90,
    )]);
    assert!(wait_until(Duration::from_secs(4), || slot.latest_seq() > seq_before_noisy));
    let cached = fx.hub.device_frame_cache_bytes();
    assert!(cached > 0 && cached <= MAX_DEVICE_FRAME_BYTES, "cached={cached}");

    fx.sub_full.set_device_watches(Vec::new());
    std::thread::sleep(Duration::from_millis(160));
    let calls_after_unwatch = fx.reader_calls.load(Ordering::Acquire);
    std::thread::sleep(Duration::from_millis(160));
    assert_eq!(fx.reader_calls.load(Ordering::Acquire), calls_after_unwatch);
    fx.shutdown();
}

#[test]
fn device_actions_enforce_read_only_default_roles_and_home_view_only() {
    use DeviceInputCommand as Cmd;
    let mut fx = setup_device_sync_fixture();

    let (_rw_panel, rw_handle) = DevicePanelState::synced_mirror(None, SyncDeviceRole::Full);
    fx.sub_full.register_device_mirror("node-a", "dev-1", &rw_handle);
    assert!(!rw_handle.interactive_enabled() && !rw_handle.send_pointer(0.5, 0.25, 1));
    assert!(fx.sub_full.input_records().is_empty());

    assert!(rw_handle.set_interactive(true) && rw_handle.can_interact());
    assert!(rw_handle.send_pointer(0.5, 0.25, 1) && rw_handle.send_scroll(0.5, 0.5, 0, -3));
    assert!(rw_handle.send_key(0x0061, true) && rw_handle.send_text("hello"));

    let inputs = &fx.received_inputs;
    assert!(wait_until(Duration::from_secs(3), || inputs.lock().expect("in").len() >= 4));
    let got = inputs.lock().expect("inputs").clone();
    assert!(got.contains(&Cmd::Pointer {
        x: 320,
        y: 90,
        button_mask: 1
    }));
    assert!(got.contains(&Cmd::Scroll {
        x: 320,
        y: 180,
        delta_x: 0,
        delta_y: -3
    }));
    assert!(got.contains(&Cmd::Key {
        keysym: 0x0061,
        down: true
    }));
    assert!(got.contains(&Cmd::Text("hello".into())));
    // Pointer and scroll coordinate mapping must use cached catalog/exporter dims with zero live frame reads.
    assert_eq!(fx.reader_calls.load(Ordering::Acquire), 0);

    fx.sub_full.unregister_device_mirror("node-a", "dev-1", &rw_handle);
    assert!(!rw_handle.send_key(0x0062, true));

    let (_view_panel, view_handle) = DevicePanelState::synced_mirror(None, SyncDeviceRole::ViewAndApprove);
    fx.sub_view.register_device_mirror("node-a", "dev-1", &view_handle);
    assert!(!view_handle.set_interactive(true) && !view_handle.send_key(0x0061, true));
    let key_action = SyncDeviceAction {
        action: Some(SyncDeviceActionKind::Key(SyncDeviceKeyAction {
            keysym: 0x0061,
            down: true,
        })),
    };
    assert!(
        fx.sub_view
            .send_device_action("node-a", "dev-1", key_action.clone())
            .is_err()
    );

    let (_kiosk_panel, kiosk_handle) = DevicePanelState::synced_mirror(None, SyncDeviceRole::Full);
    fx.sub_full.register_device_mirror("node-a", "dev-ro", &kiosk_handle);
    assert!(kiosk_handle.remote_view_only() && !kiosk_handle.set_interactive(true));
    let ro_seq = fx
        .sub_full
        .send_device_action("node-a", "dev-ro", key_action)
        .expect("full role enqueues");
    assert!(wait_until(Duration::from_secs(3), || {
        fx.sub_full
            .input_records()
            .iter()
            .any(|r| r.input_seq == ro_seq && r.outcome == Some(SyncInputOutcome::RoleDenied))
    }));
    assert!(fx.ro_inputs.lock().expect("ro").is_empty());
    fx.shutdown();
}

#[test]
fn decode_device_frame_rejects_corrupt_oversized_and_mismatched_jpegs() {
    let base = |w, h, data| SyncDeviceFrame {
        node_id: "node-a".into(),
        panel_id: "dev-1".into(),
        frame_rev: 1,
        framebuffer_width: 640,
        framebuffer_height: 360,
        encoded_width: w,
        encoded_height: h,
        format: SyncDeviceFrameFormat::Jpeg as i32,
        data,
        captured_at_ms: 1,
        key_frame: false,
        stream_id: 0,
    };
    assert!(decode_device_frame_rgb(&base(640, 360, vec![0xFF, 0xD8, 0xFF, 0x00])).is_err());

    // Minimal JPEG SOI + SOF0 header declaring 6000x4000 (> 3840x2160 cap) before pixel allocation.
    let oversized_sof0 = vec![
        0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x0F, 0xA0, 0x17, 0x70, 0x03, 0x01, 0x11, 0x00, 0x02, 0x11, 0x00,
        0x03, 0x11, 0x00, 0xFF, 0xD9,
    ];
    assert!(decode_device_frame_rgb(&base(640, 360, oversized_sof0)).is_err());

    let mut small_jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut small_jpeg, 75)
        .encode(&vec![128u8; 16 * 16 * 3], 16, 16, image::ColorType::Rgb8.into())
        .expect("jpeg");
    assert!(decode_device_frame_rgb(&base(32, 32, small_jpeg.clone())).is_err());

    let (w, h, rgb) = decode_device_frame_rgb(&base(16, 16, small_jpeg)).expect("valid decode");
    assert_eq!((w, h, rgb.len()), (16, 16, 16 * 16 * 3));
}

#[test]
fn decode_device_frame_rejects_h264_with_unsupported_format() {
    let h264 = SyncDeviceFrame {
        node_id: "node-a".into(),
        panel_id: "dev-1".into(),
        frame_rev: 1,
        framebuffer_width: 640,
        framebuffer_height: 360,
        encoded_width: 640,
        encoded_height: 360,
        format: SyncDeviceFrameFormat::H264 as i32,
        data: vec![0x00, 0x00, 0x00, 0x01, 0x65, 0x88],
        captured_at_ms: 1,
        key_frame: true,
        stream_id: 1,
    };
    assert_eq!(
        decode_device_frame_rgb(&h264),
        Err(DeviceFrameDecodeError::UnsupportedFormat)
    );
}

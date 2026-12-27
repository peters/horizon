use super::*;
use horizon_core::DevicePanelState;
use horizon_core::sync::{
    DeviceMirrorVideoCodec, SyncDeviceFrameFormat, SyncDeviceRole, SyncDeviceWatchTarget, SyncHomeService,
    SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig,
};
use horizon_desktop::Frame;

fn setup(control: bool) -> (Arc<Bridge>, Receiver<Command>) {
    let (source, rx) = Bridge::new(control, Arc::default());
    source.ready.store(true, Ordering::Release);
    (source, rx)
}

fn frame(width: u32, height: u32) -> Event {
    Event::Frame(Frame::new(width, height, vec![160; (width * height * 4) as usize]).expect("test frame"))
}

fn text() -> DeviceInputCommand {
    DeviceInputCommand::Text("Hello".into())
}

#[test]
fn sync_desktop_pause_discards_queued_input_and_in_flight_frames() {
    let (source, rx) = setup(true);
    assert!(!source.device.dispatch_input(text()));
    source.device.set_sync_demanded_fps(1000);
    assert!(matches!(rx.try_recv(), Ok(Command::Rate(MAX_FPS))));
    assert!(!source.device.dispatch_input(text()));
    source.accept(frame(2, 2)).expect("frame");
    assert!(source.device.dispatch_input(text()));
    source.device.set_sync_demanded_fps(0);
    assert!(!source.device.dispatch_input(text()));
    let Ok(Command::Input(old, _)) = rx.try_recv() else {
        panic!("missing queued input")
    };
    assert_ne!(source.state.lock().expect("lock").generation, old);
    assert!(matches!(rx.try_recv(), Ok(Command::Rate(0))));
    assert_eq!(source.device.frame_slot().latest_dims(), None);
    source.device.set_sync_demanded_fps(10);
    source.accept(frame(2, 2)).expect("discard");
    assert_eq!(source.dimensions(), None);
    assert!(!source.device.dispatch_input(text()));
    source.accept(Event::Paused).expect("ack");
    source.accept(frame(3, 3)).expect("fresh");
    assert_eq!(source.dimensions(), Some((3, 3)));
    assert!(source.device.dispatch_input(text()));
    assert!(source.accept(Event::Paused).is_err());
    source.stop();
    source.accept(frame(3, 3)).expect("discard");
    assert_eq!(source.dimensions(), None);
    assert!(!source.device.dispatch_input(text()));
}

#[test]
fn sync_desktop_saturated_input_queue_ends_the_session() {
    let (source, _rx) = setup(true);
    source.device.set_sync_demanded_fps(10);
    source.accept(frame(1, 1)).expect("frame");
    for _ in 0..256 {
        if !source.device.dispatch_input(text()) {
            break;
        }
    }
    assert!(source.stopped.load(Ordering::Acquire));
    assert!(!source.device.dispatch_input(text()));
}

#[test]
fn sync_desktop_releases_a_stale_drag_or_modifier_on_an_active_watch() {
    for command in [
        DeviceInputCommand::Key {
            keysym: 0xffe1,
            down: true,
        },
        DeviceInputCommand::Pointer {
            x: 1,
            y: 1,
            button_mask: 1,
        },
    ] {
        let (source, rx) = setup(true);
        source.device.set_sync_demanded_fps(10);
        source.accept(frame(3, 3)).expect("frame");
        assert!(source.device.dispatch_input(command));
        source.release_idle_input(Instant::now());
        assert_eq!(source.dimensions(), Some((3, 3)));
        source.release_idle_input(Instant::now() + HOLD_TIMEOUT);
        assert!(matches!(rx.try_recv(), Ok(Command::Rate(10))));
        assert!(matches!(rx.try_recv(), Ok(Command::Input(_, _))));
        assert!(matches!(rx.try_recv(), Ok(Command::Rate(0))));
        assert!(matches!(rx.try_recv(), Ok(Command::Rate(10))));
        assert!(!source.device.dispatch_input(text()));
        source.accept(Event::Paused).expect("ack");
        source.accept(frame(3, 3)).expect("fresh");
        assert!(source.device.dispatch_input(text()));
        source.release_idle_input(Instant::now() + HOLD_TIMEOUT);
        assert_eq!(source.dimensions(), Some((3, 3)));
    }
}

fn wait_for(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for desktop");
        thread::sleep(Duration::from_millis(20));
    }
}

fn round_trip(control: bool) {
    let root = tempfile::tempdir().expect("test directory");
    let (source, rx) = setup(control);
    let mut cfg = crate::config(root.path(), false).expect("desktop config");
    cfg.device_mirror.video_codec = DeviceMirrorVideoCodec::Jpeg;
    let mut home = SyncHomeService::start(cfg).expect("isolated home");
    home.set_catalog(crate::catalog(&source));
    let role = SyncDeviceRole::Full;
    let code = home.create_code(role).expect("code");
    let mut viewer = SyncSubscriber::start(SyncSubscriberConfig::new(
        &home.loopback_ws_url(),
        SyncSubscriberAuth::pairing_code(code.code()),
        root.path().join("away.sqlite"),
        "viewer",
        "Test",
        role,
    ))
    .expect("subscriber");
    wait_for(|| viewer.board_summary().is_some_and(|b| !b.panels.is_empty()));
    let board = viewer.board_summary().expect("catalog");
    assert_eq!(board.panels.len(), 1);
    let panel = &board.panels[0];
    assert_eq!(panel.panel_id, DESKTOP_STREAM_PANEL_ID);
    let meta = panel.device_meta.as_ref().expect("metadata");
    assert!(meta.connected && meta.desktop_name.is_empty());
    assert_eq!(meta.view_only, !control);
    assert_eq!(meta.desktop_control, control);
    let (mirror, handle) = DevicePanelState::synced_mirror(Some(meta), viewer.role());
    viewer.register_device_mirror(&panel.node_id, DESKTOP_STREAM_PANEL_ID, &handle);
    viewer.set_device_watches(vec![SyncDeviceWatchTarget {
        node_id: panel.node_id.clone(),
        panel_id: panel.panel_id.clone(),
        max_width: 640,
        max_height: 360,
        max_fps: 10,
        quality: 75,
        preferred_format: SyncDeviceFrameFormat::Jpeg as i32,
        key_frame_epoch: 0,
    }]);
    let timeout = Duration::from_secs(5);
    assert!(matches!(rx.recv_timeout(timeout), Ok(Command::Rate(1..))));
    source.accept(frame(320, 180)).expect("frame");
    wait_for(|| mirror.bridge().frame_slot().latest_dims() == Some((320, 180)));
    assert!(!handle.can_interact());
    assert_eq!(handle.set_interactive(true), control);
    assert_eq!(handle.send_text("Hello"), control);
    if control {
        assert!(
            matches!(rx.recv_timeout(timeout),Ok(Command::Input(_,DeviceInputCommand::Text(value))) if value=="Hello")
        );
    } else {
        assert!(!source.device.dispatch_input(text()));
        assert!(rx.try_recv().is_err());
    }
    viewer.set_device_watches(Vec::new());
    wait_for(|| source.dimensions().is_none());
    assert!(!source.device.dispatch_input(text()));
    assert!(viewer.shutdown(Duration::from_secs(2)));
    home.stop(Duration::from_secs(2));
}

#[test]
fn sync_desktop_authorized_input_and_real_frame() {
    round_trip(true);
}

#[test]
fn sync_desktop_even_a_full_viewer_cannot_control_a_read_only_source() {
    round_trip(false);
}

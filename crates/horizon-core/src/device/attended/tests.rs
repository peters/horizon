use super::*;

fn owner(control: bool) -> AttendedDesktop {
    AttendedDesktop {
        session: Session::new(control, Arc::default(), Arc::new(|| {})),
    }
}

fn frame(session: &Session) {
    session
        .accept(protocol::Event::Frame {
            width: 2,
            height: 1,
            rgba: vec![255; 8],
        })
        .expect("frame");
}

fn press() -> DeviceInputCommand {
    DeviceInputCommand::Key {
        keysym: 0xffe1,
        down: true,
    }
}

fn ack(session: &Session) {
    {
        let mut state = session.lock();
        while !matches!(state.queue.pop_front().expect("queued pause"), Command::Rate(0)) {}
        state.sent_pauses += 1;
    }
    session.accept(protocol::Event::Paused).expect("acknowledged pause");
}

#[test]
fn view_only_never_exposes_input_or_local_only_frames_to_sync() {
    let owner = owner(false);
    let bridge = &owner.session.bridge;
    owner.set_local_fps(90);
    owner.session.ready();
    frame(&owner.session);
    assert_eq!(owner.session.lock().rate(), 60);
    assert!(owner.latest_frame().is_some());
    assert!(!owner.input(press()));
    assert!(bridge.latest_frame_arc().is_none());
    bridge.set_sync_demanded_fps(10);
    assert!(bridge.latest_frame_arc().is_none());
    assert_eq!(bridge.cached_dims(), None);
    assert!(owner.latest_frame().is_none());
    ack(&owner.session);
    frame(&owner.session);
    assert!(!bridge.dispatch_input(press()));
    let local = owner.latest_frame().expect("local");
    let remote = bridge.latest_frame_arc().expect("shared");
    assert!(Arc::ptr_eq(&local, &remote));
}

#[test]
fn overlapping_pauses_drop_old_inputs_and_require_each_ack_and_a_fresh_frame() {
    let owner = owner(true);
    owner.set_local_fps(30);
    assert!(!owner.input(press()));
    owner.session.ready();
    assert!(!owner.input(press()));
    frame(&owner.session);
    assert!(owner.input(press()));
    owner.set_local_fps(0);
    owner.set_local_fps(10);
    owner.release_input();
    assert!(
        owner
            .session
            .lock()
            .queue
            .iter()
            .all(|cmd| matches!(cmd, Command::Rate(_)))
    );
    assert!(owner.session.accept(protocol::Event::Paused).is_err());
    ack(&owner.session);
    frame(&owner.session);
    assert!(owner.latest_frame().is_none());
    assert!(!owner.input(press()));
    ack(&owner.session);
    assert!(!owner.input(press()));
    frame(&owner.session);
    assert!(owner.input(press()));
    assert!(owner.session.accept(protocol::Event::Paused).is_err());
}

#[test]
fn hidden_panel_still_serves_sync_without_a_per_frame_ui_wake() {
    use std::sync::atomic::AtomicU32;
    let count = Arc::new(AtomicU32::new(0));
    let local = Arc::clone(&count);
    let bridge = Arc::<DeviceSessionBridge>::default();
    bridge.set_sync_demanded_fps(8);
    let session = Session::new(
        true,
        Arc::clone(&bridge),
        Arc::new(move || {
            local.fetch_add(1, Ordering::Relaxed);
        }),
    );
    let owner = AttendedDesktop { session };
    owner.set_local_fps(24);
    owner.session.ready();
    frame(&owner.session);
    assert_eq!(count.load(Ordering::Relaxed), 2);
    owner.set_local_fps(0);
    assert_eq!(owner.session.lock().rate(), 8);
    assert!(!bridge.dispatch_input(press()));
    ack(&owner.session);
    frame(&owner.session);
    assert_eq!(count.load(Ordering::Relaxed), 2);
    assert!(owner.latest_frame().is_none());
    assert!(!owner.input(press()));
    assert!(bridge.dispatch_input(press()));
    bridge.set_sync_demanded_fps(0);
    assert!(bridge.latest_frame_arc().is_none());
    assert!(!bridge.dispatch_input(press()));
    assert_eq!(bridge.cached_dims(), None);
    assert!(owner.session.lock().keys.is_empty());
    drop(owner);
    assert!(!bridge.is_live());
    bridge.set_sync_demanded_fps(10);
    assert!(bridge.latest_frame_arc().is_none());
    assert!(!bridge.dispatch_input(press()));
}

#[test]
fn held_input_expires_even_while_frames_continue() {
    let owner = owner(true);
    owner.set_local_fps(8);
    owner.session.ready();
    frame(&owner.session);
    assert!(owner.input(press()));
    assert!(owner.input(DeviceInputCommand::Pointer {
        x: 1,
        y: 0,
        button_mask: 1
    }));
    let until = owner.session.lock().release_at.expect("idle deadline");
    frame(&owner.session);
    owner.session.release(until.checked_sub(Duration::from_secs(1)));
    assert!(owner.latest_frame().is_some());
    owner.session.release(Some(until));
    assert!(owner.latest_frame().is_none());
    let state = owner.session.lock();
    assert!(state.keys.is_empty());
    assert_eq!(state.buttons, 0);
    assert_eq!(state.pending_pauses, 1);
}

#[test]
fn invalid_pointer_release_forces_a_pause_and_queue_overflow_ends_control() {
    let owner = owner(true);
    owner.set_local_fps(4);
    owner.session.ready();
    frame(&owner.session);
    assert!(owner.input(DeviceInputCommand::Pointer {
        x: 1,
        y: 0,
        button_mask: 1
    }));
    assert!(!owner.input(DeviceInputCommand::Pointer {
        x: 2,
        y: 0,
        button_mask: 0
    }));
    assert!(owner.latest_frame().is_none());
    ack(&owner.session);
    frame(&owner.session);
    for _ in 0..QUEUE_LIMIT {
        if !owner.input(press()) {
            break;
        }
    }
    assert!(owner.stopped());
    assert!(owner.error().is_some());
    assert!(!owner.connected());
    assert!(owner.latest_frame().is_none());
    assert!(!owner.input(press()));
}

#[test]
fn bounded_input_and_hex_only_text() {
    use DeviceInputCommand::{Key, Pointer, Scroll, Text};
    for command in [
        Key { keysym: 0, down: true },
        Key {
            keysym: u32::MAX,
            down: true,
        },
        Pointer {
            x: 0,
            y: 0,
            button_mask: 128,
        },
        Scroll {
            x: 0,
            y: 0,
            delta_x: i32::MIN,
            delta_y: 1,
        },
        Text(String::new()),
        Text("x".repeat(4097)),
        Text("a\0b".into()),
    ] {
        assert!(!protocol::valid(&command, (2, 1)));
    }
    let text = Text("ø\nstop".into());
    assert!(protocol::valid(&text, (2, 1)));
    let mut buffer = Vec::new();
    protocol::encode(&mut buffer, &Command::Input(text)).expect("text command");
    assert_eq!(buffer, b"text c3b80a73746f70\n");
}

#[test]
fn rejects_both_consent_mismatches_and_malformed_records() {
    let target = DesktopTarget::Attended(SshConnection::default());
    assert!(protocol::handshake(&mut &b"READY view\n"[..], &target, true).is_err());
    assert!(protocol::handshake(&mut &b"READY control\n"[..], &target, false).is_err());
    assert!(protocol::handshake(&mut &b"READY control trailing\n"[..], &target, true).is_err());
    assert!(protocol::handshake(&mut &b"READY managed-v1 view\n"[..], &target, false).is_err());
    let mut decoder = protocol::Decoder::new().expect("decoder");
    for record in [
        "FRAME 1 1 1\nx",
        "JPEG 1 1 2\nx",
        "JPEG 1 1 1\nx",
        "JPEG 1 1 0\n",
        "JPEG 1 1 16777217\n",
        "JPEG 3841 1 1\nx",
        "JPEG 1 2161 1\nx",
        "JPEG 0 1 1\nx",
        "JPEG +1 1 1\nx",
        "JPEG 1 1 1 extra\nx",
        "PAUSED",
        &"x".repeat(65),
    ] {
        assert!(decoder.read(&mut record.as_bytes()).is_err());
    }
    let wire = jpeg(3);
    assert!(decoder.read(&mut &wire[..]).is_err());
}

pub(super) fn jpeg(declared_width: u32) -> Vec<u8> {
    let image = turbojpeg::Image {
        pixels: &[255, 0, 0, 255, 0, 0][..],
        width: 2,
        height: 1,
        pitch: 6,
        format: turbojpeg::PixelFormat::RGB,
    };
    let encoded = turbojpeg::compress(image, 95, turbojpeg::Subsamp::None).expect("synthetic JPEG");
    let mut wire = format!("JPEG {declared_width} 1 {}\n", encoded.len()).into_bytes();
    wire.extend_from_slice(&encoded);
    wire
}

#[test]
fn sync_attended_desktop_idle_session_rejects_unsolicited_frames() {
    let owner = owner(true);
    owner.session.ready();
    assert!(
        owner
            .session
            .accept(protocol::Event::Frame {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
            })
            .is_err()
    );
    assert!(owner.latest_frame().is_none());
    owner.set_local_fps(4);
    assert!(!owner.input(press()));
}

#[test]
fn headless_progress_tracks_only_completed_frames_without_starting_capture() {
    let owner = owner(false);
    owner.session.ready();
    assert!(owner.progress().paused);
    assert_eq!(owner.progress().sequence, 0);
    assert!(owner.session.lock().queue.is_empty());
    owner.session.bridge.set_sync_demanded_fps(10);
    frame(&owner.session);
    let status = owner.progress();
    assert!(!status.paused);
    assert_eq!(status.sequence, 1);
    assert!(status.last_frame.is_some());
    assert!(owner.latest_frame().is_none());
    owner.session.bridge.set_sync_demanded_fps(0);
    assert!(owner.progress().paused);
    assert!(owner.session.bridge.latest_frame_arc().is_none());
}

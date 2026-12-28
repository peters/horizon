use super::*;
use horizon_sync_protocol::{DeviceActionKind, DeviceKeyAction, DevicePointerAction};

fn pointer(x: f32, mask: u32) -> DeviceAction {
    DeviceAction {
        action: Some(DeviceActionKind::Pointer(DevicePointerAction {
            x,
            y: 0.0,
            button_mask: mask,
        })),
    }
}

fn key() -> DeviceAction {
    DeviceAction {
        action: Some(DeviceActionKind::Key(DeviceKeyAction { keysym: 65, down: true })),
    }
}

#[test]
fn sync_direct_desktop_only_visible_granted_input_reaches_the_private_queue() {
    let viewer = DirectViewer::test_session(false);
    assert!(!viewer.send_action(&key()));
    let viewer = DirectViewer::test_session(true);
    viewer.0.lock().size = None;
    assert!(!viewer.send_action(&pointer(1.0, 1)));
    viewer.0.lock().size = Some((4, 2));
    assert!(!viewer.send_action(&pointer(f32::NAN, 0)));
    for _ in 0..256 {
        assert!(viewer.send_action(&pointer(0.0, 0)));
    }
    assert!(viewer.send_action(&pointer(1.0, 1)));
    assert!(viewer.send_action(&pointer(1.0, 0)));
    assert_eq!(viewer.0.lock().inputs.len(), 3);
    viewer.set_deadline(Instant::now());
    viewer.set_deadline(Instant::now() + DIRECT_DESKTOP_LEASE);
    assert!(viewer.stopped());
    assert!(!viewer.send_action(&key()));
    assert_eq!(viewer.0.lock().inputs.len(), 0);
}

#[test]
fn sync_direct_desktop_full_keyboard_queue_ends_the_grant() {
    let viewer = DirectViewer::test_session(true);
    for _ in 0..MAX_COMMANDS {
        assert!(viewer.send_action(&key()));
    }
    assert!(!viewer.send_action(&key()));
    assert!(viewer.stopped());
}

#[test]
fn sync_direct_desktop_fragmented_approval_requires_the_exact_mode() {
    let mut pictures = picture::Pictures::new(true, None).unwrap();
    assert!(pictures.read(&mut &b"REA"[..]).unwrap().is_none());
    assert!(!pictures.ready());
    assert!(pictures.read(&mut &b"DY control\n"[..]).unwrap().is_none());
    assert!(pictures.ready());
    assert!(pictures.read(&mut &b"H264 10 10 3 1\n"[..]).is_err());
    let mut view = picture::Pictures::new(false, None).unwrap();
    assert!(view.read(&mut &b"READY control\n"[..]).is_err());
}

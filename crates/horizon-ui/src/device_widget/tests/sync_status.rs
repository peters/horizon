//! Status sync for device panels that draw no frame.
use super::*;

#[test]
fn undrawn_status_sync_tracks_connect_and_disconnect_and_detaches_bridge_without_uploading() {
    let device = fixture_device();
    let image = ColorImage::filled([6, 4], egui::Color32::GREEN);
    let mut state = DeviceUiState {
        initialized: true,
        status: Status::Connecting,
        ..Default::default()
    };
    state.attach_session(
        &device,
        Session::pending_frame(image.clone(), image.clone(), ViewOptions::default()),
    );
    assert!(!state.sync_connected());
    assert!(device.bridge().is_live());

    // Pending Status::Connected updates sync_connected without uploading a texture.
    assert!(state.sync_session_status());
    assert!(state.sync_connected());
    assert_eq!(state.sync_framebuffer_size(), Some((6, 4)));
    assert!(state.texture.is_none());
    assert_eq!(state.image.sequence, 0);
    assert!(device.bridge().is_live());

    // A second tick with no new status is a cheap no-op.
    assert!(!state.sync_session_status());

    // Disconnecting clears sync_connected and detaches the bridge without uploading.
    state
        .session
        .as_ref()
        .expect("session")
        .push_status_for_test(Status::disconnected("server closed"));
    assert!(state.sync_session_status());
    assert!(!state.sync_connected());
    assert!(!device.bridge().is_live());
    assert!(device.bridge().latest_frame().is_none());
    assert!(state.texture.is_none());
    assert_eq!(state.image.sequence, 0);

    // Stopping also clears sync_connected and detaches the bridge.
    state.status = Status::Connecting;
    state.attach_session(
        &device,
        Session::pending_frame(image.clone(), image, ViewOptions::default()),
    );
    assert!(state.sync_session_status());
    assert!(state.sync_connected());
    assert!(device.bridge().is_live());
    state
        .session
        .as_ref()
        .expect("session")
        .push_status_for_test(Status::Stopped);
    assert!(state.sync_session_status());
    assert!(!state.sync_connected());
    assert!(!device.bridge().is_live());
}

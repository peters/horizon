use super::*;
use crate::test_egui::{DiscardTextures, accesskit_labels};
use horizon_core::{DeviceViewTarget, ManagedTargetId};

fn desktop() -> DevicePanelState {
    let mut device = DevicePanelState::new(DeviceViewTarget::parse("127.0.0.1:5900").unwrap());
    device.desktop_target = Some(DesktopTarget::Managed(ManagedTargetId::parse("lab-1").unwrap()));
    device.input = DeviceInput::Accepted;
    device
}

#[test]
fn sync_direct_desktop_owner_controls_reserve_open_here_for_an_available_share() {
    let device = desktop();
    let controls = |connected, granted, local| {
        let owner = DirectDesktopProgress {
            connected,
            control: connected,
            granted,
        };
        accesskit_labels(|ui| {
            assert!(owner_controls(ui, &device, true, Some(owner), local).is_none());
        })
    };
    let pending = controls(false, false, false);
    assert!(!pending.iter().any(|(name, _)| name == "Open here"));
    assert!(pending.contains(&("Stop sharing".into(), false)));
    let available = controls(true, false, false);
    assert!(available.contains(&("Open here".into(), false)));
    let remote = controls(true, true, false);
    assert!(remote.contains(&("Open here".into(), true)));
    let local = controls(true, true, true);
    assert!(local.contains(&("Close here".into(), false)));
    assert!(local.contains(&("Stop sharing".into(), false)));
    assert!(!local.iter().any(|(name, _)| name == "Open here"));
}

#[test]
fn sync_direct_desktop_paint_and_inspection_do_not_start_a_watch_or_enable_capture() {
    let mut device = desktop();
    device.connect_on_start = true;
    let mut state = DeviceUiState::default();
    let _ = accesskit_labels(|ui| state.show(ui, &device, true));
    let info = state.observation("sample".into(), &device, true, "owner");
    assert!(!state.initialized);
    assert!(state.direct_desktop_handle().is_none());
    assert!(state.local_viewer.is_none() && state.session.is_none());
    assert!(state.bridge.is_none());
    assert!(!state.interact && !state.keyboard_captured());
    assert!(state.screenshot_image().is_err());
    assert!(!info.image.image_received && !info.image.image_displayed);
    assert_eq!(info.image.received_frame_sequence, 0);
}

#[test]
fn sync_direct_desktop_close_here_clears_the_texture_focus_and_local_evidence() {
    let mut state = DeviceUiState {
        status: Status::Connected,
        interact: true,
        captured: true,
        desktop: Some([2, 2]),
        image: ImageDisplay {
            received: true,
            displayed: true,
            previous_displayed: true,
            sequence: 11,
            received_sequence: 11,
            ..Default::default()
        },
        ..Default::default()
    };
    let ctx = Context::default();
    let _ = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            assert!(state.upload_displayed(ui.ctx(), ColorImage::filled([2, 2], egui::Color32::BLUE)));
        })
        .discard_textures();
    state.close_here();
    assert!(state.sync_connected());
    assert!(state.texture.is_none() && state.desktop.is_none());
    assert!(!state.interact && !state.keyboard_captured());
    assert!(!state.image.received && !state.image.previous_displayed);
    assert_eq!(state.image.sequence, 0);
    assert_eq!(state.image.received_sequence, 0);
}

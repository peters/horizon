use super::*;
use crate::test_egui::DiscardTextures;
use horizon_core::browser::manifest::device::Connection;

mod interact;
mod presentation;
mod sync_status;
mod watched_by;
mod zoom;

fn fixture_device() -> DevicePanelState {
    DevicePanelState::new(horizon_core::DeviceViewTarget::parse("127.0.0.1:5900").unwrap())
}

fn text_center(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                let visible = egui::Rect::from_min_size(text.pos, text.galley.size()).intersect(shape.clip_rect);
                visible.is_positive().then(|| visible.center())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing visible label {label}"))
}

fn click_events(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

fn toolbar_labels(state: &mut DeviceUiState, interactive: bool) -> Vec<(String, bool)> {
    let device = fixture_device();
    crate::test_egui::accesskit_labels(|ui| {
        state.show(ui, &device, interactive);
    })
}

fn icon_disabled(labels: &[(String, bool)], name: &str) -> bool {
    labels
        .iter()
        .find(|(label, _)| label == name)
        .map_or_else(|| panic!("missing {name} in {labels:?}"), |(_, disabled)| *disabled)
}

fn ready_viewer() -> DeviceUiState {
    let image = ColorImage::filled([4, 4], egui::Color32::GREEN);
    DeviceUiState {
        initialized: true,
        status: Status::Connected,
        session: Some(Session::pending_frame(&image, &image, ViewOptions::default())),
        ..DeviceUiState::default()
    }
}

#[test]
fn desktop_icons_stay_disabled_until_the_current_frame_exists() {
    let mut stopped = DeviceUiState {
        initialized: true,
        status: Status::Stopped,
        ..DeviceUiState::default()
    };
    let stopped_labels = toolbar_labels(&mut stopped, true);
    assert!(icon_disabled(&stopped_labels, "Copy screenshot"));
    assert!(icon_disabled(&stopped_labels, "Record video"));

    let mut waiting = DeviceUiState {
        initialized: true,
        status: Status::Connected,
        ..DeviceUiState::default()
    };
    let waiting_labels = toolbar_labels(&mut waiting, true);
    assert!(icon_disabled(&waiting_labels, "Copy screenshot"));
    assert!(icon_disabled(&waiting_labels, "Record video"));

    let mut ready = ready_viewer();
    let ready_labels = toolbar_labels(&mut ready, true);
    assert!(!icon_disabled(&ready_labels, "Copy screenshot"));
    assert!(!icon_disabled(&ready_labels, "Record video"));

    let mut inactive = ready_viewer();
    let inactive_labels = toolbar_labels(&mut inactive, false);
    assert!(icon_disabled(&inactive_labels, "Copy screenshot"));
    assert!(icon_disabled(&inactive_labels, "Record video"));
}

fn patterned_desktop() -> ColorImage {
    ColorImage::new(
        [8, 4],
        (0..32).map(|value| egui::Color32::from_rgb(value, 40, 80)).collect(),
    )
}

fn disconnected_viewer() -> (egui::Context, DevicePanelState, DeviceUiState) {
    let ctx = egui::Context::default();
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let state = DeviceUiState {
        initialized: true,
        status: Status::disconnected("The VNC client isn't started. Or it is already closed"),
        ..Default::default()
    };
    (ctx, fixture_device(), state)
}

fn show_viewer(ctx: &egui::Context, state: &mut DeviceUiState, device: &DevicePanelState, events: Vec<egui::Event>) {
    let _ = ctx
        .run_ui(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
                ..Default::default()
            },
            |ui| {
                if state.source.is_none() {
                    state.update_texture(ui.ctx(), patterned_desktop());
                }
                state.show(ui, device, true);
            },
        )
        .discard_textures();
}

fn click_label(ctx: &egui::Context, state: &mut DeviceUiState, device: &DevicePanelState, label: &str) {
    let output = ctx
        .run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
                ..Default::default()
            },
            |ui| state.show(ui, device, true),
        )
        .discard_textures();
    let pos = text_center(&output, label);
    for pressed in [true, false] {
        show_viewer(ctx, state, device, click_events(pos, pressed));
    }
}

fn presented_size(state: &DeviceUiState) -> Option<[usize; 2]> {
    state.texture.as_ref().map(TextureHandle::resolution)
}

#[test]
fn undrawn_viewer_uploads_in_the_background_without_claiming_display() {
    use horizon_core::browser::manifest::device::Presentation;
    let ctx = egui::Context::default();
    let device = fixture_device();
    let image = ColorImage::filled([2, 2], egui::Color32::GREEN);
    let mut state = DeviceUiState {
        initialized: true,
        session: Some(Session::pending_frame(&image, &image, ViewOptions::default())),
        ..Default::default()
    };
    // A pass that never drew the viewer (off canvas, hidden) still uploads the
    // received frame: evidence advances without any presentation claim.
    state.begin_frame();
    state.finish_frame(&ctx);
    let observation = state.observation("panel".into(), &device, true, "agent");
    assert_eq!(observation.connection, Connection::Connected);
    assert_eq!(observation.image.received_frame_sequence, 1);
    assert_eq!(observation.image.frame_sequence, 1);
    assert!(observation.image.image_received);
    assert!(!observation.image.image_displayed);
    let diagnostics = observation.diagnostics.unwrap();
    assert_eq!(diagnostics.presentation, Presentation::NotRendered);
    assert!(diagnostics.last_uploaded_age_millis.is_some());
    assert!(diagnostics.last_displayed_age_millis.is_none());
    assert!(state.texture.is_some());
    // A newer frame inside the upload interval waits; the host frame rate
    // never turns an undrawn stream into per-frame uploads. It schedules its
    // own wake, so a stream that goes static cannot strand it.
    let newer = ColorImage::filled([2, 2], egui::Color32::RED);
    state.session = Some(Session::pending_frame(&newer, &newer, ViewOptions::default()));
    let delays = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = std::sync::Arc::clone(&delays);
    ctx.set_request_repaint_callback(move |info| recorded.lock().unwrap().push(info.delay));
    state.begin_frame();
    state.finish_frame(&ctx);
    assert_eq!(
        state
            .observation("panel".into(), &device, true, "agent")
            .image
            .frame_sequence,
        1
    );
    let scheduled = delays.lock().unwrap().clone();
    assert!(
        scheduled
            .iter()
            .any(|delay| !delay.is_zero() && *delay <= BACKGROUND_UPLOAD_INTERVAL),
        "a waiting frame must schedule the background upload: {scheduled:?}"
    );
    state.image.last_uploaded = std::time::Instant::now().checked_sub(BACKGROUND_UPLOAD_INTERVAL);
    state.begin_frame();
    state.finish_frame(&ctx);
    assert_eq!(
        state
            .observation("panel".into(), &device, true, "agent")
            .image
            .frame_sequence,
        2
    );
    // Drawing the viewer presents what was already uploaded.
    let _ = ctx
        .run_ui(egui::RawInput::default(), |ui| state.show(ui, &device, true))
        .discard_textures();
    assert_eq!(presented_size(&state), Some([2, 2]));
    state.begin_frame();
    let observation = state.observation("panel".into(), &device, true, "agent");
    assert_eq!(observation.image.frame_sequence, 2);
    assert!(observation.image.image_received);
    assert!(observation.image.image_displayed);
}

#[test]
fn narrow_frame_exceeding_gpu_limit_is_rejected_before_texture_upload() {
    let mut state = DeviceUiState::default();
    state.controls.options.max_width = 8192;
    state.controls.options.max_height = 8192;
    let ctx = egui::Context::default();
    let output = ctx.run_ui(
        egui::RawInput {
            max_texture_side: Some(2048),
            ..Default::default()
        },
        |ui| {
            state.update_texture(ui.ctx(), egui::ColorImage::filled([2049, 1], egui::Color32::BLACK));
        },
    );
    let _ = output.discard_textures();
    assert!(state.texture.is_none());
    assert!(matches!(state.status, Status::Disconnected { .. }));
    assert_eq!(state.image.sequence, 0, "rejected images are not uploaded frames");
    assert!(state.image.last_uploaded.is_none());
}

#[test]
fn image_limits_and_viewport_apply_without_a_live_session() {
    let (ctx, device, mut state) = disconnected_viewer();
    show_viewer(&ctx, &mut state, &device, Vec::new());
    assert_eq!(presented_size(&state), Some([8, 4]));
    assert_eq!(state.image.sequence, 1);

    state.controls.options.max_width = 4;
    state.controls.options.max_height = 4;
    state.presented_options = None;
    show_viewer(&ctx, &mut state, &device, Vec::new());
    assert_eq!(presented_size(&state), Some([4, 2]));
    assert_eq!(
        state.image.sequence, 1,
        "local presentation is not a new received frame"
    );

    state.controls.options.max_width = 2048;
    state.controls.options.max_height = 2048;
    state.controls.options.viewport = Some(appctl_vnc::Region {
        x: 4,
        y: 0,
        width: 4,
        height: 4,
    });
    state.presented_options = None;
    show_viewer(&ctx, &mut state, &device, Vec::new());
    assert_eq!(presented_size(&state), Some([4, 4]));
}

#[test]
fn desktop_shrink_lets_controls_clear_the_stale_viewport_draft() {
    let (ctx, device, mut state) = disconnected_viewer();
    let crop = appctl_vnc::Region {
        x: 4,
        y: 0,
        width: 4,
        height: 4,
    };
    state.controls.options.viewport = Some(crop);
    state.controls.draft = Some(crop);
    show_viewer(&ctx, &mut state, &device, Vec::new());
    click_label(&ctx, &mut state, &device, "View controls");
    let _ = ctx
        .run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
                ..Default::default()
            },
            |ui| {
                state.update_texture(ui.ctx(), ColorImage::filled([4, 2], egui::Color32::WHITE));
                state.show(ui, &device, true);
            },
        )
        .discard_textures();
    assert!(state.controls.options.viewport.is_none());
    assert_eq!(
        state.controls.draft.map(|draft| [draft.width, draft.height]),
        Some([4, 2])
    );
}

#[test]
fn zoom_and_whole_desktop_clicks_work_without_a_session() {
    let (ctx, device, mut state) = disconnected_viewer();
    state.controls.options.viewport = Some(appctl_vnc::Region {
        x: 4,
        y: 0,
        width: 4,
        height: 4,
    });
    show_viewer(&ctx, &mut state, &device, Vec::new());
    assert_eq!(presented_size(&state), Some([4, 4]));
    // The dropdown opens on its current selection, then picks a stop.
    click_label(&ctx, &mut state, &device, "Fit");
    click_label(&ctx, &mut state, &device, "100%");
    assert_eq!(state.controls.zoom, Some(PanelZoom::ONE));
    click_label(&ctx, &mut state, &device, "100%");
    click_label(&ctx, &mut state, &device, "Fit");
    assert_eq!(state.controls.zoom, None);
    click_label(&ctx, &mut state, &device, "View controls");
    click_label(&ctx, &mut state, &device, "Whole desktop");
    assert!(state.controls.options.viewport.is_none());
    assert_eq!(presented_size(&state), Some([8, 4]));
}

#[test]
fn a_pinch_over_the_image_zooms_the_panel_and_leaves_the_desktop_alone() {
    let (ctx, device, mut state) = disconnected_viewer();
    show_viewer(&ctx, &mut state, &device, Vec::new());
    let presented = presented_size(&state);
    // Hover the fitted image, then pinch over it.
    show_viewer(
        &ctx,
        &mut state,
        &device,
        vec![egui::Event::PointerMoved(egui::pos2(600.0, 500.0))],
    );
    show_viewer(
        &ctx,
        &mut state,
        &device,
        vec![
            egui::Event::PointerMoved(egui::pos2(600.0, 500.0)),
            egui::Event::Zoom(0.5),
        ],
    );
    let first = state.controls.zoom.expect("the pinch selects an explicit scale");
    show_viewer(
        &ctx,
        &mut state,
        &device,
        vec![
            egui::Event::PointerMoved(egui::pos2(600.0, 500.0)),
            egui::Event::Zoom(0.5),
        ],
    );
    let second = state.controls.zoom.expect("the gesture keeps an explicit scale");
    assert!(
        second.factor() < first.factor(),
        "each pinch out shrinks further: {first:?} then {second:?}"
    );
    assert_eq!(presented_size(&state), presented, "zoom never resamples the desktop");
    assert_eq!(state.image.sequence, 1, "local zoom is not a received frame");
}

#[test]
fn apply_viewport_and_reconnect_keep_the_last_desktop() {
    let (ctx, device, mut state) = disconnected_viewer();
    show_viewer(&ctx, &mut state, &device, Vec::new());
    click_label(&ctx, &mut state, &device, "View controls");
    state.controls.draft = Some(appctl_vnc::Region {
        x: 0,
        y: 0,
        width: 2,
        height: 2,
    });
    click_label(&ctx, &mut state, &device, "Apply viewport");
    assert_eq!(
        state
            .controls
            .options
            .viewport
            .map(|viewport| [viewport.width, viewport.height]),
        Some([2, 2])
    );
    assert_eq!(presented_size(&state), Some([2, 2]));
    click_label(&ctx, &mut state, &device, "Reconnect");
    assert!(matches!(state.status, Status::Connecting));
    assert_eq!(presented_size(&state), Some([2, 2]));
    assert_eq!(state.image.sequence, 0);
    assert!(!state.image.received);
    let evidence = state.observation("panel".into(), &device, true, "agent");
    assert!(!evidence.image.image_received);
    assert!(!evidence.image.image_displayed);
    assert_eq!(evidence.image.frame_sequence, 0);
    assert_eq!(evidence.image.received_frame_sequence, 0);
}

#[test]
fn reconnect_does_not_report_a_retained_texture_as_live_evidence() {
    let (ctx, device, mut state) = disconnected_viewer();
    show_viewer(&ctx, &mut state, &device, Vec::new());
    assert!(state.image.received);
    assert_eq!(state.image.sequence, 1);
    click_label(&ctx, &mut state, &device, "Reconnect");
    let _worker = state.session.take();
    state.status = Status::Connected;
    let _ = ctx
        .run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
                ..Default::default()
            },
            |ui| state.show(ui, &device, true),
        )
        .discard_textures();
    assert_eq!(presented_size(&state), Some([8, 4]));
    assert!(!state.image.displayed);
    state.begin_frame();
    let evidence = state.observation("panel".into(), &device, true, "agent");
    assert!(!evidence.image.image_received);
    assert!(!evidence.image.image_displayed);
    assert_eq!(evidence.image.frame_sequence, 0);
    assert_eq!(evidence.image.received_frame_sequence, 0);
}

#[test]
fn fps_only_change_does_not_resample_the_retained_desktop() {
    let (ctx, device, mut state) = disconnected_viewer();
    show_viewer(&ctx, &mut state, &device, Vec::new());
    let presented = state.presented_options;
    assert!(presented.is_some());
    let previous = state.controls.options;
    state.controls.options.max_fps = 1;
    assert!(!state.apply_view_options(previous));
    assert_eq!(state.presented_options, presented);
    show_viewer(&ctx, &mut state, &device, Vec::new());
    assert_eq!(state.presented_options, presented);
    assert_eq!(presented_size(&state), Some([8, 4]));
    assert_eq!(state.image.sequence, 1);
}

#[test]
fn discarded_stale_worker_frame_represents_the_latest_desktop() {
    let (ctx, device, mut state) = disconnected_viewer();
    show_viewer(&ctx, &mut state, &device, Vec::new());
    assert_eq!(state.image.sequence, 1);
    let latest = ColorImage::filled([8, 4], egui::Color32::RED);
    let queued = ColorImage::filled([2, 2], egui::Color32::GREEN);
    state.session = Some(Session::pending_frame(
        &latest,
        &queued,
        ViewOptions {
            viewport: Some(appctl_vnc::Region {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            }),
            ..Default::default()
        },
    ));
    show_viewer(&ctx, &mut state, &device, Vec::new());
    assert_eq!(
        state.source.as_ref().map(|source| source[(0, 0)]),
        Some(egui::Color32::RED)
    );
    assert_eq!(presented_size(&state), Some([8, 4]));
    assert!(state.image.received);
    assert_eq!(state.image.sequence, 2);
    assert!(matches!(state.status, Status::Connected));
}

#[test]
fn worker_frame_with_a_different_fps_is_not_treated_as_stale() {
    let (ctx, device, mut state) = disconnected_viewer();
    show_viewer(&ctx, &mut state, &device, Vec::new());
    let latest = ColorImage::filled([8, 4], egui::Color32::RED);
    let cropped = ColorImage::filled([2, 2], egui::Color32::GREEN);
    let crop = ViewOptions {
        max_fps: 1,
        viewport: Some(appctl_vnc::Region {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        }),
        ..Default::default()
    };
    state.controls.options = ViewOptions {
        max_fps: 30,
        viewport: crop.viewport,
        ..Default::default()
    };
    state.session = Some(Session::pending_frame(&latest, &cropped, crop));
    show_viewer(&ctx, &mut state, &device, Vec::new());
    assert_ne!(
        state.source.as_ref().map(|source| source[(0, 0)]),
        Some(egui::Color32::RED),
        "matching crop must keep the local source instead of replacing it"
    );
    assert_eq!(presented_size(&state), Some([2, 2]));
    assert_eq!(state.image.sequence, 2);
}

#[test]
fn connected_texture_is_not_display_proof_when_image_is_clipped() {
    let ctx = egui::Context::default();
    let device = fixture_device();
    for zoom in [None, Some(PanelZoom::ONE)] {
        for (clip_height, expected) in [(20.0, false), (600.0, true)] {
            let mut state = DeviceUiState {
                initialized: true,
                status: Status::Connected,
                ..Default::default()
            };
            state.controls.zoom = zoom;
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                    ..Default::default()
                },
                |ui| {
                    state.update_texture(ui.ctx(), egui::ColorImage::filled([100, 100], egui::Color32::WHITE));
                    ui.set_clip_rect(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, clip_height),
                    ));
                    state.show(ui, &device, false);
                },
            );
            let _ = output.discard_textures();
            assert_eq!(state.image.displayed, expected, "zoom={zoom:?}, clip={clip_height}");
            state.begin_frame();
            assert_eq!(
                state
                    .observation("panel".into(), &device, true, "agent")
                    .image
                    .image_displayed,
                expected
            );
        }
    }
}

#[test]
fn diagnostics_distinguish_hidden_presentation_from_active_reception() {
    use horizon_core::browser::manifest::device::Presentation;
    let device = fixture_device();
    let image = ColorImage::filled([2, 2], egui::Color32::GREEN);
    let mut state = DeviceUiState {
        initialized: true,
        status: Status::Connected,
        session: Some(Session::pending_frame(&image, &image, ViewOptions::default())),
        ..Default::default()
    };
    // Hiding presentation never pauses background reception, including the immediate response.
    let observed = state.observation("panel".into(), &device, false, "agent");
    let diagnostics = observed.diagnostics.unwrap();
    assert_eq!(diagnostics.presentation, Presentation::Hidden);
    assert!(!diagnostics.sampling_paused);
    state.session.as_ref().unwrap().set_visible(false);
    let observed = state.observation("panel".into(), &device, true, "agent");
    let diagnostics = observed.diagnostics.unwrap();
    assert_eq!(diagnostics.presentation, Presentation::NotRendered);
    assert!(!diagnostics.sampling_paused);
    assert_eq!(diagnostics.decoded_frame_sequence, 1);
    assert!(diagnostics.last_decoded_age_millis.is_some());
    assert!(diagnostics.last_uploaded_age_millis.is_none());
    assert!(!observed.image.image_received && !observed.image.image_displayed);
    assert!(
        state
            .session
            .as_ref()
            .unwrap()
            .take_updates(egui::ViewportId::ROOT)
            .image
            .is_some()
    );
    state.previous_rendered = true;
    let observed = state.observation("panel".into(), &device, true, "agent");
    assert_eq!(observed.diagnostics.unwrap().presentation, Presentation::AwaitingFrame);
    let observed = state.observation("panel".into(), &device, false, "agent");
    assert_eq!(observed.diagnostics.unwrap().presentation, Presentation::Hidden);
}

#[test]
fn repainting_and_cropping_retained_pixels_preserve_upload_age() {
    let (ctx, device, mut state) = disconnected_viewer();
    state.status = Status::Connected;
    show_viewer(&ctx, &mut state, &device, Vec::new());
    assert!(state.image.last_uploaded.is_some());
    let uploaded = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(60))
        .unwrap();
    state.image.last_uploaded = Some(uploaded);
    let sequence = state.image.sequence;
    show_viewer(&ctx, &mut state, &device, Vec::new());
    let previous = state.controls.options;
    state.controls.options.max_width = 4;
    assert!(state.apply_view_options(previous));
    show_viewer(&ctx, &mut state, &device, Vec::new());
    state.begin_frame();
    let diagnostics = state
        .observation("panel".into(), &device, true, "agent")
        .diagnostics
        .unwrap();
    assert_eq!(state.image.last_uploaded, Some(uploaded));
    assert_eq!(state.image.sequence, sequence);
    assert!(diagnostics.last_uploaded_age_millis.unwrap() >= 60_000);
    assert!(diagnostics.last_displayed_age_millis.unwrap() < diagnostics.last_uploaded_age_millis.unwrap());
    state.reconnect(&ctx, &device);
    assert!(state.texture.is_some());
    assert!(state.image.last_uploaded.is_none());
    assert_eq!(state.image.sequence, 0);
}

#[test]
fn connection_details_show_supplied_and_observed_values_separately() {
    use horizon_core::browser::manifest::device::DeviceIdentity;
    let ctx = egui::Context::default();
    let mut device = fixture_device();
    device.identity = Some(DeviceIdentity {
        machine_name: Some("Lab workstation".into()),
        hostname: Some("lab-host".into()),
        tailscale_name: Some("lab-host.example.ts.net".into()),
        ip_addresses: vec!["192.0.2.10".parse().unwrap()],
    });
    let mut state = DeviceUiState {
        initialized: true,
        status: Status::Connected,
        server: DeviceServerDetails {
            name: Some("Fixture desktop".into()),
            desktop_size: Some([640, 360]),
            native_session: None,
        },
        ..Default::default()
    };
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    click_label(&ctx, &mut state, &device, "Connection details");
    let output = ctx
        .run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
                ..Default::default()
            },
            |ui| state.show(ui, &device, true),
        )
        .discard_textures();
    for label in [
        "Lab workstation",
        "Supplied by session creator",
        "lab-host",
        "lab-host.example.ts.net",
        "192.0.2.10",
        "Local endpoint",
        "127.0.0.1:5900",
        "Server-reported",
        "Fixture desktop",
        "640 × 360",
    ] {
        text_center(&output, label);
    }
    state.status = Status::disconnected("fixture ended");
    let observation = state.observation("fixture".into(), &device, true, "actor");
    assert_eq!(observation.server.name.as_deref(), Some("Fixture desktop"));
    assert_eq!(observation.connection, Connection::Disconnected);
    assert_eq!(
        observation.diagnostics.as_ref().unwrap().presentation,
        horizon_core::browser::manifest::device::Presentation::Disconnected
    );
    let generation = observation.diagnostics.unwrap().connection_generation;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    device.target = horizon_core::DeviceViewTarget::parse(&listener.local_addr().unwrap().to_string()).unwrap();
    state.reconnect(&ctx, &device);
    let observation = state.observation("fixture".into(), &device, true, "actor");
    assert_eq!(observation.server, DeviceServerDetails::default());
    assert_eq!(observation.identity, device.identity);
    let diagnostics = observation.diagnostics.unwrap();
    assert_eq!(diagnostics.connection_generation, generation + 1);
    assert_eq!(diagnostics.last_uploaded_age_millis, None);
    assert_eq!(observation.image.frame_sequence, 0);
    assert!(!observation.image.image_displayed);
}

/// ssh has no `known_hosts` entry for this host: the refusal a person resolves.
fn untrusted_host_status() -> Status {
    use appctl_vnc::{HostKeyFailure, HostKeyRefusal, ObservedHostKey};
    Status::Disconnected {
        message: "early end of stream; ssh: No ED25519 host key is known for [lab]:2222".into(),
        host_key: Some(HostKeyFailure {
            refusal: HostKeyRefusal::NotTrusted,
            host: "lab".into(),
            port: Some(2222),
            observed: Some(ObservedHostKey {
                key_type: "ssh-ed25519".into(),
                sha256: "SHA256:ZCf2G4oj6NBiKuZG8dQbSNWd7S0CvUOHYAOPJf5m6o8".into(),
            }),
            unobserved: None,
            resolved: None,
        }),
    }
}

#[test]
fn an_untrusted_ssh_host_is_a_typed_refusal_with_the_key_a_person_compares() {
    use horizon_core::browser::manifest::device::{ConnectionFailureCode, ObservedSshHostKey};

    let device = fixture_device();
    let mut state = DeviceUiState {
        initialized: true,
        status: untrusted_host_status(),
        ..Default::default()
    };
    let observation = state.observation("panel".into(), &device, true, "agent");
    assert_eq!(observation.connection, Connection::Disconnected);
    assert!(
        observation
            .connection_error
            .as_deref()
            .is_some_and(|error| error.contains("No ED25519 host key is known")),
        "the person still reads ssh's own lines"
    );
    let failure = observation.connection_failure.expect("a typed refusal");
    assert_eq!(failure.code, ConnectionFailureCode::HostNotTrusted);
    let host_key = failure.ssh_host_key.expect("the host whose key was refused");
    assert_eq!(host_key.host, "lab");
    assert_eq!(host_key.port, Some(2222));
    assert_eq!(
        host_key.observed,
        Some(ObservedSshHostKey {
            key_type: "ssh-ed25519".into(),
            sha256: "SHA256:ZCf2G4oj6NBiKuZG8dQbSNWd7S0CvUOHYAOPJf5m6o8".into()
        }),
        "the fingerprint is what a person compares out of band"
    );
    assert!(failure.action.contains("standard ssh tooling"), "{}", failure.action);
    assert!(
        failure.action.contains("out of band"),
        "observing a key is not verifying it: {}",
        failure.action
    );
}

/// ssh's configuration sends the connection through a jump host, so Horizon
/// reports the refusal without a fingerprint and says why.
#[test]
fn a_refusal_without_an_observable_key_says_why_it_has_none() {
    use appctl_vnc::UnobservedReason;

    let device = fixture_device();
    let mut status = untrusted_host_status();
    let Status::Disconnected { host_key, .. } = &mut status else {
        panic!("a disconnected status");
    };
    let Some(host_key) = host_key else {
        panic!("a typed refusal");
    };
    host_key.observed = None;
    host_key.unobserved = Some(UnobservedReason::Proxy);

    let mut state = DeviceUiState {
        initialized: true,
        status,
        ..Default::default()
    };
    let observation = state.observation("panel".into(), &device, true, "agent");
    let failure = observation.connection_failure.expect("a typed refusal");
    let host_key = failure.ssh_host_key.expect("the host whose key was refused");
    assert_eq!(host_key.observed, None, "nothing was observed through a jump host");
    assert!(
        failure.action.contains("proxy jump or a proxy command"),
        "the action says why there is no fingerprint: {}",
        failure.action
    );
}

#[test]
fn a_refusal_that_horizon_cannot_type_stays_untyped() {
    let device = fixture_device();
    let mut state = DeviceUiState {
        initialized: true,
        status: Status::disconnected("ssh: connect to host lab port 22: Connection refused"),
        ..Default::default()
    };
    let observation = state.observation("panel".into(), &device, true, "agent");
    assert_eq!(observation.connection, Connection::Disconnected);
    assert!(observation.connection_failure.is_none());
}

pub(super) fn native_metadata() -> horizon_core::browser::manifest::device::NativeSessionMetadata {
    use horizon_core::browser::manifest::device::NativeSessionMetadata;
    NativeSessionMetadata {
        session_id: "synthetic-session".into(),
        run_id: Some("synthetic-run".into()),
        model: "iPhone synthetic".into(),
        os: "iOS 18.6".into(),
        form: "phone".into(),
        provider: "BrowserStack".into(),
        lane: 2,
        lanes: 2,
        app: "com.example.app".into(),
        build_sha256: "a".repeat(64),
        recipe: Some("checkout".into()),
        step: Some("open".into()),
        recipes: Vec::new(),
    }
}

#[test]
fn native_caption_matches_inspection_without_paint_and_survives_disconnect() {
    use horizon_core::browser::manifest::device::NativeRecipeResult;
    let ctx = Context::default();
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let device = fixture_device();
    let mut state = ready_viewer();
    state.absorb_updates(&ctx);
    let mut native = native_metadata();
    let session = state.session.as_ref().unwrap();
    assert!(session.native_text_for_test(&native.wire_text().unwrap()));
    assert!(session.pending_in_background(egui::ViewportId::ROOT));
    let observation = state.observation("fixture".into(), &device, false, "actor");
    assert_eq!(observation.server.native_session.as_ref(), Some(&native));
    assert_eq!(observation.image.received_frame_sequence, 1);
    let output = ctx
        .run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
                ..Default::default()
            },
            |ui| state.show(ui, &device, true),
        )
        .discard_textures();
    for text in [
        "iPhone synthetic · iOS 18.6 · phone",
        "BrowserStack · lane 2 of 2",
        "com.example.app · aaaaaaaaaaaa",
        "checkout · open",
    ] {
        text_center(&output, text);
    }
    native.step = None;
    native.recipes.push(NativeRecipeResult {
        recipe: "checkout".into(),
        passed: false,
        blocked: false,
    });
    assert!(
        state
            .session
            .as_ref()
            .unwrap()
            .native_text_for_test(&native.wire_text().unwrap())
    );
    state.absorb_updates(&ctx);
    state.session = None;
    state.status = Status::disconnected("fixture ended");
    let observed = state.observation("fixture".into(), &device, true, "actor");
    assert_eq!(observed.server.native_session.as_ref(), Some(&native));
    let output = ctx
        .run_ui(egui::RawInput::default(), |ui| state.show(ui, &device, true))
        .discard_textures();
    text_center(&output, "checkout: FAIL");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut device = device;
    device.target = horizon_core::DeviceViewTarget::parse(&listener.local_addr().unwrap().to_string()).unwrap();
    state.reconnect(&ctx, &device);
    assert!(
        state
            .observation("fixture".into(), &device, true, "actor")
            .server
            .native_session
            .is_none()
    );
}

#[test]
fn ordinary_or_invalid_clipboard_text_cannot_replace_native_metadata() {
    let device = fixture_device();
    let mut state = ready_viewer();
    let native = native_metadata();
    let session = state.session.as_ref().unwrap();
    assert!(session.native_text_for_test(&native.wire_text().unwrap()));
    for text in [
        "ordinary clipboard",
        "horizon-native-session-v1:{}",
        "horizon-native-session-v2:{}",
    ] {
        assert!(!session.native_text_for_test(text));
    }
    assert_eq!(
        state
            .observation("fixture".into(), &device, true, "actor")
            .server
            .native_session,
        Some(native)
    );
}

#[test]
fn attached_fixture_exposes_frames_off_thread_and_detaches_on_disconnect_and_drop() {
    let device = fixture_device();
    assert!(!device.bridge().is_live());
    assert!(device.bridge().latest_frame().is_none());

    let image = ColorImage::filled([3, 2], egui::Color32::from_rgba_unmultiplied(12, 34, 56, 255));
    let mut state = DeviceUiState {
        initialized: true,
        status: Status::Connected,
        ..Default::default()
    };
    state.attach_session(&device, Session::pending_frame(&image, &image, ViewOptions::default()));

    // Read the frame from a separate worker thread through DeviceSessionBridge.
    let bridge = Arc::clone(device.bridge());
    let (live, first, second) =
        std::thread::spawn(move || (bridge.is_live(), bridge.latest_frame(), bridge.latest_frame()))
            .join()
            .expect("worker thread");
    assert!(live);
    let first = first.expect("first frame");
    let second = second.expect("second frame");
    assert_eq!((first.width, first.height), (3, 2));
    assert_eq!(first.rgba.len(), 3 * 2 * 4);
    assert_eq!(&first.rgba[..4], &[12, 34, 56, 255]);
    assert_eq!(first.seq, 1);
    assert_eq!(second.seq, 1, "unchanged Arc<Frame> keeps the same sequence");

    // Disconnecting detaches the live source immediately.
    state.disconnect();
    assert!(!device.bridge().is_live());
    assert!(device.bridge().latest_frame().is_none());

    // Re-attaching a fresh session exposes frames again and Drop detaches cleanly.
    state.attach_session(&device, Session::pending_frame(&image, &image, ViewOptions::default()));
    assert!(device.bridge().is_live());
    assert!(device.bridge().latest_frame().is_some());
    drop(state);
    assert!(!device.bridge().is_live());
    assert!(device.bridge().latest_frame().is_none());
}

#[test]
fn widget_applies_and_restores_sync_demanded_fps_without_changing_saved_option() {
    let ctx = egui::Context::default();
    let device = fixture_device();
    let image = ColorImage::filled([4, 4], egui::Color32::GREEN);
    let mut state = DeviceUiState {
        initialized: true,
        status: Status::Connected,
        ..Default::default()
    };
    state.attach_session(&device, Session::pending_frame(&image, &image, ViewOptions::default()));
    assert_eq!(state.controls.options.max_fps, 20);
    assert_eq!(state.session.as_ref().expect("session").applied_options().max_fps, 20);

    // Watcher asks for 30 fps while the panel is not drawn (finish_frame path).
    device.bridge().set_sync_demanded_fps(30);
    state.begin_frame();
    state.finish_frame(&ctx);
    assert_eq!(state.session.as_ref().expect("session").applied_options().max_fps, 30);
    assert_eq!(
        state.controls.options.max_fps, 20,
        "raised rate must not overwrite the user's saved option"
    );

    // Lowering the user's own option while watched keeps the higher demanded rate.
    let previous = state.controls.options;
    state.controls.options.max_fps = 10;
    assert!(!state.apply_view_options(previous));
    assert_eq!(state.session.as_ref().expect("session").applied_options().max_fps, 30);
    assert_eq!(state.controls.options.max_fps, 10);

    // Demand above 30 clamps to the VNC crate limit of 30 (headless tick path).
    device.bridge().set_sync_demanded_fps(60);
    state.sync_demanded_source_rate();
    assert_eq!(state.session.as_ref().expect("session").applied_options().max_fps, 30);
    assert_eq!(state.controls.options.max_fps, 10);

    // When no watcher remains, the session restores the user's own option.
    device.bridge().set_sync_demanded_fps(0);
    state.begin_frame();
    state.finish_frame(&ctx);
    assert_eq!(state.session.as_ref().expect("session").applied_options().max_fps, 10);
    assert_eq!(state.controls.options.max_fps, 10);
}

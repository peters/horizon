use egui::{Rect, pos2};
use horizon_core::browser::{NestedScrollbar, PageScrollState};

use super::{BrowserUiState, apply_zoom_gesture, nested_scrollbar_geometry, thumb_fill, vertical_scrollbar_geometry};

fn scroll_state(scroll_y: f32) -> PageScrollState {
    PageScrollState {
        scroll_x: 0.0,
        scroll_y,
        viewport_width: 1164.0,
        viewport_height: 608.0,
        client_width: 1152.0,
        client_height: 608.0,
        content_width: 1152.0,
        content_height: 3000.0,
    }
}

#[test]
fn page_scrollbar_overlay_tracks_native_gutter_and_scroll_position() {
    let image = Rect::from_min_max(pos2(0.0, 0.0), pos2(1164.0, 608.0));
    let Some((track, top_thumb)) = vertical_scrollbar_geometry(image, scroll_state(0.0)) else {
        panic!("scrollable page should have overlay geometry");
    };
    let Some((_, middle_thumb)) = vertical_scrollbar_geometry(image, scroll_state(1_196.0)) else {
        panic!("scrolled page should have overlay geometry");
    };

    assert!((track.width() - 12.0).abs() < f32::EPSILON);
    assert!((top_thumb.top() - image.top()).abs() < f32::EPSILON);
    assert!(middle_thumb.top() > top_thumb.top());
    assert!((top_thumb.height() - 123.2).abs() < 0.1);
}

#[test]
fn nested_scrollbar_maps_its_css_gutter_onto_a_scaled_frame() {
    let image = Rect::from_min_max(pos2(100.0, 50.0), pos2(100.0 + 582.0, 50.0 + 304.0));
    let bar = NestedScrollbar {
        track_x: 1_152.0,
        track_y: 56.0,
        track_width: 12.0,
        track_height: 552.0,
        visible_top: 100.0,
        visible_bottom: 608.0,
        scroll_top: 0.0,
        scroll_height: 5_520.0,
    };
    let Some((track, thumb, visible)) = nested_scrollbar_geometry(image, scroll_state(0.0), bar) else {
        panic!("scrollable container should have overlay geometry");
    };
    assert!((track.left() - 676.0).abs() < 0.01);
    assert!((track.top() - 78.0).abs() < 0.01);
    assert!((track.width() - 6.0).abs() < 0.01);
    assert!((track.height() - 276.0).abs() < 0.01);
    assert!((thumb.top() - track.top()).abs() < 0.01);
    assert!((thumb.height() - 27.6).abs() < 0.01);
    assert!((visible.top() - 100.0).abs() < 0.01);
    assert!((visible.bottom() - track.bottom()).abs() < 0.01);
    assert!((visible.left() - track.left()).abs() < 0.01);

    let Some((_, bottom, _)) = nested_scrollbar_geometry(
        image,
        scroll_state(0.0),
        NestedScrollbar {
            scroll_top: 4_968.0,
            ..bar
        },
    ) else {
        panic!("scrolled container should keep overlay geometry");
    };
    assert!((bottom.bottom() - track.bottom()).abs() < 0.01);
}

#[test]
fn thumb_fill_keeps_a_visible_thumb_in_narrow_gutters() {
    let wide = thumb_fill(Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(12.0, 80.0)));
    assert!((wide.width() - 8.0).abs() < 0.01);
    assert!((wide.height() - 76.0).abs() < 0.01);

    let narrow = thumb_fill(Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(3.0, 6.0)));
    assert!((narrow.width() - 1.5).abs() < 0.01);
    assert!((narrow.height() - 3.0).abs() < 0.01);
}

fn zoom_menu() -> horizon_core::browser::NativeSelectPopup {
    use horizon_core::browser::{BrowserBounds, NativeSelectOption, NativeSelectPopup};
    NativeSelectPopup {
        css_path: "#menu".into(),
        name: "menu".into(),
        selected_index: 0,
        bounds: BrowserBounds {
            x: 20.0,
            y: 40.0,
            width: 80.0,
            height: 22.0,
        },
        options: (0..10)
            .map(|index| NativeSelectOption {
                index,
                value: index.to_string(),
                label: format!("Item {index}"),
                group: None,
                disabled: false,
                selected: index == 0,
            })
            .collect(),
    }
}

#[test]
fn native_select_zoom_uses_current_menu_bounds_and_keeps_its_first_owner() {
    for fullscreen in [false, true] {
        for fixed in [false, true] {
            for native in [false, true] {
                for starts_inside in [false, true] {
                    let event = if native {
                        egui::Event::Zoom(1.25)
                    } else {
                        egui::Event::MouseWheel {
                            source: egui::MouseWheelSource::Unknown,
                            unit: egui::MouseWheelUnit::Line,
                            delta: egui::vec2(0.0, 4.0),
                            phase: egui::TouchPhase::Move,
                            modifiers: egui::Modifiers::CTRL,
                        }
                    };
                    check_select_zoom(fullscreen, fixed, &event, starts_inside);
                }
            }
        }
    }
}

fn check_select_zoom(fullscreen: bool, fixed: bool, event: &egui::Event, starts_inside: bool) {
    use super::super::select_popup;
    use crate::{panel_zoom, test_egui::DiscardTextures};
    use egui::{Ui, vec2};
    use horizon_core::browser::BrowserPanelState;
    let native = matches!(event, egui::Event::Zoom(_));
    let popup = zoom_menu();
    let ctx = egui::Context::default();
    let browser = if fixed {
        BrowserPanelState::inert_remote("target", "provider")
    } else {
        BrowserPanelState::inert()
    };
    let mut state = BrowserUiState::default();
    let panel = egui::Id::unique("browser-panel");
    let mut open = None;
    select_popup::sync_ui_state(&mut open, Some(&popup));
    for index in 0..5 {
        let active = index >= 3;
        // Chrome grows in the gesture's first frame. The old menu did not
        // cover y=360; the current layout does. Then the pointer crosses it.
        let header = if active { 90.0 } else { 0.0 };
        let inside = if index == 4 { !starts_inside } else { starts_inside };
        let pointer = pos2(if inside { 80.0 } else { 340.0 }, 360.0);
        let mut events = vec![egui::Event::PointerMoved(pointer)];
        if active {
            events.push(event.clone());
        }
        let _ = ctx
            .run_ui(
                egui::RawInput {
                    time: Some(1.0 + f64::from(index) * 0.02),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let layer = if fullscreen { ui.layer_id().id } else { panel };
                    if active {
                        panel_zoom::gesture_owner(ui.ctx(), Some(panel_zoom::content_owner(layer, true)));
                    }
                    let mut draw = |ui: &mut Ui| {
                        ui.set_min_size(vec2(400.0, 500.0));
                        let menu = select_popup::show(
                            ui,
                            &browser,
                            Rect::from_min_size(pos2(0.0, header), vec2(400.0, 400.0)),
                            [400.0, 400.0],
                            &popup,
                            open.as_mut().expect("open menu"),
                        )
                        .expect("menu is rendered");
                        if !active {
                            return;
                        }
                        let hit = menu.contains(panel_zoom::local_pointer(ui).expect("pointer"));
                        assert_eq!(hit, inside);
                        let canvas = fixed && native && !fullscreen;
                        let dismiss = super::resolve_zoom_owner(ui, &browser, Some(menu.menu), fullscreen);
                        assert_eq!(dismiss, index == 3 && !starts_inside);
                        assert_eq!(panel_zoom::owns_gesture(ui), !starts_inside && !canvas);
                        let deferred = panel_zoom::take_deferred_canvas_zoom(ui.ctx());
                        assert_eq!(deferred.is_some(), index == 3 && !starts_inside && canvas);
                        if let Some(zoom) = deferred {
                            assert_eq!(zoom.anchor, pointer);
                            assert!((zoom.delta - 1.25).abs() < 0.001);
                        }
                        assert!(panel_zoom::take_deferred_canvas_zoom(ui.ctx()).is_none());
                        super::apply_zoom_gesture(ui, &browser, &mut state, panel_zoom::owns_gesture(ui));
                    };
                    if fullscreen {
                        draw(ui);
                    } else {
                        egui::Area::new(panel)
                            .fixed_pos(egui::Pos2::ZERO)
                            .constrain(false)
                            .order(egui::Order::Middle)
                            .show(ui.ctx(), draw);
                    }
                },
            )
            .discard_textures();
    }
    assert_eq!(state.zoom.requested_percent() > 100, !fixed && !starts_inside);
}

#[test]
fn ui_zoom_percentages_keep_zoomed_viewports_within_texture_and_pixel_bounds() {
    use super::{MAX_FRAME_PIXELS, MIN_STABLE_VIEWPORT_SIDE, effective_zoom_percent_for_ui};
    use horizon_core::browser::zoomed_viewport;

    let limit = 8192;
    assert_eq!(effective_zoom_percent_for_ui((800, 600), 400, limit), 400);
    assert_eq!(zoomed_viewport([800, 600], 400), [200, 150]);
    assert_eq!(effective_zoom_percent_for_ui((800, 600), 50, limit), 50);
    assert_eq!(zoomed_viewport([800, 600], 50), [1600, 1200]);

    for host in [(254, 2041), (2041, 254), (960, 540), (3000, 2000), (420, 100)] {
        for requested in [25, 100, 400] {
            for side_limit in [2048_usize, 4096, 8192, 16_384] {
                let effective = effective_zoom_percent_for_ui(host, requested, side_limit);
                let [width, height] = zoomed_viewport([host.0, host.1], effective);
                assert!(width >= MIN_STABLE_VIEWPORT_SIDE && height >= MIN_STABLE_VIEWPORT_SIDE);
                let max_side = u32::try_from(side_limit).expect("small texture limit").min(8000);
                assert!(width <= max_side && height <= max_side);
                assert!(
                    u64::from(width) * u64::from(height) <= u64::from(MAX_FRAME_PIXELS),
                    "{host:?} at {requested}% (effective {effective}%) with side limit {side_limit} produced {width}x{height}"
                );
            }
        }
    }
    assert_eq!(
        effective_zoom_percent_for_ui((960, 540), 25, 16_384),
        25,
        "a viewport exactly at the 3840x2160 budget keeps 25%"
    );
}

#[test]
fn remote_host_viewports_stay_within_the_host_resize_contract() {
    use crate::test_egui::DiscardTextures;
    use horizon_core::browser::{BrowserConfig, BrowserPanelState, RemoteHostBackend};

    let backend = RemoteHostBackend::new("browser-vm", Some("work".to_string())).expect("host backend");
    let mut remote_host = BrowserPanelState::start_remote_host("zoom-host", &BrowserConfig::default(), None, &backend);
    let (min_axis, max_axis) = remote_host.requested_viewport((0, u32::MAX));
    assert_eq!((min_axis, max_axis), (320, 8_000));
    let ctx = egui::Context::default();
    let _ = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            for available in [
                egui::vec2(800.0, 600.0),
                egui::vec2(240.0, 180.0),
                egui::vec2(3600.0, 1200.0),
            ] {
                let mut state = BrowserUiState::default();
                let viewport = super::sync_viewport_size(ui, &remote_host, &mut state, available);
                assert!(
                    (min_axis..=max_axis).contains(&viewport.0) && (min_axis..=max_axis).contains(&viewport.1),
                    "{available:?} produced out-of-range host viewport {viewport:?}"
                );
            }
        })
        .discard_textures();
    remote_host.stop();
}

#[test]
fn mcp_browser_zoom_syncs_into_panel_state_without_clobbering_in_flight_ui_gestures() {
    let mut state = BrowserUiState::default();
    assert_eq!(state.zoom.requested_percent(), 100);
    assert_eq!(state.zoom.effective_percent(), 100);

    // Agent sets browser_zoom(percent: 200) and then browser_zoom(percent: 500).
    assert!(state.zoom.sync_from_slot(200));
    assert_eq!(state.zoom.requested_percent(), 200);
    assert_eq!(state.zoom.effective_percent(), 200);
    assert!(!state.zoom.needs_send(), "MCP zoom must not echo SetZoom back");

    assert!(state.zoom.sync_from_slot(500));
    assert_eq!(state.zoom.requested_percent(), 500);
    assert_eq!(state.zoom.effective_percent(), 500);
    assert!(!state.zoom.is_ui_owned());

    // Agent resets zoom via browser_zoom(reset: true).
    assert!(state.zoom.sync_from_slot(100));
    assert_eq!(state.zoom.requested_percent(), 100);

    // Multi-frame UI gesture sends 120% then 140%; acknowledgement of 120%
    // must not snap requested_percent back to 120%.
    assert!(state.zoom.select_ui(120));
    state.zoom.set_effective_percent(120);
    state.zoom.note_sent(120);
    assert!(state.zoom.select_ui(140));
    state.zoom.set_effective_percent(140);
    state.zoom.note_sent(140);

    assert!(!state.zoom.sync_from_slot(120));
    assert_eq!(state.zoom.requested_percent(), 140);
    assert!(!state.zoom.sync_from_slot(140));
    assert_eq!(state.zoom.requested_percent(), 140);

    // A subsequent external MCP browser_zoom(250) updates immediately.
    assert!(state.zoom.sync_from_slot(250));
    assert_eq!(state.zoom.requested_percent(), 250);
    assert_eq!(state.zoom.effective_percent(), 250);
}

#[test]
fn coalesced_and_round_trip_in_flight_zoom_queues_drain_cleanly() {
    // 1. Single 100 -> 110 while backend still reports 100 for one frame:
    //    must keep 110 without snapping back to 100, then settle when 110 lands.
    let mut single = BrowserUiState::default();
    assert!(single.zoom.select_ui(110));
    single.zoom.set_effective_percent(110);
    single.zoom.note_sent(110);
    assert!(!single.zoom.sync_from_slot(100));
    assert_eq!(single.zoom.requested_percent(), 110);
    assert_eq!(single.zoom.effective_percent(), 110);
    assert!(!single.zoom.sync_from_slot(110));
    assert_eq!(single.zoom.requested_percent(), 110);

    // 2. Round-trip 100 -> 110 -> 100 where backend settles at 100 before UI reads:
    //    drains [110, 100], accepts a later MCP browser_zoom(110), and lets the
    //    user pick 100% again with needs_send() == true.
    let mut round_trip = BrowserUiState::default();
    assert!(round_trip.zoom.select_ui(110));
    round_trip.zoom.set_effective_percent(110);
    round_trip.zoom.note_sent(110);
    assert!(round_trip.zoom.select_ui(100));
    round_trip.zoom.set_effective_percent(100);
    round_trip.zoom.note_sent(100);

    assert!(!round_trip.zoom.sync_from_slot(100));
    assert_eq!(round_trip.zoom.requested_percent(), 100);

    assert!(round_trip.zoom.sync_from_slot(110));
    assert_eq!(round_trip.zoom.requested_percent(), 110);
    assert_eq!(round_trip.zoom.effective_percent(), 110);

    assert!(round_trip.zoom.select_ui(100));
    round_trip.zoom.set_effective_percent(100);
    assert!(round_trip.zoom.needs_send(), "picker selection 100% must send SetZoom");

    // 3. Coalesced 100 -> 150 -> 200 -> 150 where backend reports 150:
    //    rposition drains the whole [150, 200, 150] queue so a subsequent
    //    MCP browser_zoom(200) is adopted instead of mistaken for an old echo.
    let mut coalesced = BrowserUiState::default();
    for percent in [150, 200, 150] {
        assert!(coalesced.zoom.select_ui(percent));
        coalesced.zoom.set_effective_percent(percent);
        coalesced.zoom.note_sent(percent);
    }
    assert!(!coalesced.zoom.sync_from_slot(150));
    assert_eq!(coalesced.zoom.requested_percent(), 150);

    assert!(coalesced.zoom.sync_from_slot(200));
    assert_eq!(coalesced.zoom.requested_percent(), 200);
    assert_eq!(coalesced.zoom.effective_percent(), 200);
    assert!(coalesced.zoom.select_ui(150));
    coalesced.zoom.set_effective_percent(150);
    assert!(coalesced.zoom.needs_send());
}

#[test]
fn a_changed_effective_zoom_refreshes_the_idle_selector_then_settles() {
    use crate::test_egui::DiscardTextures;
    use std::time::Duration;

    let ctx = egui::Context::default();
    let browser = horizon_core::browser::BrowserPanelState::inert();
    let mut state = BrowserUiState::default();
    state.zoom.select_ui(25);
    let frame = |state: &mut BrowserUiState, available| {
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut selected = state.zoom.requested_percent();
            let displayed = state.zoom.effective_percent();
            crate::panel_zoom::dropdown_percent(ui, "idle_zoom", &mut selected, displayed, true);
            super::sync_viewport_size(ui, &browser, state, available);
        })
        .discard_textures()
    };
    let repaint_delay = |output: &egui::FullOutput| {
        output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .expect("root viewport output")
            .repaint_delay
    };
    let mut available = egui::vec2(800.0, 600.0);
    for next in [egui::vec2(3000.0, 2000.0), available] {
        for _ in 0..8 {
            let _ = frame(&mut state, available);
        }
        assert!(
            !repaint_delay(&frame(&mut state, available)).is_zero(),
            "unchanged layout should idle"
        );
        let previous = state.zoom.effective_percent();
        let changed = frame(&mut state, next);
        assert_ne!(state.zoom.effective_percent(), previous);
        assert_eq!(
            repaint_delay(&changed),
            Duration::ZERO,
            "the already-painted selector needs another frame"
        );

        let refreshed = frame(&mut state, next);
        let label = format!("{}%", state.zoom.effective_percent());
        assert!(
            refreshed.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::epaint::Shape::Text(text) if text.galley.text() == label)
            }),
            "the follow-up frame must paint the applied percentage"
        );
        available = next;
    }
    for _ in 0..8 {
        let _ = frame(&mut state, available);
    }
    assert!(
        !repaint_delay(&frame(&mut state, available)).is_zero(),
        "the final layout should idle"
    );
}

#[test]
fn oversized_bodies_letterbox_at_the_reported_zoom_limit() {
    use crate::test_egui::DiscardTextures;
    use egui::vec2;
    use horizon_core::browser::zoomed_viewport;

    let ctx = egui::Context::default();
    let browser = horizon_core::browser::BrowserPanelState::inert();
    for available in [vec2(12_000.0, 12_000.0), vec2(40_000.0, 120.0)] {
        let mut state = BrowserUiState::default();
        state.zoom.select_ui(400);
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                let host = super::sync_viewport_size(ui, &browser, &mut state, available);
                let [w, h] = zoomed_viewport([host.0, host.1], state.zoom.effective_percent());
                let frame = vec2(
                    f32::from(u16::try_from(w).expect("bounded frame")),
                    f32::from(u16::try_from(h).expect("bounded frame")),
                );
                let scale = super::frame_scale(available, frame, true);
                assert!(scale <= super::MAX_BROWSER_FRAME_SCALE);
                assert!(u64::from(w) * u64::from(h) <= u64::from(super::MAX_FRAME_PIXELS));
                assert!(frame.x * scale <= available.x && frame.y * scale <= available.y);
            })
            .discard_textures();
    }
    let mcp_max_scale = super::frame_scale(vec2(1000.0, 800.0), vec2(200.0, 160.0), true);
    assert!(
        (mcp_max_scale - 5.0).abs() < f32::EPSILON,
        "500% MCP zoom fills the body"
    );
    let fixed_scale = super::frame_scale(vec2(1000.0, 1000.0), vec2(100.0, 100.0), false);
    assert!((fixed_scale - 10.0).abs() < f32::EPSILON);
}

#[test]
fn fixed_browser_keeps_its_zoom_preference_during_gestures() {
    use crate::test_egui::DiscardTextures;
    let ctx = egui::Context::default();
    let remote = horizon_core::browser::BrowserPanelState::inert_remote("target", "provider");
    let mut state = BrowserUiState::default();
    state.zoom.select_ui(150);
    let _ = ctx
        .run_ui(
            egui::RawInput {
                events: vec![egui::Event::Zoom(1.25)],
                ..Default::default()
            },
            |ui| apply_zoom_gesture(ui, &remote, &mut state, true),
        )
        .discard_textures();
    assert_eq!(state.zoom.requested_percent(), 150);
}

#[test]
fn a_capped_selection_still_responds_to_the_first_gesture_back() {
    use crate::test_egui::DiscardTextures;
    let ctx = egui::Context::default();
    let gesture = |requested: u32, effective: u32, delta: f32| {
        let mut state = BrowserUiState::default();
        state.zoom.select_ui(requested);
        state.zoom.set_effective_percent(effective);
        let output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Zoom(delta)],
                ..Default::default()
            },
            |ui| apply_zoom_gesture(ui, &horizon_core::browser::BrowserPanelState::inert(), &mut state, true),
        );
        let _ = output.discard_textures();
        state.zoom.requested_percent()
    };
    assert_eq!(gesture(25, 85, 1.2), 102);
    assert_eq!(gesture(25, 85, 0.5), 25, "clamped at the range end");
    assert_eq!(gesture(400, 130, 0.5), 65);
    assert_eq!(gesture(400, 130, 1.5), 400, "clamped at the range end");
    assert_eq!(gesture(500, 500, 0.9), 450, "MCP 500% steps down smoothly");
    assert_eq!(gesture(500, 500, 1.2), 500, "MCP 500% does not snap down on zoom-in");
}

#[test]
fn a_zoom_gesture_rescales_and_asks_for_the_frame_that_sends_set_zoom() {
    use crate::test_egui::DiscardTextures;
    let ctx = egui::Context::default();
    let zoom_input = || egui::RawInput {
        events: vec![egui::Event::Zoom(1.25)],
        ..Default::default()
    };
    let mut state = BrowserUiState::default();
    let mut repaint_requested = false;
    let output = ctx.run_ui(zoom_input(), |ui| {
        apply_zoom_gesture(ui, &horizon_core::browser::BrowserPanelState::inert(), &mut state, true);
        repaint_requested = ui.ctx().has_requested_repaint();
    });
    let _ = output.discard_textures();
    assert_eq!(state.zoom.requested_percent(), 125);
    assert!(repaint_requested, "a static page needs the follow-up frame");

    let mut untouched = BrowserUiState::default();
    let output = ctx.run_ui(zoom_input(), |ui| {
        apply_zoom_gesture(
            ui,
            &horizon_core::browser::BrowserPanelState::inert(),
            &mut untouched,
            false,
        );
    });
    let _ = output.discard_textures();
    assert_eq!(untouched.zoom.requested_percent(), 100);
    let mut clamped = BrowserUiState::default();
    clamped.zoom.select_ui(400);
    clamped.zoom.set_effective_percent(400);
    let output = ctx.run_ui(zoom_input(), |ui| {
        apply_zoom_gesture(
            ui,
            &horizon_core::browser::BrowserPanelState::inert(),
            &mut clamped,
            true,
        );
    });
    let _ = output.discard_textures();
    assert_eq!(clamped.zoom.requested_percent(), 400);
}

#[test]
fn sync_mirror_offline_placeholder_shows_when_unframed_and_clears_when_online() {
    use crate::test_egui::DiscardTextures;

    let render_texts = |browser: &mut horizon_core::browser::BrowserPanelState| -> Vec<String> {
        fn walk(shape: &egui::Shape, into: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => into.push(text.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, into)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let mut state = BrowserUiState::default();
        let output = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 360.0))),
                    ..Default::default()
                },
                |ui| {
                    let _ = super::show_body(ui, horizon_core::PanelId(7), browser, &mut state, true);
                },
            )
            .discard_textures();
        let mut texts = Vec::new();
        output.shapes.iter().for_each(|shape| walk(&shape.shape, &mut texts));
        texts
    };

    let (mut mirror, link) = horizon_core::browser::BrowserPanelState::synced_mirror(
        "m-offline",
        None,
        horizon_core::sync::SyncDeviceRole::Full,
    );
    assert!(render_texts(&mut mirror).iter().any(|t| t == "Waiting for frames…"));

    link.set_home_online(false);
    mirror.drain_events();
    assert!(
        render_texts(&mut mirror)
            .iter()
            .any(|t| t == super::MIRROR_OFFLINE_PLACEHOLDER),
        "unframed offline mirror must show connection-lost placeholder"
    );

    link.set_home_online(true);
    mirror.drain_events();
    assert!(render_texts(&mut mirror).iter().any(|t| t == "Waiting for frames…"));
}

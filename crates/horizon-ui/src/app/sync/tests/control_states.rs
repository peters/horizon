use std::net::TcpListener;
use std::time::{Duration, Instant};

use egui::epaint::Shape;
use horizon_core::sync::{
    SavedHome, SyncConnectionFailure, SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncMode, SyncRole,
    SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig,
};

use super::super::ui::SyncVisualState;
use super::super::ui::banners::{SyncBannerAction, render_status_pill, render_sync_banner};
use super::super::ui::state::{
    MAX_TOOLBAR_SYNC_WIDTH, MIN_TOOLBAR_SYNC_WIDTH, REFUSED_PAIRING_CODE_TEXT, REMOVED_DEVICE_TEXT, SyncBannerKind,
    SyncControlInput, SyncControlState, estimate_toolbar_sync_width, resolve_control_state,
};
use super::super::ui::toolbar::reserve_toolbar_sync_slots_with_width;
use super::super::*;
use crate::app::root_chrome::root_toolbar_layout;
use crate::app::test_support::test_app;
use crate::test_egui::DiscardTextures;

fn base_input<'a>() -> SyncControlInput<'a> {
    SyncControlInput {
        mode: SyncMode::Off,
        busy: false,
        configured: false,
        online: false,
        home_service_active: false,
        home_online_devices: 0,
        home_tailscale_online: true,
        had_live_remote_session: false,
        remote_home_name: None,
        remote_home_online: None,
        failure: None,
        raw_error: None,
    }
}

#[test]
fn resolves_idle_home_and_connected_a4_states() {
    // 1. Not set up
    let (state, banner) = resolve_control_state(&base_input());
    assert_eq!(state, SyncControlState::NotSetUp);
    assert_eq!(state.visual_state(), SyncVisualState::Offline);
    assert_eq!(state.toolbar_label(), "Sync");
    assert_eq!(state.popover_pill_label(), "Not set up");
    assert!(banner.is_none());

    // 2. Connecting
    let (state, banner) = resolve_control_state(&SyncControlInput {
        busy: true,
        configured: true,
        ..base_input()
    });
    assert_eq!(state, SyncControlState::Connecting);
    assert_eq!(state.visual_state(), SyncVisualState::Connecting);
    assert_eq!(state.toolbar_label(), "Sync...");
    assert_eq!(state.popover_pill_label(), "Connecting...");
    assert!(banner.is_none());

    // 3a. Home, 0 devices online + Tailscale off banner
    let (state, banner) = resolve_control_state(&SyncControlInput {
        mode: SyncMode::Home,
        configured: true,
        online: true,
        home_service_active: true,
        home_online_devices: 0,
        home_tailscale_online: false,
        ..base_input()
    });
    assert_eq!(state, SyncControlState::Home { online_devices: 0 });
    assert_eq!(state.visual_state(), SyncVisualState::Online);
    assert_eq!(state.toolbar_label(), "Home");
    assert_eq!(state.popover_pill_label(), "Home");
    assert_eq!(banner, Some(SyncBannerKind::TailscaleOffOnHome));

    // 3b. Home, 2 devices online + Tailscale on
    let (state, banner) = resolve_control_state(&SyncControlInput {
        mode: SyncMode::Home,
        configured: true,
        online: true,
        home_service_active: true,
        home_online_devices: 2,
        home_tailscale_online: true,
        ..base_input()
    });
    assert_eq!(state, SyncControlState::Home { online_devices: 2 });
    assert_eq!(state.toolbar_label(), "Home · 2");
    assert_eq!(state.popover_pill_label(), "Home · 2 online");
    assert!(banner.is_none());

    // 4. Connected to a home
    let (state, banner) = resolve_control_state(&SyncControlInput {
        mode: SyncMode::Away,
        configured: true,
        online: true,
        remote_home_name: Some("cloud-node"),
        remote_home_online: Some(true),
        ..base_input()
    });
    assert_eq!(
        state,
        SyncControlState::ConnectedHome {
            home_name: "cloud-node".into()
        }
    );
    assert_eq!(state.visual_state(), SyncVisualState::Online);
    assert_eq!(state.toolbar_label(), "cloud-node");
    assert_eq!(state.popover_pill_label(), "Connected");
    assert!(banner.is_none());
}

#[test]
fn resolves_offline_and_failure_a4_states() {
    // 5. Home is offline (after live session, keeping last output)
    let unreachable = SyncConnectionFailure::Unreachable;
    let (state, banner) = resolve_control_state(&SyncControlInput {
        mode: SyncMode::Away,
        configured: true,
        online: false,
        had_live_remote_session: true,
        remote_home_name: Some("cloud-node"),
        remote_home_online: Some(false),
        failure: Some(&unreachable),
        ..base_input()
    });
    assert_eq!(
        state,
        SyncControlState::HomeOffline {
            home_name: "cloud-node".into()
        }
    );
    assert_eq!(state.visual_state(), SyncVisualState::Offline);
    assert_eq!(state.toolbar_label(), "cloud-node · Offline");
    assert_eq!(state.popover_pill_label(), "Offline");
    assert_eq!(
        banner,
        Some(SyncBannerKind::HomeOffline {
            home_name: "cloud-node".into()
        })
    );

    // 6. Code is expired or wrong
    let refused = SyncConnectionFailure::RefusedPairingCode;
    let (state, banner) = resolve_control_state(&SyncControlInput {
        mode: SyncMode::Away,
        configured: true,
        remote_home_name: Some("cloud-node"),
        failure: Some(&refused),
        ..base_input()
    });
    assert_eq!(state, SyncControlState::RefusedPairingCode);
    assert_eq!(state.visual_state(), SyncVisualState::Error);
    assert_eq!(state.toolbar_label(), "Sync · Error");
    assert_eq!(state.popover_pill_label(), "Error");
    assert_eq!(state.popover_text(), REFUSED_PAIRING_CODE_TEXT);
    assert_eq!(
        banner,
        Some(SyncBannerKind::ErrorMessage {
            message: REFUSED_PAIRING_CODE_TEXT.into()
        })
    );

    // 7. Home removed this device (overrides offline even after a prior live session)
    let removed = SyncConnectionFailure::RemovedDevice;
    let (state, banner) = resolve_control_state(&SyncControlInput {
        mode: SyncMode::Away,
        configured: true,
        had_live_remote_session: true,
        remote_home_name: Some("cloud-node"),
        failure: Some(&removed),
        ..base_input()
    });
    assert_eq!(state, SyncControlState::RemovedDevice);
    assert_eq!(state.visual_state(), SyncVisualState::Error);
    assert_eq!(state.toolbar_label(), "Sync · Error");
    assert_eq!(state.popover_pill_label(), "Error");
    assert_eq!(state.popover_text(), REMOVED_DEVICE_TEXT);
    assert_eq!(
        banner,
        Some(SyncBannerKind::ErrorMessage {
            message: REMOVED_DEVICE_TEXT.into()
        })
    );

    // 8. Home is not reachable (never connected)
    let (state, banner) = resolve_control_state(&SyncControlInput {
        mode: SyncMode::Away,
        configured: true,
        remote_home_name: Some("cloud-node"),
        failure: Some(&unreachable),
        ..base_input()
    });
    assert_eq!(
        state,
        SyncControlState::Unreachable {
            home_name: "cloud-node".into()
        }
    );
    assert_eq!(state.visual_state(), SyncVisualState::Error);
    assert_eq!(state.toolbar_label(), "Sync · Error");
    assert_eq!(state.popover_pill_label(), "Error");
    assert_eq!(
        state.popover_text(),
        "Cannot reach cloud-node. Make sure that Tailscale is on."
    );
    assert_eq!(
        banner,
        Some(SyncBannerKind::UnreachableHome {
            home_name: "cloud-node".into()
        })
    );
}

#[test]
fn toolbar_sync_width_scales_with_home_name_and_clamps_bounds() {
    let w_sync = estimate_toolbar_sync_width("Sync");
    let w_home = estimate_toolbar_sync_width("cloud-node");
    let w_offline = estimate_toolbar_sync_width("cloud-node · Offline");
    let w_huge = estimate_toolbar_sync_width("very-long-synthetic-home-workstation-display-name-0123456789");

    assert!(w_sync >= MIN_TOOLBAR_SYNC_WIDTH);
    assert!(w_home > w_sync);
    assert!(w_offline > w_home);
    assert!((w_huge - MAX_TOOLBAR_SYNC_WIDTH).abs() <= f32::EPSILON);

    let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(1440.0, 900.0));
    let mut layout = root_toolbar_layout(viewport);
    let slots = reserve_toolbar_sync_slots_with_width(viewport, &mut layout, w_offline);
    assert!((slots.sync_rect.width() - w_offline).abs() <= f32::EPSILON);
    assert!(layout.search_rect.max.x < slots.sync_rect.min.x);
}

#[test]
fn narrow_toolbar_hides_the_tagline_and_then_the_frame_rate_for_the_sync_chip() {
    let reserve = |width: f32| {
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(width, 900.0));
        let mut layout = root_toolbar_layout(viewport);
        let slots = reserve_toolbar_sync_slots_with_width(viewport, &mut layout, MAX_TOOLBAR_SYNC_WIDTH);
        let left = slots.sync_rect.min.x;
        assert!(layout.brand_rect.max.x <= layout.search_rect.min.x, "width={width}");
        assert!(layout.search_rect.max.x <= left, "width={width}");
        (layout.show_tagline, layout.show_fps)
    };

    assert_eq!(reserve(1600.0), (true, true));
    let mut seen = Vec::new();
    let mut width = 1600.0;
    // The window stops at 800 pixels. The layout must also hold below that width.
    while width >= 640.0 {
        let parts = reserve(width);
        if seen.last() != Some(&parts) {
            seen.push(parts);
        }
        width -= 20.0;
    }
    assert_eq!(seen, [(true, true), (false, true), (false, false)]);
}

#[test]
fn renders_all_three_a4_banners_and_emits_retry_click() {
    let ctx = Context::default();
    let collect_texts = |output: &egui::FullOutput| -> Vec<String> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect()
    };

    let render_banner =
        |banner: &SyncBannerKind, events: Vec<egui::Event>| -> (Vec<String>, SyncBannerAction, Option<egui::Pos2>) {
            let mut action = SyncBannerAction::None;
            let mut input = crate::app::test_support::raw_input([600.0, 400.0], None);
            input.events = events;
            let out = ctx
                .run_ui(input, |ui| {
                    ui.set_max_width(372.0);
                    render_status_pill(ui, "Error", SyncVisualState::Error);
                    action = render_sync_banner(ui, banner);
                })
                .discard_textures();
            let retry_pos = out.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.job.text == "Retry" => Some(text.pos + text.galley.size() * 0.5),
                _ => None,
            });
            (collect_texts(&out), action, retry_pos)
        };

    let unreachable = SyncBannerKind::UnreachableHome {
        home_name: "cloud-node".into(),
    };
    let (texts, action, retry_pos) = render_banner(&unreachable, Vec::new());
    assert_eq!(action, SyncBannerAction::None);
    assert!(texts.iter().any(|t| t.contains("Cannot reach cloud-node")));
    assert!(texts.iter().any(|t| t.contains("Make sure that Tailscale is on.")));
    let retry_center = retry_pos.expect("Retry button rendered");

    let click_events = vec![
        egui::Event::PointerMoved(retry_center),
        egui::Event::PointerButton {
            pos: retry_center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerButton {
            pos: retry_center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ];
    let (_, clicked_action, _) = render_banner(&unreachable, click_events);
    assert_eq!(clicked_action, SyncBannerAction::Retry);

    let (offline_texts, _, _) = render_banner(
        &SyncBannerKind::HomeOffline {
            home_name: "cloud-node".into(),
        },
        Vec::new(),
    );
    assert!(offline_texts.iter().any(|t| t.contains("cloud-node is offline")));
    assert!(
        offline_texts
            .iter()
            .any(|t| t.contains("You see its last output. The board connects again when the home starts."))
    );

    let (ts_texts, _, _) = render_banner(&SyncBannerKind::TailscaleOffOnHome, Vec::new());
    assert!(ts_texts.iter().any(|t| t.contains("Tailscale is not on")));
    assert!(
        ts_texts
            .iter()
            .any(|t| t.contains("Other devices cannot reach this home. Start Tailscale on this computer."))
    );
}

#[test]
fn real_home_service_classifies_refused_code_and_revoked_device() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home_root = tmp.path().join("home");
    std::fs::create_dir_all(&home_root).expect("home root");

    let mut home_cfg = SyncHomeConfig::new(home_root, "cloud-node", "cloud-node")
        .with_port(0)
        .with_tailnet_ips(Vec::new());
    home_cfg.poll_interval = Duration::from_millis(15);
    home_cfg.reconnect_min = Duration::from_millis(30);
    home_cfg.reconnect_max = Duration::from_millis(100);
    let mut home = SyncHomeService::start(home_cfg).expect("start home");
    let ws_url = home.loopback_ws_url();

    let deadline = Instant::now() + Duration::from_secs(4);
    while !home.is_online() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(home.is_online());
    assert_eq!(home.online_away_device_count(), 0);

    // 1. Refused pairing code -> SyncConnectionFailure::RefusedPairingCode
    let mut bad_cfg = SyncSubscriberConfig::new(
        &ws_url,
        SyncSubscriberAuth::pairing_code("AAAA-BBBB"),
        tmp.path().join("sub-bad-code.sqlite"),
        "dev-bad-code",
        "Laptop",
        SyncDeviceRole::Full,
    );
    (bad_cfg.poll_interval, bad_cfg.reconnect_min, bad_cfg.reconnect_max) = (
        Duration::from_millis(15),
        Duration::from_millis(40),
        Duration::from_millis(120),
    );
    let mut sub_bad = SyncSubscriber::start(bad_cfg).expect("start sub bad");
    let deadline = Instant::now() + Duration::from_secs(4);
    while sub_bad.last_failure().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(sub_bad.last_failure(), Some(SyncConnectionFailure::RefusedPairingCode));
    assert!(sub_bad.shutdown(Duration::from_secs(2)));

    // 2. Pair legitimately -> online_away_device_count == 1 -> revoke -> RemovedDevice
    let code = home.create_code(SyncDeviceRole::Full).expect("create code");
    let mut good_cfg = SyncSubscriberConfig::new(
        &ws_url,
        SyncSubscriberAuth::pairing_code(code.code()),
        tmp.path().join("sub-good.sqlite"),
        "dev-away-1",
        "Laptop",
        SyncDeviceRole::Full,
    );
    (good_cfg.poll_interval, good_cfg.reconnect_min, good_cfg.reconnect_max) = (
        Duration::from_millis(15),
        Duration::from_millis(40),
        Duration::from_millis(120),
    );
    let mut sub_good = SyncSubscriber::start(good_cfg).expect("start sub good");
    let deadline = Instant::now() + Duration::from_secs(4);
    while (!sub_good.is_online() || home.online_away_device_count() != 1) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(sub_good.is_online());
    assert_eq!(home.online_away_device_count(), 1);
    assert!(sub_good.last_failure().is_none());

    assert!(home.revoke("dev-away-1").expect("revoke"));
    let deadline = Instant::now() + Duration::from_secs(4);
    while sub_good.last_failure() != Some(SyncConnectionFailure::RemovedDevice) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(sub_good.last_failure(), Some(SyncConnectionFailure::RemovedDevice));
    assert!(sub_good.shutdown(Duration::from_secs(2)));
    home.stop(Duration::from_secs(2));
}

#[test]
fn unreachable_home_classifies_and_wakes_immediately_on_retry_now() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let closed_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let dead_port = closed_listener.local_addr().expect("addr").port();
    drop(closed_listener);
    let dead_url = format!("ws://127.0.0.1:{dead_port}/sync");

    let mut unreach_cfg = SyncSubscriberConfig::new(
        &dead_url,
        SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef"),
        tmp.path().join("sub-unreach.sqlite"),
        "dev-unreach",
        "Laptop",
        SyncDeviceRole::Full,
    );
    unreach_cfg.poll_interval = Duration::from_millis(15);
    unreach_cfg.reconnect_min = Duration::from_secs(30);
    unreach_cfg.reconnect_max = Duration::from_secs(30);
    let sub_unreach = SyncSubscriber::start(unreach_cfg).expect("start sub unreach");
    let deadline = Instant::now() + Duration::from_secs(4);
    while sub_unreach.last_failure().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(sub_unreach.last_failure(), Some(SyncConnectionFailure::Unreachable));

    let (_app_tmp, mut app) = test_app();
    app.template_config.sync.mode = SyncMode::Away;
    app.template_config
        .sync
        .upsert_home(SavedHome {
            id: "home-cloud".into(),
            name: "cloud-node".into(),
            address: dead_url,
            role: SyncRole::Full,
            paired_at_ms: 1,
            last_used_ms: 1,
        })
        .expect("upsert home");
    app.template_config.sync.active_home_id = Some("home-cloud".into());
    app.sync.pub_sub.1 = Some(sub_unreach);

    let (state, banner) = app.sync_control_state();
    assert_eq!(
        state,
        SyncControlState::Unreachable {
            home_name: "cloud-node".into()
        }
    );
    assert_eq!(
        banner,
        Some(SyncBannerKind::UnreachableHome {
            home_name: "cloud-node".into()
        })
    );

    let retry_root = tmp.path().join("home-retry");
    std::fs::create_dir_all(&retry_root).expect("retry root");
    let mut retry_home_cfg = SyncHomeConfig::new(retry_root, "cloud-node", "cloud-node")
        .with_port(dead_port)
        .with_tailnet_ips(Vec::new());
    retry_home_cfg.poll_interval = Duration::from_millis(15);
    retry_home_cfg.reconnect_min = Duration::from_millis(30);
    retry_home_cfg.reconnect_max = Duration::from_millis(100);
    let mut retry_home = SyncHomeService::start(retry_home_cfg).expect("start retry home");

    let ctx = Context::default();
    app.retry_sync_connection(&ctx);
    let wake_deadline = Instant::now() + Duration::from_secs(3);
    while app.sync.active_failure() != Some(SyncConnectionFailure::RemovedDevice) && Instant::now() < wake_deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        app.sync.active_failure(),
        Some(SyncConnectionFailure::RemovedDevice),
        "retry_now must wake 30s backoff immediately and reach the restarted home"
    );

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
    retry_home.stop(Duration::from_secs(2));
}

#[test]
fn popover_and_toolbar_render_error_and_unpaired_states_for_both_guided_modes() {
    fn collect<'a>(shape: &'a Shape, out: &mut Vec<&'a str>) {
        match shape {
            Shape::Text(t) => out.push(t.galley.job.text.as_str()),
            Shape::Vec(children) => children.iter().for_each(|c| collect(c, out)),
            _ => {}
        }
    }
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    // Unpaired separate-hub URL (including both flags off) stays NotSetUp, never stuck Connecting.
    app.template_config.sync.hub_url = "ws://100.64.0.50:8787/sync".into();
    app.template_config.sync.publish_local = false;
    app.template_config.sync.subscribe_remote = false;
    assert_eq!(app.sync_control_state(), (SyncControlState::NotSetUp, None));

    // Validation error before any active runtime still surfaces Error pill and notice in both modes.
    app.sync.status_error = Some("invalid hub url".into());
    app.sync.flags[3] = true;
    for guided in [false, true] {
        app.template_config.sync.guided_setup = guided;
        let run = |app: &mut HorizonApp| {
            ctx.run_ui(crate::app::test_support::raw_input([1280.0, 800.0], None), |ui| {
                app.render_toolbar(ui.ctx());
            })
            .discard_textures()
        };
        let _ = run(&mut app);
        let out = run(&mut app);
        let mut texts = Vec::new();
        out.shapes.iter().for_each(|s| collect(&s.shape, &mut texts));
        let has = |needle| texts.iter().any(|t| t.contains(needle));
        assert!(texts.contains(&"Sync"), "guided={guided} {texts:?}");
        assert!(texts.contains(&"Error"), "guided={guided} {texts:?}");
        assert!(has("invalid hub url"), "guided={guided} {texts:?}");
    }
}

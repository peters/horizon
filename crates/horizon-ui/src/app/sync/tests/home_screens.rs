use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::path::Path;
use std::time::{Duration, Instant};

use egui::epaint::Shape;
use egui::{Context, Event, FullOutput, Modifiers, PointerButton, Pos2};
use horizon_core::SyncMode;
use horizon_core::sync::{
    HOME_DB_FILENAME, SHORT_PAIRING_CODE_CHARS, SyncDeviceRole, SyncInputOutcome, SyncSubscriber, SyncSubscriberAuth,
    SyncSubscriberConfig,
};

use super::add_local_terminal;
use crate::app::HorizonApp;
use crate::app::sync::home_ctrl::{HomeStartOverrides, HomeWorkerEvent};
use crate::app::sync::ui::popover::{
    GUIDED_POPOVER_WIDTH, MIN_PAIRING_QR_PX, SyncPopoverRoute, SyncPopoverView, qr_display_px, resolve_popover_route,
};
use crate::app::test_support::{raw_input, test_app};

fn calm_test_health() -> horizon_core::sync::HomeHealth {
    use horizon_core::sync::GIB_BYTES;
    horizon_core::sync::HomeHealth {
        cpu_percent: 18,
        cpu_cores: 8,
        load_avg_1m_x100: 120,
        memory_used_bytes: 8 * GIB_BYTES,
        memory_total_bytes: 32 * GIB_BYTES,
        disk_avail_bytes: 120 * GIB_BYTES,
        disk_total_bytes: 512 * GIB_BYTES,
        uptime_secs: 86_400,
        sampled_at_ms: 1_700_000_000_000,
    }
}

fn simulated_tailnet_ip() -> IpAddr {
    if TcpListener::bind("127.0.0.2:0").is_ok() {
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
    } else {
        IpAddr::V6(Ipv6Addr::LOCALHOST)
    }
}

fn run_one_frame(ctx: &Context, app: &mut HorizonApp, events: Vec<Event>) -> FullOutput {
    let mut raw = raw_input([1_280.0, 820.0], None);
    raw.events = events;
    let mut out = ctx.run_ui(raw, |ui| {
        app.render_toolbar(ui.ctx());
    });
    out.textures_delta.clear();
    let texts = collect_texts(&out);
    assert!(
        !texts.iter().any(|t| t.contains("First use of widget ID")),
        "unexpected egui widget ID collision: {texts:?}"
    );
    out
}

fn render_settled_frame(ctx: &Context, app: &mut HorizonApp) -> FullOutput {
    let _ = run_one_frame(ctx, app, Vec::new());
    run_one_frame(ctx, app, Vec::new())
}

fn visit_shape(shape: &Shape, f: &mut impl FnMut(&Shape)) {
    f(shape);
    if let Shape::Vec(children) = shape {
        for child in children {
            visit_shape(child, f);
        }
    }
}

fn collect_texts(out: &FullOutput) -> Vec<String> {
    let mut texts = Vec::new();
    for clipped in &out.shapes {
        visit_shape(&clipped.shape, &mut |s| {
            if let Shape::Text(t) = s {
                texts.push(t.galley.job.text.clone());
            }
        });
    }
    texts
}

fn find_text_rect(out: &FullOutput, needle: &str) -> Option<egui::Rect> {
    let mut found = None;
    for clipped in &out.shapes {
        visit_shape(&clipped.shape, &mut |s| {
            if found.is_none()
                && let Shape::Text(t) = s
                && t.galley.job.text == needle
            {
                found = Some(egui::Rect::from_min_size(t.pos, t.galley.size()));
            }
        });
    }
    found
}

fn find_text_center(out: &FullOutput, needle: &str) -> Option<Pos2> {
    find_text_rect(out, needle).map(|r| r.center())
}

fn click_events(pos: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
    ]
}

fn click_label(ctx: &Context, app: &mut HorizonApp, label: &str) -> FullOutput {
    let frame = render_settled_frame(ctx, app);
    let pos = find_text_center(&frame, label).unwrap_or_else(|| {
        panic!("expected text '{label}' in shapes: {:?}", collect_texts(&frame));
    });
    run_one_frame(ctx, app, click_events(pos))
}

fn wait_app_cond(ctx: &Context, app: &mut HorizonApp, desc: &str, mut pred: impl FnMut(&mut HorizonApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !pred(app) {
        assert!(Instant::now() < deadline, "timed out waiting for {desc}");
        let _ = app.poll_sync(ctx, false);
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn start_away_sub(
    url: &str,
    code: &str,
    cache: &Path,
    dev_id: &str,
    name: &str,
    role: SyncDeviceRole,
) -> SyncSubscriber {
    let mut cfg = SyncSubscriberConfig::new(
        url,
        SyncSubscriberAuth::pairing_code(code),
        cache.to_path_buf(),
        dev_id,
        name,
        role,
    );
    cfg.poll_interval = Duration::from_millis(15);
    cfg.reconnect_min = Duration::from_millis(40);
    cfg.reconnect_max = Duration::from_millis(150);
    SyncSubscriber::start(cfg).expect("start away subscriber")
}

#[test]
fn h1_choose_role_renders_exact_copy_zero_io_and_routes_to_advanced_or_away() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let root = tmp.path().join(".horizon");
    app.sync.cfg_gen.0.clone_from(&root);
    app.template_config.sync.guided_setup = true;
    app.sync.flags[3] = true;

    assert!(!app.poll_sync(&ctx, false));
    let out = render_settled_frame(&ctx, &mut app);
    let texts = collect_texts(&out);

    for expected in [
        "Sync",
        "Device Sync",
        "Not set up",
        "Laptop",
        "Home",
        "Desktop",
        "One computer is the home. It runs your terminals and agents. Your other devices show its board and send their actions to it.",
        "Use this computer as a home",
        "Access your local workspaces from your phone or another computer.",
        "Connect to a home",
        "Show the board of a home that you have.",
        "Nothing connects until you choose.",
        "Advanced setup",
    ] {
        assert!(texts.iter().any(|t| t == expected), "missing '{expected}' in {texts:?}");
    }
    let mut has_400_frame = false;
    for clipped in &out.shapes {
        visit_shape(&clipped.shape, &mut |s| {
            if let Shape::Rect(r) = s
                && (r.rect.width() - GUIDED_POPOVER_WIDTH).abs() < 1.0
            {
                has_400_frame = true;
            }
        });
    }
    assert!(has_400_frame, "expected 400pt guided popover card frame");

    assert!(app.sync.worker.0.is_none());
    assert!(app.sync.home_service.is_none());
    let any_sync_file = std::fs::read_dir(&root)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with("sync-"));
    assert!(!any_sync_file, "SYNC-40: H1 must write zero sync files");

    let _ = click_label(&ctx, &mut app, "Advanced setup");
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::Advanced
    );
    let _ = click_label(&ctx, &mut app, "← Back");
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::ChooseRole
    );

    let _ = click_label(&ctx, &mut app, "Connect to a home");
    assert_eq!(app.sync.draft.popover_view, SyncPopoverView::ConnectHome);
}

#[test]
fn h2_h3_make_home_role_switch_pairing_redemption_revoke_and_stop_home_e2e() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let tail_ip = simulated_tailnet_ip();
    app.template_config.sync.guided_setup = true;
    app.sync.flags[3] = true;
    app.sync.home.set_test_health(Some(calm_test_health()));
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![tail_ip]),
        device_name: Some("cloud-node".into()),
        dns_name: Some("cloud-node.example.ts.net.".into()),
        ..HomeStartOverrides::default()
    };
    let ws_id = app.board.create_workspace_at("Main", [0.0, 0.0]);
    add_local_terminal(
        &mut app,
        ws_id,
        1,
        "panel-home-1",
        "agent-shell",
        ([20.0, 60.0], [500.0, 320.0]),
    );

    let _ = click_label(&ctx, &mut app, "Use this computer as a home");
    assert_eq!(app.template_config.sync.mode, SyncMode::Home);
    assert!(!app.template_config.sync.node_id.is_empty());
    assert!(app.template_config.sync.effective_hub_url().is_empty());

    wait_app_cond(&ctx, &mut app, "Home service started & online", |a| {
        a.sync.home.active_code.is_some() && a.sync.is_online()
    });
    let port = app.sync.home.snapshot.as_ref().expect("snapshot").listen_port;
    let tail_ws_url = format!("ws://{}/sync", SocketAddr::new(tail_ip, port));

    let first_code = verify_h2_initial_and_role_switch(&ctx, &mut app, tmp.path(), &tail_ws_url);
    assert_eq!(first_code.len(), SHORT_PAIRING_CODE_CHARS);
    let mut away1 = pair_first_away_and_verify_h3(&ctx, &mut app, tmp.path(), &tail_ws_url);
    verify_second_device_revoke_and_stop_home(&ctx, &mut app, tmp.path(), &tail_ws_url, &mut away1);
}

fn active_code_str(app: &HorizonApp) -> String {
    app.sync
        .home
        .active_code
        .as_ref()
        .expect("active code")
        .canonical_code
        .as_str()
        .to_owned()
}

fn assert_texts(texts: &[String], expected: &[&str]) {
    for needle in expected {
        assert!(texts.iter().any(|t| t == needle), "missing '{needle}': {texts:?}");
    }
}

fn find_all_text_centers(out: &FullOutput, needle: &str) -> Vec<Pos2> {
    let mut positions = Vec::new();
    for clipped in &out.shapes {
        visit_shape(&clipped.shape, &mut |s| {
            if let Shape::Text(t) = s
                && t.galley.job.text == needle
            {
                positions.push(t.pos + t.galley.size() * 0.5);
            }
        });
    }
    positions.sort_by(|a, b| a.y.total_cmp(&b.y));
    positions
}

fn wait_code_role(ctx: &Context, app: &mut HorizonApp, role: SyncDeviceRole, not_code: Option<&str>) {
    wait_app_cond(ctx, app, "pairing code role update", |a| {
        a.sync
            .home
            .active_code
            .as_ref()
            .is_some_and(|c| c.role == role && not_code.is_none_or(|prev| c.canonical_code.as_str() != prev))
    });
}

fn verify_h2_initial_and_role_switch(ctx: &Context, app: &mut HorizonApp, dir: &Path, tail_ws_url: &str) -> String {
    let texts = collect_texts(&render_settled_frame(ctx, app));
    assert_texts(
        &texts,
        &[
            "Home",
            "cloud-node",
            "Tailscale",
            "ADD A DEVICE",
            "Full access can type, and can open, close and move panels.",
            "No devices yet",
            "A device shows here when it pairs.",
            "Type this code on the other device, or send the pairing link.",
            "Stop being home",
        ],
    );
    assert!(texts.iter().any(|t| t.starts_with("Single use · expires in ")));

    let first_code = active_code_str(app);
    let _ = click_label(ctx, app, "New code");
    wait_code_role(ctx, app, SyncDeviceRole::Full, Some(&first_code));
    let regen_code = active_code_str(app);

    let _ = click_label(ctx, app, "View & approve");
    wait_code_role(ctx, app, SyncDeviceRole::ViewAndApprove, Some(&regen_code));
    assert_texts(
        &collect_texts(&render_settled_frame(ctx, app)),
        &["View & approve can read the board and answer an agent prompt."],
    );

    let mut cancelled_sub = start_away_sub(
        tail_ws_url,
        &first_code,
        &dir.join("cancelled.sqlite"),
        "dev-cancelled",
        "old-tablet",
        SyncDeviceRole::Full,
    );
    let cancel_deadline = Instant::now() + Duration::from_secs(3);
    while cancelled_sub.last_error().is_none() {
        assert!(Instant::now() < cancel_deadline, "superseded code must be rejected");
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(cancelled_sub.shutdown(Duration::from_secs(1)));

    let _ = click_label(ctx, app, "Full access");
    wait_code_role(ctx, app, SyncDeviceRole::Full, None);
    let prev_full = active_code_str(app);
    let (hold_tx, hold_rx) = std::sync::mpsc::channel();
    assert!(app.sync.send_op(None, super::super::CtrlOp::HoldUntil(hold_rx)));
    let _ = click_label(ctx, app, "View & approve");
    assert!(app.sync.home.is_creating_code());
    assert_texts(
        &collect_texts(&render_settled_frame(ctx, app)),
        &["Generating pairing code…"],
    );
    assert!(click_label(ctx, app, "Copy link").platform_output.commands.is_empty());
    app.sync.cfg_gen.2 = app.sync.cfg_gen.2.wrapping_add(1);
    app.sync.handle_home_event(HomeWorkerEvent::CodeCreated {
        generation: app.sync.cfg_gen.2,
        result: Err("sqlite busy".into()),
    });
    assert_eq!(app.sync.home.effective_role(), SyncDeviceRole::Full);
    let err_t = collect_texts(&render_settled_frame(ctx, app));
    let full_hint = "Full access can type, and can open, close and move panels.";
    assert_texts(&err_t, &["Home service error", full_hint]);
    let _ = hold_tx.send(());
    let _ = click_label(ctx, app, "New code");
    wait_code_role(ctx, app, SyncDeviceRole::Full, Some(&prev_full));
    let copy_out = click_label(ctx, app, "Copy link");
    assert!(copy_out.platform_output.commands.iter().any(|cmd| matches!(
        cmd,
        egui::OutputCommand::CopyText(txt) if txt.starts_with("horizon://pair?home=cloud-node.example.ts.net:")
    )));
    assert_texts(&collect_texts(&render_settled_frame(ctx, app)), &["Copied"]);
    first_code
}

fn pair_first_away_and_verify_h3(ctx: &Context, app: &mut HorizonApp, dir: &Path, tail_ws_url: &str) -> SyncSubscriber {
    let active_full = active_code_str(app);
    let away1 = start_away_sub(
        tail_ws_url,
        &active_full,
        &dir.join("away1.sqlite"),
        "dev-laptop",
        "work-laptop",
        SyncDeviceRole::Full,
    );
    wait_app_cond(ctx, app, "away1 paired & H2 code collapsed into H3", |a| {
        away1.is_online()
            && !a.sync.home.show_add_device()
            && a.sync.home.active_code.is_none()
            && a.sync.home.online_device_count() == 1
    });

    let h3_texts = collect_texts(&render_settled_frame(ctx, app));
    assert_texts(
        &h3_texts,
        &[
            "1 device",
            "Home · 1 online",
            "DEVICES  1",
            "Add a device",
            "work-laptop",
            "Full access · Online",
            "Revoke",
        ],
    );
    assert!(!h3_texts.iter().any(|t| t == "ADD A DEVICE"));

    let home_nid = app.template_config.sync.node_id.clone();
    wait_app_cond(ctx, app, "away1 receives home board summary", |_| {
        away1
            .board_summary()
            .is_some_and(|b| b.panels.iter().any(|p| p.name == "agent-shell"))
    });
    let (_away_dir, mut away) = test_app();
    away.template_config.sync.set_device_role(SyncDeviceRole::Full);
    away.sync.pub_sub.1 = Some(away1);
    away.switch_board_view_mode(
        ctx,
        super::super::board_mode::BoardViewMode::RemoteNode(home_nid.clone()),
    );
    let folder = dir.join("From Away");
    std::fs::create_dir(&folder).expect("fixture folder");
    away.create_workspace_on_home(&home_nid, Some(&folder));
    wait_app_cond(ctx, app, "home executes inbound CreateWorkspace", |a| {
        a.board
            .workspaces
            .iter()
            .any(|w| w.name == "From Away" && w.cwd.as_deref() == Some(&folder))
    });
    away.create_workspace_on_home(&home_nid, Some(&dir.join("Missing")));
    let away1 = away.sync.pub_sub.1.take().expect("away subscriber");
    wait_app_cond(ctx, app, "invalid folder uses the default and reports why", |a| {
        a.board
            .workspaces
            .iter()
            .any(|w| w.name == "Missing" && w.cwd.is_none())
            && away1.input_records().iter().any(|r| {
                r.outcome == Some(SyncInputOutcome::Delivered) && r.detail.contains("home path does not exist")
            })
    });
    away1
}

fn verify_second_device_revoke_and_stop_home(
    ctx: &Context,
    app: &mut HorizonApp,
    dir: &Path,
    tail_ws_url: &str,
    away1: &mut SyncSubscriber,
) {
    let _ = click_label(ctx, app, "Add a device");
    wait_app_cond(ctx, app, "reopened Add a device code", |a| {
        a.sync.home.show_add_device() && a.sync.home.active_code.is_some()
    });
    let _ = click_label(ctx, app, "View & approve");
    wait_code_role(ctx, app, SyncDeviceRole::ViewAndApprove, None);
    let view_code = active_code_str(app);
    let mut away2 = start_away_sub(
        tail_ws_url,
        &view_code,
        &dir.join("away2.sqlite"),
        "dev-desktop",
        "office-desktop",
        SyncDeviceRole::ViewAndApprove,
    );
    wait_app_cond(ctx, app, "away2 online on H3", |a| {
        away2.is_online() && a.sync.home.online_device_count() == 2
    });

    let frame_two = render_settled_frame(ctx, app);
    assert_texts(&collect_texts(&frame_two), &["Home", "2 devices"]);
    let revoke_positions = find_all_text_centers(&frame_two, "Revoke");
    assert_eq!(revoke_positions.len(), 2);
    let _ = run_one_frame(ctx, app, click_events(revoke_positions[1]));

    wait_app_cond(ctx, app, "away2 disconnected & removed", |a| {
        !away2.is_online()
            && a.sync
                .home
                .snapshot
                .as_ref()
                .is_some_and(|s| s.devices.len() == 1 && s.devices[0].display_name == "work-laptop")
    });
    assert!(away2.shutdown(Duration::from_secs(1)));

    let _ = click_label(ctx, app, "Stop being home");
    assert_texts(
        &collect_texts(&render_settled_frame(ctx, app)),
        &["Stop being home? 1 device is online and will disconnect. Paired devices stay saved."],
    );
    assert!(app.sync.home_service.is_some());

    let db_path = app.session_store.home().root().join(HOME_DB_FILENAME);
    let _ = click_label(ctx, app, "Stop home");
    assert_eq!(app.template_config.sync.mode, SyncMode::Off);
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::ChooseRole
    );
    assert_texts(
        &collect_texts(&render_settled_frame(ctx, app)),
        &["Use this computer as a home"],
    );

    wait_app_cond(ctx, app, "away1 disconnected on Stop home", |_| !away1.is_online());
    assert!(away1.shutdown(Duration::from_secs(1)));
    assert!(db_path.exists());

    let _ = click_label(ctx, app, "Use this computer as a home");
    wait_app_cond(ctx, app, "restarted home loads preserved paired device", |a| {
        a.sync
            .home
            .snapshot
            .as_ref()
            .is_some_and(|s| s.devices.iter().any(|d| d.device_id == "dev-laptop"))
    });
    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn tailscale_off_home_renders_amber_banner() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.template_config.sync.guided_setup = true;
    app.sync.flags[3] = true;
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(Vec::new()),
        device_name: Some("cloud-node".into()),
        dns_name: None,
        ..HomeStartOverrides::default()
    };

    let _ = click_label(&ctx, &mut app, "Use this computer as a home");
    wait_app_cond(&ctx, &mut app, "loopback-only home started", |a| {
        a.sync.home.snapshot.is_some()
    });

    let texts = collect_texts(&render_settled_frame(&ctx, &mut app));
    assert_texts(
        &texts,
        &[
            "Tailscale needed",
            "Home is reachable on this computer only",
            "Horizon could not bind a tailnet address yet. Make sure Tailscale is connected on this computer and retry.",
            "Retry tailnet listener",
        ],
    );
    assert!(!texts.iter().any(|t| t == "Tailscale"));
    assert!(!texts.iter().any(|t| t == "Scan with Horizon on iPhone"));
    assert!(!texts.iter().any(|t| t == "Copy link"));
    assert!(!texts.iter().any(|t| t == "ADD A DEVICE"));
    assert!(
        app.sync.home.pairing_qr.is_empty(),
        "loopback-only home must never cache or paint a pairing QR"
    );
    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn stale_home_start_and_refresh_events_clear_inflight_flags_and_stop_stale_service() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.template_config.sync.guided_setup = true;
    app.template_config.sync.mode = SyncMode::Home;
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![simulated_tailnet_ip()]),
        device_name: Some("cloud-node".into()),
        dns_name: None,
        ..HomeStartOverrides::default()
    };

    // Simulate an in-flight start whose generation is superseded before its event arrives.
    app.sync.cfg_gen.2 = 1;
    let root = app.session_store.home().root().to_path_buf();
    let cfg = app.template_config.clone();
    app.sync.dispatch_start_home(&root, &cfg, false, &ctx);
    assert!(app.sync.home.is_starting());
    let stale_gen = app.sync.cfg_gen.2;
    app.sync.cfg_gen.2 = stale_gen.wrapping_add(1);
    app.sync.handle_home_event(HomeWorkerEvent::Started {
        generation: stale_gen,
        result: Err("stale start".into()),
    });
    assert!(
        !app.sync.home.is_starting(),
        "stale Started event must clear FLAG_STARTING so Home never wedges"
    );

    // Clicking Save & Reconnect in advanced popover while Home mode is active must be a no-op.
    let gen_before = app.sync.cfg_gen.2;
    app.sync.draft.hub_url = "ws://127.0.0.1:18787/sync".into();
    app.apply_sync_draft_and_connect(&ctx);
    assert_eq!(
        app.sync.cfg_gen.2, gen_before,
        "advanced Save & Reconnect must not bump generation while Home mode is active"
    );

    // Home mode must ignore ChooseRole Back requests and hide the Back button.
    app.sync.flags[3] = true;
    app.sync.draft.popover_view = SyncPopoverView::ChooseRole;
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::Home
    );
    let out = run_one_frame(&ctx, &mut app, Vec::new());
    let texts = collect_texts(&out);
    assert!(
        !texts.iter().any(|t| t.contains("Back")),
        "Back button must be hidden while Home mode is active: {texts:?}"
    );

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn contended_home_mutex_offloads_board_action_completion_without_blocking_ui() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let tail_ip = simulated_tailnet_ip();
    app.template_config.sync.guided_setup = true;
    app.sync.flags[3] = true;
    app.sync.home.set_test_health(Some(calm_test_health()));
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![tail_ip]),
        device_name: Some("cloud-node".into()),
        dns_name: Some("cloud-node.example.ts.net.".into()),
        ..HomeStartOverrides::default()
    };
    let ws_id = app.board.create_workspace_at("Main", [0.0, 0.0]);
    add_local_terminal(
        &mut app,
        ws_id,
        1,
        "panel-home-lock",
        "shell",
        ([20.0, 60.0], [480.0, 300.0]),
    );
    let _ = click_label(&ctx, &mut app, "Use this computer as a home");
    wait_app_cond(&ctx, &mut app, "Home service online", |a| {
        a.sync.home.snapshot.is_some() && a.sync.is_online()
    });
    let home = app.sync.home_service.clone().expect("home service");
    let held_guard = home.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let started = Instant::now();
    app.sync.dispatch_complete_home_board_action(
        home.clone(),
        "dev-away".into(),
        1,
        horizon_core::sync::SyncInputOutcome::Delivered,
        String::new(),
    );
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "offloading completion while mutex is held must not block UI thread"
    );
    drop(held_guard);
    let _ = tmp;
    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

fn find_texture_mesh_rects(out: &FullOutput, tex_id: egui::TextureId) -> Vec<egui::Rect> {
    let mut rects = Vec::new();
    for clipped in &out.shapes {
        visit_shape(&clipped.shape, &mut |s| {
            if let Shape::Mesh(mesh) = s
                && mesh.texture_id == tex_id
            {
                rects.push(mesh.calc_bounds());
            }
        });
    }
    rects
}

fn assert_live_qr_layout(frame: &egui::FullOutput, tex: egui::TextureId) {
    let qr_rects = find_texture_mesh_rects(frame, tex);
    assert_eq!(qr_rects.len(), 1, "expected one painted QR mesh");
    assert!(
        qr_rects[0].width() >= MIN_PAIRING_QR_PX && qr_rects[0].height() >= MIN_PAIRING_QR_PX,
        "QR must be at least 180px on screen: {:?}",
        qr_rects[0]
    );
    assert_texts(&collect_texts(frame), &["Scan with Horizon on iPhone"]);
    let caption_rect = find_text_rect(frame, "Scan with Horizon on iPhone").expect("QR caption rect");
    assert!(
        caption_rect.max.y <= qr_rects[0].min.y,
        "QR caption ({caption_rect:?}) must appear strictly above QR image ({:?})",
        qr_rects[0]
    );
    let copy_rect = find_text_rect(frame, "Copy link").expect("Copy link rect");
    assert!(
        copy_rect.min.y >= qr_rects[0].max.y,
        "Copy link ({copy_rect:?}) must appear cleanly below QR image ({:?})",
        qr_rects[0]
    );
    let stop_rect = find_text_rect(frame, "Stop being home").expect("Stop being home rect");
    assert!(
        stop_rect.max.y <= 820.0 && qr_rects[0].max.x <= 1_280.0,
        "Home invitation popover must fit within 1280x820 viewport without clipping (stop={stop_rect:?}, qr={:?})",
        qr_rects[0]
    );
}

fn assert_expired_qr_cleared(ctx: &Context, app: &mut HorizonApp, tex2: egui::TextureId) {
    let active = app.sync.home.active_code.as_mut().expect("active code");
    active.issued_at = Instant::now()
        .checked_sub(active.ttl + Duration::from_secs(5))
        .unwrap_or(active.issued_at);
    let expired_frame = render_settled_frame(ctx, app);
    assert!(
        app.sync.home.pairing_qr.is_empty(),
        "expired code must drop cached QR texture"
    );
    assert!(
        app.sync
            .home
            .active_code
            .as_ref()
            .is_some_and(|c| c.qr_matrix.is_none()),
        "expired code must drop QR matrix"
    );
    let expired_texts = collect_texts(&expired_frame);
    assert!(expired_texts.iter().any(|t| t == "Single use · code expired"));
    assert!(
        !expired_texts.iter().any(|t| t == "Scan with Horizon on iPhone"),
        "expired code must not show QR caption"
    );
    assert!(
        find_texture_mesh_rects(&expired_frame, tex2).is_empty(),
        "expired code must not paint QR texture"
    );
}

#[test]
fn pairing_qr_caches_texture_renders_at_least_180px_and_drops_when_code_clears() {
    for total_modules in [29usize, 33, 37, 41, 45, 53, 89] {
        let px = qr_display_px(total_modules, 336.0);
        assert!(px >= MIN_PAIRING_QR_PX, "total_modules={total_modules} px={px}");
        assert!(px <= 336.0, "total_modules={total_modules} px={px}");
    }

    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let tail_ip = simulated_tailnet_ip();
    app.template_config.sync.guided_setup = true;
    app.sync.flags[3] = true;
    app.sync.home.set_test_health(Some(calm_test_health()));
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![tail_ip]),
        device_name: Some("home.example".into()),
        dns_name: Some("home.example.".into()),
        ..HomeStartOverrides::default()
    };

    let _ = click_label(&ctx, &mut app, "Use this computer as a home");
    wait_app_cond(&ctx, &mut app, "Home service online with active code", |a| {
        a.sync.home.active_code.is_some() && a.sync.is_online()
    });

    let frame1 = render_settled_frame(&ctx, &mut app);
    let tex1 = app
        .sync
        .home
        .pairing_qr
        .texture_id()
        .expect("cached pairing QR texture");
    assert_live_qr_layout(&frame1, tex1);

    let _frame2 = run_one_frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.sync.home.pairing_qr.texture_id(), Some(tex1));

    let first_code = active_code_str(&app);
    let _ = click_label(&ctx, &mut app, "New code");
    assert!(
        app.sync.home.pairing_qr.is_empty(),
        "QR cache must clear while creating a new code"
    );
    wait_code_role(&ctx, &mut app, SyncDeviceRole::Full, Some(&first_code));
    let _frame_new = render_settled_frame(&ctx, &mut app);
    let tex2 = app.sync.home.pairing_qr.texture_id().expect("new cached QR texture");
    assert_ne!(tex1, tex2, "new pairing code must produce a fresh QR texture");

    assert_expired_qr_cleared(&ctx, &mut app, tex2);

    let _ = click_label(&ctx, &mut app, "New code");
    wait_app_cond(&ctx, &mut app, "fresh code after expiry", |a| {
        a.sync
            .home
            .active_code
            .as_ref()
            .is_some_and(|c| c.qr_matrix.is_some() && !c.remaining(Instant::now()).is_zero())
    });
    let _ = render_settled_frame(&ctx, &mut app);
    assert!(!app.sync.home.pairing_qr.is_empty());
    app.sync.home.clear_active_code();
    assert!(app.sync.home.active_code.is_none());
    assert!(app.sync.home.pairing_qr.is_empty());

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

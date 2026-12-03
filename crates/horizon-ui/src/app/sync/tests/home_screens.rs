use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::path::Path;
use std::time::{Duration, Instant};

use egui::epaint::Shape;
use egui::{Context, Event, FullOutput, Modifiers, PointerButton, Pos2};
use horizon_core::SyncMode;
use horizon_core::sync::{
    SyncBoardAction, SyncBoardActionKind, SyncCreateWorkspaceAction, SyncDeviceRole, SyncSubscriber,
    SyncSubscriberAuth, SyncSubscriberConfig,
};

use super::add_local_terminal;
use crate::app::HorizonApp;
use crate::app::sync::home_ctrl::{HomeStartOverrides, HomeWorkerEvent};
use crate::app::sync::ui::popover::{GUIDED_POPOVER_WIDTH, SyncPopoverRoute, SyncPopoverView, resolve_popover_route};
use crate::app::test_support::{raw_input, test_app};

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

fn find_text_center(out: &FullOutput, needle: &str) -> Option<Pos2> {
    let mut found = None;
    for clipped in &out.shapes {
        visit_shape(&clipped.shape, &mut |s| {
            if found.is_none()
                && let Shape::Text(t) = s
                && t.galley.job.text == needle
            {
                found = Some(t.pos + t.galley.size() * 0.5);
            }
        });
    }
    found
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
        "Make this the home",
        "This computer runs the work and stays on.",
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
fn home_ctrl_starts_home_service_from_h1_publishes_board_and_executes_inbound_action() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let tail_ip = simulated_tailnet_ip();
    app.template_config.sync.guided_setup = true;
    app.sync.flags[3] = true;
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![tail_ip]),
        device_name: Some("cloud-node".into()),
        dns_name: Some("cloud-node.example.ts.net.".into()),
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

    let _ = click_label(&ctx, &mut app, "Make this the home");
    assert_eq!(app.template_config.sync.mode, SyncMode::Home);
    assert!(!app.template_config.sync.node_id.is_empty());
    assert!(app.template_config.sync.effective_hub_url().is_empty());
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::Home
    );

    wait_app_cond(&ctx, &mut app, "Home service started & online", |a| {
        a.sync.home.snapshot.is_some() && a.sync.is_online()
    });
    let port = app.sync.home.snapshot.as_ref().expect("snapshot").listen_port;
    let tail_ws_url = format!("ws://{}/sync", SocketAddr::new(tail_ip, port));
    let code = app
        .sync
        .home_service
        .as_ref()
        .expect("home service")
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .create_code(SyncDeviceRole::Full)
        .expect("create code")
        .code()
        .to_owned();

    let mut away = start_away_sub(
        &tail_ws_url,
        &code,
        &tmp.path().join("away-w10a.sqlite"),
        "dev-laptop",
        "work-laptop",
        SyncDeviceRole::Full,
    );
    let home_nid = app.template_config.sync.node_id.clone();
    wait_app_cond(&ctx, &mut app, "away receives home board summary", |_| {
        away.is_online()
            && away
                .board_summary()
                .is_some_and(|b| b.panels.iter().any(|p| p.name == "agent-shell"))
    });
    away.send_board_action(
        &home_nid,
        SyncBoardAction {
            action: Some(SyncBoardActionKind::CreateWorkspace(SyncCreateWorkspaceAction {
                name: "FromAway".into(),
                ..Default::default()
            })),
        },
    )
    .expect("send board action");
    wait_app_cond(&ctx, &mut app, "home executes inbound CreateWorkspace", |a| {
        a.board.workspaces.iter().any(|w| w.name == "FromAway")
    });
    assert!(away.shutdown(Duration::from_secs(1)));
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
    };

    // Simulate an in-flight start whose generation is superseded before its event arrives.
    app.sync.cfg_gen.2 = 1;
    let root = app.session_store.home().root().to_path_buf();
    let cfg = app.template_config.clone();
    app.sync.dispatch_start_home(&root, &cfg, &ctx);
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
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![tail_ip]),
        device_name: Some("cloud-node".into()),
        dns_name: Some("cloud-node.example.ts.net.".into()),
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
    let _ = click_label(&ctx, &mut app, "Make this the home");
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

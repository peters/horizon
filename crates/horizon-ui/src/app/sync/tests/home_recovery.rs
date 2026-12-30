use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener};
use std::time::{Duration, Instant};

use egui::epaint::Shape;
use egui::{Context, Event, FullOutput, Modifiers, OutputCommand, PointerButton, Rect};
use horizon_core::sync::{
    HomeTailnetDiscovery, HomeTailscaleStatus, SavedHome, SyncBoardSummary, SyncHomeConfig, SyncHomeService, SyncMode,
    SyncPanelKind, SyncRole, TailscaleRecoveryAction, TailscaleRecoveryOutcome,
};

use super::{add_local_terminal, attach_stub_subscriber, mk_node, mk_panel, mk_ws};
use crate::app::HorizonApp;
use crate::app::sync::CtrlOp;
use crate::app::sync::home_ctrl::{HomeStartOverrides, HomeWorkerEvent, HomeWorkerOp};
use crate::app::sync::ui::popover::{SyncPopoverRoute, SyncPopoverView, resolve_popover_route};
use crate::app::test_support::{raw_input, test_app};
use crate::home_cli::format::HomeStatusView;

fn simulated_tailnet_ip() -> IpAddr {
    if TcpListener::bind("127.0.0.2:0").is_ok() {
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
    } else {
        IpAddr::V6(Ipv6Addr::LOCALHOST)
    }
}

fn wait_app_cond(ctx: &Context, app: &mut HorizonApp, desc: &str, mut pred: impl FnMut(&mut HorizonApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !pred(app) {
        assert!(Instant::now() < deadline, "timed out waiting for {desc}");
        let _ = app.poll_sync(ctx, false);
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn sample_saved_home() -> SavedHome {
    SavedHome {
        id: "studio-home".into(),
        name: "Studio".into(),
        address: "100.64.0.10:8787".into(),
        role: SyncRole::Full,
        paired_at_ms: 1_000,
        last_used_ms: 2_000,
    }
}

#[test]
fn open_or_start_local_home_is_idempotent_and_preserves_service_and_active_code() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let tail_ip = simulated_tailnet_ip();
    app.template_config.sync.guided_setup = true;
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![tail_ip]),
        device_name: Some("cloud-node".into()),
        dns_name: Some("cloud-node.example.ts.net.".into()),
        ..HomeStartOverrides::default()
    };

    app.open_or_start_local_home(&ctx);
    assert!(app.sync.flags[3]);
    assert_eq!(app.sync.draft.popover_view, SyncPopoverView::Home);
    assert_eq!(app.template_config.sync.mode, SyncMode::Home);

    wait_app_cond(&ctx, &mut app, "initial home start", |a| {
        a.sync.home.snapshot.is_some() && a.sync.home.active_code.is_some() && a.sync.is_online()
    });

    let gen_first = app.sync.cfg_gen.2;
    let first_port = app.sync.home.snapshot.as_ref().expect("snapshot").listen_port;
    let first_code_id = app.sync.home.active_code.as_ref().expect("code").code_id.clone();
    let first_code_val = app
        .sync
        .home
        .active_code
        .as_ref()
        .expect("code")
        .canonical_code
        .as_str()
        .to_owned();

    // Closing popover and calling open_or_start_local_home again opens Home status
    // without restarting the service or rotating the still-valid pairing code.
    app.sync.flags[3] = false;
    app.sync.draft.popover_view = SyncPopoverView::Auto;
    app.open_or_start_local_home(&ctx);

    assert!(app.sync.flags[3]);
    assert_eq!(app.sync.draft.popover_view, SyncPopoverView::Home);
    assert_eq!(app.sync.cfg_gen.2, gen_first);
    assert!(!app.sync.home.is_starting());
    assert_eq!(
        app.sync.home.snapshot.as_ref().expect("snapshot").listen_port,
        first_port
    );
    let second_code = app.sync.home.active_code.as_ref().expect("same active code");
    assert_eq!(second_code.code_id, first_code_id);
    assert_eq!(second_code.canonical_code.as_str(), first_code_val);

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn away_to_home_preserves_saved_homes_rolls_back_on_failed_start_and_keeps_homes_after_stop() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let tail_ip = simulated_tailnet_ip();
    app.template_config.sync.guided_setup = true;
    app.template_config
        .sync
        .upsert_home(sample_saved_home())
        .expect("save studio home");
    assert!(app.template_config.sync.select_active_home("studio-home", 3_000));
    app.template_config.sync.enabled = true;

    let local_ws = app.board.create_workspace_at("LocalWork", [0.0, 0.0]);
    add_local_terminal(
        &mut app,
        local_ws,
        101,
        "local-term-1",
        "local-shell",
        ([20.0, 60.0], [500.0, 320.0]),
    );
    attach_stub_subscriber(&mut app, &tmp, "away-device");
    let remote_sum = SyncBoardSummary {
        store_id: "store-studio".into(),
        board_rev: 1,
        nodes: vec![mk_node("studio-node", "Studio", true)],
        workspaces: vec![mk_ws("studio-node", "ws-r", "RemoteWS", 0, [800.0, 0.0], 1)],
        panels: vec![mk_panel(
            ("studio-node", "ws-r", "p-r1"),
            "remote-shell",
            SyncPanelKind::Shell,
            0,
            ([820.0, 60.0], [500.0, 320.0]),
        )],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(
        app.sync
            .reconcile(&app.template_config, &remote_sum, &mut app.board, &wake)
    );
    assert_eq!(app.board.workspaces.len(), 2);

    // Block worker so we can deterministically inject a failed Started event for the first attempt.
    let (hold_tx, hold_rx) = std::sync::mpsc::channel();
    assert!(app.sync.send_op(None, CtrlOp::HoldUntil(hold_rx)));

    app.open_or_start_local_home(&ctx);
    assert_eq!(app.template_config.sync.mode, SyncMode::Home);
    assert_eq!(app.template_config.sync.homes.len(), 1);
    assert!(app.sync.home.prev_away_config.is_some());
    assert!(app.sync.panels.is_empty(), "remote mirrors must clear for local board");
    assert_eq!(app.board.workspaces.len(), 1);
    assert_eq!(app.board.workspaces[0].name, "LocalWork");

    let failed_gen = app.sync.cfg_gen.2;
    app.sync.handle_home_event(HomeWorkerEvent::Started {
        generation: failed_gen,
        result: Err("could not bind local home port".into()),
    });
    let _ = app.poll_sync(&ctx, false);

    assert_eq!(
        app.template_config.sync.mode,
        SyncMode::Away,
        "failed start from away must restore previous away mode"
    );
    assert_eq!(app.template_config.sync.active_home_id.as_deref(), Some("studio-home"));
    assert_eq!(app.template_config.sync.homes.len(), 1);
    assert_eq!(app.sync.status_error.as_deref(), Some("could not bind local home port"));
    assert!(app.sync.home.prev_away_config.is_none());

    let _ = hold_tx.send(());

    // Now start local home cleanly and verify saved homes remain intact after both start and stop.
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![tail_ip]),
        device_name: Some("local-laptop".into()),
        dns_name: Some("local-laptop.example.ts.net.".into()),
        ..HomeStartOverrides::default()
    };
    app.open_or_start_local_home(&ctx);
    wait_app_cond(&ctx, &mut app, "local home started from away", |a| {
        a.sync.home.snapshot.is_some() && a.sync.is_online()
    });
    assert!(app.sync.home.prev_away_config.is_none());
    assert_eq!(app.template_config.sync.homes.len(), 1);
    assert_eq!(app.template_config.sync.homes[0].id, "studio-home");
    assert_eq!(app.board.workspaces.len(), 1);
    assert_eq!(app.board.workspaces[0].name, "LocalWork");

    app.stop_guided_home_mode(&ctx);
    assert_eq!(app.template_config.sync.mode, SyncMode::Off);
    assert_eq!(app.template_config.sync.homes.len(), 1);
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::ConnectedAway,
        "stopping home mode with saved homes routes back to the Homes list"
    );

    app.select_saved_sync_home("studio-home", &ctx);
    assert_eq!(app.template_config.sync.mode, SyncMode::Away);
    assert_eq!(app.template_config.sync.active_home_id.as_deref(), Some("studio-home"));

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

fn assert_tailscale_recovery_events(app: &mut HorizonApp, generation: u64) {
    app.sync.handle_home_event(HomeWorkerEvent::TailscaleRecovered {
        generation,
        outcome: TailscaleRecoveryOutcome::OpenUrl("https://login.tailscale.com/a/live".into()),
    });
    assert_eq!(
        app.sync.home.take_pending_open_url().as_deref(),
        Some("https://login.tailscale.com/a/live")
    );
    app.sync.handle_home_event(HomeWorkerEvent::TailscaleRecovered {
        generation,
        outcome: TailscaleRecoveryOutcome::ManualCommand {
            command: "sudo tailscale up".into(),
            reason: "administrator permission required".into(),
        },
    });
    assert_eq!(
        app.sync.home.tailscale_manual_hint,
        Some(("sudo tailscale up".into(), "administrator permission required".into()))
    );
}

#[test]
fn tailscale_probe_transition_rebinds_without_restart() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let tail_ip = simulated_tailnet_ip();
    app.template_config.sync.guided_setup = true;
    app.sync.flags[3] = true;
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(Vec::new()),
        device_name: Some("cloud-node".into()),
        dns_name: None,
        tailscale_status_override: Some(HomeTailscaleStatus::SignedOut {
            auth_url: Some("https://login.tailscale.com/a/abc123".into()),
        }),
    };

    app.open_or_start_local_home(&ctx);
    wait_app_cond(&ctx, &mut app, "signed-out loopback home started", |a| {
        a.sync.home.snapshot.is_some()
    });

    let snap = app.sync.home.snapshot.as_ref().expect("snapshot");
    assert!(!snap.tailnet_reachable);
    assert!(!app.sync.home.invitation_ready());
    assert_eq!(
        snap.tailscale_status,
        HomeTailscaleStatus::SignedOut {
            auth_url: Some("https://login.tailscale.com/a/abc123".into()),
        }
    );

    let gen_signed_out = app.sync.cfg_gen.2;
    app.sync.handle_home_event(HomeWorkerEvent::TailscaleProbed {
        generation: gen_signed_out,
        discovery: HomeTailnetDiscovery {
            tailscale_online: false,
            tailscale_status: HomeTailscaleStatus::Stopped,
            device_name: "cloud-node".into(),
            dns_name: None,
            tailnet_ips: Vec::new(),
        },
    });
    assert_eq!(app.sync.home.tailscale_status(), Some(&HomeTailscaleStatus::Stopped));
    let mut refreshed = app.sync.home.snapshot.clone().expect("snap");
    refreshed.tailscale_status = HomeTailscaleStatus::SignedOut { auth_url: None };
    app.sync.handle_home_event(HomeWorkerEvent::Refreshed {
        generation: gen_signed_out,
        result: Ok(Box::new(refreshed)),
    });
    assert_eq!(
        app.sync.home.tailscale_status(),
        Some(&HomeTailscaleStatus::Stopped),
        "periodic refresh must preserve fresher probed tailscale status"
    );

    assert_tailscale_recovery_events(&mut app, gen_signed_out);

    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![tail_ip]),
        device_name: Some("cloud-node".into()),
        dns_name: Some("cloud-node.example.ts.net.".into()),
        tailscale_status_override: None,
    };
    app.sync.handle_home_event(HomeWorkerEvent::TailscaleProbed {
        generation: gen_signed_out,
        discovery: HomeTailnetDiscovery {
            tailscale_online: true,
            tailscale_status: HomeTailscaleStatus::Ready,
            device_name: "cloud-node".into(),
            dns_name: Some("cloud-node.example.ts.net".into()),
            tailnet_ips: vec![tail_ip],
        },
    });
    wait_app_cond(&ctx, &mut app, "automatic tailnet rebind", |a| {
        a.sync.cfg_gen.2 > gen_signed_out
            && a.sync.home.snapshot.as_ref().is_some_and(|s| s.tailnet_reachable)
            && a.sync.home.active_code.is_some()
    });

    assert!(app.sync.home.invitation_ready());
    assert_eq!(app.sync.home.tailscale_status(), Some(&HomeTailscaleStatus::Ready));
    assert!(app.sync.home.tailscale_manual_hint.is_none());
    let link = app
        .sync
        .home
        .active_code
        .as_ref()
        .expect("rebound active code")
        .pairing_link
        .as_str();
    assert!(
        link.starts_with("horizon://pair?home=cloud-node.example.ts.net:"),
        "expected tailnet pairing link after rebind, got {link}"
    );

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn loopback_only_retry_clears_error_and_rebinds_home() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let tail_ip = simulated_tailnet_ip();
    app.template_config.sync.guided_setup = true;
    app.sync.flags[3] = true;
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(Vec::new()),
        device_name: Some("cloud-node".into()),
        dns_name: None,
        tailscale_status_override: Some(HomeTailscaleStatus::LoopbackOnly),
    };

    app.open_or_start_local_home(&ctx);
    wait_app_cond(&ctx, &mut app, "loopback-only snapshot", |a| {
        a.sync
            .home
            .snapshot
            .as_ref()
            .is_some_and(|s| s.tailscale_status == HomeTailscaleStatus::LoopbackOnly && !s.tailnet_reachable)
    });

    app.sync.status_error = Some("stale network error".into());
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![tail_ip]),
        device_name: Some("cloud-node".into()),
        dns_name: Some("cloud-node.example.ts.net.".into()),
        tailscale_status_override: None,
    };
    let gen_before_retry = app.sync.cfg_gen.2;
    app.retry_home_tailscale(&ctx);
    assert!(app.sync.status_error.is_none());
    assert!(app.sync.cfg_gen.2 > gen_before_retry);
    wait_app_cond(&ctx, &mut app, "retry recovered tailnet reachability", |a| {
        a.sync.home.snapshot.as_ref().is_some_and(|s| s.tailnet_reachable)
    });
    assert_eq!(app.sync.home.tailscale_status(), Some(&HomeTailscaleStatus::Ready));

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn unchanged_unbindable_tailnet_ips_do_not_trigger_rebind_loop_until_retry() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let unbindable_ip: IpAddr = "100.64.99.99".parse().expect("tailnet ip");
    app.template_config.sync.guided_setup = true;
    app.sync.flags[3] = true;
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(Vec::new()),
        device_name: Some("cloud-node".into()),
        dns_name: None,
        tailscale_status_override: Some(HomeTailscaleStatus::LoopbackOnly),
    };

    app.open_or_start_local_home(&ctx);
    wait_app_cond(&ctx, &mut app, "loopback-only snapshot", |a| {
        a.sync
            .home
            .snapshot
            .as_ref()
            .is_some_and(|s| s.tailscale_status == HomeTailscaleStatus::LoopbackOnly && !s.tailnet_reachable)
    });

    let gen1 = app.sync.cfg_gen.2;
    let ready_probe = HomeTailnetDiscovery {
        tailscale_status: HomeTailscaleStatus::Ready,
        tailscale_online: true,
        device_name: "cloud-node".into(),
        dns_name: Some("cloud-node.example.ts.net".into()),
        tailnet_ips: vec![unbindable_ip],
    };

    // First probe with new IP triggers one rebind attempt (which stays loopback-only under overrides).
    app.sync.handle_home_event(HomeWorkerEvent::TailscaleProbed {
        generation: gen1,
        discovery: ready_probe.clone(),
    });
    wait_app_cond(&ctx, &mut app, "first rebind settled", |a| {
        a.sync.cfg_gen.2 > gen1 && !a.sync.home.is_starting() && a.sync.home.snapshot.is_some()
    });

    // Repeated probe reporting the same IP must not keep restarting the service in a loop.
    let gen2 = app.sync.cfg_gen.2;
    app.sync.handle_home_event(HomeWorkerEvent::TailscaleProbed {
        generation: gen2,
        discovery: ready_probe,
    });
    let _ = app.poll_sync(&ctx, false);
    assert_eq!(app.sync.cfg_gen.2, gen2);

    // Explicit Retry clears the guard and dispatches a fresh start immediately.
    app.retry_home_tailscale(&ctx);
    assert!(app.sync.cfg_gen.2 > gen2);

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn home_status_view_exposes_tailscale_status_and_tailnet_reachable() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join(".horizon");
    std::fs::create_dir_all(&root).expect("create root");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    }

    let missing_cfg = SyncHomeConfig::new(root.clone(), "node-missing", "node-missing")
        .with_port(0)
        .with_tailnet_ips(Vec::new())
        .with_tailscale_status_override(HomeTailscaleStatus::Missing);
    let mut missing_svc = SyncHomeService::start(missing_cfg).expect("start missing home");
    let missing_view = HomeStatusView::from_service(&missing_svc).expect("missing view");
    assert_eq!(missing_view.tailscale_status, HomeTailscaleStatus::Missing);
    assert!(!missing_view.tailnet_reachable);
    missing_svc.stop(Duration::from_secs(1));

    let tail_ip = simulated_tailnet_ip();
    let ready_cfg = SyncHomeConfig::new(root, "node-ready", "node-ready")
        .with_port(0)
        .with_tailnet_ips(vec![tail_ip])
        .with_tailnet_metadata("node-ready", Some("node-ready.example.ts.net".into()));
    let mut ready_svc = SyncHomeService::start(ready_cfg).expect("start ready home");
    let ready_view = HomeStatusView::from_service(&ready_svc).expect("ready view");
    assert_eq!(ready_view.tailscale_status, HomeTailscaleStatus::Ready);
    assert!(ready_view.tailnet_reachable);
    ready_svc.stop(Duration::from_secs(1));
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

fn find_text_rect(out: &FullOutput, needle: &str) -> Option<Rect> {
    let mut found = None;
    for clipped in &out.shapes {
        visit_shape(&clipped.shape, &mut |s| {
            if found.is_none()
                && let Shape::Text(t) = s
                && t.galley.job.text == needle
            {
                found = Some(Rect::from_min_size(t.pos, t.galley.size()));
            }
        });
    }
    found
}

fn find_texture_mesh_rects(out: &FullOutput, tex_id: egui::TextureId) -> Vec<Rect> {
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

fn run_frame(ctx: &Context, app: &mut HorizonApp, events: Vec<Event>) -> FullOutput {
    let mut raw = raw_input([1_280.0, 820.0], None);
    raw.events = events;
    let mut out = ctx.run_ui(raw, |ui| {
        app.render_toolbar(ui.ctx());
    });
    out.textures_delta.clear();
    out
}

fn settled_frame(ctx: &Context, app: &mut HorizonApp) -> FullOutput {
    let _ = run_frame(ctx, app, Vec::new());
    run_frame(ctx, app, Vec::new())
}

fn click_button(ctx: &Context, app: &mut HorizonApp, label: &str) -> FullOutput {
    let frame = settled_frame(ctx, app);
    let pos = find_text_rect(&frame, label)
        .unwrap_or_else(|| panic!("expected button '{label}' in {:?}", collect_texts(&frame)))
        .center();
    let events = vec![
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
    ];
    run_frame(ctx, app, events)
}

fn assert_invitation_hidden(app: &HorizonApp, texts: &[String]) {
    assert!(
        texts.iter().any(|t| t == "Tailscale needed"),
        "expected warning pill 'Tailscale needed' in {texts:?}"
    );
    for forbidden in ["Scan with Horizon on iPhone", "Copy link", "ADD A DEVICE"] {
        assert!(
            !texts.iter().any(|t| t == forbidden),
            "invitation element '{forbidden}' must be hidden when tailnet is unreachable: {texts:?}"
        );
    }
    assert!(
        app.sync.home.pairing_qr.is_empty(),
        "pairing QR cache must stay empty while tailnet is unreachable"
    );
}

fn set_non_ready_status(app: &mut HorizonApp, status: HomeTailscaleStatus) {
    let snap = app.sync.home.snapshot.as_mut().expect("home snapshot");
    snap.tailnet_reachable = false;
    snap.tailscale_online = false;
    snap.tailscale_status = status;
}

fn assert_missing_tailscale_ui(ctx: &Context, app: &mut HorizonApp) {
    let missing_texts = collect_texts(&settled_frame(ctx, app));
    assert_invitation_hidden(app, &missing_texts);
    for expected in [
        "Install Tailscale to share this home",
        "Install Tailscale on this computer and your phone so they can connect directly. You can also ask an agent in Horizon to install Tailscale for you.",
        "Open tailscale.com/download",
        "Check again",
    ] {
        assert!(missing_texts.iter().any(|t| t == expected), "missing '{expected}'");
    }
    let dl_out = click_button(ctx, app, "Open tailscale.com/download");
    assert!(dl_out.platform_output.commands.iter().any(|cmd| matches!(
        cmd,
        OutputCommand::OpenUrl(open) if open.url == "https://tailscale.com/download" && open.new_tab
    )));
}

fn assert_stopped_tailscale_ui(
    ctx: &Context,
    app: &mut HorizonApp,
    stub_rx: &std::sync::mpsc::Receiver<(Option<Context>, CtrlOp)>,
) {
    set_non_ready_status(app, HomeTailscaleStatus::Stopped);
    let stopped_texts = collect_texts(&settled_frame(ctx, app));
    assert_invitation_hidden(app, &stopped_texts);
    for expected in [
        "Tailscale is stopped",
        "Start Tailscale on this computer. Horizon checks in the background and shows the pairing code as soon as Tailscale is ready.",
        "Start Tailscale",
        "Check again",
    ] {
        assert!(stopped_texts.iter().any(|t| t == expected), "missing '{expected}'");
    }
    let _ = click_button(ctx, app, "Start Tailscale");
    assert!(app.sync.home.tailscale_recovering);
    assert!(matches!(
        stub_rx.try_recv(),
        Ok((
            _,
            CtrlOp::Home(HomeWorkerOp::RecoverTailscale {
                action: TailscaleRecoveryAction::Start,
                ..
            })
        ))
    ));
    let checking_texts = collect_texts(&settled_frame(ctx, app));
    assert!(checking_texts.iter().any(|t| t == "Checking Tailscale…"));

    let gen_now = app.sync.cfg_gen.2;
    app.sync.handle_home_event(HomeWorkerEvent::TailscaleRecovered {
        generation: gen_now,
        outcome: TailscaleRecoveryOutcome::ManualCommand {
            command: "sudo tailscale up".into(),
            reason: "administrator permission required".into(),
        },
    });
    let hint_texts = collect_texts(&settled_frame(ctx, app));
    assert!(hint_texts.iter().any(|t| t == "administrator permission required"));
    assert!(hint_texts.iter().any(|t| t == "sudo tailscale up"));
    let copy_cmd_out = click_button(ctx, app, "Copy command");
    assert!(copy_cmd_out.platform_output.commands.iter().any(|cmd| matches!(
        cmd,
        OutputCommand::CopyText(txt) if txt == "sudo tailscale up"
    )));
}

fn click_pos(ctx: &Context, app: &mut HorizonApp, pos: egui::Pos2) -> egui::FullOutput {
    run_frame(
        ctx,
        app,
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
        ],
    )
}

fn assert_signed_out_tailscale_ui(
    ctx: &Context,
    app: &mut HorizonApp,
    stub_rx: &std::sync::mpsc::Receiver<(Option<Context>, CtrlOp)>,
) {
    set_non_ready_status(
        app,
        HomeTailscaleStatus::SignedOut {
            auth_url: Some("https://login.tailscale.com/a/ui-direct".into()),
        },
    );
    app.sync.home.tailscale_manual_hint = None;
    let signed_out_texts = collect_texts(&settled_frame(ctx, app));
    assert_invitation_hidden(app, &signed_out_texts);
    for expected in [
        "Sign in to Tailscale",
        "Sign in to Tailscale on this computer. The pairing invitation appears automatically after sign-in, with no Horizon restart.",
        "Check again",
    ] {
        assert!(signed_out_texts.iter().any(|t| t == expected), "missing '{expected}'");
    }
    let sign_in_frame = settled_frame(ctx, app);
    let mut sign_in_rects = Vec::new();
    for clipped in &sign_in_frame.shapes {
        visit_shape(&clipped.shape, &mut |s| {
            if let Shape::Text(t) = s
                && t.galley.job.text == "Sign in to Tailscale"
            {
                sign_in_rects.push(Rect::from_min_size(t.pos, t.galley.size()));
            }
        });
    }
    sign_in_rects.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
    assert!(sign_in_rects.len() >= 2, "expected title and button for SignedOut");
    let sign_in_btn_pos = sign_in_rects.last().expect("sign-in button").center();
    let sign_in_out = click_pos(ctx, app, sign_in_btn_pos);
    assert!(sign_in_out.platform_output.commands.iter().any(|cmd| matches!(
        cmd,
        OutputCommand::OpenUrl(open) if open.url == "https://login.tailscale.com/a/ui-direct" && open.new_tab
    )));
    assert!(matches!(
        stub_rx.try_recv(),
        Ok((_, CtrlOp::Home(HomeWorkerOp::ProbeTailscale { .. })))
    ));

    set_non_ready_status(app, HomeTailscaleStatus::SignedOut { auth_url: None });
    app.sync.home.tailscale_probing = false;
    let _ = click_pos(ctx, app, sign_in_btn_pos);
    assert!(matches!(
        stub_rx.try_recv(),
        Ok((
            _,
            CtrlOp::Home(HomeWorkerOp::RecoverTailscale {
                action: TailscaleRecoveryAction::SignIn,
                ..
            })
        ))
    ));
    app.sync.handle_home_event(HomeWorkerEvent::TailscaleRecovered {
        generation: app.sync.cfg_gen.2,
        outcome: TailscaleRecoveryOutcome::OpenUrl("https://login.tailscale.com/a/from-worker".into()),
    });
    let drained_out = run_frame(ctx, app, Vec::new());
    assert!(drained_out.platform_output.commands.iter().any(|cmd| matches!(
        cmd,
        OutputCommand::OpenUrl(open) if open.url == "https://login.tailscale.com/a/from-worker" && open.new_tab
    )));
}

fn assert_loopback_to_ready_tailscale_ui(ctx: &Context, app: &mut HorizonApp, tail_ip: IpAddr) {
    set_non_ready_status(app, HomeTailscaleStatus::LoopbackOnly);
    let loopback_texts = collect_texts(&settled_frame(ctx, app));
    assert_invitation_hidden(app, &loopback_texts);
    for expected in [
        "Home is reachable on this computer only",
        "Horizon could not bind a tailnet address yet. Make sure Tailscale is connected on this computer and retry.",
        "Retry tailnet listener",
    ] {
        assert!(loopback_texts.iter().any(|t| t == expected), "missing '{expected}'");
    }

    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![tail_ip]),
        device_name: Some("cloud-node".into()),
        dns_name: Some("cloud-node.example.ts.net.".into()),
        tailscale_status_override: None,
    };
    let _ = click_button(ctx, app, "Retry tailnet listener");
    wait_app_cond(ctx, app, "tailnet ready with live invitation", |a| {
        a.sync.home.invitation_ready() && a.sync.home.active_code.is_some()
    });

    let ready_frame = settled_frame(ctx, app);
    let ready_texts = collect_texts(&ready_frame);
    for expected in ["Home", "Scan with Horizon on iPhone", "Copy link", "New code"] {
        assert!(
            ready_texts.iter().any(|t| t == expected),
            "expected '{expected}' once Tailscale is ready: {ready_texts:?}"
        );
    }
    let tex_id = app
        .sync
        .home
        .pairing_qr
        .texture_id()
        .expect("QR texture populated once ready");
    let qr_rects = find_texture_mesh_rects(&ready_frame, tex_id);
    assert_eq!(qr_rects.len(), 1);
    let caption_rect = find_text_rect(&ready_frame, "Scan with Horizon on iPhone").expect("QR caption rect");
    assert!(
        caption_rect.max.y <= qr_rects[0].min.y,
        "caption ({caption_rect:?}) must be above QR ({:?})",
        qr_rects[0]
    );
}

#[test]
fn tailscale_guidance_ui_covers_all_four_states_and_unlocks_qr_on_ready() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let tail_ip = simulated_tailnet_ip();
    app.template_config.sync.guided_setup = true;
    app.sync.flags[3] = true;
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(Vec::new()),
        device_name: Some("cloud-node".into()),
        dns_name: None,
        tailscale_status_override: Some(HomeTailscaleStatus::Missing),
    };

    app.open_or_start_local_home(&ctx);
    wait_app_cond(&ctx, &mut app, "missing-tailscale home started", |a| {
        a.sync.home.snapshot.is_some()
    });

    assert_missing_tailscale_ui(&ctx, &mut app);

    let real_worker = app.sync.worker.0.take();
    let (stub_tx, stub_rx) = std::sync::mpsc::channel();
    app.sync.worker.0 = Some(stub_tx);

    assert_stopped_tailscale_ui(&ctx, &mut app, &stub_rx);
    assert_signed_out_tailscale_ui(&ctx, &mut app, &stub_rx);

    app.sync.worker.0 = real_worker;
    assert_loopback_to_ready_tailscale_ui(&ctx, &mut app, tail_ip);

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn tailscale_guidance_back_to_previous_home_rolls_back_away_config() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.template_config.sync.guided_setup = true;
    app.template_config
        .sync
        .upsert_home(sample_saved_home())
        .expect("save studio home");
    assert!(app.template_config.sync.select_active_home("studio-home", 3_000));
    app.template_config.sync.enabled = true;
    app.sync.flags[3] = true;
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(Vec::new()),
        device_name: Some("cloud-node".into()),
        dns_name: None,
        tailscale_status_override: Some(HomeTailscaleStatus::Stopped),
    };

    app.open_or_start_local_home(&ctx);
    wait_app_cond(&ctx, &mut app, "stopped-tailscale home started", |a| {
        a.sync.home.snapshot.is_some()
    });
    assert!(
        app.sync.home.prev_away_config.is_some(),
        "prev_away_config must remain set while Tailscale is not ready"
    );

    let texts = collect_texts(&settled_frame(&ctx, &mut app));
    assert!(
        texts.iter().any(|t| t == "Back to previous home"),
        "expected rollback button when previous away board exists: {texts:?}"
    );
    let _ = click_button(&ctx, &mut app, "Back to previous home");
    assert_eq!(app.template_config.sync.mode, SyncMode::Away);
    assert_eq!(app.template_config.sync.active_home_id.as_deref(), Some("studio-home"));
    assert!(app.sync.home.prev_away_config.is_none());

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn a_change_of_the_conversation_setting_starts_the_home_again_one_time() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.template_config.sync.guided_setup = true;
    app.template_config.sync.mode = SyncMode::Home;
    app.template_config.features.conversation_view = false;
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![simulated_tailnet_ip()]),
        device_name: Some("cloud-node".into()),
        dns_name: None,
        ..HomeStartOverrides::default()
    };
    wait_app_cond(&ctx, &mut app, "home without conversations", |a| {
        a.sync.home_service.is_some() && a.sync.is_online()
    });
    let first = app.sync.cfg_gen.2;

    app.template_config.features.conversation_view = true;
    let _ = app.poll_sync(&ctx, false);
    assert!(
        app.sync.home.is_starting(),
        "the home must start again to send conversations"
    );
    wait_app_cond(&ctx, &mut app, "home with conversations", |a| {
        a.sync.home_service.is_some() && !a.sync.home.is_starting() && a.sync.is_online()
    });
    for _ in 0..3 {
        let _ = app.poll_sync(&ctx, false);
    }
    assert_eq!(app.sync.cfg_gen.2, first.wrapping_add(1), "one change is one start");

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

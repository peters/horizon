mod compact;
mod conversation_setting;
mod paired_devices;
mod terminal_links;

#[cfg(unix)]
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use egui::epaint::Shape;
use egui::{Context, FullOutput, Pos2, RawInput, Rect, Vec2};
use horizon_core::sync::{
    DiscoveredHome, PairingLink, SavedHome, SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncMode, SyncNodeCatalog,
    SyncPanelKind, SyncPanelRegistration, SyncRole, SyncWorkspaceSummary, format_pairing_link,
};
use horizon_core::{Config, Terminal};
use zeroize::Zeroizing;

use super::super::board_mode::BoardViewMode;
use super::super::ui::SyncVisualState;
use super::super::ui::popover::{
    SyncPopoverRoute, SyncPopoverView, format_paired_date, format_relative_last_used, friendly_away_error,
    resolve_popover_route,
};
use super::super::ui::state::{
    MAX_TOOLBAR_SYNC_WIDTH, MIN_TOOLBAR_SYNC_WIDTH, SyncControlState, toolbar_sync_width_for_text,
};
use crate::app::HorizonApp;
use crate::app::test_support::test_app;

fn collect_rendered_texts(output: &FullOutput) -> Vec<String> {
    output
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            Shape::Text(text) => Some(text.galley.text().to_string()),
            _ => None,
        })
        .collect()
}

fn render_sync_frame(ctx: &Context, app: &mut HorizonApp) -> Vec<String> {
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1_280.0, 820.0))),
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        app.render_toolbar(ui.ctx());
        app.render_sync_popover(ui.ctx());
    });
    let texts = collect_rendered_texts(&out);
    out.textures_delta.clear();
    texts
}

fn mk_discovered(name: &str, host: &str, port: u16, addr: &str) -> DiscoveredHome {
    DiscoveredHome {
        name: name.into(),
        host: host.into(),
        port,
        addr: addr.parse().expect("addr"),
        ws_url: format!("ws://{host}:{port}/sync"),
        node_id: name.into(),
    }
}

fn start_fast_home(root: &Path, node_id: &str, display_name: &str) -> SyncHomeService {
    let mut cfg = SyncHomeConfig::new(root.to_path_buf(), node_id, display_name).with_port(0);
    (cfg.ping_interval, cfg.silence_timeout, cfg.hello_timeout) = (
        Duration::from_millis(200),
        Duration::from_secs(5),
        Duration::from_secs(1),
    );
    (
        cfg.flush_interval,
        cfg.poll_interval,
        cfg.reconnect_min,
        cfg.reconnect_max,
    ) = (
        Duration::from_millis(20),
        Duration::from_millis(15),
        Duration::from_millis(40),
        Duration::from_millis(150),
    );
    let svc = SyncHomeService::start(cfg).expect("start SyncHomeService");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !svc.is_online() {
        assert!(Instant::now() < deadline, "timed out waiting for {node_id} online");
        sleep(Duration::from_millis(15));
    }
    svc
}

fn build_home_catalog(ws_names: &[&str], panels: &[(&str, &str, &str)]) -> (Vec<Terminal>, SyncNodeCatalog) {
    let workspaces = ws_names
        .iter()
        .enumerate()
        .map(|(i, name)| SyncWorkspaceSummary {
            workspace_id: format!("ws-{i}"),
            name: (*name).into(),
            sort_order: u32::try_from(i).unwrap_or(0),
            ..Default::default()
        })
        .collect();
    let mut terms = Vec::with_capacity(panels.len());
    let mut regs = Vec::with_capacity(panels.len());
    for (i, &(pid, ws_id, title)) in panels.iter().enumerate() {
        let (term, _) = Terminal::spawn_synced_mirror(24, 80, 200);
        let mut reg = SyncPanelRegistration::new(pid, ws_id, title, SyncPanelKind::Shell, Some(term.sync_handle()));
        reg.summary.sort_order = u32::try_from(i).unwrap_or(0);
        regs.push(reg);
        terms.push(term);
    }
    (
        terms,
        SyncNodeCatalog {
            workspaces,
            panels: regs,
            machines: Vec::new(),
            pending_restart: None,
            desktops: Vec::new(),
        },
    )
}

fn pump_until(ctx: &Context, app: &mut HorizonApp, desc: &str, mut cond: impl FnMut(&mut HorizonApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !cond(app) {
        assert!(Instant::now() < deadline, "timed out waiting for {desc}");
        let _ = app.poll_sync(ctx, false);
        sleep(Duration::from_millis(15));
    }
}

#[test]
fn a1_connect_home_view_autofills_pairing_link_and_omits_legacy_hub_fields() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.template_config.sync.guided_setup = true;
    app.sync.away.set_discovered_homes_for_test(Some(vec![
        mk_discovered("cloud-node", "cloud-node.ts.net", 8787, "127.0.0.1:8787"),
        mk_discovered("office-desktop", "office-desktop.ts.net", 8787, "127.0.0.1:8788"),
    ]));
    app.open_connect_home_view(SyncPopoverView::ChooseRole);

    let joined = render_sync_frame(&ctx, &mut app).join("\n");
    for req in [
        "Device Sync",
        "Not connected",
        "Connect to a home",
        "Pairing code or pairing link",
        "Home",
        "cloud-node",
        "office-desktop",
        "Found on Tailscale · home is ready",
        "Type an address instead",
        "Name of this device",
        "Pair & Connect",
        "The code sets what this device can do. A pairing link fills the code and the home.",
    ] {
        assert!(joined.contains(req), "missing {req:?} in A1:\n{joined}");
    }
    for bad in [
        "Hub URL",
        "Node ID",
        "Device ID",
        "Full access",
        "View & approve",
        "Publish local",
        "Mirror remote",
    ] {
        assert!(!joined.contains(bad), "unexpected {bad:?} in A1:\n{joined}");
    }
    assert!(!app.sync.away.can_submit_pair());

    app.sync.away.draft.pairing_input =
        Zeroizing::new("horizon://pair?home=office-desktop.ts.net:8787&code=abcd2345".into());
    app.sync.away.on_pairing_input_changed();
    assert_eq!(app.sync.away.draft.pairing_input.as_str(), "ABCD-2345");
    // A matching discovery card can disappear. The reviewed address must stay fixed.
    assert!(app.sync.away.draft.use_manual_address && app.sync.away.can_submit_pair());
    assert!(app.sync.away.draft.reviewing_link);
    assert_eq!(app.sync.away.draft.manual_address, "office-desktop.ts.net:8787");

    app.sync.away.draft.pairing_input = Zeroizing::new("horizon://pair?home=127.0.0.1:9443&code=wxyz6789".into());
    app.sync.away.on_pairing_input_changed();
    assert_eq!(app.sync.away.draft.pairing_input.as_str(), "WXYZ-6789");
    assert!(app.sync.away.draft.use_manual_address && app.sync.away.can_submit_pair());
    assert_eq!(app.sync.away.draft.manual_address, "127.0.0.1:9443");

    assert!(friendly_away_error("HTTP 401 unauthorized", "cloud", true).contains("Make a new code"));
    assert!(friendly_away_error("HTTP 401 unauthorized", "cloud", false).contains("removed this device"));
    assert!(friendly_away_error("HTTP 429 rate limit", "cloud", true).contains("Too many attempts"));
    assert!(friendly_away_error("connection refused", "cloud", false).contains("Cannot reach cloud"));
}

#[test]
fn a1_pairs_real_home_via_short_code_adopts_role_and_writes_per_home_token() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let away_root = tmp.path().join("away-horizon");
    (app.sync.cfg_gen.0, app.sync.flags[4]) = (away_root.clone(), true);
    app.template_config.sync.guided_setup = true;

    let mut home_alpha = start_fast_home(&tmp.path().join("alpha-root"), "home-alpha", "home-alpha");
    let (_alpha_terms, alpha_cat) = build_home_catalog(
        &["horizon", "docs"],
        &[
            ("pa-1", "ws-0", "claude"),
            ("pa-2", "ws-0", "shell"),
            ("pa-3", "ws-1", "notes"),
        ],
    );
    home_alpha.set_catalog(alpha_cat);
    let alpha_addr = home_alpha.tailnet_state().listen_addrs[0];
    let alpha_ws = home_alpha.loopback_ws_url();
    let alpha_id = SavedHome::id_for_address(&alpha_ws).expect("alpha id");

    app.sync.away.set_discovered_homes_for_test(Some(vec![mk_discovered(
        "home-alpha",
        "home-alpha.example.ts.net",
        alpha_addr.port(),
        &alpha_addr.to_string(),
    )]));
    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.away.draft.device_name = "work-laptop".into();
    let code_alpha = home_alpha
        .create_code(SyncDeviceRole::ViewAndApprove)
        .expect("alpha code");
    app.sync.away.draft.pairing_input = Zeroizing::new(code_alpha.code().to_string());
    app.submit_away_pair(&ctx);

    pump_until(&ctx, &mut app, "paired with home-alpha", |a| {
        a.template_config.sync.mode == SyncMode::Away
            && a.sync.panels.len() == 3
            && Config::read_home_sync_token(&away_root, &alpha_id)
                .ok()
                .flatten()
                .is_some()
    });
    assert!(!app.sync.flags[3] && !away_root.join("sync-bearer-token").exists());
    assert!(app.template_config.sync.effective_hub_url().is_empty());
    assert_eq!(
        app.template_config.sync.resolved_hub_url().as_deref(),
        Some(alpha_ws.as_str())
    );
    #[cfg(unix)]
    {
        let tok_file = away_root.join(Config::sync_home_token_filename(&alpha_id).expect("fname"));
        assert_eq!(std::fs::metadata(tok_file).expect("meta").mode() & 0o777, 0o600);
    }
    assert_eq!(
        app.template_config
            .sync
            .active_home()
            .map(|h| (h.name.as_str(), h.role)),
        Some(("home-alpha", SyncRole::ViewAndApprove))
    );
    assert!(matches!(app.board_view_mode(), BoardViewMode::RemoteNode(nid) if nid == "home-alpha"));

    let (_, dev_id, _) = app.template_config.sync.effective_identity();
    let cache_file = away_root.join(format!("sync-cache-{dev_id}-{alpha_id}.sqlite"));
    assert!(
        cache_file.exists(),
        "expected per-home cache file at {}",
        cache_file.display()
    );

    let saved_cfg = app.template_config.clone();
    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));

    // Relaunch with saved config and same HORIZON_HOME: reconnects automatically without re-pairing.
    let (_tmp2, mut restarted) = test_app();
    restarted.template_config = saved_cfg;
    (restarted.sync.cfg_gen.0, restarted.sync.flags[4]) = (away_root.clone(), true);
    pump_until(&ctx, &mut restarted, "restarted away reconnects to saved home", |a| {
        a.sync.is_online()
            && a.sync.panels.len() == 3
            && a.sync.pub_sub.1.as_ref().map(horizon_core::sync::SyncSubscriber::role)
                == Some(SyncDeviceRole::ViewAndApprove)
    });
    assert!(!away_root.join("sync-bearer-token").exists());
    restarted
        .sync
        .shutdown_bounded(&mut restarted.board, Duration::from_secs(2));
    home_alpha.stop(Duration::from_millis(1_500));
}

#[test]
fn two_real_homes_pair_switch_toggle_board_and_unpair_cleanly() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let away_root = tmp.path().join("away-horizon");
    (app.sync.cfg_gen.0, app.sync.flags[4]) = (away_root.clone(), true);
    app.template_config.sync.guided_setup = true;

    let mut home_alpha = start_fast_home(&tmp.path().join("alpha-root"), "home-alpha", "home-alpha");
    let (_alpha_terms, alpha_cat) = build_home_catalog(
        &["horizon", "docs"],
        &[
            ("pa-1", "ws-0", "claude"),
            ("pa-2", "ws-0", "shell"),
            ("pa-3", "ws-1", "notes"),
        ],
    );
    home_alpha.set_catalog(alpha_cat);
    let alpha_addr = home_alpha.tailnet_state().listen_addrs[0];
    let alpha_id = SavedHome::id_for_address(&home_alpha.loopback_ws_url()).expect("alpha id");

    let mut home_beta = start_fast_home(&tmp.path().join("beta-root"), "home-beta", "home-beta");
    let (_beta_terms, beta_cat) = build_home_catalog(&["ops"], &[("pb-1", "ws-0", "deploy")]);
    home_beta.set_catalog(beta_cat);
    let beta_port = home_beta.tailnet_state().listen_addrs[0].port();
    let beta_id = SavedHome::id_for_address(&home_beta.loopback_ws_url()).expect("beta id");

    app.sync.away.set_discovered_homes_for_test(Some(vec![mk_discovered(
        "home-alpha",
        "home-alpha.example.ts.net",
        alpha_addr.port(),
        &alpha_addr.to_string(),
    )]));
    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.away.draft.device_name = "work-laptop".into();
    let code_alpha = home_alpha.create_code(SyncDeviceRole::Full).expect("alpha code");
    app.sync.away.draft.pairing_input = Zeroizing::new(code_alpha.code().to_string());
    app.submit_away_pair(&ctx);

    pump_until(&ctx, &mut app, "paired with home-alpha", |a| {
        a.template_config.sync.mode == SyncMode::Away
            && a.sync.panels.len() == 3
            && Config::read_home_sync_token(&away_root, &alpha_id)
                .ok()
                .flatten()
                .is_some()
    });
    assert!(app.template_config.sync.effective_hub_url().is_empty());

    verify_second_home_switch_board_toggle_and_unpair(
        &ctx,
        &mut app,
        &away_root,
        (&alpha_id, &beta_id, beta_port),
        &home_beta,
    );

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
    home_alpha.stop(Duration::from_millis(1_500));
    home_beta.stop(Duration::from_millis(1_500));
}

fn verify_second_home_switch_board_toggle_and_unpair(
    ctx: &Context,
    app: &mut HorizonApp,
    away_root: &Path,
    (alpha_id, beta_id, beta_port): (&str, &str, u16),
    home_beta: &SyncHomeService,
) {
    app.open_connect_home_view(SyncPopoverView::ConnectedAway);
    let code_beta = home_beta
        .create_code(SyncDeviceRole::ViewAndApprove)
        .expect("beta view code");
    let link_beta = PairingLink::new("127.0.0.1", Some(beta_port), code_beta.code()).expect("beta link");
    app.sync.away.draft.pairing_input = Zeroizing::new(format_pairing_link(&link_beta));
    app.sync.away.on_pairing_input_changed();
    app.submit_away_pair(ctx);

    pump_until(ctx, app, "paired with home-beta and swapped mirrors", |a| {
        a.template_config.sync.active_home_id.as_deref() == Some(beta_id)
            && a.sync.is_online()
            && a.sync.panels.len() == 1
            && a.sync.panels.contains_key(&("home-beta".into(), "pb-1".into()))
            && Config::read_home_sync_token(away_root, beta_id)
                .ok()
                .flatten()
                .is_some()
    });
    assert!(!away_root.join("sync-bearer-token").exists());
    assert_eq!(app.template_config.sync.homes.len(), 2);
    assert_eq!(
        app.template_config
            .sync
            .active_home()
            .map(|h| (h.name.as_str(), h.role)),
        Some(("home-beta", SyncRole::ViewAndApprove))
    );

    app.sync.flags[3] = true;
    app.sync.draft.popover_view = SyncPopoverView::Auto;
    let a3_beta = render_sync_frame(ctx, app).join("\n");
    assert!(a3_beta.contains("Home · 1 workspace · 1 panel"), "A3 text:\n{a3_beta}");
    assert!(a3_beta.contains("View & approve"), "A3 text:\n{a3_beta}");
    assert!(a3_beta.contains("home-alpha") && a3_beta.contains("home-beta"));

    app.select_saved_sync_home(alpha_id, ctx);
    pump_until(ctx, app, "switched back to home-alpha", |a| {
        a.template_config.sync.active_home_id.as_deref() == Some(alpha_id)
            && a.sync.is_online()
            && a.sync.panels.len() == 3
            && !a.sync.panels.contains_key(&("home-beta".into(), "pb-1".into()))
    });
    let a3_alpha = render_sync_frame(ctx, app).join("\n");
    assert!(
        a3_alpha.contains("Home · 2 workspaces · 3 panels"),
        "A3 text:\n{a3_alpha}"
    );
    assert!(a3_alpha.contains("Full access") && a3_alpha.contains("SHOW IN THIS WINDOW"));
    assert!(!a3_alpha.contains("Show Local board"), "A3 text:\n{a3_alpha}");
    assert_eq!(app.sync_toolbar_chip(&app.sync_control_state().0).title, "home-alpha");

    // The Local row and the home row switch the board of the window. The chip names it.
    click_button_by_text(ctx, app, "Local");
    assert_eq!(app.board_view_mode(), &BoardViewMode::Local);
    let local_chip = app.sync_toolbar_chip(&app.sync_control_state().0);
    assert_eq!(local_chip.title, "Local");
    assert_eq!(
        local_chip.status.map(|status| status.text).as_deref(),
        Some("home-alpha")
    );

    click_button_by_text(ctx, app, "Home · 2 workspaces · 3 panels");
    assert!(matches!(app.board_view_mode(), BoardViewMode::RemoteNode(_)));
    assert_eq!(app.sync_toolbar_chip(&app.sync_control_state().0).title, "home-alpha");
    app.switch_board_view_mode(ctx, BoardViewMode::Local);

    app.unpair_saved_sync_home(alpha_id, ctx);
    assert!(!app.sync.had_live_remote_session);
    assert_eq!(app.sync_control_state().0, SyncControlState::Connecting);
    pump_until(ctx, app, "unpair alpha falls back to home-beta", |a| {
        a.template_config.sync.active_home_id.as_deref() == Some(beta_id)
            && a.sync.is_online()
            && a.sync.panels.len() == 1
    });
    assert!(
        Config::read_home_sync_token(away_root, alpha_id)
            .expect("read")
            .is_none()
    );
    assert!(
        Config::read_home_sync_token(away_root, beta_id)
            .expect("read")
            .is_some()
    );

    app.unpair_saved_sync_home(beta_id, ctx);
    pump_until(ctx, app, "unpair last home returns to Off", |a| {
        !a.sync.flags[0] && a.sync.pub_sub.1.is_none()
    });
    assert!(
        Config::read_home_sync_token(away_root, beta_id)
            .expect("read")
            .is_none()
    );
    assert!(app.template_config.sync.homes.is_empty());
    assert_eq!(app.template_config.sync.mode, SyncMode::Off);
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::ChooseRole
    );
}

#[test]
fn dynamic_away_toolbar_width_and_status_helpers_adapt_to_home_names() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let _ = render_sync_frame(&ctx, &mut app);

    let default_w = app.sync_toolbar_width(&ctx);
    assert!((default_w - MIN_TOOLBAR_SYNC_WIDTH).abs() < f32::EPSILON);

    let short_w = toolbar_sync_width_for_text(20.0);
    let med_w = toolbar_sync_width_for_text(72.0);
    let long_w = toolbar_sync_width_for_text(260.0);

    assert!((short_w - MIN_TOOLBAR_SYNC_WIDTH).abs() < f32::EPSILON);
    assert!(med_w > short_w && med_w < long_w);
    assert!((long_w - MAX_TOOLBAR_SYNC_WIDTH).abs() < f32::EPSILON);

    assert_eq!(
        SyncControlState::ConnectedHome {
            home_name: "cloud-node".into()
        }
        .toolbar_label(),
        "cloud-node"
    );
    assert_eq!(SyncControlState::Connecting.visual_state(), SyncVisualState::Connecting);
    assert_eq!(
        SyncControlState::HomeOffline {
            home_name: "cloud-node".into()
        }
        .toolbar_label(),
        "cloud-node · Offline"
    );
    assert_eq!(format_relative_last_used(0, 100_000), "never");
    assert_eq!(format_relative_last_used(100_000, 100_000), "just now");
    assert_eq!(format_relative_last_used(0, 0), "never");
    assert_eq!(format_paired_date(0, 86_400_000), "recently");
    assert_eq!(format_paired_date(86_400_000 * 2, 86_400_000 * 2), "today");
    assert_eq!(format_paired_date(86_400_000, 86_400_000 * 2), "yesterday");
}

fn visit_text_shape(shape: &Shape, needle: &str, found: &mut Option<Pos2>) {
    if found.is_some() {
        return;
    }
    match shape {
        Shape::Text(text) if text.galley.text() == needle => {
            *found = Some(text.pos + text.galley.size() * 0.5);
        }
        Shape::Vec(shapes) => {
            for child in shapes {
                visit_text_shape(child, needle, found);
            }
        }
        _ => {}
    }
}

fn click_button_by_text(ctx: &Context, app: &mut HorizonApp, label: &str) {
    let raw = crate::app::test_support::raw_input([1_280.0, 820.0], None);
    let mut pos = None;
    for _ in 0..3 {
        let mut out = ctx.run_ui(raw.clone(), |ui| {
            app.render_toolbar(ui.ctx());
        });
        for clipped in &out.shapes {
            visit_text_shape(&clipped.shape, label, &mut pos);
        }
        out.textures_delta.clear();
        if pos.is_some() {
            break;
        }
    }
    let pos = pos.unwrap_or_else(|| panic!("button label '{label}' not found in rendered popover"));

    let mut click = raw;
    click.events = vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ];
    let mut step = ctx.run_ui(click, |ui| {
        app.render_toolbar(ui.ctx());
    });
    step.textures_delta.clear();
}

#[test]
fn a3_connected_away_lists_and_reopens_dismissed_mirrors() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let away_root = tmp.path().join("away-reopen");
    std::fs::create_dir_all(&away_root).expect("away root");
    (app.sync.cfg_gen.0, app.sync.flags[4]) = (away_root, true);
    app.template_config.sync.guided_setup = true;

    let mut home = start_fast_home(&tmp.path().join("home-reopen"), "home-reopen", "home-reopen");
    let (_terms, cat) = build_home_catalog(
        &["ops"],
        &[("p-1", "ws-0", "alpha-shell"), ("p-2", "ws-0", "beta-shell")],
    );
    home.set_catalog(cat);
    let port = home.tailnet_state().listen_addrs[0].port();
    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let link = PairingLink::new("127.0.0.1", Some(port), code.code()).expect("link");

    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.away.draft.pairing_input = Zeroizing::new(format_pairing_link(&link));
    app.sync.away.on_pairing_input_changed();
    app.submit_away_pair(&ctx);

    pump_until(&ctx, &mut app, "paired and mirrored two panels", |a| {
        a.template_config.sync.mode == SyncMode::Away && a.sync.panels.len() == 2
    });

    app.sync.flags[3] = true;
    app.sync.draft.popover_view = SyncPopoverView::Auto;
    let initial_a3 = render_sync_frame(&ctx, &mut app).join("\n");
    assert!(
        !initial_a3.contains("Dismissed mirrors"),
        "A3 hides dismissed mirrors when empty:\n{initial_a3}"
    );

    let pid_1 = app.sync.panels[&("home-reopen".into(), "p-1".into())].0;
    let pid_2 = app.sync.panels[&("home-reopen".into(), "p-2".into())].0;
    app.board.close_panel(pid_1);
    app.board.close_panel(pid_2);
    let _ = app.reap_closed_sync_mirrors();
    assert_eq!(app.sync.dismissed_mirror_rows().len(), 2);

    let folded_texts = render_sync_frame(&ctx, &mut app);
    let folded_a3 = folded_texts.join("\n");
    assert!(
        folded_texts.iter().any(|t| t == "Dismissed mirrors")
            && folded_texts.iter().any(|t| t == "2")
            && !folded_a3.contains("Dismissed mirrors (2)")
            && !folded_a3.contains("alpha-shell"),
        "A3 keeps the dismissed mirrors in one row with a count pill until a click:\n{folded_a3}"
    );
    click_button_by_text(&ctx, &mut app, "Dismissed mirrors");
    let dismissed_texts = render_sync_frame(&ctx, &mut app);
    let dismissed_a3 = dismissed_texts.join("\n");
    assert!(
        dismissed_texts.iter().any(|t| t == "Dismissed mirrors")
            && dismissed_texts.iter().any(|t| t == "2")
            && dismissed_a3.contains("alpha-shell")
            && dismissed_a3.contains("beta-shell")
            && dismissed_a3.contains("Reopen all"),
        "A3 shows dismissed mirrors:\n{dismissed_a3}"
    );

    click_button_by_text(&ctx, &mut app, "Reopen");
    pump_until(&ctx, &mut app, "single mirror reopened from A3", |a| {
        a.sync.panels.len() == 1 && a.sync.dismissed_mirror_rows().len() == 1
    });

    click_button_by_text(&ctx, &mut app, "Reopen all");
    pump_until(&ctx, &mut app, "all mirrors reopened from A3", |a| {
        a.sync.panels.len() == 2 && a.sync.dismissed_mirror_rows().is_empty()
    });

    let clean_a3 = render_sync_frame(&ctx, &mut app).join("\n");
    assert!(
        !clean_a3.contains("Dismissed mirrors"),
        "A3 hides dismissed mirrors after reopening all:\n{clean_a3}"
    );

    let devices = home.devices().expect("list home devices");
    assert_eq!(devices.len(), 1);
    let _ = home.revoke(&devices[0].device_id).expect("revoke away device");
    pump_until(&ctx, &mut app, "revoked device surfaces Error state", |a| {
        a.sync.active_failure() == Some(horizon_core::sync::SyncConnectionFailure::RemovedDevice)
    });
    let revoked_a3 = render_sync_frame(&ctx, &mut app).join("\n");
    assert!(
        revoked_a3.contains("Error")
            && revoked_a3.contains("Device removed")
            && revoked_a3.contains("The home removed this device. Pair again to connect.")
            && !revoked_a3.contains("Not reachable")
            && !revoked_a3.contains("Retry"),
        "A3 revoked state:\n{revoked_a3}"
    );

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
    home.stop(Duration::from_millis(1_500));
}

#[test]
fn full_device_closes_a_mirror_on_its_online_home_and_falls_back_when_it_goes_away() {
    use horizon_core::sync::SyncBoardActionKind;

    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let away_root = tmp.path().join("away-close");
    std::fs::create_dir_all(&away_root).expect("away root");
    (app.sync.cfg_gen.0, app.sync.flags[4]) = (away_root, true);
    app.template_config.sync.guided_setup = true;

    let mut home = start_fast_home(&tmp.path().join("home-close"), "home-close", "home-close");
    let (_terms, cat) = build_home_catalog(
        &["ops"],
        &[("p-1", "ws-0", "alpha-shell"), ("p-2", "ws-0", "beta-shell")],
    );
    home.set_catalog(cat);
    let port = home.tailnet_state().listen_addrs[0].port();
    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let link = PairingLink::new("127.0.0.1", Some(port), code.code()).expect("link");
    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.away.draft.pairing_input = Zeroizing::new(format_pairing_link(&link));
    app.sync.away.on_pairing_input_changed();
    app.submit_away_pair(&ctx);
    pump_until(&ctx, &mut app, "paired and mirrored two panels", |a| {
        a.sync.panels.len() == 2 && a.sync.home_node_reachable("home-close")
    });

    let pid_1 = app.sync.panels[&("home-close".into(), "p-1".into())].0;
    assert!(
        app.close_mirror_panel_on_home_instead(pid_1),
        "SYNC-78: an online home closes it"
    );
    let mut closes = Vec::new();
    pump_until(&ctx, &mut app, "the home gets the close", |_| {
        closes.extend(home.take_board_actions());
        !closes.is_empty()
    });
    assert!(matches!(
        &closes[0].action.action,
        Some(SyncBoardActionKind::ClosePanel(close)) if close.panel_id == "p-1"
    ));
    assert!(
        app.sync.dismissed_mirror_rows().is_empty(),
        "a full device hides nothing"
    );

    home.stop(Duration::from_millis(1_500));
    pump_until(&ctx, &mut app, "the home goes offline", |a| {
        !a.sync.home_node_reachable("home-close")
    });
    let pid_2 = app.sync.panels[&("home-close".into(), "p-2".into())].0;
    assert!(
        !app.close_mirror_panel_on_home_instead(pid_2),
        "SYNC-33: an offline home leaves the close to this device"
    );
    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn an_away_device_shows_the_pending_restart_of_its_online_home() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let away_root = tmp.path().join("away-horizon");
    (app.sync.cfg_gen.0, app.sync.flags[4]) = (away_root, true);
    app.template_config.sync.guided_setup = true;

    let mut home = start_fast_home(&tmp.path().join("studio-root"), "home-studio", "studio");
    let (_terms, catalog) = build_home_catalog(&["horizon"], &[("ps-1", "ws-0", "claude")]);
    home.set_catalog(catalog);
    let addr = home.tailnet_state().listen_addrs[0];
    app.sync.away.set_discovered_homes_for_test(Some(vec![mk_discovered(
        "studio",
        "studio.example.ts.net",
        addr.port(),
        &addr.to_string(),
    )]));
    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.away.draft.device_name = "work-laptop".into();
    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    app.sync.away.draft.pairing_input = Zeroizing::new(code.code().to_string());
    app.submit_away_pair(&ctx);
    pump_until(&ctx, &mut app, "paired with the home", |a| {
        a.template_config.sync.mode == SyncMode::Away && a.sync.panels.len() == 1
    });
    app.switch_board_view_mode(&ctx, BoardViewMode::RemoteNode("home-studio".into()));
    let chip_text = |app: &HorizonApp| {
        app.sync_toolbar_chip(&app.sync_control_state().0)
            .status
            .map(|status| status.text)
            .unwrap_or_default()
    };
    assert!(app.away_home_restart().is_none());
    assert!(!chip_text(&app).starts_with("Restart"), "{}", chip_text(&app));

    let deadline_ms = super::super::away_ctrl::now_unix_ms() + 150_000;
    let (_terms, mut catalog) = build_home_catalog(&["horizon"], &[("ps-1", "ws-0", "claude")]);
    catalog.pending_restart = Some(horizon_core::sync::SyncPendingRestart {
        deadline_ms,
        reason: "deploy".into(),
    });
    home.set_catalog(catalog);
    pump_until(&ctx, &mut app, "the pending restart reaches the away device", |a| {
        a.away_home_restart().is_some()
    });
    assert_eq!(chip_text(&app), "Restarts in 3 min");
    app.sync.flags[3] = true;
    app.sync.draft.popover_view = SyncPopoverView::Auto;
    let texts = render_sync_frame(&ctx, &mut app).join("\n");
    assert!(
        texts.contains("studio restarts in 3 min (deploy), or earlier when no agent works."),
        "popover text:\n{texts}"
    );

    let (_terms, catalog) = build_home_catalog(&["horizon"], &[("ps-1", "ws-0", "claude")]);
    home.set_catalog(catalog);
    pump_until(&ctx, &mut app, "the cancelled restart leaves the away device", |a| {
        a.away_home_restart().is_none()
    });
    let texts = render_sync_frame(&ctx, &mut app).join("\n");
    assert!(!texts.contains("restarts in"), "popover text:\n{texts}");

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
    home.stop(Duration::from_millis(1_500));
}

#[test]
fn a3_use_local_home_confirms_shares_local_board_and_reconnects_after_stop() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let away_root = app.session_store.home().root().to_path_buf();
    std::fs::create_dir_all(&away_root).expect("away root");
    (app.sync.cfg_gen.0, app.sync.flags[4]) = (away_root.clone(), true);
    app.template_config.sync.guided_setup = true;

    let _local_ws = app.board.create_workspace_at("LocalWork", [0.0, 0.0]);
    let mut home_alpha = start_fast_home(&tmp.path().join("alpha-root"), "home-alpha", "home-alpha");
    let (_terms, cat) = build_home_catalog(&["remote-ops"], &[("pa-1", "ws-0", "remote-shell")]);
    home_alpha.set_catalog(cat);
    let port = home_alpha.tailnet_state().listen_addrs[0].port();
    let code = home_alpha.create_code(SyncDeviceRole::Full).expect("code");
    let link = PairingLink::new("127.0.0.1", Some(port), code.code()).expect("link");

    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.away.draft.pairing_input = Zeroizing::new(format_pairing_link(&link));
    app.sync.away.on_pairing_input_changed();
    app.submit_away_pair(&ctx);
    pump_until(&ctx, &mut app, "paired with home-alpha", |a| {
        a.template_config.sync.mode == SyncMode::Away && a.sync.panels.len() == 1
    });

    app.sync.flags[3] = true;
    app.sync.draft.popover_view = SyncPopoverView::Auto;
    let initial = render_sync_frame(&ctx, &mut app).join("\n");
    assert!(
        initial.contains("Use this computer as a home")
            && initial.contains("Access your local workspaces from your phone or another computer.")
            && initial.contains("Add a home")
            && !initial.contains("Start local home?"),
        "initial A3:\n{initial}"
    );

    click_button_by_text(&ctx, &mut app, "Use this computer as a home");
    assert!(
        app.sync.flags[3],
        "clicking Use this computer as a home must not close A3"
    );
    assert!(app.sync.away.confirm_start_local_home);
    let confirming = render_sync_frame(&ctx, &mut app).join("\n");
    assert!(
        confirming.contains("SHOW IN THIS WINDOW")
            && !confirming.contains("Device Sync")
            && confirming.contains("Start local home?")
            && confirming.contains("home-alpha")
            && confirming.contains("Local board (1 workspace: LocalWork)")
            && confirming.contains("Cancel")
            && confirming.contains("Start local home"),
        "A3 confirmation:\n{confirming}"
    );

    click_button_by_text(&ctx, &mut app, "Cancel");
    assert!(app.sync.flags[3], "clicking Cancel must not close A3");
    assert!(!app.sync.away.confirm_start_local_home);
    assert_eq!(app.template_config.sync.mode, SyncMode::Away);
    assert_eq!(app.sync.panels.len(), 1, "Cancel leaves away board untouched");

    app.configure_fast_local_home_for_test();
    click_button_by_text(&ctx, &mut app, "Use this computer as a home");
    let _ = render_sync_frame(&ctx, &mut app);
    click_button_by_text(&ctx, &mut app, "Start local home");
    pump_until(&ctx, &mut app, "local home started from A3", |a| {
        a.template_config.sync.mode == SyncMode::Home && a.sync.home.snapshot.is_some() && a.sync.is_online()
    });
    assert!(!app.sync.away.confirm_start_local_home);
    assert_eq!(app.template_config.sync.homes.len(), 1, "saved homes preserved");
    assert!(
        app.sync.panels.is_empty(),
        "remote mirrors cleared when starting local home"
    );
    let local_names: Vec<&str> = app.board.workspaces.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(local_names, vec!["LocalWork"]);

    app.stop_guided_home_mode(&ctx);
    assert_eq!(app.template_config.sync.mode, SyncMode::Off);
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::ConnectedAway
    );
    let stopped_a3 = render_sync_frame(&ctx, &mut app).join("\n");
    assert!(
        stopped_a3.contains("SHOW IN THIS WINDOW")
            && !stopped_a3.contains("Device Sync")
            && stopped_a3.contains("Not connected")
            && stopped_a3.contains("home-alpha")
            && stopped_a3.contains("Use this computer as a home")
            && !stopped_a3.contains(" · this device")
            && !stopped_a3.contains("Unpair home-alpha"),
        "A3 after stop:\n{stopped_a3}"
    );

    click_button_by_text(&ctx, &mut app, "home-alpha");
    pump_until(&ctx, &mut app, "reconnected to home-alpha from A3", |a| {
        a.template_config.sync.mode == SyncMode::Away
            && a.sync.is_online()
            && a.sync.panels.contains_key(&("home-alpha".into(), "pa-1".into()))
    });

    // When stopped (SyncMode::Off) with saved homes, clicking "Use this computer as a home"
    // starts local home directly without the away-disconnect confirmation.
    app.stop_guided_home_mode(&ctx);
    app.template_config.sync.mode = SyncMode::Off;
    app.sync.flags[3] = true;
    app.sync.draft.popover_view = SyncPopoverView::Auto;
    let _ = render_sync_frame(&ctx, &mut app);
    click_button_by_text(&ctx, &mut app, "Use this computer as a home");
    assert!(!app.sync.away.confirm_start_local_home);
    assert_eq!(app.template_config.sync.mode, SyncMode::Home);

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
    home_alpha.stop(Duration::from_millis(1_500));
}

#[test]
fn h1_choose_role_wraps_local_home_hint_within_card_width() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.template_config.sync.guided_setup = true;
    app.sync.flags[3] = true;
    app.sync.draft.popover_view = SyncPopoverView::ChooseRole;

    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1_280.0, 820.0))),
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        app.render_toolbar(ui.ctx());
        app.render_sync_popover(ui.ctx());
    });
    out.textures_delta.clear();
    let texts = collect_rendered_texts(&out);
    let hint = "Access your local workspaces from your phone or another computer.";
    assert!(texts.iter().any(|t| t == "Use this computer as a home"), "{texts:?}");
    assert!(texts.iter().any(|t| t == hint), "{texts:?}");
    let hint_shape = out
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text() == hint => Some(t),
            _ => None,
        })
        .expect("hint text shape");
    assert!(
        hint_shape.galley.rows.len() >= 2,
        "65-char hint should wrap cleanly inside H1 card"
    );
    assert!(
        hint_shape.galley.size().x <= 277.0,
        "wrapped hint must not overflow into right chevron: width={}",
        hint_shape.galley.size().x
    );
}

#[test]
fn full_device_restarts_a_mirror_on_its_online_home_and_starts_nothing_here() {
    use horizon_core::sync::SyncBoardActionKind;

    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let away_root = tmp.path().join("away-restart");
    std::fs::create_dir_all(&away_root).expect("away root");
    (app.sync.cfg_gen.0, app.sync.flags[4]) = (away_root, true);
    app.template_config.sync.guided_setup = true;

    let mut home = start_fast_home(&tmp.path().join("home-restart"), "home-restart", "home-restart");
    let (_terms, cat) = build_home_catalog(&["ops"], &[("p-1", "ws-0", "alpha-agent")]);
    home.set_catalog(cat);
    let port = home.tailnet_state().listen_addrs[0].port();
    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let link = PairingLink::new("127.0.0.1", Some(port), code.code()).expect("link");
    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.away.draft.pairing_input = Zeroizing::new(format_pairing_link(&link));
    app.sync.away.on_pairing_input_changed();
    app.submit_away_pair(&ctx);
    pump_until(&ctx, &mut app, "paired and mirrored the panel", |a| {
        a.sync.panels.len() == 1 && a.sync.home_node_reachable("home-restart")
    });

    let mirror = app.sync.panels[&("home-restart".into(), "p-1".into())].0;
    app.queue_panel_restart(mirror);

    assert!(app.panels_to_restart.is_empty(), "no restart is queued on this device");
    assert!(!app.board.panel(mirror).expect("mirror").is_starting());
    let mut restarts = Vec::new();
    pump_until(&ctx, &mut app, "the home gets the restart", |_| {
        restarts.extend(home.take_board_actions());
        !restarts.is_empty()
    });
    assert!(matches!(
        &restarts[0].action.action,
        Some(SyncBoardActionKind::RestartPanel(restart)) if restart.panel_id == "p-1"
    ));
    assert!(app.sync.is_mirror_panel(mirror), "the panel stays a mirror of its home");
    assert!(app.board.panel(mirror).is_some());

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
    home.stop(Duration::from_millis(1_500));
}

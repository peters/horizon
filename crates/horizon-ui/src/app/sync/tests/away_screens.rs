#[cfg(unix)]
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use egui::epaint::Shape;
use egui::{Context, FullOutput, Pos2, RawInput, Rect, Vec2};
use horizon_core::sync::{
    DiscoveredHome, SavedHome, SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncMode, SyncNodeCatalog,
    SyncPanelKind, SyncPanelRegistration, SyncRole, SyncWorkspaceSummary,
};
use horizon_core::{Config, Terminal};
use zeroize::Zeroizing;

use super::super::board_mode::BoardViewMode;
use super::super::ui::popover::{SyncPopoverView, friendly_away_error};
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
    let deadline = Instant::now() + Duration::from_secs(5);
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
        },
    )
}

fn pump_until(ctx: &Context, app: &mut HorizonApp, desc: &str, mut cond: impl FnMut(&mut HorizonApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(6);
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
    assert!(!app.sync.away.draft.use_manual_address && app.sync.away.can_submit_pair());
    assert_eq!(
        app.sync.away.draft.selected_discovered_url.as_deref(),
        Some("ws://office-desktop.ts.net:8787/sync")
    );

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

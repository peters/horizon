use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use egui::epaint::Shape;
use egui::{Context, FullOutput};
use horizon_core::SyncMode;
use horizon_core::sync::{
    GIB_BYTES, HomeHealth, SavedHome, SyncBoardSummary, SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncRole,
    SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig,
};

use super::super::board_mode::BoardViewMode;
use super::super::home_ctrl::HomeStartOverrides;
use super::super::ui::state::MAX_TOOLBAR_SYNC_WIDTH;
use super::mk_node;
use crate::app::HorizonApp;
use crate::app::test_support::{raw_input, test_app};
use crate::test_egui::DiscardTextures;

fn sample_health(cpu_percent: u32, disk_avail_gib: u64) -> HomeHealth {
    HomeHealth {
        cpu_percent,
        cpu_cores: 16,
        load_avg_1m_x100: 185,
        memory_used_bytes: 18 * GIB_BYTES + 410 * 1_024 * 1_024,
        memory_total_bytes: 64 * GIB_BYTES,
        disk_avail_bytes: disk_avail_gib * GIB_BYTES,
        disk_total_bytes: 3 * 1_024 * GIB_BYTES,
        uptime_secs: 14 * 86_400 + 6 * 3_600,
        sampled_at_ms: 1_700_000_000_000,
    }
}

fn visit_shape(shape: &Shape, f: &mut impl FnMut(&Shape)) {
    f(shape);
    if let Shape::Vec(children) = shape {
        for child in children {
            visit_shape(child, f);
        }
    }
}

fn render_toolbar_at(ctx: &Context, app: &mut HorizonApp, size: [f32; 2]) -> (FullOutput, Vec<String>) {
    let _ = ctx
        .run_ui(raw_input(size, None), |ui| app.render_toolbar(ui.ctx()))
        .discard_textures();
    let out = ctx
        .run_ui(raw_input(size, None), |ui| app.render_toolbar(ui.ctx()))
        .discard_textures();
    let mut texts = Vec::new();
    for clipped in &out.shapes {
        visit_shape(&clipped.shape, &mut |s| {
            if let Shape::Text(t) = s {
                texts.push(t.galley.text().to_owned());
            }
        });
    }
    (out, texts)
}

#[test]
fn home_popover_shows_home_health_omits_when_absent_and_pins_stop_footer_on_short_windows() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.template_config.sync.guided_setup = true;
    app.sync.home.set_test_health(Some(sample_health(24, 721)));
    app.sync.home.start_overrides = HomeStartOverrides {
        port: 0,
        tailnet_ips: Some(vec![std::net::IpAddr::from([127, 0, 0, 1])]),
        device_name: Some("studio-home".into()),
        dns_name: Some("studio-home.example.ts.net.".into()),
        ..HomeStartOverrides::default()
    };
    app.open_or_start_local_home(&ctx);

    let deadline = Instant::now() + Duration::from_secs(5);
    while app.sync.home.snapshot.is_none() || !app.sync.is_online() {
        assert!(Instant::now() < deadline, "timed out starting home");
        let _ = app.poll_sync(&ctx, false);
        std::thread::sleep(Duration::from_millis(15));
    }

    // Even in a short 800x600 window, `Stop being home` remains unclipped inside the viewport.
    let (out, texts) = render_toolbar_at(&ctx, &mut app, [800.0, 600.0]);
    for expected in [
        "HOME HEALTH",
        "Healthy",
        "Up 14d 6h",
        "CPU",
        "Memory",
        "Disk",
        "Stop being home",
    ] {
        assert!(texts.iter().any(|t| t == expected), "missing {expected:?} in {texts:?}");
    }
    let stop_rect = out
        .shapes
        .iter()
        .find_map(|clipped| {
            let mut found = None;
            visit_shape(&clipped.shape, &mut |s| {
                if let Shape::Text(t) = s
                    && t.galley.text() == "Stop being home"
                {
                    found = Some(egui::Rect::from_min_size(t.pos, t.galley.size()));
                }
            });
            found
        })
        .expect("Stop being home text rect");
    assert!(
        stop_rect.max.y <= 600.0,
        "Stop being home clipped below 600pt viewport: {stop_rect:?}"
    );

    // Strained health updates toolbar chip within MAX_TOOLBAR_SYNC_WIDTH.
    app.sync.home.set_test_health(Some(sample_health(96, 3)));
    if let Some(snap) = &mut app.sync.home.snapshot {
        snap.health = Some(sample_health(96, 3));
    }
    assert!(app.sync_toolbar_width(&ctx) <= MAX_TOOLBAR_SYNC_WIDTH);
    let (_, strained_texts) = render_toolbar_at(&ctx, &mut app, [1_280.0, 820.0]);
    assert!(
        strained_texts.iter().any(|t| t == "Disk full"),
        "expected Disk full badge in {strained_texts:?}"
    );

    // Absent health omits `HOME HEALTH` cleanly with zero placeholder clutter.
    app.sync.home.set_test_health(None);
    if let Some(snap) = &mut app.sync.home.snapshot {
        snap.health = None;
    }
    let (_, omitted_texts) = render_toolbar_at(&ctx, &mut app, [1_280.0, 820.0]);
    assert!(
        !omitted_texts.iter().any(|t| t == "HOME HEALTH"),
        "HOME HEALTH must be omitted when health is None: {omitted_texts:?}"
    );

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn sync_health_wakes_allocates_only_on_closed_and_open_transitions() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sub_cfg = SyncSubscriberConfig::new(
        "ws://127.0.0.1:9/sync",
        SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef"),
        tmp.path().join("wake.sqlite"),
        "dev-wake",
        "Laptop",
        SyncDeviceRole::Full,
    );
    let mut sub = SyncSubscriber::start(sub_cfg).expect("start sub");
    let allocs = AtomicUsize::new(0);
    for (open, expected_allocs) in [(false, 1), (false, 1), (true, 2), (true, 2), (false, 2)] {
        sub.sync_health_wakes(open, || {
            allocs.fetch_add(1, Ordering::Relaxed);
            std::sync::Arc::new(|| {})
        });
        assert_eq!(allocs.load(Ordering::Relaxed), expected_allocs);
    }
    assert!(sub.shutdown(Duration::from_secs(1)));
}

#[test]
fn away_and_advanced_popovers_display_live_home_health_and_omit_when_older_or_offline() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let home_root = tmp.path().join("home-live");
    std::fs::create_dir_all(&home_root).expect("home root");

    let mut home_cfg = SyncHomeConfig::new(home_root, "cloud-node", "cloud-node")
        .with_port(0)
        .with_tailnet_ips(Vec::new());
    home_cfg.ping_interval = Duration::from_millis(120);
    home_cfg.silence_timeout = Duration::from_secs(5);
    home_cfg.poll_interval = Duration::from_millis(20);
    home_cfg.flush_interval = Duration::from_millis(20);
    let mut home = SyncHomeService::start(home_cfg).expect("start home");
    let code = home.create_code(SyncDeviceRole::Full).expect("code");

    let mut sub_cfg = SyncSubscriberConfig::new(
        &home.loopback_ws_url(),
        SyncSubscriberAuth::pairing_code(code.code()),
        tmp.path().join("away.sqlite"),
        "dev-away",
        "Laptop",
        SyncDeviceRole::Full,
    );
    sub_cfg.ping_interval = Duration::from_millis(120);
    sub_cfg.silence_timeout = Duration::from_secs(5);
    sub_cfg.poll_interval = Duration::from_millis(20);
    sub_cfg.reconnect_min = Duration::from_millis(40);
    sub_cfg.reconnect_max = Duration::from_millis(120);
    let sub = SyncSubscriber::start(sub_cfg).expect("start sub");

    app.template_config.sync.enabled = true;
    app.template_config.sync.guided_setup = true;
    app.template_config.sync.mode = SyncMode::Away;
    app.template_config
        .sync
        .upsert_home(SavedHome {
            id: "cloud-node".into(),
            name: "cloud-node".into(),
            address: home.loopback_ws_url(),
            role: SyncRole::Full,
            paired_at_ms: 1_000,
            last_used_ms: 1_000,
        })
        .expect("upsert home");
    app.template_config.sync.active_home_id = Some("cloud-node".into());
    app.sync
        .set_test_subscriber_with_fp(sub, app.template_config.sync_runtime_fingerprint());

    let deadline = Instant::now() + Duration::from_secs(5);
    while app
        .sync
        .subscriber()
        .and_then(|s| s.node_health("cloud-node"))
        .is_none()
    {
        assert!(Instant::now() < deadline, "timed out waiting for live node_health");
        let _ = app.poll_sync(&ctx, false);
        std::thread::sleep(Duration::from_millis(20));
    }
    app.switch_board_view_mode(&ctx, BoardViewMode::RemoteNode("cloud-node".into()));

    // Connected Away popover shows `HOME HEALTH` above `CONNECTION TO CLOUD-NODE`.
    app.sync.flags[3] = true;
    let _ = app.poll_sync(&ctx, false);
    let (_, away_texts) = render_toolbar_at(&ctx, &mut app, [1_280.0, 820.0]);
    let health_idx = away_texts
        .iter()
        .position(|t| t == "HOME HEALTH")
        .expect("HOME HEALTH in Connected Away");
    let conn_idx = away_texts
        .iter()
        .position(|t| t == "CONNECTION TO CLOUD-NODE")
        .expect("CONNECTION TO CLOUD-NODE in Connected Away");
    assert!(
        health_idx < conn_idx,
        "HOME HEALTH must render above CONNECTION TO CLOUD-NODE: {away_texts:?}"
    );

    // Advanced popover also renders `HOME HEALTH` for the online node.
    app.template_config.sync.guided_setup = false;
    let (_, adv_texts) = render_toolbar_at(&ctx, &mut app, [1_280.0, 820.0]);
    assert!(
        adv_texts.iter().any(|t| t == "HOME HEALTH"),
        "expected HOME HEALTH in Advanced popover: {adv_texts:?}"
    );

    // Stopping the home clears live health on disconnect and omits `HOME HEALTH` cleanly.
    home.stop(Duration::from_secs(2));
    let off_deadline = Instant::now() + Duration::from_secs(5);
    while app.away_active_home_health().is_some() {
        assert!(Instant::now() < off_deadline, "timed out clearing away health");
        let _ = app.poll_sync(&ctx, false);
        std::thread::sleep(Duration::from_millis(20));
    }
    app.template_config.sync.guided_setup = true;
    app.sync.set_cached_summary_for_test(SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 2,
        nodes: vec![mk_node("cloud-node", "cloud-node", false)],
        ..SyncBoardSummary::default()
    });
    let (_, offline_texts) = render_toolbar_at(&ctx, &mut app, [1_280.0, 820.0]);
    assert!(
        !offline_texts.iter().any(|t| t == "HOME HEALTH"),
        "offline/older home without health must omit HOME HEALTH: {offline_texts:?}"
    );

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

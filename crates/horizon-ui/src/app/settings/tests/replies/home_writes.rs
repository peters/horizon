use std::time::{Duration, Instant};

use horizon_core::{
    AppearanceTheme, Config,
    browser::route::{BrowserRoute, BrowserRoutes},
    named_secrets::SecretName,
    sync::{
        SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncNodeCatalog, SyncSubscriber, SyncSubscriberAuth,
        SyncSubscriberConfig,
        home_settings::{HomeSettingsEdit, HomeStreamingOptions},
    },
};
use zeroize::Zeroizing;

use super::super::{ephemeral, test_app_with_startup};

fn wait<T>(mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "home settings timeout");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn paired(root: &std::path::Path) -> (SyncHomeService, SyncSubscriber, u64) {
    let mut cfg = SyncHomeConfig::new(root.join("home"), "home-dev", "Home").with_port(0);
    cfg.poll_interval = Duration::from_millis(15);
    let home = SyncHomeService::start(cfg).expect("home");
    home.set_catalog(SyncNodeCatalog::default());
    wait(|| home.is_online().then_some(()));
    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let url = home.loopback_ws_url();
    let mut cfg = SyncSubscriberConfig::new(
        &url,
        SyncSubscriberAuth::pairing_code(code.code()),
        root.join("away.sqlite"),
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    cfg.poll_interval = Duration::from_millis(15);
    let away = SyncSubscriber::start(cfg).expect("subscriber");
    let session = wait(|| away.home_settings_session(&url).ok());
    (home, away, session)
}

#[test]
fn sync_home_settings_local_saves_on_either_side_of_commit_preserve_the_change() {
    let (temp, _ctx, mut app) = test_app_with_startup(ephemeral());
    let gate = app.use_gated_settings_io();
    let (mut home, mut away, session) = paired(temp.path());
    Config::save(&app.config_path, &app.template_config).expect("seed");
    wait(|| {
        app.named_secrets.poll();
        (!app.named_secrets.is_busy()).then_some(())
    });
    let read = away
        .request_home_settings(session, None, HomeSettingsEdit::Inspect)
        .expect("read");
    app.handle_home_settings(wait(|| home.take_settings_call()));
    gate.step();
    assert!(app.take_settings_reply());
    let initial = wait(|| read.poll()).expect("metadata");

    let name = SecretName::parse("SYNC_TEST_EXAMPLE").expect("name");
    let write = HomeSettingsEdit::Store {
        name: name.clone(),
        replace: false,
        value: Zeroizing::new(b"synthetic".to_vec()),
    };
    let add = away.request_home_settings(session, Some(&initial), write).expect("add");
    app.handle_home_settings(wait(|| home.take_settings_call()));
    // A local save is already queued when the home job starts.
    assert!(app.persist_config_change("appearance.theme", |cfg| cfg.appearance.theme = AppearanceTheme::Light));
    gate.step();
    gate.step();
    app.toggle_settings();
    assert!(app.settings.is_none());
    assert!(app.take_settings_reply());
    assert!(app.take_settings_reply());
    let saved = wait(|| add.poll()).expect("a committed write succeeds");
    let disk = Config::load(Some(&app.config_path)).expect("saved settings");
    assert_eq!(disk.appearance.theme, AppearanceTheme::Light);
    assert_eq!(disk.secrets.names, ["SYNC_TEST_EXAMPLE"]);
    assert_eq!(app.template_config, disk);
    assert!(app.named_secrets.vault().contains(&name).expect("present"));
    assert!(
        app.settings
            .as_ref()
            .expect("deferred open")
            .buffer
            .contains("SYNC_TEST_EXAMPLE")
    );
    app.toggle_settings();

    wait(|| {
        app.named_secrets.poll();
        (!app.named_secrets.is_busy()).then_some(())
    });
    let video = HomeSettingsEdit::Streaming(HomeStreamingOptions {
        jpeg_only: true,
        max_fps: 5,
    });
    let update = away
        .request_home_settings(session, Some(&saved), video)
        .expect("update video");
    app.handle_home_settings(wait(|| home.take_settings_call()));
    gate.step();
    // A local save arrives after commit but before the UI adopts it.
    assert!(app.persist_config_change("appearance.theme", |cfg| cfg.appearance.theme = AppearanceTheme::Dark));
    gate.step();
    assert!(app.take_settings_reply());
    assert!(app.take_settings_reply());
    wait(|| update.poll()).expect("video update acknowledged");
    let disk = Config::load(Some(&app.config_path)).expect("saved settings");
    assert_eq!(disk.appearance.theme, AppearanceTheme::Dark);
    assert_eq!(disk.sync.device_mirror.max_fps, 5);
    assert_eq!(disk.secrets.names, ["SYNC_TEST_EXAMPLE"]);
    assert_eq!(app.template_config, disk);
    app.named_secrets.vault().remove(&name).expect("cleanup");
    let _ = away.shutdown(Duration::from_secs(2));
    home.stop(Duration::from_secs(2));
}

#[test]
fn sync_home_settings_browser_routes_round_trip_through_the_home() {
    let (temp, _ctx, mut app) = test_app_with_startup(ephemeral());
    let gate = app.use_gated_settings_io();
    let (mut home, mut away, session) = paired(temp.path());
    Config::save(&app.config_path, &app.template_config).expect("seed");
    let read = away
        .request_home_settings(session, None, HomeSettingsEdit::Inspect)
        .expect("read");
    app.handle_home_settings(wait(|| home.take_settings_call()));
    gate.step();
    assert!(app.take_settings_reply());
    let initial = wait(|| read.poll()).expect("initial snapshot");
    assert!(
        initial
            .browser_routes
            .as_ref()
            .is_some_and(|routes| routes.routes.is_empty()),
        "the home snapshot must carry its browser routes"
    );
    let routes = BrowserRoutes(vec![BrowserRoute {
        name: "fixture".into(),
        proxy: "socks5://127.0.0.1:18080".into(),
        is_default: true,
    }]);
    let write = HomeSettingsEdit::BrowserRoutes((&routes).into());
    let saved = away
        .request_home_settings(session, Some(&initial), write)
        .expect("save routes");
    app.handle_home_settings(wait(|| home.take_settings_call()));
    gate.step();
    assert!(app.take_settings_reply());
    let snapshot = wait(|| saved.poll()).expect("saved routes");
    assert_eq!(
        snapshot.browser_routes.as_ref().map(|r| &r.routes),
        Some(&vec![horizon_core::sync::home_settings::HomeBrowserRoute {
            name: "fixture".into(),
            proxy: "socks5://127.0.0.1:18080".into(),
        }])
    );
    assert_ne!(snapshot.revision, initial.revision);
    assert_eq!(
        snapshot
            .browser_routes
            .as_ref()
            .and_then(|r| r.default_route.as_deref()),
        Some("fixture")
    );
    let disk = Config::load(Some(&app.config_path)).expect("saved settings");
    assert_eq!(disk.browser_routes, routes);
    assert_eq!(app.template_config.browser_routes, routes);
    let stale = away
        .request_home_settings(
            session,
            Some(&initial),
            HomeSettingsEdit::BrowserRoutes((&BrowserRoutes::default()).into()),
        )
        .expect("stale save");
    app.handle_home_settings(wait(|| home.take_settings_call()));
    gate.step();
    assert!(app.take_settings_reply());
    assert_eq!(
        wait(|| stale.poll()),
        Err(horizon_core::sync::home_settings::HomeSettingsError::Stale)
    );
    let disk = Config::load(Some(&app.config_path)).expect("saved settings");
    assert_eq!(disk.browser_routes, routes);
    let _ = away.shutdown(Duration::from_secs(2));
    home.stop(Duration::from_secs(2));
}

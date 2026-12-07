use std::path::Path;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::PanelId;
use horizon_core::sync::{
    FetchedPanelFile, PanelFileFetchError, SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncSubscriber,
    SyncSubscriberAuth, SyncSubscriberConfig,
};

use super::{BUSY, FILE_LINK, FULL_ACCESS_ONLY, HOME_OFFLINE, failure_message, file_prefix, save_and_open};
use crate::app::HorizonApp;
use crate::app::sync::file_upload::tests::{mirror_agent_panel, notice, stub_subscriber};
use crate::app::test_support::test_app;
use crate::screenshot::PrivatePngStore;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nsynthetic image";
const HOME_IMAGE: &str = "/home/user/project/chart.png";

fn fetched(path: &str, media_type: &str) -> FetchedPanelFile {
    FetchedPanelFile {
        node_id: "home-dev".into(),
        panel_id: "p-agent".into(),
        path: path.into(),
        media_type: media_type.into(),
        bytes: PNG.to_vec(),
    }
}

/// Advance the open job until it ends.
fn run_open(app: &mut HorizonApp, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.sync.file_opens.job.is_some() {
        assert!(Instant::now() < deadline, "the open job did not end");
        app.advance_mirror_file_opens(ctx);
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sync_file_open_on_an_offline_home_or_a_file_link_says_why_and_starts_nothing() {
    let (tmp, mut app) = test_app();

    // A panel that is not a mirror has no home: the click is not for this module.
    assert_eq!(app.start_mirror_file_open(PanelId(7), HOME_IMAGE), Ok(()));
    assert!(app.sync.file_opens.job.is_none());

    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let mirror = mirror_agent_panel(&mut app, "studio");
    assert_eq!(
        app.start_mirror_file_open(mirror, HOME_IMAGE),
        Err(HOME_OFFLINE.to_owned())
    );
    assert_eq!(
        app.start_mirror_file_open(mirror, "file:///home/user/project/chart.png"),
        Err(FILE_LINK.to_owned())
    );
    assert!(app.sync.file_opens.job.is_none());
}

#[test]
fn sync_file_open_reports_the_refusal_of_a_live_home() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    let mut home_cfg = SyncHomeConfig::new(tmp.path().join("home"), "home-dev", "Home").with_port(0);
    (home_cfg.poll_interval, home_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let mut home = SyncHomeService::start(home_cfg).expect("home");
    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let mut cfg = SyncSubscriberConfig::new(
        &home.loopback_ws_url(),
        SyncSubscriberAuth::pairing_code(code.code()),
        tmp.path().join("away.sqlite"),
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    (cfg.poll_interval, cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let sub = SyncSubscriber::start(cfg).expect("subscriber");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(sub.supports_panel_file_fetch() && home.is_online()) {
        assert!(
            Instant::now() < deadline,
            "the home did not come online with the fetch capability"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    app.sync.pub_sub.1 = Some(sub);
    let mirror = mirror_agent_panel(&mut app, "home-dev");

    // Panel files are off on a new home: the home refuses, and the notice names the setting.
    assert_eq!(app.start_mirror_file_open(mirror, HOME_IMAGE), Ok(()));
    assert_eq!(app.start_mirror_file_open(mirror, HOME_IMAGE), Err(BUSY.to_owned()));
    run_open(&mut app, &ctx);
    assert_eq!(
        notice(&app),
        Some(failure_message("chart.png", &PanelFileFetchError::Disabled).as_str())
    );
    assert!(notice(&app).is_some_and(|text| text.contains("sync.allow_panel_file_fetch")));

    // The click of the terminal widget starts the same request.
    app.sync.notice = None;
    crate::terminal_widget::put_home_file_click_for_test(&ctx, mirror, HOME_IMAGE);
    app.advance_mirror_file_opens(&ctx);
    run_open(&mut app, &ctx);
    assert!(notice(&app).is_some_and(|text| text.contains("sync.allow_panel_file_fetch")));
    home.stop(Duration::from_secs(2));
}

#[test]
fn sync_file_open_on_a_view_and_approve_device_names_the_access() {
    let name = "chart.png";
    assert_eq!(
        failure_message(name, &PanelFileFetchError::RoleDenied),
        FULL_ACCESS_ONLY
    );
    let refused = failure_message(name, &PanelFileFetchError::Refused);
    for part in [name, "PDF", "20 MiB", "temporary folder", "hidden folder"] {
        assert!(refused.contains(part), "{part}");
    }
}

#[test]
fn sync_file_open_keeps_the_file_private_under_a_safe_name_and_opens_it() {
    static OPENED: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());
    /// As the opener of the desktop, fail when the file is not there.
    fn record(path: &Path) -> std::io::Result<()> {
        std::fs::metadata(path)?;
        OPENED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(path.to_path_buf());
        Ok(())
    }
    fn no_program(_: &Path) -> std::io::Result<()> {
        Err(std::io::ErrorKind::NotFound.into())
    }

    let files = PrivatePngStore::new("horizon-home-files-test-", 2);
    let hostile = fetched("/home/user/../.hidden name;rm -rf.desktop", "image/png");
    assert_eq!(save_and_open(&files, &hostile, "x", record), Ok(()));
    let path = OPENED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pop()
        .expect("opened");
    let name = path.file_name().expect("name").to_string_lossy().into_owned();
    assert!(name.starts_with("_hidden_name_rm_-rf-"), "{name}");
    assert_eq!(path.extension().and_then(|suffix| suffix.to_str()), Some("png"));
    assert_eq!(std::fs::read(&path).expect("content"), PNG);
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &Path| std::fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().expect("folder")), 0o700);
    }

    // The store keeps the newest files only.
    for _ in 0..2 {
        assert_eq!(
            save_and_open(&files, &fetched(HOME_IMAGE, "image/png"), "x", record),
            Ok(())
        );
    }
    assert!(!path.exists());

    let failed = save_and_open(&files, &fetched(HOME_IMAGE, "image/png"), "chart.png", no_program);
    assert!(failed.is_err_and(|text| text.contains("chart.png") && text.contains("no program")));
    let unknown = save_and_open(&files, &fetched(HOME_IMAGE, "text/html"), "chart.png", record);
    assert!(unknown.is_err_and(|text| text.contains("could not keep")));

    assert_eq!(file_prefix("/home/user/"), "user-");
    assert_eq!(file_prefix("/"), "file-");
    assert_eq!(file_prefix(&format!("/tmp/{}.png", "n".repeat(80))).len(), 41);
}

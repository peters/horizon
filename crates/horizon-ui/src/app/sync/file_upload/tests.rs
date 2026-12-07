use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::PanelId;
use horizon_core::sync::{
    PanelFileUploadError, SyncBoardSummary, SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncNodeSummary,
    SyncPanelKind, SyncPanelSummary, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};

use super::{HOME_OFFLINE, MAX_FILES_PER_DROP, TOO_MANY_FILES, failure_message, terminal_payload};
use crate::app::HorizonApp;
use crate::app::sync::prompt::VIEW_AND_APPROVE_NOTICE;
use crate::app::test_support::{dropped_file, test_app};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nsynthetic image";

pub(in crate::app::sync) fn stub_subscriber(tmp: &tempfile::TempDir, role: SyncDeviceRole) -> SyncSubscriber {
    let auth = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
    let db = tmp.path().join("away.sqlite");
    let cfg = SyncSubscriberConfig::new("ws://127.0.0.1:9/sync", auth, db, "dev-away", "Away", role);
    SyncSubscriber::start(cfg).expect("subscriber")
}

/// Mirror one agent panel of the home `node` and return its local panel.
pub(in crate::app::sync) fn mirror_agent_panel(app: &mut HorizonApp, node: &str) -> PanelId {
    let mut home = SyncNodeSummary::default();
    (home.node_id, home.display_name, home.online) = (node.into(), "Home".into(), true);
    let mut workspace = SyncWorkspaceSummary::default();
    (workspace.node_id, workspace.workspace_id, workspace.name) = (node.into(), "ws-1".into(), "Agents".into());
    let mut panel = SyncPanelSummary::default();
    (panel.node_id, panel.workspace_id, panel.panel_id) = (node.into(), "ws-1".into(), "p-agent".into());
    (panel.name, panel.kind) = ("Agent".into(), SyncPanelKind::Claude as i32);
    let mut summary = SyncBoardSummary::default();
    (summary.store_id, summary.board_rev) = ("store-1".into(), 1);
    (summary.nodes, summary.workspaces, summary.panels) = (vec![home], vec![workspace], vec![panel]);
    let wake = app.output_wake.clone();
    assert!(
        app.sync
            .reconcile(&app.template_config, &summary, &mut app.board, &wake)
    );
    app.sync.set_cached_summary_for_test(summary);
    app.sync.panels.get(&(node.into(), "p-agent".into())).expect("mirror").0
}

pub(in crate::app::sync) fn notice(app: &HorizonApp) -> Option<&str> {
    app.sync.notice.as_ref().map(|(text, _)| text.as_str())
}

/// Advance the upload jobs until none is left.
fn run_uploads(app: &mut HorizonApp, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !app.sync.file_uploads.jobs.is_empty() {
        assert!(Instant::now() < deadline, "the upload job did not end");
        app.advance_mirror_file_uploads(ctx);
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sync_file_drop_on_a_mirror_never_types_the_local_path() {
    let (tmp, mut app) = test_app();
    let image = tmp.path().join("screenshot.png");
    std::fs::write(&image, PNG).expect("image");
    let files = [dropped_file(image)];
    let viewport = egui::ViewportId::ROOT;

    // A local panel is not a mirror: the caller keeps the local path.
    assert!(!app.maybe_start_mirror_file_upload(PanelId(7), &files, true));

    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let mirror = mirror_agent_panel(&mut app, "studio");
    app.deliver_files_to_terminal(mirror, &files, viewport, true);
    assert_eq!(notice(&app), Some(HOME_OFFLINE));
    assert!(app.sync.file_uploads.jobs.is_empty());
    assert_eq!(app.sync.test_input_record_count(), 0, "the offline home gets no path");
    assert!(app.ssh_upload_flow.is_none());
}

#[test]
fn sync_file_drop_on_a_view_and_approve_mirror_stays_blocked() {
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::ViewAndApprove));
    let mirror = mirror_agent_panel(&mut app, "studio");
    let files = [dropped_file(tmp.path().join("screenshot.png"))];
    app.deliver_files_to_terminal(mirror, &files, egui::ViewportId::ROOT, true);
    assert_eq!(notice(&app), Some(VIEW_AND_APPROVE_NOTICE));
    assert!(app.sync.file_uploads.jobs.is_empty());
    assert_eq!(app.sync.test_input_record_count(), 0);
}

#[test]
fn sync_file_drop_reports_the_refusal_of_a_live_home_and_types_nothing() {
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
    while !(sub.supports_panel_file_upload() && home.is_online()) {
        assert!(
            Instant::now() < deadline,
            "the home did not come online with the transfer capability"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    app.sync.pub_sub.1 = Some(sub);
    let mirror = mirror_agent_panel(&mut app, "home-dev");
    let viewport = egui::ViewportId::ROOT;
    let image = tmp.path().join("screenshot.png");
    std::fs::write(&image, PNG).expect("image");
    let notes = tmp.path().join("notes.txt");
    std::fs::write(&notes, "plain text").expect("notes");

    let many: Vec<_> = (0..=MAX_FILES_PER_DROP).map(|_| dropped_file(image.clone())).collect();
    app.deliver_files_to_terminal(mirror, &many, viewport, true);
    assert_eq!(notice(&app), Some(TOO_MANY_FILES));
    assert!(TOO_MANY_FILES.contains(&MAX_FILES_PER_DROP.to_string()));
    assert!(app.sync.file_uploads.jobs.is_empty());

    // One wrong file stops the drop before the first send.
    app.deliver_files_to_terminal(
        mirror,
        &[dropped_file(image.clone()), dropped_file(notes)],
        viewport,
        true,
    );
    run_uploads(&mut app, &ctx);
    assert_eq!(
        notice(&app),
        Some(failure_message("notes.txt", &PanelFileUploadError::UnsupportedType).as_str())
    );

    // Panel files are off on a new home: the home refuses, and the panel gets no path.
    app.deliver_files_to_terminal(mirror, &[dropped_file(image)], viewport, true);
    assert_eq!(app.sync.file_uploads.jobs.len(), 1);
    run_uploads(&mut app, &ctx);
    assert_eq!(
        notice(&app),
        Some(failure_message("screenshot.png", &PanelFileUploadError::Disabled).as_str())
    );
    assert!(notice(&app).is_some_and(|text| text.contains("sync.allow_panel_file_fetch")));
    assert_eq!(app.sync.test_input_record_count(), 0, "a failed drop types nothing");
    home.stop(Duration::from_secs(2));
}

#[test]
fn sync_file_drop_types_the_home_paths_with_the_quoting_of_a_local_drop() {
    let saved = [
        "/home/user/.horizon-panel-files/panel-1/a.png".to_string(),
        "/home/user name/.horizon-panel-files/it's.pdf".to_string(),
    ];
    assert_eq!(
        terminal_payload(&saved),
        "/home/user/.horizon-panel-files/panel-1/a.png '/home/user name/.horizon-panel-files/it'\"'\"'s.pdf' "
    );
    let long = "n".repeat(80);
    let shown = super::display_name(std::path::Path::new(&format!("/tmp/{long}.png")));
    assert_eq!(shown.chars().count(), super::MAX_NAME_CHARS + 1);
    assert_eq!(
        super::display_name(std::path::Path::new("/tmp/a\u{1b}[31mb.png")),
        "a[31mb.png"
    );
}

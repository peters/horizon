use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_conversation::{AssetRef, ComposerAction, ComposerError};
use horizon_core::sync::{
    SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig,
};
use horizon_core::{Panel, PanelAgentState, PanelContent, PanelId, PanelKind, Terminal};

use super::FILE_READY;
use crate::app::HorizonApp;
use crate::app::conversation_attachment_stager::stage_ready_attachment;
use crate::app::sync::file_upload::tests::{job, mirror_agent_panel, stub_subscriber};
use crate::app::test_support::test_app;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nsynthetic image";
const HOME_PATH: &str = "/home/agent/.horizon/uploads/0001-screenshot.png";

type Writes = Arc<Mutex<Vec<u8>>>;

/// Mirror one agent panel of the home `node`, and give the mirror a terminal that keeps each byte that the away
/// desktop sends to the home.
fn capturing_mirror(app: &mut HorizonApp, node: &str) -> (PanelId, Writes) {
    let mirror = mirror_agent_panel(app, node);
    let workspace = app.board.panel(mirror).expect("mirror panel").workspace_id;
    let (terminal, handle) = Terminal::spawn_synced_mirror(40, 120, 2000);
    let writes = Writes::default();
    let sink = Arc::clone(&writes);
    handle.set_input_sink(Some(Arc::new(
        move |bytes: &[u8], _: horizon_core::sync::MirrorInputKind| {
            sink.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(bytes);
        },
    )));
    let panel_id = PanelId(app.board.panels.iter().map(|panel| panel.id.0).max().unwrap_or(0) + 1);
    let panel = Panel::from_content(panel_id, workspace, PanelKind::Claude, PanelContent::Terminal(terminal));
    app.board.panels.push(panel);
    app.board
        .workspace_mut(workspace)
        .expect("workspace")
        .add_panel(panel_id);
    let key = app.sync.remote_panel_key(mirror).expect("mirror key");
    let origin = app.sync.origins.remove(&mirror).expect("origin");
    app.sync.origins.insert(panel_id, origin);
    app.sync.panels.get_mut(&key).expect("mirror entry").0 = panel_id;
    (panel_id, writes)
}

fn written(writes: &Writes) -> String {
    String::from_utf8_lossy(&writes.lock().unwrap_or_else(std::sync::PoisonError::into_inner)).into_owned()
}

fn stage_tile(app: &mut HorizonApp, panel: PanelId, path: &Path) {
    let composer = app.panel_render_caches.conversation_composers.entry(panel).or_default();
    stage_ready_attachment(composer, path, PNG.len()).expect("tile");
}

fn tiles(app: &HorizonApp, panel: PanelId) -> Vec<(String, Option<u8>)> {
    app.panel_render_caches
        .conversation_composers
        .get(&panel)
        .map_or_else(Vec::new, |composer| {
            composer
                .draft
                .attachments
                .iter()
                .map(|item| (item.asset.as_str().to_owned(), item.upload_percent))
                .collect()
        })
}

fn send(app: &mut HorizonApp, panel: PanelId, local: &str) {
    let action = ComposerAction::Submit {
        text: "look at this".into(),
        attachments: vec![AssetRef::new(local.to_owned())],
    };
    app.execute_composer_actions(
        &Context::default(),
        panel,
        vec![action],
        PanelAgentState::WaitingForInput,
    );
}

fn image(tmp: &tempfile::TempDir) -> (std::path::PathBuf, String) {
    let path = tmp.path().join("screenshot.png");
    std::fs::write(&path, PNG).expect("image");
    let text = path.to_string_lossy().into_owned();
    (path, text)
}

#[test]
fn sync_composer_send_on_a_mirror_never_writes_a_path_of_the_away_desktop() {
    let (tmp, mut app) = test_app();
    let _home = connect_home(&tmp, &mut app);
    let (panel, writes) = capturing_mirror(&mut app, "home-dev");
    let (path, local) = image(&tmp);
    stage_tile(&mut app, panel, &path);

    // The home did not save the file: the Send writes nothing, and the person gets the cause.
    send(&mut app, panel, &local);
    let sent = written(&writes);
    assert!(
        !sent.contains(&local),
        "the home agent got a path of the away desktop: {sent:?}"
    );
    assert!(sent.is_empty(), "a refused Send writes nothing: {sent:?}");
    let composer = &app.panel_render_caches.conversation_composers[&panel];
    assert_eq!(
        composer.submit_error(),
        Some(ComposerError::UploadInProgress.to_string().as_str())
    );
}

#[test]
fn sync_composer_send_on_a_mirror_writes_the_path_that_the_home_saved() {
    let (tmp, mut app) = test_app();
    let _home = connect_home(&tmp, &mut app);
    let (panel, writes) = capturing_mirror(&mut app, "home-dev");
    let (path, local) = image(&tmp);
    stage_tile(&mut app, panel, &path);

    let mut upload = job(&app, panel, &[("screenshot.png", 24)]);
    upload.saved.push(HOME_PATH.into());
    app.finish_composer_upload(upload, local.clone());
    let ended = app.sync.file_uploads.ended.as_ref().expect("card");
    assert_eq!(ended.text, FILE_READY);
    assert!(written(&writes).is_empty(), "the home path waits for the Send");

    send(&mut app, panel, &local);
    let sent = written(&writes);
    assert!(sent.contains(HOME_PATH), "the Send writes the home path: {sent:?}");
    assert!(sent.contains("look at this"));
    assert!(
        !sent.contains(&local),
        "the Send wrote a path of the away desktop: {sent:?}"
    );
    let attached = app.board.panel(panel).expect("panel").attached_files();
    assert!(
        attached.is_empty(),
        "a path on the home is no file of this device: {attached:?}"
    );

    // The tile left the draft with the Send: its home path goes too, so the same file uploads again next time.
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel)
        .expect("composer")
        .draft
        .attachments
        .clear();
    app.sync_mirror_composer_tiles();
    assert_eq!(app.sync.file_uploads.composer.saved_count(), 0);
}

#[test]
fn sync_composer_offline_dispatch_keeps_the_saved_tile_and_newer_text() {
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let (panel, writes) = capturing_mirror(&mut app, "studio");
    let (path, local) = image(&tmp);
    stage_tile(&mut app, panel, &path);
    let mut upload = job(&app, panel, &[("screenshot.png", 24)]);
    upload.saved.push(HOME_PATH.into());
    app.finish_composer_upload(upload, local.clone());
    // The field saw a live home at paint. At dispatch, only the board still says it is online.
    for edit in [false, true] {
        let composer = app
            .panel_render_caches
            .conversation_composers
            .get_mut(&panel)
            .expect("composer");
        composer.draft.set_text("Old text").expect("message");
        let mut expected = composer.draft.clone();
        let mut actions = Vec::new();
        crate::conversation_composer::commit_submit(composer, &mut actions);
        assert!(composer.draft.is_empty());
        assert_eq!(actions.len(), 1);
        if edit {
            expected.set_text("Newer text").expect("edit");
            composer.draft = expected.clone();
        }
        app.execute_composer_actions(&Context::default(), panel, actions, PanelAgentState::WaitingForInput);
        app.sync_mirror_composer_tiles();
        let composer = &app.panel_render_caches.conversation_composers[&panel];
        assert_eq!(written(&writes), "");
        assert!(!app.delayed_composer_writes.has_pending_for_panel(panel));
        assert_eq!(composer.draft, expected);
        assert_eq!(app.sync.file_uploads.composer.saved_count(), 1);
        assert!(composer.submit_error().is_some_and(|s| s.contains("not queued")));
    }
}

#[test]
fn sync_composer_tile_that_left_the_draft_gets_no_home_path_and_no_card() {
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let (panel, _writes) = capturing_mirror(&mut app, "studio");
    let (path, local) = image(&tmp);
    stage_tile(&mut app, panel, &path);
    app.remove_composer_tiles(panel, &local);
    assert!(tiles(&app, panel).is_empty());

    let mut upload = job(&app, panel, &[("screenshot.png", 24)]);
    upload.saved.push(HOME_PATH.into());
    app.finish_composer_upload(upload, local);

    assert_eq!(app.sync.file_uploads.composer.saved_count(), 0);
    assert!(
        app.sync.file_uploads.ended.is_none(),
        "a removed tile shows no ready card"
    );
}

#[test]
fn sync_composer_tile_refuses_a_home_path_that_the_composer_cannot_send() {
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let (panel, writes) = capturing_mirror(&mut app, "studio");
    let (path, local) = image(&tmp);

    for bad in ["", "/home/agent/up\u{1b}[2J.png", "/home/agent/up\nrm.png"] {
        stage_tile(&mut app, panel, &path);
        let mut upload = job(&app, panel, &[("screenshot.png", 24)]);
        upload.saved.push(bad.into());
        app.finish_composer_upload(upload, local.clone());
        assert_eq!(app.sync.file_uploads.composer.saved_count(), 0, "{bad:?}");
        assert!(
            tiles(&app, panel).is_empty(),
            "the tile of a refused path goes: {bad:?}"
        );
    }
    assert!(written(&writes).is_empty());
}

#[test]
fn sync_composer_tile_on_a_mirror_with_an_offline_home_is_removed_with_the_cause() {
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let (panel, writes) = capturing_mirror(&mut app, "studio");
    let (path, _) = image(&tmp);
    stage_tile(&mut app, panel, &path);

    app.advance_mirror_file_uploads(&Context::default());
    assert!(
        tiles(&app, panel).is_empty(),
        "a file that cannot go to the home leaves the tray"
    );
    let ended = app.sync.file_uploads.ended.as_ref().expect("card");
    assert_eq!(ended.text, crate::app::sync::file_upload::HOME_OFFLINE);
    assert!(app.sync.file_uploads.jobs.is_empty());
    assert!(written(&writes).is_empty());
}

#[test]
fn sync_composer_tile_on_a_local_panel_starts_no_upload() {
    let (tmp, mut app) = test_app();
    let (path, local) = image(&tmp);
    let panel = PanelId(7);
    stage_tile(&mut app, panel, &path);
    app.advance_mirror_file_uploads(&Context::default());
    assert_eq!(tiles(&app, panel), [(local.clone(), None)]);
    assert!(app.sync.file_uploads.jobs.is_empty());
    let action = ComposerAction::Submit {
        text: String::new(),
        attachments: vec![AssetRef::new(local)],
    };
    assert!(app.mirror_submit_with_home_paths(panel, &action).is_none());
}

fn connect_home(tmp: &tempfile::TempDir, app: &mut HorizonApp) -> SyncHomeService {
    let mut home_cfg = SyncHomeConfig::new(tmp.path().join("home"), "home-dev", "Home").with_port(0);
    (home_cfg.poll_interval, home_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let home = SyncHomeService::start(home_cfg).expect("home");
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
        assert!(Instant::now() < deadline, "the home did not come online");
        std::thread::sleep(Duration::from_millis(15));
    }
    app.sync.pub_sub.1 = Some(sub);
    home
}

#[test]
fn sync_composer_tile_uploads_to_a_live_home_and_reports_its_refusal() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    let mut home = connect_home(&tmp, &mut app);
    let (panel, writes) = capturing_mirror(&mut app, "home-dev");
    let (path, local) = image(&tmp);
    stage_tile(&mut app, panel, &path);

    // The tile starts its upload and shows the progress; the Send waits.
    app.advance_mirror_file_uploads(&ctx);
    assert_eq!(tiles(&app, panel).first().map(|tile| tile.1.is_some()), Some(true));
    assert_eq!(app.sync.file_uploads.jobs.len(), 1);
    let composer = &app.panel_render_caches.conversation_composers[&panel];
    assert_eq!(
        composer.draft.validate_submit().err(),
        Some(ComposerError::UploadInProgress)
    );

    // This home has the panel files off: it refuses the file, the tile goes and the card gives the cause.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !app.sync.file_uploads.jobs.is_empty() {
        assert!(Instant::now() < deadline, "the upload job did not end");
        app.advance_mirror_file_uploads(&ctx);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(tiles(&app, panel).is_empty());
    let ended = app.sync.file_uploads.ended.as_ref().expect("card");
    assert!(ended.text.contains("sync.allow_panel_file_fetch"), "{}", ended.text);
    assert!(
        app.sync.file_uploads.jobs.is_empty(),
        "the removed tile starts no second upload"
    );
    assert!(!written(&writes).contains(&local));
    home.stop(Duration::from_secs(2));
}

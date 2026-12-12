use std::time::{Duration, Instant};

use egui::{Context, Pos2, RawInput, Rect, Shape, Vec2};
use horizon_core::PanelId;
use horizon_core::sync::{
    PanelFileUploadError, SyncBoardSummary, SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncNodeSummary,
    SyncPanelKind, SyncPanelSummary, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};

use super::card::TYPE_ORIGINAL_PATH;
use super::{
    CARD_GRACE, EndedDrop, FileRow, HOME_OFFLINE, MAX_FILES_PER_DROP, NOTHING_SENT, ONE_FILE_REFUSED,
    OriginalPastedPath, PATHS_TYPED, RowState, SENDING_STOPPED, TOO_MANY_FILES, Tone, UploadJob, failure_message,
    terminal_payload,
};
use crate::app::HorizonApp;
use crate::app::sync::prompt::VIEW_AND_APPROVE_NOTICE;
use crate::app::test_support::{dropped_file, test_app};
use crate::pasted_path_check::PastedTextKind;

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

/// The title and the text of the card of the last drop that ended.
fn card(app: &HorizonApp) -> Option<(&str, &str)> {
    let ended = app.sync.file_uploads.ended.as_ref()?;
    Some((ended.title.as_str(), ended.text.as_str()))
}

/// The states of the file rows on the card of the last drop that ended.
fn card_rows(app: &HorizonApp) -> Vec<(&str, RowState)> {
    let ended = app.sync.file_uploads.ended.as_ref();
    ended.map_or_else(Vec::new, |ended| {
        ended
            .rows
            .iter()
            .map(|(row, state)| (row.name.as_str(), *state))
            .collect()
    })
}

/// Draw the cards in a window that shows `panel`, and return the texts on the screen.
fn draw_cards(app: &mut HorizonApp, ctx: &Context, panel: PanelId, width: f32, click: Option<Pos2>) -> Vec<String> {
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1_280.0, 820.0));
    app.panel_screen_rects.insert(
        panel,
        Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::new(width, 500.0)),
    );
    let raw = |events| RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let mut frame = |events| {
        let mut out = ctx.run_ui(raw(events), |ui| app.render_mirror_upload_cards(ui.ctx()));
        out.textures_delta.clear();
        out.shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect()
    };
    // The first frame of a new area only measures it.
    let _: Vec<String> = frame(Vec::new());
    if let Some(pos) = click {
        let _: Vec<String> = frame(vec![egui::Event::PointerMoved(pos), press(pos, true)]);
        let _: Vec<String> = frame(vec![press(pos, false)]);
    }
    frame(Vec::new())
}

fn shows(texts: &[String], part: &str) -> bool {
    texts.iter().any(|text| text.contains(part))
}

/// A drop of `names` on `panel` whose reader thread sent nothing yet.
pub(super) fn job(app: &HorizonApp, panel: PanelId, names: &[(&str, u64)]) -> UploadJob {
    let (_tx, files) = std::sync::mpsc::sync_channel(1);
    UploadJob {
        panel_id: panel,
        key: app.sync.remote_panel_key(panel).expect("mirror key"),
        focus: true,
        rows: names
            .iter()
            .map(|(name, bytes)| {
                let mut row = FileRow::new(std::path::Path::new(name));
                row.bytes = *bytes;
                row
            })
            .collect(),
        files,
        sending: None,
        saved: Vec::new(),
        original_paste: None,
        composer_asset: None,
        since: Instant::now(),
    }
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
    assert_eq!(card(&app), Some((NOTHING_SENT, HOME_OFFLINE)));
    assert_eq!(notice(&app), None, "the card of the panel shows the cause");
    assert!(app.sync.file_uploads.jobs.is_empty());
    assert_eq!(app.sync.test_input_record_count(), 0, "the offline home gets no path");
    assert!(app.ssh_upload_flow.is_none());

    // No window draws the card, for example because the panel is not on the screen: the notice gives the cause.
    std::thread::sleep(CARD_GRACE);
    app.advance_mirror_file_uploads(&Context::default());
    assert_eq!(notice(&app), Some(HOME_OFFLINE));
    assert_eq!(card(&app), None);
}

#[test]
fn sync_file_drop_on_a_view_and_approve_mirror_stays_blocked() {
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::ViewAndApprove));
    let mirror = mirror_agent_panel(&mut app, "studio");
    let files = [dropped_file(tmp.path().join("screenshot.png"))];
    app.deliver_files_to_terminal(mirror, &files, egui::ViewportId::ROOT, true);
    assert_eq!(card(&app), Some((NOTHING_SENT, VIEW_AND_APPROVE_NOTICE)));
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
    let empty = tmp.path().join("empty.txt");
    std::fs::write(&empty, "").expect("empty");

    let many: Vec<_> = (0..=MAX_FILES_PER_DROP).map(|_| dropped_file(image.clone())).collect();
    app.deliver_files_to_terminal(mirror, &many, viewport, true);
    assert_eq!(card(&app), Some((NOTHING_SENT, TOO_MANY_FILES)));
    assert!(TOO_MANY_FILES.contains(&MAX_FILES_PER_DROP.to_string()));
    assert!(app.sync.file_uploads.jobs.is_empty());

    // One wrong file stops the drop before the first send.
    app.deliver_files_to_terminal(
        mirror,
        &[dropped_file(image.clone()), dropped_file(empty)],
        viewport,
        true,
    );
    run_uploads(&mut app, &ctx);
    assert_eq!(card(&app), Some((NOTHING_SENT, ONE_FILE_REFUSED)));
    assert_eq!(
        card_rows(&app),
        [
            ("screenshot.png", RowState::NotSent),
            ("empty.txt", RowState::Refused("Empty file")),
        ]
    );
    let cause = app
        .sync
        .file_uploads
        .ended
        .as_ref()
        .and_then(|ended| ended.cause.clone());
    assert_eq!(cause, Some(failure_message("empty.txt", &PanelFileUploadError::Empty)));

    // Panel files are off on a new home: the home refuses, and the panel gets no path.
    app.deliver_files_to_terminal(mirror, &[dropped_file(image)], viewport, true);
    assert_eq!(app.sync.file_uploads.jobs.len(), 1);
    run_uploads(&mut app, &ctx);
    assert_eq!(
        card(&app),
        Some((
            NOTHING_SENT,
            failure_message("screenshot.png", &PanelFileUploadError::Disabled).as_str()
        ))
    );
    assert!(card(&app).is_some_and(|(_, text)| text.contains("sync.allow_panel_file_fetch")));
    assert_eq!(card_rows(&app), [("screenshot.png", RowState::NotSent)]);
    assert_eq!(notice(&app), None);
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

#[test]
fn sync_file_drop_card_shows_each_file_while_the_drop_goes_to_the_home() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let mirror = mirror_agent_panel(&mut app, "studio");
    let mut sending = job(
        &app,
        mirror,
        &[
            ("/tmp/board.png", 1_200_000),
            ("/tmp/invoice.pdf", 3_400_000),
            ("/tmp/notes", 400_000),
        ],
    );
    sending
        .saved
        .push("/home/user/.horizon-panel-files/panel-1/a.png".into());
    assert_eq!(
        sending.progress(),
        (vec![RowState::Sent, RowState::Waiting, RowState::Waiting], 24),
        "the percentage counts the bytes of all files"
    );
    let tags: Vec<_> = sending.rows.iter().map(|row| row.tag.as_str()).collect();
    assert_eq!(tags, ["PNG", "PDF", "FILE"]);
    app.sync.file_uploads.jobs.push_back(sending);

    let texts = draw_cards(&mut app, &ctx, mirror, 700.0, None);
    for part in [
        "Sending to the home",
        "1 of 3",
        "board.png",
        "1.2 MB",
        "invoice.pdf",
        "Waiting",
    ] {
        assert!(shows(&texts, part), "{part} is not in {texts:?}");
    }

    // A window that does not show the panel draws no card.
    app.panel_screen_rects.clear();
    let mut out = ctx.run_ui(RawInput::default(), |ui| app.render_mirror_upload_cards(ui.ctx()));
    out.textures_delta.clear();
    assert!(!out.shapes.iter().any(|clipped| matches!(clipped.shape, Shape::Text(_))));
}

#[test]
fn sync_file_drop_card_names_the_real_cause_and_leaves_a_narrow_panel_to_the_notice() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let mirror = mirror_agent_panel(&mut app, "studio");

    // The second file changed after the check of the drop: the first file is on the home, so the card does not
    // say that nothing was sent.
    let mut changed = job(
        &app,
        mirror,
        &[("/tmp/board.png", 1_200_000), ("/tmp/invoice.pdf", 3_400_000)],
    );
    changed.saved.push("/a.png".into());
    app.sync.file_uploads.ended = Some(EndedDrop::stopped(changed, 1, &PanelFileUploadError::Unreadable));
    assert_eq!(
        card(&app),
        Some((
            SENDING_STOPPED,
            failure_message("invoice.pdf", &PanelFileUploadError::Unreadable).as_str()
        ))
    );
    assert_eq!(
        card_rows(&app),
        [
            ("board.png", RowState::Sent),
            ("invoice.pdf", RowState::Refused("Cannot be read"))
        ]
    );

    // A cause that is about the home, not about one file, is the text of the card, and it marks no file.
    let busy = job(
        &app,
        mirror,
        &[("/tmp/board.png", 1_200_000), ("/tmp/invoice.pdf", 3_400_000)],
    );
    app.sync.file_uploads.ended = Some(EndedDrop::stopped(busy, 0, &PanelFileUploadError::Busy));
    assert_eq!(
        card(&app),
        Some((
            NOTHING_SENT,
            failure_message("board.png", &PanelFileUploadError::Busy).as_str()
        ))
    );
    assert_eq!(
        card_rows(&app),
        [("board.png", RowState::NotSent), ("invoice.pdf", RowState::NotSent)]
    );

    // A panel that is too narrow for the card draws none, so the notice gives the cause.
    let texts = draw_cards(&mut app, &ctx, mirror, 240.0, None);
    assert!(texts.is_empty(), "{texts:?}");
    std::thread::sleep(CARD_GRACE);
    app.advance_mirror_file_uploads(&ctx);
    assert_eq!(card(&app), None);
    assert_eq!(
        notice(&app),
        Some(failure_message("board.png", &PanelFileUploadError::Busy).as_str())
    );
}

#[test]
fn sync_file_drop_card_says_the_result_and_closes_on_a_click() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let mirror = mirror_agent_panel(&mut app, "studio");

    let mut done = job(
        &app,
        mirror,
        &[("/tmp/board.png", 1_200_000), ("/tmp/invoice.pdf", 3_400_000)],
    );
    done.saved = vec!["/a.png".into(), "/b.pdf".into()];
    app.sync.file_uploads.ended = Some(EndedDrop::done(&done));
    let texts = draw_cards(&mut app, &ctx, mirror, 700.0, None);
    for part in ["2 files are on the home", "4.6 MB", PATHS_TYPED] {
        assert!(shows(&texts, part), "{part} is not in {texts:?}");
    }
    let ended = app.sync.file_uploads.ended.as_ref().expect("card");
    assert!(ended.drawn && ended.tone == Tone::Done && ended.cause.is_none());
    // A card that a window drew does not become a notice. It closes at its time.
    std::thread::sleep(CARD_GRACE);
    app.advance_mirror_file_uploads(&ctx);
    assert!(card(&app).is_some() && notice(&app).is_none());

    // The connection stops at the second file: the first file is on the home, and the panel gets no path.
    let mut stopped = job(
        &app,
        mirror,
        &[("/tmp/board.png", 1_200_000), ("/tmp/invoice.pdf", 3_400_000)],
    );
    stopped.saved.push("/a.png".into());
    app.sync.file_uploads.ended = Some(EndedDrop::stopped(stopped, 1, &PanelFileUploadError::Disconnected));
    assert_eq!(
        card(&app),
        Some((
            SENDING_STOPPED,
            failure_message("invoice.pdf", &PanelFileUploadError::Disconnected).as_str()
        ))
    );
    assert_eq!(
        card_rows(&app),
        [("board.png", RowState::Sent), ("invoice.pdf", RowState::NotSent)]
    );
    let texts = draw_cards(&mut app, &ctx, mirror, 700.0, None);
    assert!(
        shows(&texts, SENDING_STOPPED) && shows(&texts, "invoice.pdf"),
        "{texts:?}"
    );

    // The card is in the lower right corner of the panel. A click on it closes it.
    let texts = draw_cards(&mut app, &ctx, mirror, 700.0, Some(Pos2::new(700.0, 480.0)));
    assert_eq!(card(&app), None);
    assert!(texts.is_empty(), "{texts:?}");
}

/// Draw the cards and return the center position of the first text shape containing `needle`.
fn find_card_text_center(
    app: &mut HorizonApp,
    ctx: &Context,
    panel: PanelId,
    width: f32,
    needle: &str,
) -> Option<Pos2> {
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1_280.0, 820.0));
    app.panel_screen_rects.insert(
        panel,
        Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::new(width, 500.0)),
    );
    let mut frame = || {
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| app.render_mirror_upload_cards(ui.ctx()),
        );
        out.textures_delta.clear();
        out.shapes.iter().find_map(|clipped| match &clipped.shape {
            Shape::Text(text) if text.galley.text().contains(needle) => Some(text.visual_bounding_rect().center()),
            _ => None,
        })
    };
    let _ = frame();
    frame()
}

/// Poll the pasted-path checker until all pending checks settle.
fn drain_pasted_path_checks(app: &mut HorizonApp, ctx: &Context, panel: PanelId) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.pasted_path_checker.has_pending_for(panel) {
        assert!(Instant::now() < deadline, "pasted path check did not finish");
        app.apply_pasted_path_checks_at(ctx, Instant::now());
        std::thread::sleep(Duration::from_millis(5));
    }
    app.apply_pasted_path_checks_at(ctx, Instant::now());
}

#[test]
fn sync_pasted_path_local_panel_pastes_immediately_without_starting_worker() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    let image = tmp.path().join("local-shot.png");
    std::fs::write(&image, PNG).expect("image");

    let ws_id = app.board.create_workspace("Local");
    let (term, _handle) = horizon_core::Terminal::spawn_synced_mirror(24, 80, 100);
    let panel = horizon_core::Panel::from_content(
        PanelId(90),
        ws_id,
        horizon_core::PanelKind::Shell,
        horizon_core::PanelContent::Terminal(term),
    );
    app.board.panels.push(panel);

    assert!(!app.panel_routes_pasted_local_paths(PanelId(90)));
    app.route_or_paste_text(
        &ctx,
        PanelId(90),
        egui::ViewportId::ROOT,
        PastedTextKind::NativeText,
        &image.display().to_string(),
    );
    assert!(
        !app.pasted_path_checker.worker_spawned(),
        "local panels must not start the pasted-path worker"
    );
    assert!(app.sync.file_uploads.jobs.is_empty());
    assert!(app.ssh_upload_flow.is_none());
}

#[test]
fn sync_pasted_path_mirror_panel_starts_upload_for_file_and_types_text_for_missing() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let mirror = mirror_agent_panel(&mut app, "studio");
    let image = tmp.path().join("shot with spaces.png");
    std::fs::write(&image, PNG).expect("image");
    let missing = tmp.path().join("does-not-exist.png");

    // Existing regular file on a mirrored panel routes to the upload flow and types nothing local.
    let existing_text = image.display().to_string();
    app.route_or_paste_text(
        &ctx,
        mirror,
        egui::ViewportId::ROOT,
        PastedTextKind::TerminalEventPaste,
        &existing_text,
    );
    assert!(app.pasted_path_checker.has_pending_for(mirror));
    drain_pasted_path_checks(&mut app, &ctx, mirror);
    assert_eq!(card(&app), Some((NOTHING_SENT, HOME_OFFLINE)));
    assert_eq!(app.sync.test_input_record_count(), 0, "local path must not be typed");
    assert_eq!(
        app.sync
            .file_uploads
            .ended
            .as_ref()
            .and_then(|ended| ended.original_paste.as_ref())
            .map(|orig| orig.text.as_str()),
        Some(existing_text.as_str())
    );

    // Missing path falls back to typing the original text into the mirror panel.
    let missing_text = missing.display().to_string();
    app.route_or_paste_text(
        &ctx,
        mirror,
        egui::ViewportId::ROOT,
        PastedTextKind::PrimarySelection,
        &missing_text,
    );
    drain_pasted_path_checks(&mut app, &ctx, mirror);
    assert_eq!(
        app.sync.test_input_record_count(),
        1,
        "missing local path must fall back to pasting text"
    );
}

#[test]
fn sync_pasted_path_view_and_approve_mirror_keeps_refusal_notice() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::ViewAndApprove));
    let mirror = mirror_agent_panel(&mut app, "studio");
    let image = tmp.path().join("shot.png");
    std::fs::write(&image, PNG).expect("image");

    app.route_or_paste_text(
        &ctx,
        mirror,
        egui::ViewportId::ROOT,
        PastedTextKind::NativeText,
        &image.display().to_string(),
    );
    assert_eq!(notice(&app), Some(VIEW_AND_APPROVE_NOTICE));
    assert!(!app.pasted_path_checker.worker_spawned());
    assert!(app.sync.file_uploads.jobs.is_empty());
    assert_eq!(app.sync.test_input_record_count(), 0);
}

#[test]
fn sync_pasted_path_ssh_panel_types_the_text_and_starts_no_upload() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    let image = tmp.path().join("upload.png");
    std::fs::write(&image, PNG).expect("image");

    let ws_id = app.board.create_workspace("Remote");
    let (term, _handle) = horizon_core::Terminal::spawn_synced_mirror(24, 80, 100);
    let mut panel = horizon_core::Panel::from_content(
        PanelId(91),
        ws_id,
        horizon_core::PanelKind::Ssh,
        horizon_core::PanelContent::Terminal(term),
    );
    panel.ssh_connection = Some(horizon_core::SshConnection {
        host: "example-host".into(),
        ..Default::default()
    });
    app.board.panels.push(panel);

    assert!(!app.panel_routes_pasted_local_paths(PanelId(91)));
    app.route_or_paste_text(
        &ctx,
        PanelId(91),
        egui::ViewportId::ROOT,
        PastedTextKind::TerminalEventPaste,
        &image.display().to_string(),
    );
    assert!(
        !app.pasted_path_checker.has_pending_for(PanelId(91)),
        "an SSH panel starts no file check for pasted text"
    );
    assert!(
        app.ssh_upload_flow.is_none(),
        "a path pasted into an SSH panel is often a remote path, so no upload dialog opens"
    );
}

#[test]
fn sync_pasted_path_card_button_cancels_upload_and_types_original_path_only_for_pasted_drops() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let mirror = mirror_agent_panel(&mut app, "studio");

    // Drag-and-drop job has no "Type the original path" button.
    let drag_job = job(&app, mirror, &[("/tmp/board.png", 1_200_000)]);
    app.sync.file_uploads.jobs.push_back(drag_job);
    let drag_texts = draw_cards(&mut app, &ctx, mirror, 700.0, None);
    assert!(
        !shows(&drag_texts, TYPE_ORIGINAL_PATH),
        "drag-and-drop card must not show the button: {drag_texts:?}"
    );
    app.sync.file_uploads.jobs.clear();

    // Pasted-path job shows the button while sending; clicking it cancels the upload and types the original path.
    let mut pasted_job = job(&app, mirror, &[("/tmp/board.png", 1_200_000)]);
    pasted_job.original_paste = Some(OriginalPastedPath {
        text: "/tmp/board.png".into(),
        kind: PastedTextKind::TerminalEventPaste,
    });
    app.sync.file_uploads.jobs.push_back(pasted_job);

    let button_pos = find_card_text_center(&mut app, &ctx, mirror, 700.0, TYPE_ORIGINAL_PATH)
        .expect("pasted-path sending card must render the button");
    let _ = draw_cards(&mut app, &ctx, mirror, 700.0, Some(button_pos));
    assert!(
        app.sync.file_uploads.jobs.is_empty(),
        "clicking button cancels active upload"
    );
    assert_eq!(app.sync.test_input_record_count(), 1, "original path was typed");
}

#[test]
fn sync_pasted_path_card_button_on_failed_drop_types_original_path_and_hides_when_done() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let mirror = mirror_agent_panel(&mut app, "studio");

    // Completed drop (paths already typed): button must not be shown even if job started from pasted path.
    let mut done_job = job(&app, mirror, &[("/tmp/board.png", 1_200_000)]);
    done_job.original_paste = Some(OriginalPastedPath {
        text: "/tmp/board.png".into(),
        kind: PastedTextKind::TerminalEventPaste,
    });
    done_job
        .saved
        .push("/home/user/.cache/horizon/panel-files/a.png".into());
    app.sync.file_uploads.ended = Some(EndedDrop::done(&done_job));
    let done_texts = draw_cards(&mut app, &ctx, mirror, 700.0, None);
    assert!(
        !shows(&done_texts, TYPE_ORIGINAL_PATH),
        "done card must hide the button after home paths were typed: {done_texts:?}"
    );

    // Failed drop from pasted path shows the button and types the original path on click.
    let mut failed_job = job(&app, mirror, &[("/tmp/notes.txt", 128)]);
    failed_job.original_paste = Some(OriginalPastedPath {
        text: "/tmp/notes.txt".into(),
        kind: PastedTextKind::NativeText,
    });
    app.sync.file_uploads.ended = Some(EndedDrop::stopped(failed_job, 0, &PanelFileUploadError::HomeTooOld));
    let button_pos = find_card_text_center(&mut app, &ctx, mirror, 700.0, TYPE_ORIGINAL_PATH)
        .expect("failed pasted-path card must render the button");
    let _ = draw_cards(&mut app, &ctx, mirror, 700.0, Some(button_pos));
    assert_eq!(card(&app), None, "clicking button closes the failed card");
    assert_eq!(app.sync.test_input_record_count(), 1, "original path was typed");
}

#[test]
fn sync_file_drop_hint_failure_texts_and_card_tags_match_home_capability() {
    assert_eq!(
        super::card::drop_hint_subtitle(true),
        "Any file, up to 8 files, 2 GB each"
    );
    assert_eq!(
        super::card::drop_hint_subtitle(false),
        "Images and PDF, up to 8 files, 20 MB each"
    );

    assert_eq!(
        failure_message("recording.mp4", &PanelFileUploadError::TooLarge),
        "recording.mp4 is larger than 2 GB."
    );
    assert_eq!(
        failure_message("recording.mp4", &PanelFileUploadError::HomeTooOld),
        "The home runs an older Horizon that accepts only images and PDF files of up to 20 MB. Update Horizon on the home."
    );
    assert_eq!(
        super::file_fault(&PanelFileUploadError::TooLarge),
        Some("Larger than 2 GB")
    );
    assert_eq!(super::file_fault(&PanelFileUploadError::HomeTooOld), None);
    assert_eq!(
        super::file_fault(&PanelFileUploadError::FileChanged),
        Some("File changed")
    );
    assert!(failure_message("a.bin", &PanelFileUploadError::RateLimited).contains("4 GiB"));

    assert_eq!(FileRow::new(std::path::Path::new("/tmp/clip.mp4")).tag, "MP4");
    assert_eq!(FileRow::new(std::path::Path::new("/tmp/archive.zip")).tag, "ZIP");
    assert_eq!(FileRow::new(std::path::Path::new("/tmp/noext")).tag, "FILE");
}

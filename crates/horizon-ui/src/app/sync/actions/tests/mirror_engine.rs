use std::time::{Duration, Instant};

use horizon_core::PanelId;
use horizon_core::browser::BackendKind;
use horizon_core::sync::{
    MirrorPictureQuality, SyncBoardActionKind, SyncBoardSummary, SyncBrowserEngine, SyncBrowserPanelMeta,
    SyncDeviceRole, SyncInputOutcome, SyncInputRecord, SyncNodeSummary, SyncPanelKind, SyncPanelSummary,
    SyncWorkspaceSummary,
};

use super::super::mirror_engine::set_engine_action;
use super::{mk_sub, test_app};
use crate::app::HorizonApp;

const HOME: &str = "home-node";
const REMOTE_PANEL: &str = "p-browser";

fn browser_summary(engine: SyncBrowserEngine, available: &[SyncBrowserEngine], rev: u64) -> SyncBoardSummary {
    let mut node = SyncNodeSummary::default();
    (node.node_id, node.display_name, node.online) = (HOME.into(), "Home".into(), true);
    let mut workspace = SyncWorkspaceSummary::default();
    (workspace.node_id, workspace.workspace_id, workspace.name) = (HOME.into(), "ws-home".into(), "Web".into());
    let mut panel = SyncPanelSummary::default();
    (panel.node_id, panel.workspace_id, panel.panel_id, panel.name) =
        (HOME.into(), "ws-home".into(), REMOTE_PANEL.into(), "Docs".into());
    panel.kind = SyncPanelKind::Browser as i32;
    (panel.width, panel.height) = (800.0, 500.0);
    panel.browser_meta = Some(SyncBrowserPanelMeta {
        url: "https://example.test/page".into(),
        engine: engine as i32,
        available_engines: available.iter().map(|&engine| engine as i32).collect(),
        ..SyncBrowserPanelMeta::default()
    });
    SyncBoardSummary {
        store_id: "store-1".into(),
        board_rev: rev,
        nodes: vec![node],
        workspaces: vec![workspace],
        panels: vec![panel],
        machines: Vec::new(),
        agent_models: Vec::new(),
    }
}

/// An away app with one mirrored browser panel whose home lists `available`.
fn away_with_browser_mirror(
    db: &str,
    role: SyncDeviceRole,
    available: &[SyncBrowserEngine],
) -> (tempfile::TempDir, HorizonApp, PanelId) {
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(mk_sub(&tmp, db, role));
    let wake = app.output_wake.clone();
    let summary = browser_summary(SyncBrowserEngine::Chromium, available, 1);
    assert!(
        app.sync
            .reconcile(&app.template_config, &summary, &mut app.board, &wake)
    );
    let panel_id = app
        .sync
        .panels
        .get(&(HOME.into(), REMOTE_PANEL.into()))
        .expect("the mirrored browser panel")
        .0;
    app.panel_render_caches.browser_ui_state.entry(panel_id).or_default();
    (tmp, app, panel_id)
}

fn records(app: &HorizonApp) -> Vec<SyncInputRecord> {
    app.sync.pub_sub.1.as_ref().expect("subscriber").input_records()
}

fn view(app: &mut HorizonApp, panel_id: PanelId) -> &mut crate::browser_widget::mirror_menu::MirrorViewState {
    &mut app
        .panel_render_caches
        .browser_ui_state
        .get_mut(&panel_id)
        .expect("the view state of the panel")
        .mirror
}

const BOTH: [SyncBrowserEngine; 2] = [SyncBrowserEngine::Chromium, SyncBrowserEngine::Firefox];

#[test]
fn the_engine_action_names_the_home_panel_and_the_wire_engine() {
    let SyncBoardActionKind::SetBrowserEngine(action) =
        set_engine_action(REMOTE_PANEL.into(), BackendKind::FirefoxBidi)
    else {
        panic!("a browser engine action");
    };
    assert_eq!(action.panel_id, REMOTE_PANEL);
    assert_eq!(action.engine, SyncBrowserEngine::Firefox as i32);
}

#[test]
fn an_engine_choice_goes_to_the_home_once_and_a_delivered_outcome_confirms_it() {
    let (_tmp, mut app, panel_id) = away_with_browser_mirror("mirror-engine-send.db", SyncDeviceRole::Full, &BOTH);
    let now = Instant::now();
    assert!(!app.drive_mirror_engine_switches(&[], now), "no choice, no work");
    assert!(records(&app).is_empty());

    view(&mut app, panel_id).request_engine(BackendKind::FirefoxBidi);
    assert!(app.drive_mirror_engine_switches(&[], now));
    let sent = records(&app);
    assert_eq!(sent.len(), 1, "one board action for one choice");
    assert_eq!(sent[0].target_node_id, HOME);
    assert_eq!(view(&mut app, panel_id).switching_to(), Some(BackendKind::FirefoxBidi));
    let input_seq = view(&mut app, panel_id)
        .unsettled_engine_seq()
        .expect("the sent sequence");
    assert_eq!(input_seq, sent[0].input_seq);

    assert!(!app.drive_mirror_engine_switches(&sent, now), "no outcome yet");
    assert_eq!(records(&app).len(), 1, "the wait sends nothing more");

    let mut delivered = sent[0].clone();
    delivered.outcome = Some(SyncInputOutcome::Delivered);
    assert!(app.drive_mirror_engine_switches(&[delivered], now));
    let state = view(&mut app, panel_id);
    assert_eq!(state.unsettled_engine_seq(), None);
    assert_eq!(state.engine_error(), None);

    assert_eq!(state.switching_to(), Some(BackendKind::FirefoxBidi));
}

#[test]
fn a_refusal_of_the_home_reaches_the_menu_with_its_detail() {
    let (_tmp, mut app, panel_id) = away_with_browser_mirror("mirror-engine-refused.db", SyncDeviceRole::Full, &BOTH);
    let now = Instant::now();
    view(&mut app, panel_id).request_engine(BackendKind::FirefoxBidi);
    assert!(app.drive_mirror_engine_switches(&[], now));
    let mut refused = records(&app).remove(0);
    refused.outcome = Some(SyncInputOutcome::Refused);
    refused.detail = "cannot change engine while teach mode is active".into();

    let mut other = refused.clone();
    other.input_seq += 100;
    other.detail = "another action".into();
    assert!(app.drive_mirror_engine_switches(&[other, refused], now));
    let state = view(&mut app, panel_id);
    assert_eq!(state.switching_to(), None);
    assert_eq!(
        state.engine_error(),
        Some("No switch to Firefox: cannot change engine while teach mode is active")
    );
}

#[test]
fn an_engine_that_the_home_does_not_list_is_not_sent() {
    let (_tmp, mut app, panel_id) = away_with_browser_mirror(
        "mirror-engine-unlisted.db",
        SyncDeviceRole::Full,
        &[SyncBrowserEngine::Chromium],
    );
    view(&mut app, panel_id).request_engine(BackendKind::FirefoxBidi);
    assert!(app.drive_mirror_engine_switches(&[], Instant::now()));
    assert!(records(&app).is_empty(), "nothing goes to the home");
    let state = view(&mut app, panel_id);
    assert_eq!(state.switching_to(), None);
    assert_eq!(
        state.engine_error(),
        Some("No switch to Firefox: the home does not offer this engine")
    );
}

#[test]
fn a_home_without_an_engine_choice_gets_no_engine_action() {
    let (_tmp, mut app, panel_id) = away_with_browser_mirror("mirror-engine-old-home.db", SyncDeviceRole::Full, &[]);
    view(&mut app, panel_id).request_engine(BackendKind::FirefoxBidi);
    assert!(app.drive_mirror_engine_switches(&[], Instant::now()));
    assert!(records(&app).is_empty());
    assert!(view(&mut app, panel_id).engine_error().is_some());
}

#[test]
fn the_picture_quality_of_a_mirror_sets_the_rates_of_its_browser_watch() {
    let (_tmp, mut app, panel_id) = away_with_browser_mirror("mirror-quality.db", SyncDeviceRole::Full, &BOTH);
    app.panel_screen_rects.insert(
        panel_id,
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 496.0)),
    );
    let rates = |app: &mut HorizonApp, quality, focused: bool| {
        view(app, panel_id).set_picture_quality(quality);
        app.board.focused = focused.then_some(panel_id);
        app.sync_visible_and_paged_mirrors();
        assert_eq!(app.sync.browser_watches.len(), 1);
        let watch = &app.sync.browser_watches[0];
        assert_eq!(
            (watch.max_width, watch.max_height),
            (800, 496),
            "the size does not change"
        );
        (watch.max_fps, watch.quality)
    };
    assert_eq!(rates(&mut app, MirrorPictureQuality::Balanced, false), (4, 55));
    assert_eq!(rates(&mut app, MirrorPictureQuality::Balanced, true), (10, 75));
    assert_eq!(rates(&mut app, MirrorPictureQuality::DataSaver, true), (5, 40));
    assert_eq!(rates(&mut app, MirrorPictureQuality::DataSaver, false), (2, 35));
    assert_eq!(rates(&mut app, MirrorPictureQuality::Sharp, true), (10, 85));
    assert_eq!(rates(&mut app, MirrorPictureQuality::Sharp, false), (4, 70));

    // A panel without a view state, such as a panel that was never drawn, asks for Balanced.
    app.panel_render_caches.browser_ui_state.remove(&panel_id);
    app.sync_visible_and_paged_mirrors();
    let watch = &app.sync.browser_watches[0];
    assert_eq!((watch.max_fps, watch.quality), (4, 55));
}

#[test]
fn a_home_rollback_after_a_switch_names_the_engine_that_the_offer_had() {
    let (_tmp, mut app, panel_id) = away_with_browser_mirror("mirror-engine-rollback.db", SyncDeviceRole::Full, &BOTH);
    let start = Instant::now();

    // The app reads the previous engine from the offer of the mirrored panel.
    view(&mut app, panel_id).request_engine(BackendKind::FirefoxBidi);
    assert!(app.drive_mirror_engine_switches(&[], start));
    let mut delivered = records(&app).remove(0);
    delivered.outcome = Some(SyncInputOutcome::Delivered);
    assert!(app.drive_mirror_engine_switches(&[delivered], start));

    // The home publishes Firefox and then Chromium again.
    let reached = start + Duration::from_secs(1);
    let state = view(&mut app, panel_id);
    assert!(
        state
            .advance_engine_state(Some(BackendKind::FirefoxBidi), reached)
            .is_some(),
        "the published target starts the rollback watch"
    );
    assert_eq!(state.switching_to(), None);
    assert_eq!(state.engine_error(), None);
    assert!(
        state
            .advance_engine_state(Some(BackendKind::ChromiumCdp), reached + Duration::from_secs(2))
            .is_some(),
        "the notice has an end time"
    );
    let expected = "Firefox could not start on the home. This page is on Chromium again.";
    assert_eq!(state.engine_error(), Some(expected));
    assert_eq!(state.taken_back_notice(), Some(expected));
    assert!(
        !app.drive_mirror_engine_switches(&[], reached),
        "the notice is no work for the app"
    );
}

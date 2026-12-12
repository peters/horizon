use std::sync::mpsc;

use egui::Context;
use horizon_core::browser::{
    BackendKind, BrowserPanelState, BrowserShutdownSignal, BrowserStatus, available_sync_browser_engines,
};
use horizon_core::sync::{
    SyncBoardAction, SyncBoardActionKind, SyncBrowserEngine, SyncBrowserViewportControl, SyncCreatePanelAction,
    SyncInputOutcome, SyncPanelKind, SyncSetBrowserEngineAction,
};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, SyncPlaceholderState};

use crate::app::test_support::test_app;

fn create_browser_action(workspace_id: &str, engine: SyncBrowserEngine) -> SyncCreatePanelAction {
    SyncCreatePanelAction {
        workspace_id: workspace_id.into(),
        kind: SyncPanelKind::Browser as i32,
        name: "Browser".into(),
        cwd: String::new(),
        command: String::new(),
        browser_engine: engine as i32,
    }
}

fn set_engine_action(panel_id: &str, engine: SyncBrowserEngine) -> SyncBoardAction {
    SyncBoardAction {
        action: Some(SyncBoardActionKind::SetBrowserEngine(SyncSetBrowserEngineAction {
            panel_id: panel_id.into(),
            engine: engine as i32,
        })),
    }
}

fn add_test_browser_panel(
    app: &mut crate::app::HorizonApp,
    ws: horizon_core::WorkspaceId,
    state: BrowserPanelState,
) -> String {
    let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(500) + 1;
    let pid = PanelId(next_id);
    let local_id = format!("br-test-{next_id}");
    let mut panel = Panel::from_content(pid, ws, PanelKind::Browser, PanelContent::Browser(Box::new(state)));
    panel.local_id = local_id.clone();
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("ws").add_panel(pid);
    local_id
}

fn live_local_browser_panel() -> (BrowserPanelState, mpsc::Sender<()>) {
    let (tx, rx) = mpsc::channel();
    let mut state = BrowserPanelState::inert();
    state.status = BrowserStatus::Ready;
    state.hold_teardown_for_tests(BrowserShutdownSignal::for_test(rx));
    (state, tx)
}

#[test]
fn home_create_browser_panel_maps_requested_engine_and_keeps_default_when_unspecified() {
    let (_tmp, mut app) = test_app();
    app.sync.set_available_browser_engines_for_tests(vec![
        SyncBrowserEngine::Chromium as i32,
        SyncBrowserEngine::Firefox as i32,
    ]);
    let ws = app.board.create_workspace("Web");
    let ws_local = app.board.workspace(ws).expect("ws").local_id.clone();

    let default_opts = app
        .resolve_create_panel_options(&create_browser_action(&ws_local, SyncBrowserEngine::Unspecified))
        .expect("default engine");
    assert_eq!(
        default_opts.browser_config.as_ref().map(|c| c.backend),
        Some(app.template_config.browser.backend)
    );

    let chromium_opts = app
        .resolve_create_panel_options(&create_browser_action(&ws_local, SyncBrowserEngine::Chromium))
        .expect("chromium engine");
    assert_eq!(
        chromium_opts.browser_config.as_ref().map(|c| c.backend),
        Some(BackendKind::ChromiumCdp)
    );

    let firefox_opts = app
        .resolve_create_panel_options(&create_browser_action(&ws_local, SyncBrowserEngine::Firefox))
        .expect("firefox engine");
    assert_eq!(
        firefox_opts.browser_config.as_ref().map(|c| c.backend),
        Some(BackendKind::FirefoxBidi)
    );
}

#[test]
fn home_create_browser_panel_refuses_unavailable_engine_with_detail() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.sync
        .set_available_browser_engines_for_tests(vec![SyncBrowserEngine::Chromium as i32]);
    let ws = app.board.create_workspace("Web");
    let ws_local = app.board.workspace(ws).expect("ws").local_id.clone();

    let (outcome, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::CreatePanel(create_browser_action(
                &ws_local,
                SyncBrowserEngine::Firefox,
            ))),
        },
    );
    assert_eq!(outcome, SyncInputOutcome::Refused);
    assert!(
        detail.contains("Firefox") && detail.contains("not available"),
        "unexpected refusal detail: {detail}"
    );
    assert!(app.board.panels.is_empty());
}

#[test]
fn home_set_browser_engine_switches_live_local_panel_and_same_engine_is_noop() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.sync.set_available_browser_engines_for_tests(vec![
        SyncBrowserEngine::Chromium as i32,
        SyncBrowserEngine::Firefox as i32,
    ]);
    let ws = app.board.create_workspace("Web");
    let (state, _hold_tx) = live_local_browser_panel();
    let panel_local = add_test_browser_panel(&mut app, ws, state);

    // Same engine as current is a delivered no-op.
    let (same_outcome, same_detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        set_engine_action(&panel_local, SyncBrowserEngine::Chromium),
    );
    assert_eq!(same_outcome, SyncInputOutcome::Delivered);
    assert!(same_detail.is_empty());
    let pid = app.board.panel_id_by_local_id(&panel_local).expect("pid");
    assert_eq!(
        app.board
            .panel(pid)
            .and_then(|p| p.browser())
            .map(BrowserPanelState::backend),
        Some(BackendKind::ChromiumCdp)
    );
    assert!(matches!(
        app.board.panel(pid).and_then(|p| p.browser()).map(|b| &b.status),
        Some(BrowserStatus::Ready)
    ));

    // Switching to Firefox calls switch_backend and transitions to FirefoxBidi.
    let (switch_outcome, switch_detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        set_engine_action(&panel_local, SyncBrowserEngine::Firefox),
    );
    assert_eq!(switch_outcome, SyncInputOutcome::Delivered, "{switch_detail}");
    assert!(switch_detail.is_empty());
    assert_eq!(
        app.board
            .panel(pid)
            .and_then(|p| p.browser())
            .map(BrowserPanelState::backend),
        Some(BackendKind::FirefoxBidi)
    );
}

#[test]
fn home_set_browser_engine_refuses_ineligible_and_unknown_panels_with_details() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.sync.set_available_browser_engines_for_tests(vec![
        SyncBrowserEngine::Chromium as i32,
        SyncBrowserEngine::Firefox as i32,
    ]);
    let ws = app.board.create_workspace("Web");

    // 1. Unknown panel
    let (outcome, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        set_engine_action("missing-panel", SyncBrowserEngine::Firefox),
    );
    assert_eq!(outcome, SyncInputOutcome::TargetMissing);
    assert!(detail.contains("not found"), "unexpected detail: {detail}");

    // 2. Non-browser panel
    let shell_pid = PanelId(501);
    let mut shell_panel = Panel::from_content(
        shell_pid,
        ws,
        PanelKind::Shell,
        PanelContent::SyncPlaceholder(SyncPlaceholderState::new("Shell")),
    );
    shell_panel.local_id = "shell-non-browser".into();
    let shell_local = shell_panel.local_id.clone();
    app.board.panels.push(shell_panel);
    app.board.workspace_mut(ws).expect("ws").add_panel(shell_pid);
    let (outcome, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        set_engine_action(&shell_local, SyncBrowserEngine::Firefox),
    );
    assert_eq!(outcome, SyncInputOutcome::Refused);
    assert!(detail.contains("not a browser"), "unexpected detail: {detail}");

    // 3. Stopped (non-live) browser panel
    let stopped_local = add_test_browser_panel(&mut app, ws, BrowserPanelState::inert());
    let (outcome, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        set_engine_action(&stopped_local, SyncBrowserEngine::Firefox),
    );
    assert_eq!(outcome, SyncInputOutcome::Refused);
    assert!(detail.contains("not running"), "unexpected detail: {detail}");

    // 4. Remote session browser panel
    let mut remote_state = BrowserPanelState::inert_remote("remote-target", "provider");
    remote_state.status = BrowserStatus::Ready;
    let remote_local = add_test_browser_panel(&mut app, ws, remote_state);
    let (outcome, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        set_engine_action(&remote_local, SyncBrowserEngine::Firefox),
    );
    assert_eq!(outcome, SyncInputOutcome::Refused);
    assert!(detail.contains("remote"), "unexpected detail: {detail}");

    // 5. Browser-host page
    let host_local = add_test_browser_panel(
        &mut app,
        ws,
        BrowserPanelState::inert_remote_host("browser-host", Some("work")),
    );
    let (outcome, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        set_engine_action(&host_local, SyncBrowserEngine::Firefox),
    );
    assert_eq!(outcome, SyncInputOutcome::Refused);
    assert!(detail.contains("browser-host"), "unexpected detail: {detail}");

    // 6. Teach session browser panel
    let (mut teach_state, _teach_hold) = live_local_browser_panel();
    teach_state.start_teach("sample").expect("start teach");
    let teach_local = add_test_browser_panel(&mut app, ws, teach_state);
    let (outcome, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        set_engine_action(&teach_local, SyncBrowserEngine::Firefox),
    );
    assert_eq!(outcome, SyncInputOutcome::Refused);
    assert!(detail.contains("teach"), "unexpected detail: {detail}");

    // 7. Shared session browser panel
    let shared_local = add_test_browser_panel(
        &mut app,
        ws,
        BrowserPanelState::inert_shared_session("panel-child", "profile-parent"),
    );
    let (outcome, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        set_engine_action(&shared_local, SyncBrowserEngine::Firefox),
    );
    assert_eq!(outcome, SyncInputOutcome::Refused);
    assert!(detail.contains("shared"), "unexpected detail: {detail}");

    // 8. Unavailable engine on home
    let (live_state, _live_hold) = live_local_browser_panel();
    let live_local = add_test_browser_panel(&mut app, ws, live_state);
    app.sync
        .set_available_browser_engines_for_tests(vec![SyncBrowserEngine::Chromium as i32]);
    let (outcome, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        set_engine_action(&live_local, SyncBrowserEngine::Firefox),
    );
    assert_eq!(outcome, SyncInputOutcome::Refused);
    assert!(
        detail.contains("Firefox") && detail.contains("not available"),
        "unexpected detail: {detail}"
    );
}

#[test]
fn home_catalog_publishes_browser_engine_and_available_list_and_republishes_on_switch() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Web");
    let (state, _hold_tx) = live_local_browser_panel();
    let panel_local = add_test_browser_panel(&mut app, ws, state);

    let catalog = app.next_sync_catalog().expect("initial catalog");
    let meta = catalog
        .panels
        .iter()
        .find(|p| p.summary.panel_id == panel_local)
        .and_then(|p| p.summary.browser_meta.as_ref())
        .expect("browser meta");
    assert_eq!(meta.engine, SyncBrowserEngine::Chromium as i32);
    assert_eq!(meta.available_engines, available_sync_browser_engines());

    // Unchanged catalog does not republish.
    assert!(app.next_sync_catalog().is_none());

    // Switching engine updates the catalog fingerprint and republishes the new engine.
    let (outcome, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        set_engine_action(&panel_local, SyncBrowserEngine::Firefox),
    );
    assert_eq!(outcome, SyncInputOutcome::Delivered, "{detail}");

    let updated = app.next_sync_catalog().expect("republished catalog after switch");
    let updated_meta = updated
        .panels
        .iter()
        .find(|p| p.summary.panel_id == panel_local)
        .and_then(|p| p.summary.browser_meta.as_ref())
        .expect("updated browser meta");
    assert_eq!(updated_meta.engine, SyncBrowserEngine::Firefox as i32);
    assert_eq!(updated_meta.available_engines, available_sync_browser_engines());
}

#[test]
fn home_catalog_publishes_the_page_size_and_republishes_when_it_changes() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Web");
    let (state, _hold_tx) = live_local_browser_panel();
    let panel_local = add_test_browser_panel(&mut app, ws, state);
    let store_frame = |app: &crate::app::HorizonApp, width: u32, height: u32| {
        let panel = app.board.panels.iter().find(|p| p.local_id == panel_local);
        let browser = panel.and_then(Panel::browser).expect("browser panel");
        let _ = browser
            .frame_slot
            .store_rgb(width, height, vec![0; (width * height * 3) as usize]);
    };
    let published = |catalog: &horizon_core::sync::SyncNodeCatalog| {
        let meta = catalog
            .panels
            .iter()
            .find(|p| p.summary.panel_id == panel_local)
            .and_then(|p| p.summary.browser_meta.as_ref())
            .expect("browser meta");
        (meta.viewport_width, meta.viewport_height, meta.viewport_control)
    };
    let resizable = SyncBrowserViewportControl::Resizable as i32;

    store_frame(&app, 64, 48);
    let catalog = app.next_sync_catalog().expect("initial catalog");
    assert_eq!(published(&catalog), (64, 48, resizable));
    assert!(app.next_sync_catalog().is_none(), "the same size is the same catalog");
    store_frame(&app, 64, 48);
    assert!(
        app.next_sync_catalog().is_none(),
        "a new frame of the same size is the same catalog"
    );

    // An away device resized the page: the next frame has the new size.
    store_frame(&app, 40, 80);
    let catalog = app.next_sync_catalog().expect("a new page size is a new catalog");
    assert_eq!(published(&catalog), (40, 80, resizable));
}

#[test]
fn sync_browser_catalog_publishes_handoff_changes_on_a_static_page() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Web");
    let (state, _hold_tx) = live_local_browser_panel();
    let local_id = add_test_browser_panel(&mut app, ws, state);
    let initial = app.next_sync_catalog().expect("initial catalog");
    let request = |catalog: &horizon_core::sync::SyncNodeCatalog| {
        catalog
            .panels
            .iter()
            .find(|p| p.summary.panel_id == local_id)
            .and_then(|p| p.summary.browser_meta.as_ref())
            .expect("browser meta")
            .handoff
            .map(|r| (r.token, r.failed))
    };
    assert_eq!(request(&initial), None);
    for (token, failed) in [(31, false), (31, true), (31, false), (32, false), (0, false)] {
        let browser = app
            .board
            .panels
            .iter_mut()
            .find(|p| p.local_id == local_id)
            .and_then(Panel::browser_mut)
            .expect("browser");
        browser.set_handoff_for_tests(token);
        browser.handoff_error = failed.then(|| "local error".into());
        let next = app.next_sync_catalog().expect("published handoff change");
        assert_eq!(request(&next), (token != 0).then_some((token, failed)));
        assert!(app.next_sync_catalog().is_none(), "stable handoff");
    }
}

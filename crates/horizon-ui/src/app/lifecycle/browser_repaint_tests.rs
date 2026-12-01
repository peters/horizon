use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use egui::Rect;
use horizon_core::browser::{BrowserPanelState, BrowserStatus};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, RuntimeState, StartupDecision, WindowConfig, WorkspaceId};

use super::super::DetachedWorkspaceViewportState;
use super::super::HorizonApp;
use super::super::test_support::{editor_workspace_state, test_app_with_startup};
use crate::browser_widget::BrowserUiState;

fn browser_test_app() -> (tempfile::TempDir, egui::Context, HorizonApp) {
    let runtime = RuntimeState {
        workspaces: vec![editor_workspace_state("browser-repaint-test", [0.0, 0.0])],
        ..RuntimeState::default()
    };
    let (temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
        runtime_state: Box::new(runtime),
    });
    app.root_viewport_stabilizer = None;
    (temp, ctx, app)
}

fn attach_synthetic_browser(app: &mut HorizonApp, workspace: WorkspaceId, id: u64, visible: bool) -> PanelId {
    let panel_id = PanelId(id);
    let mut state = BrowserPanelState::inert();
    state.status = BrowserStatus::Ready;
    let mut panel = Panel::from_content(
        panel_id,
        workspace,
        PanelKind::Browser,
        PanelContent::Browser(Box::new(state)),
    );
    panel.visible = visible;
    app.board.panels.push(panel);
    app.board
        .workspace_mut(workspace)
        .expect("workspace")
        .add_panel(panel_id);
    panel_id
}

fn trigger_browser_output(app: &mut HorizonApp, panel_id: PanelId) {
    app.board
        .panel_mut(panel_id)
        .expect("browser panel")
        .browser_mut()
        .expect("browser state")
        .mark_config_changed_for_tests();
}

#[test]
fn offscreen_browser_output_skips_fast_repaint_but_keeps_runtime_dirty() {
    let (_temp, _ctx, mut app) = browser_test_app();
    let workspace = app.board.workspaces[0].id;
    let browser = attach_synthetic_browser(&mut app, workspace, 400, true);

    assert!(!app.panel_drawn_last_frame(browser));
    assert!(!app.runtime_is_dirty());

    trigger_browser_output(&mut app, browser);
    assert!(
        !app.drain_panel_output(),
        "activity from a culled browser panel must not request a fast repaint"
    );
    assert!(
        app.runtime_is_dirty(),
        "offscreen browser persistence changes must still mark runtime dirty"
    );
    let panel = app.board.panel(browser).expect("panel");
    assert!(panel.had_recent_browser_output());
    assert!(!panel.had_recent_output());

    // A subsequent quiet drain clears the one-frame browser activity flag.
    assert!(!app.drain_panel_output());
    assert!(!app.board.panel(browser).expect("panel").had_recent_browser_output());
}

#[test]
fn drawn_fullscreen_and_detached_browser_output_requests_fast_repaint() {
    let (_temp, _ctx, mut app) = browser_test_app();
    let workspace = app.board.workspaces[0].id;
    let root_browser = attach_synthetic_browser(&mut app, workspace, 401, true);
    let detached_browser = attach_synthetic_browser(&mut app, workspace, 402, true);
    let hidden_browser = attach_synthetic_browser(&mut app, workspace, 403, false);

    // Drawn on root canvas -> requests fast repaint.
    app.panel_screen_rects.insert(root_browser, Rect::EVERYTHING);
    trigger_browser_output(&mut app, root_browser);
    assert!(
        app.drain_panel_output(),
        "activity from a drawn root browser must request a fast repaint"
    );

    // Hidden panel must not request fast repaint even if a stale screen rect exists.
    app.panel_screen_rects.insert(hidden_browser, Rect::EVERYTHING);
    trigger_browser_output(&mut app, hidden_browser);
    assert!(
        !app.drain_panel_output(),
        "hidden browser must not request a fast repaint"
    );

    // Fullscreen covers root canvas: non-fullscreen root browser no longer counts,
    // while the fullscreen browser does.
    app.fullscreen_panel = Some(detached_browser);
    trigger_browser_output(&mut app, root_browser);
    assert!(
        !app.drain_panel_output(),
        "non-fullscreen root browser must not request a fast repaint while another panel is fullscreen"
    );
    trigger_browser_output(&mut app, detached_browser);
    assert!(
        app.drain_panel_output(),
        "fullscreen browser must request a fast repaint"
    );

    // Detached window browser counts even when another panel is fullscreen in root.
    app.fullscreen_panel = Some(root_browser);
    let mut detached_state = DetachedWorkspaceViewportState::new(WindowConfig::default());
    detached_state
        .panel_screen_rects
        .insert(detached_browser, Rect::EVERYTHING);
    app.detached_workspaces
        .insert("detached-browser".into(), detached_state);
    trigger_browser_output(&mut app, detached_browser);
    assert!(
        app.drain_panel_output(),
        "browser drawn in a detached workspace window must request a fast repaint"
    );
}

fn counting_waker(ui_state: &BrowserUiState) -> (horizon_core::browser::BrowserEventWaker, Arc<AtomicUsize>) {
    let ctx = egui::Context::default();
    let count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&count);
    ctx.set_request_repaint_callback(move |_| {
        counter.fetch_add(1, Ordering::Relaxed);
    });
    (ui_state.make_event_waker(ctx), count)
}

#[test]
fn browser_event_waker_respects_drawn_state_and_drop() {
    let (_temp, _ctx, mut app) = browser_test_app();
    let workspace = app.board.workspaces[0].id;
    let browser = attach_synthetic_browser(&mut app, workspace, 404, true);

    let ui_state = BrowserUiState::default();
    // Create all wakers up front from the same BrowserUiState so each phase
    // exercises an already-installed waker against a fresh egui::Context
    // without egui's per-context repaint coalescing hiding later calls.
    let (waker_drawn, count_drawn) = counting_waker(&ui_state);
    let (waker_culled, count_culled) = counting_waker(&ui_state);
    let (waker_fullscreen, count_fullscreen) = counting_waker(&ui_state);
    let (waker_hidden, count_hidden) = counting_waker(&ui_state);
    let (waker_dropped, count_dropped) = counting_waker(&ui_state);
    app.panel_render_caches.browser_ui_state.insert(browser, ui_state);

    // Initially not drawn -> waker is suppressed.
    waker_drawn();
    assert_eq!(count_drawn.load(Ordering::Relaxed), 0);

    // Drawn in root -> sync enables waker.
    app.panel_screen_rects.insert(browser, Rect::EVERYTHING);
    app.sync_browser_event_wakers();
    waker_drawn();
    assert_eq!(count_drawn.load(Ordering::Relaxed), 1);

    // Culled off-screen -> sync suppresses waker again.
    app.panel_screen_rects.clear();
    app.sync_browser_event_wakers();
    waker_culled();
    assert_eq!(count_culled.load(Ordering::Relaxed), 0);

    // Fullscreen -> sync re-enables waker.
    app.fullscreen_panel = Some(browser);
    app.sync_browser_event_wakers();
    waker_fullscreen();
    assert_eq!(count_fullscreen.load(Ordering::Relaxed), 1);

    // Hidden panel -> sync suppresses waker even while fullscreen/rect is set.
    app.board.panel_mut(browser).expect("panel").visible = false;
    app.sync_browser_event_wakers();
    waker_hidden();
    assert_eq!(count_hidden.load(Ordering::Relaxed), 0);

    // Dropping the UI state (e.g. closing/restarting the browser) disables any
    // surviving waker held by a shutting-down driver thread.
    app.board.panel_mut(browser).expect("panel").visible = true;
    app.sync_browser_event_wakers();
    app.panel_render_caches.browser_ui_state.remove(&browser);
    waker_dropped();
    assert_eq!(count_dropped.load(Ordering::Relaxed), 0);
}

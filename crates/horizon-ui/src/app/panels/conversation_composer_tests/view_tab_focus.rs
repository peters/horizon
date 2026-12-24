//! A change of view in the focused panel is not a focus change (CV-02).
//!
//! The agent enables focus reports (DECSET 1004). A click on the **Terminal**
//! tab or the **Conversation** tab keeps the same panel and the same window in
//! focus, so the agent must receive no focus report.

use std::time::{Duration, Instant};

use alacritty_terminal::term::TermMode;
use horizon_core::{PanelId, PanelView};

use super::idle_and_layout::{spawn_focus_logging_panel, wait_for_log_growth};
use super::{HorizonApp, app_with_flag, click_at, find_text_rect, frame, wait_for_conversation};

fn wait_for_focus_reports(app: &mut HorizonApp, panel_id: PanelId) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = app.board.process_output();
        let enabled = app
            .board
            .panel(panel_id)
            .and_then(|panel| panel.terminal())
            .is_some_and(|terminal| terminal.mode().contains(TermMode::FOCUS_IN_OUT));
        if enabled {
            return;
        }
        assert!(Instant::now() < deadline, "the agent must enable focus reports");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_composer_focus(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .is_some_and(|composer| composer.has_focus(ctx))
    {
        let _ = frame(ctx, app, Vec::new());
        assert!(Instant::now() < deadline, "the composer must get keyboard focus");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The agent writes its log later than Horizon sends the report. Returns the log with the first focus-in.
pub(super) fn wait_for_first_focus_in(log_path: &std::path::Path) -> Vec<u8> {
    let log = wait_for_log_growth(log_path, 0);
    assert_eq!(log, b"\x1b[I", "the focused panel reports its focus one time");
    log
}

/// Clicks the tab with `label`, runs settle frames and returns the bytes that
/// the agent received after `seen` bytes.
fn click_tab_and_read(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    label: &str,
    log_path: &std::path::Path,
    seen: usize,
) -> Vec<u8> {
    let output = frame(ctx, app, Vec::new());
    let tab = find_text_rect(&output, label).unwrap_or_else(|| panic!("the {label} tab must show"));
    let _ = click_at(ctx, app, tab.center());
    for _ in 0..6 {
        let _ = frame(ctx, app, Vec::new());
    }
    let log = wait_for_log_growth(log_path, seen);
    log[seen..].to_vec()
}

#[test]
fn tab_click_in_the_focused_panel_sends_no_focus_report() {
    let (temp, ctx, mut app) = app_with_flag(true);
    app.root_viewport_stabilizer = None;
    let (panel_id, log_path) = spawn_focus_logging_panel(&mut app, &temp);
    wait_for_focus_reports(&mut app, panel_id);
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "idle conversation", |conv| {
        conv.current().is_some()
    });
    wait_for_composer_focus(&ctx, &mut app, panel_id);
    let mut seen = wait_for_first_focus_in(&log_path).len();

    for round in 0..2 {
        let to_terminal = click_tab_and_read(&ctx, &mut app, "Terminal", &log_path, seen);
        assert_eq!(
            app.board.panel(panel_id).map(|panel| panel.effective_view(true)),
            Some(PanelView::Terminal),
            "round {round}: the click must show the Terminal view"
        );
        assert_eq!(
            to_terminal, b"",
            "round {round}: a click on the Terminal tab must write no focus report"
        );
        seen += to_terminal.len();

        let to_conversation = click_tab_and_read(&ctx, &mut app, "Conversation", &log_path, seen);
        assert_eq!(
            app.board.panel(panel_id).map(|panel| panel.effective_view(true)),
            Some(PanelView::Conversation),
            "round {round}: the click must show the Conversation view"
        );
        assert_eq!(
            to_conversation, b"",
            "round {round}: a click on the Conversation tab must write no focus report"
        );
        seen += to_conversation.len();
        // The composer takes the keyboard again, as after the shortcut.
        wait_for_composer_focus(&ctx, &mut app, panel_id);
    }
}

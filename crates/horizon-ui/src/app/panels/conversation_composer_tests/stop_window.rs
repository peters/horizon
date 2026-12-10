//! Desktop `HorizonApp` regression tests for the Stop window across panel
//! views: the cases that the PR review reported.

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, PointerButton};
use horizon_core::{PanelId, PanelKind, PanelView};

use crate::app::HorizonApp;
use crate::terminal_widget::set_test_stop_guard_now;

use super::stop_recovery::{empty_claude_screen, working_claude_screen};
use super::{add_capturing_panel, app_with_flag, frame, key_press, take_writes, wait_for_conversation};

const WORKING_CODEX_SCREEN: &str = concat!(
    "\x1b[?2004h\x1b[2J\x1b[H",
    "\x1b[1;2m› \x1b[0mWrite 250 words about sea stars.\r\n\r\n",
    "• Working (4s • esc to interrupt)\r\n\r\n",
    "────────────────────────────────────────────────────────\r\n",
    "› \r\n",
    "────────────────────────────────────────────────────────\r\n",
    "  ← for agents · esc to interrupt\r\n",
);

fn feed(app: &HorizonApp, panel_id: PanelId, bytes: &[u8]) {
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(bytes);
}

fn wait_working(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, working: bool) {
    let _ = wait_for_conversation(ctx, app, panel_id, "working status", |conv| {
        conv.current().is_some_and(|doc| {
            doc.status
                .as_ref()
                .is_some_and(horizon_conversation::StatusLine::is_active_work)
                == working
        })
    });
}

fn set_view(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, view: PanelView) {
    app.board.panel_mut(panel_id).expect("panel").set_view(view);
    app.sync_composer_focus_for_view(ctx, panel_id, view);
    let _ = frame(ctx, app, Vec::new());
}

/// Click the Stop control with separate pointer-down and pointer-up frames.
fn click_stop(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) {
    let pos = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .and_then(crate::conversation_composer::ComposerWidgetState::last_stop_button_screen_rect)
        .expect("the Stop control must show while the agent works")
        .center();
    for pressed in [true, false] {
        let _ = frame(
            ctx,
            app,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
}

fn written(writes: &super::CapturedWrites) -> Vec<u8> {
    take_writes(writes).into_iter().flatten().collect()
}

#[test]
fn review_round_2_composer_ctrl_c_inside_the_stop_window_writes_zero_bytes_for_claude_and_codex() {
    for (kind, screen) in [
        (PanelKind::Claude, working_claude_screen()),
        (PanelKind::Codex, WORKING_CODEX_SCREEN.as_bytes()),
    ] {
        let (_tmp, ctx, mut app) = app_with_flag(true);
        app.minimap_visible = false;
        let t0 = Instant::now();
        set_test_stop_guard_now(&ctx, Some(t0));
        let (panel_id, writes) = add_capturing_panel(&mut app, kind, screen, [40.0, 40.0], [820.0, 560.0]);
        wait_working(&ctx, &mut app, panel_id, true);
        let _ = take_writes(&writes);

        // Stop from the composer, then Ctrl+C in the composer at +300 ms.
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
        assert_eq!(written(&writes), b"\x1b", "{kind:?}: Stop must write one Esc");
        set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(300)));
        let _ = frame(&ctx, &mut app, vec![key_press(Key::C, Modifiers::CTRL)]);
        assert!(
            written(&writes).is_empty(),
            "{kind:?}: composer Ctrl+C inside the Stop window must write zero bytes"
        );
        // After the window the same key is written again.
        set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(600)));
        let _ = frame(&ctx, &mut app, vec![key_press(Key::C, Modifiers::CTRL)]);
        assert_eq!(
            written(&writes),
            b"\x03",
            "{kind:?}: composer Ctrl+C after the Stop window must write 0x03"
        );
    }
}

#[test]
fn review_round_3_stop_writes_esc_in_a_turn_that_started_in_terminal_view() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let t0 = Instant::now();
    set_test_stop_guard_now(&ctx, Some(t0));
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        working_claude_screen(),
        [40.0, 40.0],
        [820.0, 560.0],
    );
    wait_working(&ctx, &mut app, panel_id, true);
    let _ = take_writes(&writes);

    // Stop in Conversation view.
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(written(&writes), b"\x1b");

    // Terminal view: the agent goes idle and a new turn starts there. The
    // conversation document follows the screen, but the Conversation view
    // does not render in this time, so it sees no idle state.
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_secs(1)));
    set_view(&ctx, &mut app, panel_id, PanelView::Terminal);
    feed(&app, panel_id, empty_claude_screen());
    wait_working(&ctx, &mut app, panel_id, false);
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_secs(20)));
    let second_turn = String::from_utf8_lossy(working_claude_screen()).replace("Thinking", "Pondering");
    feed(&app, panel_id, second_turn.as_bytes());
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "second turn works", |conv| {
        conv.current().is_some_and(|doc| {
            horizon_core::active_status_text(Some(&doc)).is_some_and(|text| text.contains("Pondering"))
        })
    });
    let _ = take_writes(&writes);

    // Back in Conversation view while the new turn works: a click on the
    // Stop control writes Esc.
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_secs(21)));
    set_view(&ctx, &mut app, panel_id, PanelView::Conversation);
    let _ = take_writes(&writes);
    click_stop(&ctx, &mut app, panel_id);
    assert_eq!(
        written(&writes),
        b"\x1b",
        "Stop in a turn that started in Terminal view must write Esc"
    );
    // A second click inside the new window writes zero bytes, and a click one
    // window later is written again.
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(21_300)));
    click_stop(&ctx, &mut app, panel_id);
    assert!(
        written(&writes).is_empty(),
        "a repeat inside the new window writes zero bytes"
    );
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(21_600)));
    click_stop(&ctx, &mut app, panel_id);
    assert_eq!(written(&writes), b"\x1b", "Stop after the new window is written");
    // The same holds for Esc and Ctrl+C in the composer, one window apart.
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(22_200)));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(written(&writes), b"\x1b", "composer Esc after the window is written");
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(22_500)));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::C, Modifiers::CTRL)]);
    assert!(
        written(&writes).is_empty(),
        "composer Ctrl+C inside the window writes zero bytes"
    );
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(22_800)));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::C, Modifiers::CTRL)]);
    assert_eq!(written(&writes), b"\x03", "composer Ctrl+C after the window is written");
    set_test_stop_guard_now(&ctx, None);
}

#[test]
fn review_view_switch_inside_the_stop_window_keeps_the_window_in_both_views() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let t0 = Instant::now();
    set_test_stop_guard_now(&ctx, Some(t0));
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        working_claude_screen(),
        [40.0, 40.0],
        [820.0, 560.0],
    );
    wait_working(&ctx, &mut app, panel_id, true);
    let _ = take_writes(&writes);

    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(written(&writes), b"\x1b");

    // Terminal view at +100 ms: Esc and Ctrl+C at +200 and +250 ms write zero
    // bytes, and an ordinary key is written.
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(100)));
    set_view(&ctx, &mut app, panel_id, PanelView::Terminal);
    let _ = take_writes(&writes);
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(200)));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(250)));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::C, Modifiers::CTRL)]);
    assert!(
        written(&writes).is_empty(),
        "Terminal view inside the Stop window must swallow Esc and Ctrl+C"
    );
    let _ = frame(&ctx, &mut app, vec![Event::Text("a".to_owned())]);
    assert_eq!(written(&writes), b"a");

    // Conversation view again at +300 ms: Stop at +350 ms writes zero bytes.
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(300)));
    set_view(&ctx, &mut app, panel_id, PanelView::Conversation);
    let _ = take_writes(&writes);
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(350)));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert!(
        written(&writes).is_empty(),
        "Conversation view inside the Stop window must swallow Stop after a view switch"
    );

    // Terminal view after the window: Esc is written and starts no window, so
    // a second Esc 100 ms later is written too.
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(600)));
    set_view(&ctx, &mut app, panel_id, PanelView::Terminal);
    let _ = take_writes(&writes);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    set_test_stop_guard_now(&ctx, Some(t0 + Duration::from_millis(700)));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(
        written(&writes),
        b"\x1b\x1b",
        "Terminal view after the Stop window must write each Esc"
    );

    // Conversation view while the agent still works: Stop is written again.
    set_view(&ctx, &mut app, panel_id, PanelView::Conversation);
    let _ = take_writes(&writes);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(
        written(&writes),
        b"\x1b",
        "Stop after the window while the agent still works must write Esc"
    );
    set_test_stop_guard_now(&ctx, None);
}

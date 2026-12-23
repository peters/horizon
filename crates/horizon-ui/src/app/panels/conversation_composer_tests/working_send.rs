//! A message that a person sends while the agent works.

use std::time::Duration;

use egui::{Event, Key, Modifiers};
use horizon_conversation::{ComposerError, PROMPT_SUBMIT_ENTER_DELAY};
use horizon_core::{PanelAgentState, PanelId, PanelKind};

use super::stop_recovery::{TestClock, empty_claude_screen, feed_screen, working_claude_screen};
use super::{
    add_capturing_panel, app_with_flag, click_at, collect_texts, find_text_rect, frame, key_press, key_release,
    take_writes, wait_for_conversation, wait_for_doc,
};

/// An agent whose handling of a message during a turn no check proves.
pub(super) const REFUSES_WHILE_WORKING: PanelKind = PanelKind::Grok;
pub(super) const WORKING_GROK_TRANSCRIPT: &[u8] = "\x1b[?2004h\
❯ Run the tide workspace tests.\r\n\
\r\n\
◆ Running tests now.\r\n\
\r\n\
✽ Running workspace tests... (esc to interrupt)\r\n\
\r\n\
────────────────────────────────────────────────────────────────\r\n\
❯ \r\n\
╰─ sample model ────────────────────────────────────────────────╯\r\n"
    .as_bytes();

const WORKING_CODEX: &str = concat!(
    "\x1b[?2004h› Count the garden badges.\r\n\r\n",
    "◦ Checking colors (9s • \x1b[1mesc\x1b[0m to interrupt)\r\n\r\n",
    "─────────────────────\r\n›\r\n─────────────────────\r\n",
    "  ← for agents · esc to interrupt\r\n",
);
const WORKING_AGY: &str = concat!(
    "\x1b[?2004h> Count the garden badges.\r\n\r\n",
    "● Command(sleep 20) (ctrl+o to expand)\r\n\r\n",
    "⣾ Generating...\r\n\r\n",
    "────────────────────────────────────────\r\n>\r\n",
    "────────────────────────────────────────\r\nesc to cancel\r\n",
);

fn working_kinds() -> [(PanelKind, &'static [u8]); 3] {
    [
        (PanelKind::Claude, working_claude_screen()),
        (PanelKind::Codex, WORKING_CODEX.as_bytes()),
        (PanelKind::Agy, WORKING_AGY.as_bytes()),
    ]
}

fn working_panel(
    ctx: &egui::Context,
    app: &mut super::HorizonApp,
    clock: &TestClock,
    kind: PanelKind,
    screen: &[u8],
) -> (PanelId, super::CapturedWrites) {
    app.minimap_visible = false;
    let (id, writes) = add_capturing_panel(app, kind, screen, [40.0, 40.0], [820.0, 560.0]);
    let _ = wait_for_doc(ctx, app, id);
    assert_eq!(
        app.live_panel_agent_state(id, clock.now()),
        Some(PanelAgentState::Working),
        "{kind:?}"
    );
    (id, writes)
}

fn press_enter(ctx: &egui::Context, app: &mut super::HorizonApp) {
    let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = frame(ctx, app, vec![key_release(Key::Enter, Modifiers::NONE)]);
}

#[test]
fn enter_and_send_deliver_one_message_while_the_agent_works() {
    for (kind, screen) in working_kinds() {
        for by_click in [false, true] {
            let (_temp, ctx, mut app) = app_with_flag(true);
            let mut clock = TestClock::new(&ctx);
            let (id, writes) = working_panel(&ctx, &mut app, &clock, kind, screen);
            let _ = frame(&ctx, &mut app, vec![Event::Text("Also count the gates".into())]);
            let output = frame(&ctx, &mut app, Vec::new());
            assert!(
                find_text_rect(&output, "Agent is working · Enter sends").is_some(),
                "{kind:?}: {:?}",
                collect_texts(&output)
            );
            if by_click {
                let send = app.panel_render_caches.conversation_composers[&id]
                    .last_send_button_screen_rect()
                    .expect("Send beside Stop");
                let _ = click_at(&ctx, &mut app, send.center());
            } else {
                press_enter(&ctx, &mut app);
            }
            assert_eq!(
                take_writes(&writes),
                [b"\x1b[200~Also count the gates\x1b[201~".to_vec()],
                "{kind:?} by_click {by_click}"
            );
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
            assert_eq!(take_writes(&writes), [b"\r".to_vec()], "{kind:?} by_click {by_click}");
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(Duration::from_secs(2)));
            assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0]);
            let composer = &app.panel_render_caches.conversation_composers[&id];
            assert!(composer.draft.is_empty_or_whitespace());
            assert_eq!(composer.submit_error(), None);
        }
    }
}

#[test]
fn a_command_waits_with_a_reason_while_the_agent_works() {
    for (kind, screen) in working_kinds() {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let clock = TestClock::new(&ctx);
        let (id, writes) = working_panel(&ctx, &mut app, &clock, kind, screen);
        let _ = frame(&ctx, &mut app, vec![Event::Text("/compact".into())]);
        let output = frame(&ctx, &mut app, Vec::new());
        assert!(
            find_text_rect(&output, "Commands wait for the agent").is_some(),
            "{kind:?}"
        );
        press_enter(&ctx, &mut app);
        assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0], "{kind:?}");
        let composer = &app.panel_render_caches.conversation_composers[&id];
        assert_eq!(composer.draft.text, "/compact");
        assert_eq!(
            composer.submit_error(),
            Some(ComposerError::CommandWhileWorking.to_string().as_str())
        );
    }
}

#[test]
fn a_turn_that_starts_or_ends_after_the_paste_still_gets_the_enter() {
    let idle_then_working = (empty_claude_screen(), working_claude_screen(), true);
    let working_then_idle = (working_claude_screen(), empty_claude_screen(), false);
    for (before, after, works_after) in [idle_then_working, working_then_idle] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let (id, writes) = add_capturing_panel(&mut app, PanelKind::Claude, before, [40.0, 40.0], [820.0, 560.0]);
        let _ = wait_for_doc(&ctx, &mut app, id);
        let _ = frame(&ctx, &mut app, vec![Event::Text("Check the tide".into())]);
        press_enter(&ctx, &mut app);
        assert_eq!(take_writes(&writes), [b"\x1b[200~Check the tide\x1b[201~".to_vec()]);
        feed_screen(&app, id, after);
        let _ = wait_for_conversation(&ctx, &mut app, id, "turn change", |conv| {
            conv.current().is_some_and(|doc| {
                doc.status
                    .as_ref()
                    .is_some_and(horizon_conversation::StatusLine::is_active_work)
                    == works_after
            })
        });
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        assert_eq!(take_writes(&writes), [b"\r".to_vec()], "works after: {works_after}");
        assert!(
            app.panel_render_caches.conversation_composers[&id]
                .draft
                .is_empty_or_whitespace()
        );
    }
}

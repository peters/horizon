//! Messages sent while any of the seven agent kinds works enter the shared home
//! message queue and drain in FIFO order once the turn finishes (`SYNC-247`, `CONV-354`).

use std::time::Duration;

use egui::{Event, Key, Modifiers};
use horizon_conversation::{ComposerAction, ComposerError, PROMPT_SUBMIT_ENTER_DELAY};
use horizon_core::{PanelAgentState, PanelId, PanelKind};

use super::stop_recovery::{TestClock, empty_claude_screen, feed_screen, working_claude_screen};
use super::{
    add_capturing_panel, app_with_flag, click_at, collect_texts, find_text_rect, frame, key_press, key_release,
    take_writes, wait_for_conversation, wait_for_doc,
};

/// Representative agent kind used to exercise older-home refusal layout when
/// `home-message-queue-v1` is absent (`test_disable_working_queue = true`).
pub(super) const REFUSES_WHILE_WORKING: PanelKind = PanelKind::Grok;
pub(super) const WORKING_GROK_TRANSCRIPT: &[u8] = "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H\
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

const IDLE_GROK_TRANSCRIPT: &[u8] = "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H\
❯ Run the tide workspace tests.\r\n\
\r\n\
◆ Tests passed.\r\n\
\r\n\
────────────────────────────────────────────────────────────────\r\n\
❯ \r\n\
╰─ sample model ────────────────────────────────────────────────╯\r\n"
    .as_bytes();

const WORKING_CLAUDE: &[u8] = concat!(
    "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H\x1b[39m❯ Count the garden badges.\r\n\r\n",
    "\x1b[38;2;153;153;153m✻ Thinking… (esc to interrupt)\x1b[39m\r\n\r\n",
    "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
    "\x1b[39m❯\u{00A0}\r\n",
    "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
    "\x1b[39m  ⏸ plan mode on (shift+tab to cycle)\r\n",
)
.as_bytes();

const IDLE_CLAUDE: &[u8] = concat!(
    "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H\x1b[39m❯ Count the garden badges.\r\n\r\n",
    "● Found twelve badges.\r\n\r\n",
    "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
    "\x1b[39m❯\u{00A0}\r\n",
    "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────\r\n",
    "\x1b[39m  ⏸ plan mode on (shift+tab to cycle)\r\n",
)
.as_bytes();

const WORKING_CODEX: &[u8] = concat!(
    "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H› Count the garden badges.\r\n\r\n",
    "◦ Checking colors (9s • \x1b[1mesc\x1b[0m to interrupt)\r\n\r\n",
    "─────────────────────\r\n›\r\n─────────────────────\r\n",
    "  ← for agents · esc to interrupt\r\n",
)
.as_bytes();

const IDLE_CODEX: &[u8] = concat!(
    "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H› Count the garden badges.\r\n\r\n",
    "• Found twelve badges.\r\n\r\n",
    "─────────────────────\r\n›\r\n─────────────────────\r\n",
    "  ? for shortcuts\r\n",
)
.as_bytes();

const WORKING_AGY: &[u8] = concat!(
    "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H> Count the garden badges.\r\n\r\n",
    "● Command(sleep 20) (ctrl+o to expand)\r\n\r\n",
    "⣾ Generating...\r\n\r\n",
    "────────────────────────────────────────\r\n>\r\n",
    "────────────────────────────────────────\r\nesc to cancel\r\n",
)
.as_bytes();

const IDLE_AGY: &[u8] = concat!(
    "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H> Count the garden badges.\r\n\r\n",
    "● Found twelve badges.\r\n\r\n",
    "────────────────────────────────────────\r\n>\r\n",
    "────────────────────────────────────────\r\n? for shortcuts\r\n",
)
.as_bytes();

const WORKING_OPENCODE: &[u8] = concat!(
    "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H┃  Count the garden badges.\r\n\r\n",
    "⣾ Thinking... (esc to interrupt)\r\n\r\n",
    "┃  \r\n",
    "╹▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀\r\n",
    "  ctrl+p commands\r\n",
)
.as_bytes();

const IDLE_OPENCODE: &[u8] = concat!(
    "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H┃  Count the garden badges.\r\n\r\n",
    "Found twelve badges.\r\n\r\n",
    "┃  \r\n",
    "╹▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀\r\n",
    "  ctrl+p commands\r\n",
)
.as_bytes();

const WORKING_PI: &[u8] = concat!(
    "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H\x1b[48;2;52;53;65m Count the garden badges.\x1b[K\x1b[0m\r\n",
    "\x1b[48;2;52;53;65m\x1b[K\x1b[0m\r\n\r\n",
    "⠋ Working... (esc to interrupt)\r\n",
    "────────────────────────────────────────\r\n \r\n",
    "────────────────────────────────────────\r\n",
)
.as_bytes();

const IDLE_PI: &[u8] = concat!(
    "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H\x1b[48;2;52;53;65m Count the garden badges.\x1b[K\x1b[0m\r\n",
    "\x1b[48;2;52;53;65m\x1b[K\x1b[0m\r\n\r\n",
    "Found twelve badges.\r\n\r\n",
    "────────────────────────────────────────\r\n \r\n",
    "────────────────────────────────────────\r\n",
)
.as_bytes();

fn all_working_and_idle_kinds() -> [(PanelKind, &'static [u8], &'static [u8]); 7] {
    [
        (PanelKind::Claude, WORKING_CLAUDE, IDLE_CLAUDE),
        (PanelKind::Codex, WORKING_CODEX, IDLE_CODEX),
        (PanelKind::OpenCode, WORKING_OPENCODE, IDLE_OPENCODE),
        (PanelKind::Agy, WORKING_AGY, IDLE_AGY),
        (PanelKind::KiloCode, WORKING_OPENCODE, IDLE_OPENCODE),
        (PanelKind::Pi, WORKING_PI, IDLE_PI),
        (PanelKind::Grok, WORKING_GROK_TRANSCRIPT, IDLE_GROK_TRANSCRIPT),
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
fn enter_and_send_queue_on_home_for_all_seven_agents_and_drain_fifo_when_idle() {
    for (kind, working_screen, idle_screen) in all_working_and_idle_kinds() {
        for by_click in [false, true] {
            let (_temp, ctx, mut app) = app_with_flag(true);
            let mut clock = TestClock::new(&ctx);
            let (id, writes) = working_panel(&ctx, &mut app, &clock, kind, working_screen);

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

            // While Working, 0 bytes touch the PTY and the pending strip shows the queued item.
            assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0], "{kind:?} by_click {by_click}");
            let _ = frame(&ctx, &mut app, vec![Event::Text("Then check the locks".into())]);
            press_enter(&ctx, &mut app);
            assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0], "{kind:?} second queued");
            let queued_out = frame(&ctx, &mut app, Vec::new());
            assert!(
                collect_texts(&queued_out).iter().any(|(t, _)| t.contains("2 queued")),
                "{kind:?}: {:?}",
                collect_texts(&queued_out)
            );

            // Turn 0 finishes: first queued message drains immediately + delayed Enter.
            feed_screen(&app, id, idle_screen);
            let _ = wait_for_conversation(&ctx, &mut app, id, &format!("idle after turn 0 ({kind:?})"), |conv| {
                conv.current().is_some_and(|doc| {
                    !doc.status
                        .as_ref()
                        .is_some_and(horizon_conversation::StatusLine::is_active_work)
                })
            });
            app.poll_delayed_composer_writes_at(&ctx, clock.now());
            assert_eq!(
                take_writes(&writes),
                [b"\x1b[200~Also count the gates\x1b[201~".to_vec()],
                "{kind:?} first paste"
            );
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
            assert_eq!(take_writes(&writes), [b"\r".to_vec()], "{kind:?} first enter");

            // Second message stays queued until Turn 1 runs and returns to idle.
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(Duration::from_millis(50)));
            assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0], "{kind:?} waits for turn 1");

            feed_screen(&app, id, working_screen);
            let _ = wait_for_conversation(&ctx, &mut app, id, &format!("turn 1 working ({kind:?})"), |conv| {
                conv.current().is_some_and(|doc| {
                    doc.status
                        .as_ref()
                        .is_some_and(horizon_conversation::StatusLine::is_active_work)
                })
            });
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(Duration::from_millis(50)));
            assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0], "{kind:?} working turn 1");

            feed_screen(&app, id, idle_screen);
            let _ = wait_for_conversation(&ctx, &mut app, id, &format!("idle after turn 1 ({kind:?})"), |conv| {
                conv.current().is_some_and(|doc| {
                    !doc.status
                        .as_ref()
                        .is_some_and(horizon_conversation::StatusLine::is_active_work)
                })
            });
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(Duration::from_millis(50)));
            assert_eq!(
                take_writes(&writes),
                [b"\x1b[200~Then check the locks\x1b[201~".to_vec()],
                "{kind:?} second paste"
            );
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
            assert_eq!(take_writes(&writes), [b"\r".to_vec()], "{kind:?} second enter");
            assert!(
                app.board
                    .panel(id)
                    .and_then(horizon_core::Panel::message_queue)
                    .is_some_and(horizon_core::PanelMessageQueueHandle::is_empty)
            );
        }
    }
}

#[test]
fn stop_while_working_clears_queued_messages_and_restores_first_local_draft() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let (id, writes) = working_panel(&ctx, &mut app, &clock, PanelKind::Pi, WORKING_PI);

    let _ = frame(&ctx, &mut app, vec![Event::Text("Run benchmarks next".into())]);
    press_enter(&ctx, &mut app);
    assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0]);

    app.execute_composer_actions(&ctx, id, vec![ComposerAction::Interrupt], PanelAgentState::Working);
    assert_eq!(take_writes(&writes), [b"\x1b".to_vec()]);
    assert!(
        app.board
            .panel(id)
            .and_then(horizon_core::Panel::message_queue)
            .is_some_and(horizon_core::PanelMessageQueueHandle::is_empty)
    );
    assert_eq!(
        app.panel_render_caches.conversation_composers[&id].draft.text,
        "Run benchmarks next"
    );

    feed_screen(&app, id, IDLE_PI);
    let _ = wait_for_conversation(&ctx, &mut app, id, "idle after stop", |conv| {
        conv.current().is_some_and(|doc| {
            !doc.status
                .as_ref()
                .is_some_and(horizon_conversation::StatusLine::is_active_work)
        })
    });
    app.poll_delayed_composer_writes_at(&ctx, clock.advance(Duration::from_secs(2)));
    assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0], "cleared queue must not drain");
}

#[test]
fn a_command_waits_with_a_reason_while_the_agent_works() {
    for (kind, screen, _) in all_working_and_idle_kinds() {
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
fn a_turn_that_starts_after_an_idle_paste_still_gets_its_enter() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        empty_claude_screen(),
        [40.0, 40.0],
        [820.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, id);
    let _ = frame(&ctx, &mut app, vec![Event::Text("Check the tide".into())]);
    press_enter(&ctx, &mut app);
    assert_eq!(take_writes(&writes), [b"\x1b[200~Check the tide\x1b[201~".to_vec()]);
    feed_screen(&app, id, working_claude_screen());
    let _ = wait_for_conversation(&ctx, &mut app, id, "turn start", |conv| {
        conv.current().is_some_and(|doc| {
            doc.status
                .as_ref()
                .is_some_and(horizon_conversation::StatusLine::is_active_work)
        })
    });
    app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
    assert_eq!(take_writes(&writes), [b"\r".to_vec()]);
    assert!(
        app.panel_render_caches.conversation_composers[&id]
            .draft
            .is_empty_or_whitespace()
    );
}

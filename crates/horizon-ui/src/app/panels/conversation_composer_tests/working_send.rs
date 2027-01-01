//! Messages sent while any of the seven agent kinds works enter the shared home message queue (`SYNC-247`,
//! `CONV-354`). They go out together once the turn finishes, or when the person sends them now (`CONV-355`).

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

            // The turn finishes: both messages go out as one text, and one Enter sends them.
            show_idle(&ctx, &mut app, id, idle_screen);
            app.poll_delayed_composer_writes_at(&ctx, clock.now());
            assert_eq!(
                take_writes(&writes),
                [b"\x1b[200~Also count the gates\n\nThen check the locks\x1b[201~".to_vec()],
                "{kind:?} paste"
            );
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
            assert_eq!(take_writes(&writes), [b"\r".to_vec()], "{kind:?} enter");
            assert!(waiting(&app, id).is_empty());
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(Duration::from_secs(5)));
            assert_eq!(
                take_writes(&writes),
                [] as [Vec<u8>; 0],
                "{kind:?} nothing goes out twice"
            );
        }
    }
}

fn show_idle(ctx: &egui::Context, app: &mut super::HorizonApp, id: PanelId, screen: &[u8]) {
    feed_screen(app, id, screen);
    let _ = wait_for_conversation(ctx, app, id, "the agent waits for input", |conv| {
        conv.current().is_some_and(|doc| {
            !doc.status
                .as_ref()
                .is_some_and(horizon_conversation::StatusLine::is_active_work)
        })
    });
}

/// The messages that stand on the home, each with its mark "kept after a Stop".
fn waiting(app: &super::HorizonApp, id: PanelId) -> Vec<(String, bool)> {
    let panel = app.board.panel(id).expect("panel");
    let queue = panel.message_queue().expect("queue").entries();
    queue.into_iter().map(|item| (item.text, item.kept)).collect()
}

fn queue_two(ctx: &egui::Context, app: &mut super::HorizonApp, writes: &super::CapturedWrites) {
    for text in ["Use blue", "Only the locks"] {
        let _ = frame(ctx, app, vec![Event::Text(text.into())]);
        press_enter(ctx, app);
    }
    assert_eq!(take_writes(writes), [] as [Vec<u8>; 0]);
}

/// The key that stops this agent.
fn stop_key(kind: PanelKind) -> Vec<u8> {
    if kind == PanelKind::Grok { b"\x03" } else { b"\x1b" }.to_vec()
}

/// What went to the agent after the Stop key. Two agents get a second Escape a moment later, from its own thread.
fn writes_after_stop(writes: &super::CapturedWrites, kind: PanelKind) -> Vec<Vec<u8>> {
    let mut sent = take_writes(writes);
    if matches!(kind, PanelKind::OpenCode | PanelKind::KiloCode) {
        sent.retain(|bytes| *bytes != stop_key(kind));
    }
    sent
}

const BOTH: &[u8] = b"\x1b[200~Use blue\n\nOnly the locks\x1b[201~";

#[test]
fn stop_keeps_the_messages_of_all_seven_agents_and_a_later_message_goes_out_alone() {
    for (kind, working_screen, idle_screen) in all_working_and_idle_kinds() {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let (id, writes) = working_panel(&ctx, &mut app, &clock, kind, working_screen);
        queue_two(&ctx, &mut app, &writes);

        app.execute_composer_actions(&ctx, id, vec![ComposerAction::Interrupt], PanelAgentState::Working);
        assert_eq!(take_writes(&writes), [stop_key(kind)], "{kind:?}");
        let kept = [("Use blue".to_owned(), true), ("Only the locks".to_owned(), true)];
        assert_eq!(waiting(&app, id), kept, "{kind:?}");
        let composer = &app.panel_render_caches.conversation_composers[&id];
        assert!(
            composer.draft.is_empty_or_whitespace(),
            "{kind:?}: the messages stay in the queue"
        );

        show_idle(&ctx, &mut app, id, idle_screen);
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(Duration::from_secs(3)));
        assert_eq!(
            writes_after_stop(&writes, kind),
            [] as [Vec<u8>; 0],
            "{kind:?}: kept messages wait"
        );
        assert!(!app.has_pending_home_message_queues(), "{kind:?}: the home can rest");

        let _ = frame(&ctx, &mut app, vec![Event::Text("Count the gates".into())]);
        press_enter(&ctx, &mut app);
        let sent = writes_after_stop(&writes, kind);
        assert_eq!(sent, [b"\x1b[200~Count the gates\x1b[201~".to_vec()], "{kind:?}");
        assert_eq!(waiting(&app, id), kept, "{kind:?}");
    }
}

#[test]
fn send_now_stops_each_of_the_seven_agents_and_then_sends_all_messages_together() {
    for (kind, working_screen, idle_screen) in all_working_and_idle_kinds() {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let (id, writes) = working_panel(&ctx, &mut app, &clock, kind, working_screen);
        queue_two(&ctx, &mut app, &writes);

        assert_eq!(app.send_home_queue_now(&ctx, id, clock.now()), Ok(()), "{kind:?}");
        assert_eq!(
            take_writes(&writes),
            [stop_key(kind)],
            "{kind:?}: the agent stops first"
        );
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(Duration::from_millis(50)));
        assert_eq!(
            writes_after_stop(&writes, kind),
            [] as [Vec<u8>; 0],
            "{kind:?}: it still works"
        );

        show_idle(&ctx, &mut app, id, idle_screen);
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(Duration::from_millis(300)));
        assert_eq!(
            writes_after_stop(&writes, kind),
            [] as [Vec<u8>; 0],
            "{kind:?}: too soon after the key"
        );
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(Duration::from_millis(300)));
        assert_eq!(writes_after_stop(&writes, kind), [BOTH.to_vec()], "{kind:?}");
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        assert_eq!(writes_after_stop(&writes, kind), [b"\r".to_vec()], "{kind:?}");
        assert!(waiting(&app, id).is_empty(), "{kind:?}");
    }
}

#[test]
fn send_now_after_a_stop_sends_the_kept_messages_without_another_key() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let (id, writes) = working_panel(&ctx, &mut app, &clock, PanelKind::Codex, WORKING_CODEX);
    queue_two(&ctx, &mut app, &writes);
    app.execute_composer_actions(&ctx, id, vec![ComposerAction::Interrupt], PanelAgentState::Working);
    assert_eq!(take_writes(&writes), [b"\x1b".to_vec()]);
    show_idle(&ctx, &mut app, id, IDLE_CODEX);

    let now = clock.advance(Duration::from_secs(5));
    assert_eq!(app.send_home_queue_now(&ctx, id, now), Ok(()));
    // The home reads the terminal again before it sends.
    let mut sent = Vec::new();
    for _ in 0..500 {
        app.poll_delayed_composer_writes_at(&ctx, now);
        sent = take_writes(&writes);
        if !sent.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(sent, [BOTH.to_vec()]);
    assert!(app.send_home_queue_now(&ctx, id, now).is_err(), "no message is left");
}

#[test]
fn send_now_keeps_a_stopped_prompt_that_claude_puts_back_and_sends_the_messages_behind_it() {
    let put_back = String::from_utf8(IDLE_CLAUDE.to_vec()).expect("screen");
    let put_back = put_back.replace("❯\u{00A0}", "❯\u{00A0}Count the garden badges.");
    for typed_since in [false, true] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let (id, writes) = working_panel(&ctx, &mut app, &clock, PanelKind::Claude, WORKING_CLAUDE);
        queue_two(&ctx, &mut app, &writes);
        assert_eq!(app.send_home_queue_now(&ctx, id, clock.now()), Ok(()));
        assert_eq!(take_writes(&writes), [b"\x1b".to_vec()]);

        show_idle(&ctx, &mut app, id, put_back.as_bytes());
        if typed_since {
            // The mark of Send now is too old, so the text can be one of the person.
            clock.advance(Duration::from_secs(20));
        }
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(Duration::from_millis(700)));
        let expected: &[&[u8]] = if typed_since {
            &[]
        } else {
            &[b"\x1b[200~\n\nUse blue\n\nOnly the locks\x1b[201~"]
        };
        assert_eq!(take_writes(&writes), expected);
        assert_eq!(waiting(&app, id).len(), if typed_since { 2 } else { 0 });
    }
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

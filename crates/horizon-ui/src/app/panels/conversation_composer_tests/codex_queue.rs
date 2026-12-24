//! CONV-127 through a live composer, the conversation worker and a captured PTY.

use std::time::Duration;

use egui::{Event, Key, Modifiers};
use horizon_conversation::{ComposerAction, PROMPT_SUBMIT_ENTER_DELAY, QuestionCardForm};
use horizon_core::{PanelAgentState, PanelKind, active_question};

use super::{
    add_capturing_panel, app_with_flag, click_at, collect_texts, find_text_rect, frame, key_press, key_release,
    stop_recovery::TestClock, take_writes, wait_for_conversation, wait_for_doc,
};

const RECORDING: &str = include_str!("../../../../../horizon-conversation/tests/fixtures/codex-queued.pty");
pub(super) const QUEUED: PanelAgentState = PanelAgentState::QuestionOpen(QuestionCardForm::Queued);

const WITHOUT_PREVIEWS: &str = concat!(
    "\x1b[?2004h• Garden badges.\r\n\r\n",
    "◦ Checking colors (9s • \x1b[1mesc\x1b[0m to interrupt)\r\n\r\n",
    "• Queued follow-up inputs\r\n  ? \x1b[38;2;99;168;248m1 question\x1b[0m\r\n",
    "    \x1b[1mshift+←\x1b[0m to answer\r\n",
    "─────────────────────\r\n›\r\n─────────────────────\r\n",
);

#[test]
fn codex_queue_without_previews_keeps_the_live_status_escape_and_stop() {
    // The live status above the queue keeps the panel working, with or
    // without the interrupt footer. Codex 0.178 shows `? for shortcuts`
    // below the field while it works.
    for (draft, footer) in [
        ("Draft", "esc to interrupt"),
        ("", "esc to interrupt"),
        ("Draft", "? for shortcuts"),
        ("", "? for shortcuts"),
    ] {
        let (_tmp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let busy = format!("{WITHOUT_PREVIEWS}  ← for agents · {footer}\r\n");
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Codex,
            busy.as_bytes(),
            [40.0, 40.0],
            [996.0, 614.0],
        );
        let output = wait_for_doc(&ctx, &mut app, id);
        assert!(find_text_rect(&output, "Shift+Left in Terminal").is_some());
        assert!(find_text_rect(&output, "Answer").is_none());
        assert_eq!(
            app.live_panel_agent_state(id, clock.now()),
            Some(PanelAgentState::Working)
        );
        if !draft.is_empty() {
            let _ = frame(&ctx, &mut app, vec![Event::Text(draft.to_owned())]);
        }
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
        assert_eq!(take_writes(&writes), [b"\x1b".to_vec()], "draft {draft:?}");
        let _ = frame(&ctx, &mut app, vec![key_release(Key::Escape, Modifiers::NONE)]);
        clock.advance(Duration::from_millis(100));
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new(), "draft {draft:?}");
        assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, draft);
    }
}

/// A card with a status row that the program's bold `esc` does not prove.
pub(super) const CARD_WITHOUT_PROOF: &str = concat!(
    "\x1b[?2004h• Garden badges.\r\n\r\n",
    "? Which color?\r\n\r\n",
    "• Working (9s • esc to interrupt)\r\n\r\n",
    "• Queued follow-up inputs\r\n  ? 1 question\r\n",
    "    shift+← to answer\r\n",
    "─────────────────────\r\n›\r\n─────────────────────\r\n",
);

/// The Stop control after the panel layout came to rest.
fn stop_rect(ctx: &egui::Context, app: &mut super::HorizonApp, id: horizon_core::PanelId) -> Option<egui::Rect> {
    let read =
        |app: &super::HorizonApp| app.panel_render_caches.conversation_composers[&id].last_stop_button_screen_rect();
    let mut last = read(app);
    for _ in 0..20 {
        let _ = frame(ctx, app, Vec::new());
        let next = read(app);
        if next == last {
            break;
        }
        last = next;
    }
    last
}

#[test]
fn codex_queue_card_offers_stop_and_escape_while_the_agent_works() {
    for (draft, by_key) in [("", true), ("Draft", true), ("", false), ("Draft", false)] {
        let (_tmp, ctx, mut app) = app_with_flag(true);
        // The map must not cover the buttons at the right of the panel.
        app.minimap_visible = false;
        let mut clock = TestClock::new(&ctx);
        let start = format!(
            "\x1b[?2004h{}",
            RECORDING.split_inclusive("\x1b[?2026l").next().expect("waiting")
        );
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Codex,
            start.as_bytes(),
            [40.0, 40.0],
            [996.0, 614.0],
        );
        let output = wait_for_doc(&ctx, &mut app, id);
        // The card keeps the state and its button. The work status shows too.
        assert_eq!(app.live_panel_agent_state(id, clock.now()), Some(QUEUED));
        assert!(find_text_rect(&output, "Answer").is_some());
        if !draft.is_empty() {
            let _ = frame(&ctx, &mut app, vec![Event::Text(draft.to_owned())]);
        }
        let stop = stop_rect(&ctx, &mut app, id).expect("Stop beside Send");
        if by_key {
            let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
        } else {
            let _ = click_at(&ctx, &mut app, stop.center());
        }
        assert_eq!(take_writes(&writes), [b"\x1b".to_vec()], "draft {draft:?} key {by_key}");
        // A key that the person repeats by habit stays inside the Stop window.
        let _ = frame(&ctx, &mut app, vec![key_release(Key::Escape, Modifiers::NONE)]);
        clock.advance(Duration::from_millis(100));
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
        assert_eq!(
            take_writes(&writes),
            Vec::<Vec<u8>>::new(),
            "draft {draft:?} key {by_key}"
        );
        let _ = frame(&ctx, &mut app, vec![key_release(Key::Escape, Modifiers::NONE)]);
        assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, draft);

        // The card and the message field work as before.
        clock.advance(Duration::from_millis(700));
        let output = frame(&ctx, &mut app, Vec::new());
        assert_eq!(app.live_panel_agent_state(id, clock.now()), Some(QUEUED));
        if draft.is_empty() {
            let answer = find_text_rect(&output, "Answer").expect("Answer");
            let _ = click_at(&ctx, &mut app, answer.center());
            assert_eq!(take_writes(&writes), [b"\x1b[1;2D".to_vec()]);
        } else {
            let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
            assert_eq!(take_writes(&writes), [b"\x1b[200~Draft\x1b[201~".to_vec()]);
        }
    }
}

#[test]
fn codex_queue_card_without_a_proved_status_keeps_send_and_the_plain_escape() {
    for draft in ["", "Draft"] {
        let (_tmp, ctx, mut app) = app_with_flag(true);
        // The map must not cover the buttons at the right of the panel.
        app.minimap_visible = false;
        let mut clock = TestClock::new(&ctx);
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Codex,
            CARD_WITHOUT_PROOF.as_bytes(),
            [40.0, 40.0],
            [996.0, 614.0],
        );
        let output = wait_for_doc(&ctx, &mut app, id);
        assert_eq!(app.live_panel_agent_state(id, clock.now()), Some(QUEUED));
        assert!(find_text_rect(&output, "Answer").is_some());
        assert!(find_text_rect(&output, "Working (").is_none());
        if !draft.is_empty() {
            let _ = frame(&ctx, &mut app, vec![Event::Text(draft.to_owned())]);
        }
        assert_eq!(stop_rect(&ctx, &mut app, id), None, "no Stop without a work status");
        // An empty field passes Escape to the program each time. A draft keeps it.
        for _ in 0..2 {
            let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
            let expected = if draft.is_empty() {
                vec![b"\x1b".to_vec()]
            } else {
                Vec::new()
            };
            assert_eq!(take_writes(&writes), expected, "draft {draft:?}");
            let _ = frame(&ctx, &mut app, vec![key_release(Key::Escape, Modifiers::NONE)]);
            clock.advance(Duration::from_millis(100));
        }
        assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, draft);
    }
}

#[test]
fn codex_queue_keeps_the_message_and_open_key_separate_across_redraws() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let mut frames = RECORDING.split_inclusive("\x1b[?2026l");
    let mut start = b"\x1b[?2004h".to_vec();
    start.extend_from_slice(frames.next().expect("waiting").as_bytes());
    let (id, writes) = add_capturing_panel(&mut app, PanelKind::Codex, &start, [40.0, 40.0], [996.0, 614.0]);
    let output = wait_for_doc(&ctx, &mut app, id);
    assert_eq!(app.live_panel_agent_state(id, clock.now()), Some(QUEUED));
    let labels = collect_texts(&output);
    for text in ["Which color?", "Which shape?", "Answer", "20s remaining"] {
        assert_eq!(
            labels.iter().filter(|(s, _)| s == text).count(),
            1,
            "{text}: {labels:?}"
        );
    }
    for hidden in ["Queued follow-up", "shift+←", "Blue"] {
        assert!(find_text_rect(&output, hidden).is_none());
    }
    let _ = frame(&ctx, &mut app, vec![Event::Text("2 ideas".to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(take_writes(&writes), vec![b"\x1b[200~2 ideas\x1b[201~".to_vec()]);

    // A competing click must not deliver the pending Enter to a new form.
    app.execute_composer_actions(&ctx, id, vec![ComposerAction::OpenQueuedQuestions], QUEUED);
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
    let due = clock.advance(PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(5));
    app.poll_delayed_composer_writes_at(&ctx, due);
    assert_eq!(take_writes(&writes), vec![b"\r".to_vec()]);

    let _ = frame(&ctx, &mut app, vec![Event::Text("Keep this draft".to_owned())]);
    for (remaining, bytes) in [Some("19s remaining"), None].into_iter().zip(frames.by_ref()) {
        app.board
            .panel(id)
            .expect("panel")
            .terminal()
            .expect("terminal")
            .feed_static_bytes(bytes.as_bytes());
        // Until the worker reads the new bytes even an apparent timer tick
        // could be a replacement group or an already open form.
        app.execute_composer_actions(&ctx, id, vec![ComposerAction::OpenQueuedQuestions], QUEUED);
        assert!(
            take_writes(&writes).is_empty(),
            "terminal output is newer than the card"
        );
        let _ = wait_for_conversation(&ctx, &mut app, id, "countdown update", |source| {
            active_question(source.current().as_deref()).is_some_and(|q| q.prompt.as_deref() == remaining)
        });
    }
    let output = frame(&ctx, &mut app, Vec::new());
    let answer = find_text_rect(&output, "Answer").expect("Answer after the timer");
    let _ = click_at(&ctx, &mut app, answer.center());
    assert_eq!(take_writes(&writes), vec![b"\x1b[1;2D".to_vec()]);
    assert!(app.delayed_composer_writes.is_empty());
    app.execute_composer_actions(&ctx, id, vec![ComposerAction::OpenQueuedQuestions], QUEUED);
    assert!(
        take_writes(&writes).is_empty(),
        "a second click must not advance the opening form"
    );

    let opened = frames.next().expect("open form");
    app.board
        .panel(id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(opened.as_bytes());
    let output = wait_for_conversation(&ctx, &mut app, id, "open form", |source| {
        active_question(source.current().as_deref()).is_some_and(|question| question.title == "Which color?")
    });
    let labels = collect_texts(&output);
    for label in ["Which color?", "Question 1 of 2", "Gold"] {
        assert_eq!(
            labels.iter().filter(|(s, _)| s.ends_with(label)).count(),
            1,
            "{label}: {labels:?}"
        );
    }
    for label in ["Unrecognized prompt", "Question in Terminal"] {
        assert!(!labels.iter().any(|(s, _)| s == label), "{label}");
    }
    app.execute_composer_actions(&ctx, id, vec![ComposerAction::OpenQueuedQuestions], QUEUED);
    assert!(take_writes(&writes).is_empty(), "a stale click must send nothing");
    let output = frame(&ctx, &mut app, Vec::new());
    let gold = find_text_rect(&output, "Gold").expect("the option").center();
    let _ = click_at(&ctx, &mut app, gold);
    assert_eq!(take_writes(&writes), vec![b"2".to_vec()]);
    assert_eq!(
        app.panel_render_caches.conversation_composers[&id].draft.text,
        "Keep this draft"
    );
}

#[test]
fn codex_queue_recovers_after_an_ignored_opener_without_resending() {
    for hold in ["idle", "pointer", "enter"] {
        let (_tmp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let start = RECORDING.split_inclusive("\x1b[?2026l").take(3).collect::<String>();
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Codex,
            start.as_bytes(),
            [40.0, 40.0],
            [996.0, 614.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, id);
        let output = frame(&ctx, &mut app, vec![Event::Text("2 ideas".to_owned())]);
        let pos = find_text_rect(&output, "Answer").expect("waiting button").center();
        let _ = click_at(&ctx, &mut app, pos);
        assert_eq!(take_writes(&writes), [b"\x1b[1;2D".to_vec()]);
        let pointer = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = frame(&ctx, &mut app, Vec::new());
        clock.advance(Duration::from_millis(999));
        let press = match hold {
            "pointer" => vec![pointer(true)],
            "enter" => vec![key_press(Key::Enter, Modifiers::NONE)],
            _ => Vec::new(),
        };
        let output = frame(&ctx, &mut app, press);
        assert!(output.viewport_output[&egui::ViewportId::ROOT].repaint_delay <= Duration::from_millis(1));
        assert!(find_text_rect(&output, "Still waiting").is_none());
        app.execute_composer_actions(&ctx, id, vec![ComposerAction::OpenQueuedQuestions], QUEUED);
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new(), "{hold} before recovery");

        // The program never updates the document. Only the deadline can wake the card.
        clock.advance(Duration::from_millis(1));
        let output = frame(&ctx, &mut app, Vec::new());
        assert!(find_text_rect(&output, "Still waiting").is_some());
        if hold == "enter" {
            let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
            let _ = frame(&ctx, &mut app, vec![key_release(Key::Enter, Modifiers::NONE)]);
        } else if hold == "pointer" {
            let _ = frame(&ctx, &mut app, vec![pointer(false)]);
        }
        let output = frame(&ctx, &mut app, Vec::new());
        assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new(), "{hold} after recovery");
        assert_eq!(
            app.panel_render_caches.conversation_composers[&id].draft.text,
            "2 ideas"
        );
        let answer = find_text_rect(&output, "Answer").expect("available again");
        let _ = click_at(&ctx, &mut app, answer.center());
        assert_eq!(take_writes(&writes), [b"\x1b[1;2D".to_vec()]);
    }
}

#[test]
fn codex_queue_cancels_the_delayed_message_key_on_interrupt_or_open() {
    for interrupt in [false, true] {
        let (_tmp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let mut frames = RECORDING.split_inclusive("\x1b[?2026l");
        let start = format!("\x1b[?2004h{}", frames.next().expect("waiting"));
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Codex,
            start.as_bytes(),
            [40.0, 40.0],
            [996.0, 614.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, id);
        let _ = frame(&ctx, &mut app, vec![Event::Text("One more idea".to_owned())]);
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        assert_eq!(take_writes(&writes), vec![b"\x1b[200~One more idea\x1b[201~".to_vec()]);
        if interrupt {
            let _ = frame(&ctx, &mut app, vec![key_press(Key::C, Modifiers::CTRL)]);
            assert_eq!(take_writes(&writes), vec![b"\x03".to_vec()]);
        } else {
            // Another desktop opens the form between the paste and its Enter.
            let rest: String = frames.collect();
            app.board
                .panel(id)
                .expect("panel")
                .terminal()
                .expect("terminal")
                .feed_static_bytes(rest.as_bytes());
            let _ = wait_for_conversation(&ctx, &mut app, id, "open form", |source| {
                active_question(source.current().as_deref()).is_some_and(|question| question.title == "Which color?")
            });
        }
        let due = clock.advance(PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(5));
        app.poll_delayed_composer_writes_at(&ctx, due);
        assert!(
            take_writes(&writes).is_empty(),
            "unexpected Enter after interrupt={interrupt}"
        );
        assert!(app.delayed_composer_writes.is_empty());
        if !interrupt {
            assert_eq!(
                app.panel_render_caches.conversation_composers[&id].draft.text,
                "One more idea"
            );
        }
    }
}

#[test]
fn codex_queue_rechecks_the_group_before_the_delayed_enter() {
    for case in ["unread", "replacement", "timer"] {
        let (_tmp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let mut frames = RECORDING.split_inclusive("\x1b[?2026l");
        let first = frames.next().expect("waiting");
        let start = format!("\x1b[?2004h{first}");
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Codex,
            start.as_bytes(),
            [40.0, 40.0],
            [996.0, 614.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, id);
        let _ = frame(&ctx, &mut app, vec![Event::Text("One more idea".to_owned())]);
        let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
        assert_eq!(take_writes(&writes), vec![b"\x1b[200~One more idea\x1b[201~".to_vec()]);
        let next = if case == "timer" {
            frames.next().expect("timer").to_owned()
        } else {
            first.replace("Which color?", "Which label?")
        };
        app.board
            .panel(id)
            .expect("panel")
            .terminal()
            .expect("terminal")
            .feed_static_bytes(next.as_bytes());
        if case != "unread" {
            let _ = wait_for_conversation(&ctx, &mut app, id, case, |source| {
                active_question(source.current().as_deref())
                    .is_some_and(|q| q.prompt.as_deref() == Some("19s remaining") || q.tabs[0].title == "Which label?")
            });
        }
        let due = clock.advance(PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(5));
        app.poll_delayed_composer_writes_at(&ctx, due);
        if case == "timer" {
            assert_eq!(take_writes(&writes), vec![b"\r".to_vec()]);
        } else {
            assert!(take_writes(&writes).is_empty(), "unexpected Enter for {case}");
            assert_eq!(
                app.panel_render_caches.conversation_composers[&id].draft.text,
                "One more idea"
            );
        }
        assert!(app.delayed_composer_writes.is_empty());
        if case == "unread" {
            let retry = ComposerAction::Submit {
                text: "One more idea".to_owned(),
                attachments: Vec::new(),
            };
            app.execute_composer_actions(&ctx, id, vec![retry], QUEUED);
            assert!(take_writes(&writes).is_empty(), "pasted into an unread group");
            assert!(app.delayed_composer_writes.is_empty());
        }
    }
}

// The click starts a fresh read even if the previous redraw was throttled.
// Exercise the fallback after the last allowed pass, so a fast worker cannot
// complete in a second pass before the test supplies the intervening event.
fn throttle_next_redraw(ctx: &egui::Context, app: &mut super::HorizonApp, id: horizon_core::PanelId) {
    ctx.options_mut(|options| options.max_passes = std::num::NonZeroUsize::MIN);
    let now = std::time::Instant::now();
    let panel = app.board.panel_mut(id).expect("panel");
    panel.terminal().expect("terminal").feed_static_bytes(b"\x1b[0m");
    panel.update_conversation_at(&app.conversation_worker, true, true, now + Duration::from_secs(10));
    while !panel.conversation_is_settled() {
        assert!(now.elapsed() < Duration::from_secs(5), "initial redraw");
        let _ = panel.conversation_mut().poll();
        std::thread::yield_now();
    }
}

#[test]
fn codex_queue_a_click_during_a_worker_redraw_opens_the_same_group_once() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let mut records = RECORDING.split_inclusive("\x1b[?2026l");
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Codex,
        records.next().expect("waiting").as_bytes(),
        [40.0, 40.0],
        [996.0, 614.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, id);
    let output = frame(&ctx, &mut app, vec![Event::Text("Draft 23".into())]);
    let pos = find_text_rect(&output, "Answer").expect("waiting button").center();
    let pointer = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(pos), pointer(true)]);
    let tick = records.next().expect("tick");
    throttle_next_redraw(&ctx, &mut app, id);
    let panel = app.board.panel(id).expect("panel");
    panel.terminal().expect("terminal").feed_static_bytes(tick.as_bytes());
    assert!(!panel.conversation_is_settled());
    let _ = frame(&ctx, &mut app, vec![pointer(false)]);
    assert!(take_writes(&writes).is_empty(), "must not assume a redraw is harmless");
    clock.advance(Duration::from_millis(70));
    let _ = wait_for_conversation(&ctx, &mut app, id, "tick", |source| {
        active_question(source.current().as_deref()).is_some_and(|q| q.prompt.as_deref() == Some("19s remaining"))
    });
    let _ = frame(&ctx, &mut app, vec![]);
    assert_eq!(take_writes(&writes), [b"\x1b[1;2D".to_vec()]);
    assert_eq!(
        app.panel_render_caches.conversation_composers[&id].draft.text,
        "Draft 23"
    );
    assert!(app.delayed_composer_writes.is_empty());
    clock.advance(Duration::from_millis(1200));
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(take_writes(&writes).is_empty(), "no automatic second key");
}

#[test]
fn codex_queue_drops_a_redraw_click_on_new_output_new_input_or_timeout() {
    for case in [
        "replaced",
        "opened",
        "again",
        "late",
        "typed",
        "press",
        "away",
        "unfocused",
        "scroll",
    ] {
        let (_tmp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let mut records = RECORDING.split_inclusive("\x1b[?2026l");
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Codex,
            records.next().expect("waiting").as_bytes(),
            [40.0, 40.0],
            [996.0, 614.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, id);
        let output = frame(&ctx, &mut app, vec![Event::Text("Draft 23".into())]);
        let pos = find_text_rect(&output, "Answer").expect("waiting button").center();
        let pointer = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(pos), pointer(true)]);
        let tick = records.next().expect("tick");
        let update = match case {
            "opened" => records.last().expect("opened").to_owned(),
            "replaced" => records.next().expect("expired").replace("Which color?", "Which drink?"),
            _ => tick.to_owned(),
        };
        throttle_next_redraw(&ctx, &mut app, id);
        let panel = app.board.panel(id).expect("panel");
        panel.terminal().expect("terminal").feed_static_bytes(update.as_bytes());
        let _ = frame(&ctx, &mut app, vec![pointer(false)]);
        assert!(take_writes(&writes).is_empty(), "{case} before read");
        let events = match case {
            "again" => {
                app.board
                    .panel(id)
                    .expect("panel")
                    .terminal()
                    .expect("terminal")
                    .feed_static_bytes(tick.as_bytes());
                vec![]
            }
            "late" => {
                clock.advance(Duration::from_millis(250));
                vec![]
            }
            "typed" => vec![Event::Text("4".into())],
            "press" => vec![pointer(true)],
            "unfocused" => vec![Event::WindowFocused(false)],
            "scroll" => vec![Event::MouseWheel {
                source: egui::MouseWheelSource::Wheel,
                phase: egui::TouchPhase::Move,
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., 12.),
                modifiers: Modifiers::NONE,
            }],
            "away" => {
                app.board
                    .panel_mut(id)
                    .expect("panel")
                    .set_view(horizon_core::PanelView::Terminal);
                let _ = frame(&ctx, &mut app, vec![]);
                app.board
                    .panel_mut(id)
                    .expect("panel")
                    .set_view(horizon_core::PanelView::Conversation);
                vec![]
            }
            _ => vec![],
        };
        let _ = frame(&ctx, &mut app, events);
        let _ = wait_for_conversation(&ctx, &mut app, id, case, |source| {
            let doc = source.current();
            let q = active_question(doc.as_deref());
            match case {
                "opened" => q.is_some_and(|q| q.title == "Which color?"),
                "replaced" => q.is_some_and(|q| q.tabs.iter().any(|t| t.title == "Which drink?")),
                _ => q.is_some_and(|q| q.prompt.as_deref() == Some("19s remaining")),
            }
        });
        assert!(take_writes(&writes).is_empty(), "{case} after read");
        if case == "typed" {
            assert_eq!(
                app.panel_render_caches.conversation_composers[&id].draft.text,
                "Draft 234"
            );
        }
    }
}

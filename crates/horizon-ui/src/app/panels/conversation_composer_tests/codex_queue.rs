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
const QUEUED: PanelAgentState = PanelAgentState::QuestionOpen(QuestionCardForm::Queued);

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
    for hidden in ["Queued follow-up", "Working (", "shift+←", "Blue"] {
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
    let _ = wait_for_conversation(&ctx, &mut app, id, "open form", |source| {
        source
            .current()
            .is_some_and(|doc| active_question(Some(&doc)).is_none())
    });
    app.execute_composer_actions(&ctx, id, vec![ComposerAction::OpenQueuedQuestions], QUEUED);
    assert!(take_writes(&writes).is_empty(), "a stale click must send nothing");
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
                source
                    .current()
                    .is_some_and(|doc| active_question(Some(&doc)).is_none())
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

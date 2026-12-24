//! Text and Enter that arrive in one slow frame.

use egui::{Event, Key, Modifiers};
use horizon_conversation::PROMPT_SUBMIT_ENTER_DELAY;
use horizon_core::PanelKind;

use super::super::idle_and_layout::PERMISSION_CLAUDE_TRANSCRIPT;
use super::super::prompt_suggestion::CLAUDE_WITH_SUGGESTION;
use super::super::stop_recovery::TestClock;
use super::super::{
    IDLE_CLAUDE_TRANSCRIPT, QUESTION_SINGLE_FIXTURE, WORKING_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag,
    frame, key_press, take_writes, wait_for_doc,
};

fn text(value: &str) -> Event {
    Event::Text(value.into())
}

#[test]
fn text_and_enter_of_one_frame_send_the_complete_message() {
    let enter = || key_press(Key::Enter, Modifiers::NONE);
    let new_line = || key_press(Key::Enter, Modifiers::SHIFT);
    let cases = [
        (vec![text("Check the tide"), enter()], "Check the tide", ""),
        (
            vec![Event::Paste("Check\nthe tide".into()), enter()],
            "Check\nthe tide",
            "",
        ),
        (
            vec![text("one"), new_line(), text("two"), new_line(), text("three"), enter()],
            "one\ntwo\nthree",
            "",
        ),
        (
            vec![text("tidex"), key_press(Key::Backspace, Modifiers::NONE), enter()],
            "tide",
            "",
        ),
        (vec![text("first"), enter(), text("next")], "first", "next"),
    ];
    for (events, sent, kept) in cases {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            IDLE_CLAUDE_TRANSCRIPT,
            [40.0, 40.0],
            [760.0, 560.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, id);
        let _ = frame(&ctx, &mut app, vec![]);
        assert!(app.panel_render_caches.conversation_composers[&id].has_focus(&ctx));
        let _ = frame(&ctx, &mut app, events);
        for _ in 0..6 {
            let _ = frame(&ctx, &mut app, vec![]);
        }
        assert_eq!(take_writes(&writes), [format!("\x1b[200~{sent}\x1b[201~").into_bytes()]);
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
        assert_eq!(take_writes(&writes), [b"\r".to_vec()], "{sent:?}");
        let composer = &app.panel_render_caches.conversation_composers[&id];
        assert_eq!(composer.draft.text, kept);
        assert_eq!(composer.submit_error(), None);
    }
}

#[test]
fn an_empty_preedit_does_not_hold_enter_back() {
    // Wayland repeats an empty preedit after the caret moves, also without a composition.
    let preedit = || {
        Event::Ime(egui::ImeEvent::Preedit {
            text: String::new(),
            active_range_chars: None,
        })
    };
    let enter = || key_press(Key::Enter, Modifiers::NONE);
    for events in [vec![enter()], vec![preedit(), enter()], vec![enter(), preedit()]] {
        let shown = format!("{events:?}");
        let (_temp, ctx, mut app) = app_with_flag(true);
        let _clock = TestClock::new(&ctx);
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            IDLE_CLAUDE_TRANSCRIPT,
            [40.0, 40.0],
            [760.0, 560.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, id);
        let _ = frame(&ctx, &mut app, vec![]);
        let _ = frame(&ctx, &mut app, vec![text("tide")]);
        let _ = frame(&ctx, &mut app, vec![]);
        let mut input = super::super::raw_input(super::super::VIEWPORT, None);
        input.events = events;
        eframe::App::raw_input_hook(&mut app, &ctx, &mut input);
        let _ = super::super::run_app_frame_with_input(&ctx, &mut app, input);
        let _ = frame(&ctx, &mut app, vec![]);
        let form = &app.panel_render_caches.conversation_composers[&id];
        assert_eq!(form.submit_error(), None, "{shown}");
        assert_eq!(take_writes(&writes), [b"\x1b[200~tide\x1b[201~".to_vec()], "{shown}");
    }
}

#[test]
fn typing_after_a_refused_command_continues_after_the_kept_text() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        WORKING_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, id);
    let _ = frame(&ctx, &mut app, vec![]);
    let _ = frame(&ctx, &mut app, vec![text("/compact")]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert!(
        app.panel_render_caches.conversation_composers[&id]
            .submit_error()
            .is_some()
    );
    let _ = frame(&ctx, &mut app, vec![text(" now")]);
    assert_eq!(
        app.panel_render_caches.conversation_composers[&id].draft.text,
        "/compact now"
    );
    assert!(take_writes(&writes).is_empty());
}

/// The key and text events of a person who types `value`.
fn typed(value: &str) -> Vec<Event> {
    value
        .chars()
        .flat_map(|ch| {
            let key = match ch {
                ' ' => Key::Space,
                _ => Key::from_name(&ch.to_ascii_uppercase().to_string()).expect("key of the character"),
            };
            [key_press(key, Modifiers::NONE), text(&ch.to_string())]
        })
        .collect()
}

#[test]
fn keys_after_the_first_text_of_one_frame_are_text_and_not_shortcuts() {
    let question = QUESTION_SINGLE_FIXTURE.replace('\n', "\r\n");
    for transcript in [
        question.as_bytes(),
        PERMISSION_CLAUDE_TRANSCRIPT,
        CLAUDE_WITH_SUGGESTION,
    ] {
        for value in ["fig 2 leaf", "a1", "7 fig 1"] {
            let (_temp, ctx, mut app) = app_with_flag(true);
            let (id, writes) =
                add_capturing_panel(&mut app, PanelKind::Claude, transcript, [40.0, 40.0], [760.0, 620.0]);
            let _ = wait_for_doc(&ctx, &mut app, id);
            let _ = frame(&ctx, &mut app, vec![]);
            let _ = frame(&ctx, &mut app, typed(value));
            for _ in 0..3 {
                let _ = frame(&ctx, &mut app, vec![]);
            }
            let sent = take_writes(&writes);
            assert!(sent.is_empty(), "{value:?} wrote {sent:?}");
            let draft = &app.panel_render_caches.conversation_composers[&id].draft.text;
            assert_eq!(draft, value);
        }
    }
}

#[test]
fn an_option_key_alone_still_answers_in_its_own_frame() {
    let question = QUESTION_SINGLE_FIXTURE.replace('\n', "\r\n");
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        question.as_bytes(),
        [40.0, 40.0],
        [760.0, 620.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, id);
    let _ = frame(&ctx, &mut app, typed("2"));
    assert_eq!(take_writes(&writes), [b"2".to_vec()]);
    assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, "");
}

#[test]
fn an_answer_and_enter_of_one_frame_do_not_choose_an_option() {
    let question = QUESTION_SINGLE_FIXTURE.replace('\n', "\r\n");
    for (start, rest) in [("", "fig"), ("fi", "g")] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let _clock = TestClock::new(&ctx);
        let (id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            question.as_bytes(),
            [40.0, 40.0],
            [760.0, 620.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, id);
        let _ = frame(&ctx, &mut app, typed(start));
        let _ = frame(&ctx, &mut app, vec![]);
        let mut events = typed(rest);
        events.push(key_press(Key::Enter, Modifiers::NONE));
        let _ = frame(&ctx, &mut app, events);
        for _ in 0..3 {
            let _ = frame(&ctx, &mut app, vec![]);
        }
        let sent = take_writes(&writes).concat();
        let sent = String::from_utf8_lossy(&sent);
        assert!(
            sent.contains("fig") && !sent.contains('\r'),
            "{start:?} + {rest:?} sent {sent:?}"
        );
        assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, "");
    }
}

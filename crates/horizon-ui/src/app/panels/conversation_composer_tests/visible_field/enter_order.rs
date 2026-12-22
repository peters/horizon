//! Text and Enter that arrive in one slow frame.

use egui::{Event, Key, Modifiers};
use horizon_conversation::PROMPT_SUBMIT_ENTER_DELAY;
use horizon_core::PanelKind;

use super::super::stop_recovery::TestClock;
use super::super::{
    IDLE_CLAUDE_TRANSCRIPT, WORKING_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, frame, key_press,
    take_writes, wait_for_doc,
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

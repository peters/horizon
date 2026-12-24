//! The buttons and keys of a multi-select question card, down to the bytes
//! that the terminal gets. Enter on an option row of Claude Code ticks that
//! option, so **Submit** goes to the `Submit` row of the terminal first.

use std::time::Duration;

use egui::{Event, Key, Modifiers};
use horizon_conversation::QuestionFocus;
use horizon_core::{PanelId, PanelKind};

use super::super::HorizonApp;
use super::stop_recovery::{TestClock, feed_screen};
use super::{
    QUESTION_MULTI_FIXTURE, add_capturing_panel, app_with_flag, click_at, find_text_rect, frame, key_press,
    take_writes, wait_for_conversation, wait_for_doc,
};

/// The card after `Tab`: the cursor is on the `Submit` row.
fn show_submit_row(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) {
    let screen = QUESTION_MULTI_FIXTURE
        .replacen("❯ 3. ", "  3. ", 1)
        .replacen("     Submit", "❯    Submit", 1);
    let ansi = format!("\x1b[2J\x1b[H{}", screen.replace('\n', "\r\n"));
    feed_screen(app, panel_id, ansi.as_bytes());
    let _ = wait_for_conversation(ctx, app, panel_id, "cursor on Submit", |conv| {
        horizon_core::active_question(conv.current().as_deref())
            .is_some_and(|question| question.focus == QuestionFocus::Submit)
    });
}

#[test]
fn submit_of_a_multi_select_card_sends_enter_only_on_the_submit_row() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let ansi = QUESTION_MULTI_FIXTURE.replace('\n', "\r\n");
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        ansi.as_bytes(),
        [40.0, 40.0],
        [760.0, 680.0],
    );
    let out = wait_for_doc(&ctx, &mut app, panel_id);

    let _ = frame(
        &ctx,
        &mut app,
        vec![key_press(Key::Space, Modifiers::NONE), Event::Text(" ".to_owned())],
    );
    assert_eq!(
        take_writes(&writes),
        vec![b" ".to_vec()],
        "Space ticks the marked option"
    );

    let skip = find_text_rect(&out, "Skip").expect("Skip button");
    let _ = click_at(&ctx, &mut app, skip.center());
    assert_eq!(take_writes(&writes), vec![b"\x1b".to_vec()]);

    // The card stays open, so another answer waits (CONV-250).
    let _ = clock.advance(Duration::from_millis(1_100));
    let _ = frame(&ctx, &mut app, Vec::new());
    let submit = find_text_rect(&out, "Submit").expect("Submit button");
    let _ = click_at(&ctx, &mut app, submit.center());
    assert_eq!(
        take_writes(&writes),
        vec![b"\t".to_vec()],
        "Enter now would tick an option"
    );

    let due = clock.advance(Duration::from_millis(100));
    app.poll_delayed_composer_writes_at(&ctx, due);
    let _ = click_at(&ctx, &mut app, submit.center());
    assert!(
        take_writes(&writes).is_empty(),
        "no key while the terminal still shows the cursor on an option"
    );

    show_submit_row(&ctx, &mut app, panel_id);
    let due = clock.advance(Duration::from_millis(100));
    app.poll_delayed_composer_writes_at(&ctx, due);
    assert_eq!(take_writes(&writes), vec![b"\r".to_vec()]);
}

//! A question form with more choices than the panel of the program can show:
//! the card has the visible choices, says that more exist, and has a way to
//! the terminal.

use egui::{Event, Key, Modifiers};
use horizon_core::{PanelKind, PanelView};

use super::{
    add_capturing_panel, app_with_flag, click_at, find_text_rect, frame, key_press, take_writes, wait_for_doc,
};

const SHORTENED: &str = concat!(
    "● I need one choice.\n",
    "\n",
    "────────────────────────────────────────────────────────────\n",
    "  Ask · Badge color\n",
    "\n",
    "  Which color should it have?\n",
    "  ❯ 1. Green\n",
    "       Use a green badge.\n",
    "    2. Blue\n",
    "       Use a blue badge.\n",
    "  ↓ 3. Red\n",
    "       Use a red badge.\n",
    "  +2 more options\n",
    "  ↑/↓ to navigate · enter to select · esc to cancel",
);
const MORE_CHOICES: &str = "More choices are in Terminal view.";

#[test]
fn a_shortened_question_sends_only_visible_digits_and_opens_the_terminal() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let ansi = SHORTENED.replace('\n', "\r\n");
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        ansi.as_bytes(),
        [40.0, 40.0],
        [760.0, 680.0],
    );
    let out = wait_for_doc(&ctx, &mut app, panel_id);
    for text in ["Green", "Blue", "Red", MORE_CHOICES] {
        assert!(find_text_rect(&out, text).is_some(), "{text} is on the card");
    }

    for (key, digit) in [(Key::Num4, "4"), (Key::Num5, "5")] {
        let _ = frame(
            &ctx,
            &mut app,
            vec![key_press(key, Modifiers::NONE), Event::Text(digit.to_owned())],
        );
    }
    assert!(
        take_writes(&writes).is_empty(),
        "the choices 4 and 5 are not on the screen"
    );

    let open = find_text_rect(&out, "Open terminal view").expect("the way to the other choices");
    let _ = click_at(&ctx, &mut app, open.center());
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.board.panel(panel_id).expect("panel").effective_view(true),
        PanelView::Terminal
    );
    assert!(take_writes(&writes).is_empty(), "the button sends no key");
}

#[test]
fn a_visible_choice_of_a_shortened_question_sends_its_digit() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let ansi = SHORTENED.replace('\n', "\r\n");
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        ansi.as_bytes(),
        [40.0, 40.0],
        [760.0, 680.0],
    );
    let out = wait_for_doc(&ctx, &mut app, panel_id);
    let choice = find_text_rect(&out, "Red").expect("the third choice");
    let _ = click_at(&ctx, &mut app, choice.center());
    assert_eq!(take_writes(&writes), vec![b"3".to_vec()]);
}

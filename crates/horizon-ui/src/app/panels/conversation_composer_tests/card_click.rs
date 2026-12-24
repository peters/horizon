//! A click on a card beside its field leaves the keyboard in the field (CONV-253).

use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2, vec2};
use horizon_core::{ConversationFallback, PanelId, PanelKind, PanelView};

use super::background_shell::synced_away_claude_panel;
use super::mirrored_question::{FIRST_OF_TWO, last_result, open_card, press_one};
use super::permission_card::CLAUDE_CMD_PERMISSION;
use super::refused_delivery::whole_screen;
use super::stop_recovery::feed_screen;
use super::{
    CapturedWrites, HorizonApp, IDLE_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, click_at, find_text_rect,
    frame, key_press, key_release, take_writes, wait_for_doc,
};

const QUESTION: &str = "Which storage backend";
const TRANSCRIPT: &str = "I have two short questions";

type Opened = (tempfile::TempDir, egui::Context, HorizonApp, PanelId, CapturedWrites);
type PlaceIn = fn(egui::Rect) -> Pos2;

/// A panel whose field has the keyboard.
fn open(screen: &[u8]) -> Opened {
    let (tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let (id, writes) = add_capturing_panel(&mut app, PanelKind::Claude, screen, [40.0, 40.0], [820.0, 640.0]);
    let _ = wait_for_doc(&ctx, &mut app, id);
    app.sync_composer_focus_for_view(&ctx, id, PanelView::Conversation);
    for _ in 0..3 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    assert!(has_keyboard(&ctx, &app, id));
    let _ = take_writes(&writes);
    (tmp, ctx, app, id, writes)
}

fn has_keyboard(ctx: &egui::Context, app: &HorizonApp, id: PanelId) -> bool {
    app.panel_render_caches.conversation_composers[&id].has_focus(ctx)
}

/// The place of a painted text.
fn place(ctx: &egui::Context, app: &mut HorizonApp, text: &str) -> egui::Rect {
    let out = frame(ctx, app, Vec::new());
    find_text_rect(&out, text).unwrap_or_else(|| panic!("{text} is painted"))
}

/// Click and let the next frame give the keyboard to its new owner.
fn click(ctx: &egui::Context, app: &mut HorizonApp, pos: Pos2) {
    let _ = click_at(ctx, app, pos);
    let _ = frame(ctx, app, Vec::new());
}

fn press_digit(ctx: &egui::Context, app: &mut HorizonApp) {
    let press = vec![key_press(Key::Num1, Modifiers::NONE), Event::Text("1".into())];
    let _ = frame(ctx, app, press);
    let _ = frame(ctx, app, vec![key_release(Key::Num1, Modifiers::NONE)]);
}

/// Click each place of the card in a new panel. The next digit must answer the card.
fn assert_a_digit_answers_after_a_click(screen: &[u8], places: &[(&str, PlaceIn)]) {
    for (text, at) in places {
        let (_tmp, ctx, mut app, id, writes) = open(screen);
        let pos = at(place(&ctx, &mut app, text));
        click(&ctx, &mut app, pos);
        assert!(has_keyboard(&ctx, &app, id), "{text}: the field keeps the keyboard");
        assert!(take_writes(&writes).is_empty(), "{text}: the click answers nothing");
        press_digit(&ctx, &mut app);
        assert_eq!(take_writes(&writes), vec![b"1".to_vec()], "{text}");
        assert!(has_keyboard(&ctx, &app, id), "{text}: the digit came from the card");
    }
}

fn empty_space_beside(text: egui::Rect) -> Pos2 {
    pos2(text.left() - 8.0, text.center().y)
}

#[test]
fn a_digit_answers_the_question_after_a_click_on_its_text() {
    let screen = whole_screen(FIRST_OF_TWO.0);
    assert_a_digit_answers_after_a_click(
        &screen,
        &[
            ("Storage", |text| text.center()),
            (QUESTION, |text| text.center()),
            (QUESTION, empty_space_beside),
        ],
    );
}

#[test]
fn a_digit_answers_the_permission_after_a_click_on_its_text() {
    assert_a_digit_answers_after_a_click(
        CLAUDE_CMD_PERMISSION,
        &[
            ("rm -rf build_dir", |text| text.center()),
            ("rm -rf build_dir", empty_space_beside),
        ],
    );
}

#[test]
fn sync_a_digit_answers_the_mirrored_question_after_a_click_on_its_text() {
    let mut pair = synced_away_claude_panel();
    open_card(&mut pair, FIRST_OF_TWO);
    let question = place(&pair.away_ctx, &mut pair.away_app, QUESTION);
    click(&pair.away_ctx, &mut pair.away_app, question.center());
    assert!(has_keyboard(&pair.away_ctx, &pair.away_app, pair.away_panel_id));
    press_one(&mut pair);
    assert_eq!(last_result(&mut pair).0, "Delivered");
}

#[test]
fn a_docked_draft_keeps_the_keyboard_after_a_click_beside_its_text() {
    let (_tmp, ctx, mut app, id, writes) = open(IDLE_CLAUDE_TRANSCRIPT);
    let _ = frame(&ctx, &mut app, vec![Event::Text("tide".into())]);
    feed_screen(&app, id, b"\x1b[?1049h\x1b[2J\x1b[Hfull-screen chart\r\n");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let full_screen = Some(ConversationFallback::AlternateScreen);
    while app.board.panel(id).expect("panel").conversation().fallback_reason() != full_screen {
        assert!(std::time::Instant::now() < until, "waiting for the fallback");
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    let _ = frame(&ctx, &mut app, Vec::new());
    let beside = empty_space_beside(place(&ctx, &mut app, "tide"));
    click(&ctx, &mut app, beside);
    assert!(has_keyboard(&ctx, &app, id));
    let _ = frame(&ctx, &mut app, vec![Event::Text("s".into())]);
    assert!(take_writes(&writes).is_empty(), "the draft gets the letter");
}

#[test]
fn a_click_outside_the_card_takes_the_keyboard_from_the_field() {
    let (_tmp, ctx, mut app, id, _writes) = open(&whole_screen(FIRST_OF_TWO.0));
    let transcript = place(&ctx, &mut app, TRANSCRIPT);
    click(&ctx, &mut app, transcript.center());
    assert!(
        !has_keyboard(&ctx, &app, id),
        "the transcript is not a part of the card"
    );

    let (_tmp, ctx, mut app, id, _writes) = open(&whole_screen(FIRST_OF_TWO.0));
    let tab = place(&ctx, &mut app, "Terminal");
    click(&ctx, &mut app, tab.center());
    assert!(
        !has_keyboard(&ctx, &app, id),
        "the Terminal tab gives the keyboard to the terminal"
    );
}

#[test]
fn a_text_selection_that_ends_on_the_card_stays() {
    let (_tmp, ctx, mut app, _id, writes) = open(&whole_screen(FIRST_OF_TWO.0));
    let from = place(&ctx, &mut app, TRANSCRIPT).left_center() + vec2(4.0, 0.0);
    let to = place(&ctx, &mut app, QUESTION).center();
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(from), button(from, true)]);
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(from + vec2(60.0, 0.0))]);
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(to)]);
    let _ = frame(&ctx, &mut app, vec![button(to, false)]);
    let _ = frame(&ctx, &mut app, Vec::new());
    let selection = ctx.plugin::<egui::text_selection::LabelSelectionState>();
    assert!(selection.lock().has_selection());
    assert!(take_writes(&writes).is_empty());
}

#[test]
fn the_field_does_not_take_the_keyboard_after_ctrl_escape_or_from_find() {
    let (_tmp, ctx, mut app, id, _writes) = open(&whole_screen(FIRST_OF_TWO.0));
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::CTRL)]);
    for _ in 0..3 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    assert!(!has_keyboard(&ctx, &app, id));

    let (_tmp, ctx, mut app, id, _writes) = open(&whole_screen(FIRST_OF_TWO.0));
    let command = Modifiers::CTRL | Modifiers::COMMAND;
    let _ = frame(&ctx, &mut app, vec![key_press(Key::F, command)]);
    for _ in 0..3 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    assert!(app.panel_render_caches.conversation_finds[&id].field_has_focus(&ctx, id));
    let transcript = place(&ctx, &mut app, TRANSCRIPT);
    click(&ctx, &mut app, transcript.center());
    assert!(!has_keyboard(&ctx, &app, id));
}

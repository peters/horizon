//! The keyboard after Conversation view comes back from a fallback (CONV-251).

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};
use horizon_core::{ConversationFallback, PanelId, PanelKind, PanelView, active_question};

use super::background_shell::synced_away_claude_panel;
use super::mirrored_question::{FIRST_OF_TWO, is_asked, last_result, press_one};
use super::refused_delivery::{run_until, sent_inputs, slow_link, whole_screen};
use super::{
    CapturedWrites, HorizonApp, IDLE_CLAUDE_TRANSCRIPT, VIEWPORT, add_capturing_panel, app_with_flag, frame, key_press,
    key_release, raw_input, run_app_frame_with_input, take_writes, wait_for_doc,
};

const FULL_SCREEN_PROGRAM: &[u8] = b"\x1b[?1049h\x1b[2J\x1b[Hfull-screen tide chart\r\n";
const LEAVE_FULL_SCREEN: &[u8] = b"\x1b[?1049l";
/// The program of the panel shows no form of a conversation.
const PLAIN_PROGRAM: &[u8] = b"\x1b[2J\x1b[3J\x1b[Hplain tide chart\r\n";

fn feed(app: &HorizonApp, panel_id: PanelId, bytes: &[u8]) {
    let terminal = app.board.panel(panel_id).and_then(|panel| panel.terminal());
    terminal.expect("terminal panel").feed_static_bytes(bytes);
}

fn has_keyboard(ctx: &egui::Context, app: &HorizonApp, panel_id: PanelId) -> bool {
    app.panel_render_caches.conversation_composers[&panel_id].has_focus(ctx)
}

fn fallback(app: &HorizonApp, panel_id: PanelId) -> Option<ConversationFallback> {
    app.board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .fallback_reason()
}

fn question_is_open(app: &HorizonApp, panel_id: PanelId) -> bool {
    let panel = app.board.panel(panel_id).expect("panel");
    active_question(panel.conversation().current().as_deref()).is_some()
}

/// One full press, so the next one is not a key repeat.
fn digit_one() -> Vec<Event> {
    vec![
        key_press(Key::Num1, Modifiers::NONE),
        Event::Text("1".into()),
        key_release(Key::Num1, Modifiers::NONE),
    ]
}

/// Paint until the reader reports `reason`, or a document for `None`.
fn paint_until(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, reason: Option<ConversationFallback>) {
    let until = Instant::now() + Duration::from_secs(30);
    while fallback(app, panel_id) != reason {
        assert!(Instant::now() < until, "waiting for {reason:?}");
        let _ = frame(ctx, app, Vec::new());
        std::thread::yield_now();
    }
}

/// A local Claude panel whose terminal has the keyboard, because `program` gives `reason` for a fallback.
fn panel_in_a_fallback(
    program: &[u8],
    reason: ConversationFallback,
) -> (tempfile::TempDir, egui::Context, HorizonApp, PanelId, CapturedWrites) {
    let (tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [820.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    feed(&app, panel_id, program);
    paint_until(&ctx, &mut app, panel_id, Some(reason));
    for _ in 0..2 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    assert!(!has_keyboard(&ctx, &app, panel_id));
    let _ = take_writes(&writes);
    (tmp, ctx, app, panel_id, writes)
}

#[test]
fn sync_digit_answers_the_question_after_a_new_connection_without_a_click() {
    let mut pair = synced_away_claude_panel();
    pair.away_app.board.focus(pair.away_panel_id);
    let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    assert!(has_keyboard(&pair.away_ctx, &pair.away_app, pair.away_panel_id));

    slow_link(&mut pair);
    let (screen, choice) = FIRST_OF_TWO;
    pair.show_at_home(&whole_screen(screen), choice);
    run_until(&mut pair, "the question on the away device", |pair| {
        is_asked(pair, choice)
    });
    for _ in 0..3 {
        let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    }
    press_one(&mut pair);
    assert_eq!(sent_inputs(&pair), 1);
    assert_eq!(last_result(&mut pair), ("Delivered".into(), String::new()));
}

#[test]
fn the_field_has_the_keyboard_again_when_the_conversation_comes_back() {
    let (_tmp, ctx, mut app, panel_id, writes) =
        panel_in_a_fallback(FULL_SCREEN_PROGRAM, ConversationFallback::AlternateScreen);
    feed(&app, panel_id, LEAVE_FULL_SCREEN);
    paint_until(&ctx, &mut app, panel_id, None);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(has_keyboard(&ctx, &app, panel_id));

    // An arrow does not reach the terminal that nobody sees.
    let _ = take_writes(&writes);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::ArrowLeft, Modifiers::NONE)]);
    assert!(take_writes(&writes).is_empty());
}

/// The person types for a program that has no conversation. Its next screen is a question. The view comes back in the
/// frame that paints the card, but after a full-screen program it comes back earlier, with the older document.
#[test]
fn a_key_for_the_terminal_does_not_answer_the_card_that_replaces_it() {
    let (_tmp, ctx, mut app, panel_id, writes) =
        panel_in_a_fallback(PLAIN_PROGRAM, ConversationFallback::NoConversationForm);
    let _ = frame(&ctx, &mut app, digit_one());
    assert_eq!(take_writes(&writes), [b"1".to_vec()], "the program has the keyboard");

    feed(&app, panel_id, &whole_screen(FIRST_OF_TWO.0));
    let until = Instant::now() + Duration::from_secs(30);
    while fallback(&app, panel_id).is_some() {
        assert!(Instant::now() < until, "waiting for the question card");
        let _ = take_writes(&writes);
        let _ = frame(&ctx, &mut app, digit_one());
    }
    assert!(
        question_is_open(&app, panel_id),
        "the last key arrived in the first frame of the card"
    );
    assert!(take_writes(&writes).is_empty());

    for _ in 0..2 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    let _ = frame(&ctx, &mut app, digit_one());
    assert_eq!(take_writes(&writes), [b"1".to_vec()], "the card has the keyboard");
}

/// A connection often comes back while the person uses another window.
#[test]
fn the_field_gets_the_keyboard_when_the_person_returns_to_the_window() {
    let (_tmp, ctx, mut app, panel_id, writes) =
        panel_in_a_fallback(FULL_SCREEN_PROGRAM, ConversationFallback::AlternateScreen);
    feed(&app, panel_id, LEAVE_FULL_SCREEN);
    feed(&app, panel_id, &whole_screen(FIRST_OF_TWO.0));
    let until = Instant::now() + Duration::from_secs(30);
    let mut frames_of_the_card = 0;
    while frames_of_the_card < 3 {
        assert!(Instant::now() < until, "waiting for the question card");
        let mut input = raw_input(VIEWPORT, None);
        input.focused = false;
        input.viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(false);
        let _ = run_app_frame_with_input(&ctx, &mut app, input);
        frames_of_the_card += usize::from(question_is_open(&app, panel_id));
    }
    assert!(!has_keyboard(&ctx, &app, panel_id), "the window is in the background");

    let _ = take_writes(&writes);
    for _ in 0..2 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    let _ = frame(&ctx, &mut app, digit_one());
    assert_eq!(
        take_writes(&writes).last(),
        Some(&b"1".to_vec()),
        "the card has the keyboard"
    );
    assert!(has_keyboard(&ctx, &app, panel_id));
}

#[test]
fn the_terminal_view_keeps_the_keyboard_that_the_person_gave_to_it() {
    let (_tmp, ctx, mut app, panel_id, _writes) =
        panel_in_a_fallback(FULL_SCREEN_PROGRAM, ConversationFallback::AlternateScreen);
    app.set_panel_conversation_view(&ctx, panel_id, PanelView::Terminal);
    feed(&app, panel_id, LEAVE_FULL_SCREEN);
    for _ in 0..20 {
        let _ = frame(&ctx, &mut app, Vec::new());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!has_keyboard(&ctx, &app, panel_id));
}

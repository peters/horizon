//! The empty Conversation page of a new agent (CONV-343).

use egui::{Event, FullOutput, Key, Modifiers, Rect};
use horizon_core::{ConversationFallback, PanelId, PanelKind};

use super::{
    HorizonApp, IDLE_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, collect_texts, find_text_rect, frame,
    key_press, take_writes, wait_for_conversation, wait_for_doc,
};

const RULE: &str = "────────────────────────────────────────";
const TITLE: &str = "No messages";

fn claude(notice: &str, field: &str) -> String {
    format!(
        "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H  Claude Code v2.1.358\r\n{notice}\r\n{RULE}\r\n❯\u{a0}{field}\r\n{RULE}\r\n  ⏵⏵ auto mode on\r\n"
    )
}

fn feed(app: &HorizonApp, id: PanelId, screen: &str) {
    let terminal = app.board.panel(id).and_then(|panel| panel.terminal());
    terminal.expect("terminal").feed_static_bytes(screen.as_bytes());
}

fn has(output: &FullOutput, text: &str) -> bool {
    find_text_rect(output, text).is_some()
}

/// The accent segment sits directly above the word of the shown tab.
fn selected(output: &FullOutput, name: &str) -> bool {
    let tab: Rect = collect_texts(output)
        .iter()
        .find(|(text, _)| text == name)
        .expect("tab")
        .1;
    output.shapes.iter().any(|item| {
        matches!(&item.shape, egui::Shape::Rect(shape) if (shape.rect.height() - 2.0).abs() < 0.1
            && (shape.rect.center().x - tab.center().x).abs() < 3.0
            && (0.0..20.0).contains(&(tab.top() - shape.rect.top())))
    })
}

#[test]
fn a_new_agent_opens_in_conversation_and_takes_its_first_message() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let start = claude("", "");
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        start.as_bytes(),
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let output = wait_for_doc(&ctx, &mut app, id);
    assert!(selected(&output, "Conversation"));
    let title = find_text_rect(&output, TITLE).expect("title");
    let hint = find_text_rect(&output, "Send a message to Claude.").expect("hint");
    assert!(title.bottom() <= hint.top() && (title.center().x - hint.center().x).abs() < 2.0);
    assert!(!has(&output, "No conversation yet") && !has(&output, "Start of conversation"));

    let _ = frame(&ctx, &mut app, vec![Event::Text("Check the tide".to_owned())]);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(take_writes(&writes), [b"\x1b[200~Check the tide\x1b[201~".to_vec()]);

    // The program shows the text in its field before it takes the message.
    feed(&app, id, &claude("", "Check the tide"));
    let sending = wait_for_conversation(&ctx, &mut app, id, "the text in the field", |conversation| {
        conversation.input_field().is_non_empty()
    });
    assert!(selected(&sending, "Conversation"));

    feed(&app, id, "\x1b[2J\x1b[3J\x1b[H");
    app.board
        .panel(id)
        .and_then(|panel| panel.terminal())
        .expect("terminal")
        .feed_static_bytes(IDLE_CLAUDE_TRANSCRIPT);
    let talk = wait_for_conversation(&ctx, &mut app, id, "the first turn", |conversation| {
        conversation.current().is_some_and(|doc| !doc.blocks.is_empty())
    });
    assert!(selected(&talk, "Conversation") && !has(&talk, TITLE));
}

#[test]
fn a_sign_in_shows_the_terminal() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let screen = claude("  Not logged in. Log in with /login", "");
    let (id, _writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        screen.as_bytes(),
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let output = wait_for_conversation(&ctx, &mut app, id, "the terminal", |conversation| {
        conversation.fallback_reason() == Some(ConversationFallback::NoConversationForm)
    });
    assert!(selected(&output, "Terminal") && !has(&output, TITLE));
}

#[test]
fn the_page_stays_inside_a_small_panel() {
    for size in [[320.0, 220.0], [320.0, 560.0], [1100.0, 260.0], [240.0, 160.0]] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let start = claude("", "");
        let (id, _writes) = add_capturing_panel(&mut app, PanelKind::Claude, start.as_bytes(), [40.0, 40.0], size);
        let output = wait_for_doc(&ctx, &mut app, id);
        let panel = app.panel_screen_rects[&id];
        for text in [TITLE, "Send a message to Claude."] {
            if let Some(rect) = find_text_rect(&output, text) {
                assert!(panel.contains_rect(rect), "{text} at {rect:?} in {size:?}");
            }
        }
    }
}

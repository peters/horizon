//! Up and Down between the rows of the draft and the prompt history.

use egui::{Event, ImeEvent, Key, Modifiers, Pos2, RawInput, Rect, vec2};
use horizon_conversation::ComposerAction;

use super::{ComposerOutput, ComposerProps, ComposerWidgetState, key_event, key_release, run_frame, sample_attachment};
use crate::conversation_composer::composer_text_edit_id;

const PANEL: &str = "history_steps";
const CTRL: Modifiers = Modifiers {
    alt: false,
    ctrl: true,
    shift: false,
    mac_cmd: false,
    command: true,
};

struct Field {
    ctx: egui::Context,
    state: ComposerWidgetState,
    width: f32,
}

impl Field {
    /// A focused field, with one message in the history for each of `sent`.
    fn new(width: f32, sent: &[&str]) -> Self {
        let mut field = Self {
            ctx: egui::Context::default(),
            state: ComposerWidgetState::new(),
            width,
        };
        let _ = field.send(vec![]);
        let _ = field.send(vec![]);
        for message in sent {
            field.type_text(message);
            let out = field.press(Key::Enter, Modifiers::NONE);
            assert!(matches!(out.actions[..], [ComposerAction::Submit { .. }]));
        }
        field
    }

    fn send(&mut self, events: Vec<Event>) -> ComposerOutput {
        let input = RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.width, 420.0))),
            ..RawInput::default()
        };
        run_frame(&self.ctx, input, &mut self.state, &ComposerProps::new(PANEL))
    }

    fn press(&mut self, key: Key, modifiers: Modifiers) -> ComposerOutput {
        self.send(vec![key_event(key, modifiers), key_release(key, modifiers)])
    }

    fn type_text(&mut self, text: &str) {
        let _ = self.send(vec![Event::Text(text.to_owned())]);
    }

    fn text(&self) -> &str {
        &self.state.draft.text
    }

    fn caret(&self) -> usize {
        egui::TextEdit::load_state(&self.ctx, composer_text_edit_id(PANEL))
            .and_then(|state| state.cursor.char_range())
            .expect("caret")
            .primary
            .index
            .0
    }
}

#[test]
fn up_and_down_move_the_caret_inside_a_draft_that_wraps() {
    let paragraph = "tide chart ".repeat(30);
    for width in [300.0, 720.0] {
        let mut field = Field::new(width, &["first"]);
        field.type_text(&paragraph);
        let _ = field.press(Key::Home, CTRL);
        let _ = field.press(Key::ArrowDown, Modifiers::NONE);
        let second_row = field.caret();
        assert!(
            second_row > 0 && second_row < paragraph.len() / 2,
            "the draft must have three rows"
        );
        let _ = field.press(Key::End, CTRL);
        let end = field.caret();
        assert_eq!(end, paragraph.len());

        let up = field.press(Key::ArrowUp, Modifiers::NONE);
        assert_eq!(field.text(), paragraph, "Up must stay in the draft");
        assert_eq!(up.actions, []);
        let middle = field.caret();
        assert!(
            middle > 0 && middle < end,
            "Up must move the caret one row: {middle} of {end}"
        );

        let _ = field.press(Key::ArrowDown, Modifiers::NONE);
        assert_eq!(field.text(), paragraph);
        assert!(field.caret() > middle, "Down must move the caret one row");
    }
}

#[test]
fn down_moves_the_caret_inside_a_recalled_message_that_wraps() {
    let paragraph = "tide chart ".repeat(30).trim_end().to_owned();
    let mut field = Field::new(720.0, &[&paragraph]);
    let _ = field.press(Key::ArrowUp, Modifiers::NONE);
    let _ = field.send(vec![]);
    assert_eq!(field.text(), paragraph);
    let _ = field.press(Key::Home, CTRL);
    assert_eq!(field.caret(), 0);
    let _ = field.press(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(field.text(), paragraph, "Down must stay in the message");
    assert!(field.caret() > 0);
}

#[test]
fn down_gives_the_wrapped_draft_back_with_its_caret_and_files() {
    let paragraph = "tide chart ".repeat(30);
    let mut field = Field::new(300.0, &["first"]);
    field.type_text(&paragraph);
    field.state.draft.attachments.push(sample_attachment("chart.png"));
    let _ = field.press(Key::Home, CTRL);
    for _ in 0..5 {
        let _ = field.press(Key::ArrowRight, Modifiers::NONE);
    }
    let _ = field.press(Key::ArrowUp, Modifiers::NONE);
    assert_eq!(field.text(), "first", "Up on the first row opens the history");
    let out = field.press(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(field.text(), paragraph);
    assert_eq!(field.caret(), 5);
    assert_eq!(field.state.draft.attachments.len(), 1);
    assert!(out.has_focus);
}

#[test]
fn a_draft_stays_reachable_after_an_edit_or_a_send_of_the_recalled_message() {
    let mut field = Field::new(720.0, &["first"]);
    field.type_text("my draft");
    let _ = field.press(Key::ArrowUp, Modifiers::NONE);
    assert_eq!(field.text(), "first");
    field.type_text("x");
    let _ = field.press(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(field.text(), "firstx", "an edited message is a draft of its own");
    let _ = field.press(Key::ArrowUp, Modifiers::NONE);
    assert_eq!(field.text(), "my draft");
    let _ = field.press(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(field.text(), "firstx");

    let mut field = Field::new(720.0, &["first"]);
    field.type_text("my draft");
    let _ = field.press(Key::ArrowUp, Modifiers::NONE);
    let out = field.press(Key::Enter, Modifiers::NONE);
    assert!(matches!(&out.actions[..], [ComposerAction::Submit { text, .. }] if text == "first"));
    let _ = field.press(Key::ArrowUp, Modifiers::NONE);
    assert_eq!(field.text(), "first");
    let _ = field.press(Key::ArrowUp, Modifiers::NONE);
    assert_eq!(field.text(), "my draft");
}

#[test]
fn an_arrow_key_of_a_composition_does_not_open_the_history() {
    let mut field = Field::new(720.0, &["first"]);
    let _ = field.send(vec![Event::Ime(ImeEvent::Preedit {
        text: "ti".to_owned(),
        active_range_chars: None,
    })]);
    let _ = field.press(Key::ArrowUp, Modifiers::NONE);
    assert_ne!(field.text(), "first");
}

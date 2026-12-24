//! The order of Enter and the edits that arrive in the same frame.
//!
//! The composer handles Enter before the editor applies the text of the frame.
//! A slow frame can hold `text, Enter` or `text, Shift+Enter, text`. Without a
//! rule, Enter would act on the draft before that text. So a frame keeps an
//! edit or one Enter, and the keys after it wait for the next frame.
//!
//! An empty draft has shortcut keys too: the option keys of a card, Space for a
//! suggestion, the arrow keys. After text these keys belong to that text, so
//! they also wait until the draft holds it.

use egui::{Event, ImeEvent, Key, Modifiers};
use horizon_conversation::{PermissionPrompt, Question};

use super::ComposerWidgetState;
use super::prompt_card::permission_option_for_key;

/// Enter state that lasts longer than one frame.
#[derive(Clone, Debug)]
pub(crate) struct EnterOrder {
    /// Repeats of a withheld Enter cannot make a send deliberate.
    pub(crate) wait_for_release: bool,
    /// Keys that the person pressed after the edit or the Enter of the last frame.
    later: Vec<Event>,
    /// Pass that these keys waited in.
    pass: u64,
}

fn is_keyboard_event(event: &Event) -> bool {
    matches!(
        event,
        Event::Key { .. }
            | Event::Text(_)
            | Event::Paste(_)
            | Event::PasteImage(_)
            | Event::Ime(_)
            | Event::Copy
            | Event::Cut
    )
}

fn changes_text(event: &Event) -> bool {
    matches!(
        event,
        Event::Text(_)
            | Event::Paste(_)
            | Event::PasteImage(_)
            | Event::Cut
            | Event::Key {
                key: Key::Backspace | Key::Delete,
                pressed: true,
                ..
            }
    )
}

/// First event that must wait: an Enter after an edit, or an edit after an Enter.
fn first_later_event(events: &[Event]) -> Option<usize> {
    let mut edited = false;
    let mut entered = false;
    events.iter().position(|event| {
        if let Event::Key {
            key: Key::Enter,
            pressed: true,
            modifiers,
            ..
        } = event
        {
            let waits = edited;
            entered = true;
            edited |= modifiers.shift;
            waits
        } else {
            let edit = changes_text(event);
            edited |= edit;
            edit && entered
        }
    })
}

/// The open card whose option keys work while the draft is empty.
#[derive(Clone, Copy)]
pub(crate) struct OpenCard<'a> {
    question: Option<&'a Question>,
    permission: Option<&'a PermissionPrompt>,
}

impl<'a> OpenCard<'a> {
    pub(crate) const fn new(question: Option<&'a Question>, permission: Option<&'a PermissionPrompt>) -> Self {
        Self { question, permission }
    }

    /// The message field is in charge, so no key is an option key.
    pub(crate) const NONE: Self = Self::new(None, None);

    pub(crate) const fn is_open(&self) -> bool {
        self.question.is_some() || self.permission.is_some()
    }

    /// The character that this key types when it is an option key of the card.
    fn option_text(self, key: Key, modifiers: Modifiers) -> Option<char> {
        if let Some(prompt) = self.permission {
            return permission_option_for_key(prompt, key, modifiers).map(|(_, text)| text);
        }
        let options = self.question?.options.len();
        let digit = key
            .symbol_or_name()
            .parse::<u8>()
            .ok()
            .filter(|_| modifiers.is_none())?;
        (1..=options.min(9))
            .contains(&usize::from(digit))
            .then_some(char::from(b'0' + digit))
    }
}

/// First key after text that goes into an empty draft.
fn first_key_after_text(events: &[Event], card: OpenCard<'_>) -> Option<usize> {
    let mut option = None;
    let mut edited = false;
    events.iter().position(|event| match event {
        Event::Key {
            key,
            modifiers,
            pressed: true,
            ..
        } => {
            option = card.option_text(*key, *modifiers);
            edited
        }
        Event::Text(text) => {
            let mut chars = text.chars();
            let answers = option
                .take()
                .is_some_and(|ch| chars.next() == Some(ch) && chars.next().is_none());
            edited |= !answers && !text.trim().is_empty();
            false
        }
        Event::Paste(text) => {
            edited |= !text.trim().is_empty();
            false
        }
        _ => false,
    })
}

fn is_plain_enter(event: &Event) -> bool {
    matches!(event, Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if modifiers.is_none())
}

impl EnterOrder {
    pub(crate) const fn new() -> Self {
        Self {
            wait_for_release: false,
            later: Vec::new(),
            pass: 0,
        }
    }

    /// Whether keys still wait although the next pass is over. The panel was not
    /// shown in between, so their Enter is no longer what the person means.
    pub(crate) fn is_late(&self, pass: u64) -> bool {
        !self.later.is_empty() && pass > self.pass + 1
    }

    /// Put the waiting keys in front of the keys of this frame.
    pub(crate) fn resume(&mut self, events: &mut Vec<Event>) {
        events.splice(0..0, self.later.drain(..));
    }

    /// Take the keys that must wait out of this frame. An input method can use
    /// Enter to commit its own text, so its frames stay as they are.
    pub(crate) fn split(&mut self, events: &mut Vec<Event>, pass: u64) -> bool {
        if events.iter().any(|event| matches!(event, Event::Ime(_))) {
            return false;
        }
        let Some(first) = first_later_event(events) else {
            return false;
        };
        self.hold_from(first, events, pass);
        true
    }

    /// Take the keys after the first text of an empty draft out of this frame.
    pub(crate) fn split_after_text(&mut self, events: &mut Vec<Event>, pass: u64, card: OpenCard<'_>) -> bool {
        if events.iter().any(|event| matches!(event, Event::Ime(_))) {
            return false;
        }
        let Some(first) = first_key_after_text(events, card) else {
            return false;
        };
        self.hold_from(first, events, pass);
        true
    }

    /// Remove a waiting Enter that the person pressed before the field had the keyboard.
    pub(crate) fn drop_waiting_enter(&mut self) -> bool {
        let count = self.later.len();
        self.later.retain(|event| !is_plain_enter(event));
        self.later.len() != count
    }

    fn hold_from(&mut self, first: usize, events: &mut Vec<Event>, pass: u64) {
        let (mut later, rest): (Vec<_>, Vec<_>) = events.split_off(first).into_iter().partition(is_keyboard_event);
        later.append(&mut self.later);
        self.later = later;
        self.pass = pass;
        events.extend(rest);
    }
}

impl ComposerWidgetState {
    /// Some platforms send an empty preedit while no composition is active. The
    /// editor ignores it, so it must not hold Enter back as an edit does.
    pub(crate) fn drop_idle_preedit(&self, events: &mut Vec<Event>) {
        let empty = |event: &Event| matches!(event, Event::Ime(ImeEvent::Preedit { text, .. }) if text.is_empty());
        let idle = !self.ime_composing
            && events
                .iter()
                .all(|event| !matches!(event, Event::Ime(_)) || empty(event));
        if idle {
            events.retain(|event| !empty(event));
        }
    }

    /// The field lost the keyboard before the waiting keys had their frame.
    /// Keep their text in the draft and drop their Enter.
    pub(crate) fn keep_waiting_text(&mut self) {
        let mut text = String::new();
        for event in self.enter.later.drain(..) {
            if let Event::Text(more) | Event::Paste(more) = event {
                text.push_str(&more);
            }
        }
        if text.is_empty() {
            return;
        }
        self.caret_to_end = true;
        if let Err(error) = self.draft.set_text(format!("{}{text}", self.draft.text)) {
            self.set_submit_error(error.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::{ImeEvent, Modifiers};

    use super::*;

    fn enter(modifiers: Modifiers) -> Event {
        Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn text(value: &str) -> Event {
        Event::Text(value.to_owned())
    }

    fn frames(mut events: Vec<Event>) -> Vec<Vec<Event>> {
        let mut order = EnterOrder::new();
        let mut frames = Vec::new();
        for pass in 0..10 {
            order.resume(&mut events);
            let more = order.split(&mut events, pass);
            frames.push(std::mem::take(&mut events));
            if !more {
                break;
            }
        }
        frames
    }

    #[test]
    fn each_frame_has_an_edit_or_one_enter_in_the_order_of_the_keys() {
        let shift = Modifiers::SHIFT;
        let plain = Modifiers::NONE;
        assert_eq!(
            frames(vec![text("a"), enter(shift), text("b"), enter(plain), text("c")]),
            [
                vec![text("a")],
                vec![enter(shift)],
                vec![text("b")],
                vec![enter(plain)],
                vec![text("c")],
            ]
        );
        assert_eq!(
            frames(vec![enter(shift), enter(plain)]),
            [vec![enter(shift)], vec![enter(plain)]]
        );
        let whole = vec![text("a"), text("b"), Event::Copy];
        assert_eq!(frames(whole.clone()), [whole]);
    }

    #[test]
    fn pointer_events_do_not_wait_and_an_input_method_keeps_its_frame() {
        let pointer = Event::PointerMoved(egui::Pos2::ZERO);
        assert_eq!(
            frames(vec![text("a"), enter(Modifiers::NONE), pointer.clone()]),
            [vec![text("a"), pointer], vec![enter(Modifiers::NONE)]]
        );
        let ime = vec![
            text("a"),
            Event::Ime(ImeEvent::Commit("春".to_owned())),
            enter(Modifiers::NONE),
        ];
        assert_eq!(frames(ime.clone()), [ime]);
    }

    #[test]
    fn waiting_keys_become_late_after_the_next_pass_and_keep_only_their_text() {
        let mut composer = ComposerWidgetState::new();
        composer.draft.text = "first".to_owned();
        let mut events = vec![text("x"), enter(Modifiers::NONE), text(" second")];
        assert!(composer.enter.split(&mut events, 7));
        assert!(!composer.enter.is_late(8));
        assert!(composer.enter.is_late(9));
        composer.keep_waiting_text();
        assert_eq!(composer.draft.text, "first second");
        assert!(!composer.enter.is_late(9));
        composer.enter.resume(&mut events);
        assert_eq!(events, [text("x")]);
    }

    fn key(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn after_text(events: &[Event], card: OpenCard<'_>) -> (Vec<Event>, Vec<Event>) {
        let mut order = EnterOrder::new();
        let mut now = events.to_vec();
        let more = order.split_after_text(&mut now, 1, card);
        let mut later = Vec::new();
        order.resume(&mut later);
        assert_eq!(more, !later.is_empty());
        (now, later)
    }

    #[test]
    fn keys_after_the_first_text_of_an_empty_draft_wait() {
        let typed = [
            key(Key::A),
            text("a"),
            key(Key::Space),
            text(" "),
            key(Key::Num1),
            text("1"),
        ];
        let (now, later) = after_text(&typed, OpenCard::NONE);
        assert_eq!((&now[..], &later[..]), typed.split_at(2));

        let space = [key(Key::Space), text(" "), key(Key::ArrowUp)];
        assert_eq!(after_text(&space, OpenCard::NONE), (space.to_vec(), Vec::new()));
    }

    #[test]
    fn an_option_key_of_the_open_card_is_an_answer_and_not_the_first_text() {
        let options = ["Red", "Green"].map(|label| horizon_conversation::QuestionOption {
            label: label.to_owned(),
            description: None,
            selected: false,
        });
        let question = Question {
            title: "Which color?".to_owned(),
            prompt: None,
            options: options.to_vec(),
            multi_select: false,
            tabs: Vec::new(),
            active_tab: None,
            review: Vec::new(),
            allow_free_text: true,
            focus: horizon_conversation::QuestionFocus::Choice,
            cursor: None,
        };
        let card = OpenCard::new(Some(&question), None);
        let answers = [key(Key::Num2), text("2"), key(Key::Num1), text("1")];
        assert_eq!(after_text(&answers, card), (answers.to_vec(), Vec::new()));

        let typed = [key(Key::Num7), text("7"), key(Key::Num1), text("1")];
        let (now, later) = after_text(&typed, card);
        assert_eq!((&now[..], &later[..]), typed.split_at(2));
    }

    #[test]
    fn an_empty_preedit_that_ends_a_composition_stays() {
        let preedit = |value: &str| {
            Event::Ime(ImeEvent::Preedit {
                text: value.to_owned(),
                active_range_chars: None,
            })
        };
        let mut state = ComposerWidgetState::new();
        let dropped = |state: &ComposerWidgetState, mut events: Vec<Event>| {
            state.drop_idle_preedit(&mut events);
            events
        };
        let idle = vec![preedit(""), enter(Modifiers::NONE)];
        assert_eq!(dropped(&state, idle.clone()), [enter(Modifiers::NONE)]);
        let ends = vec![
            preedit("ti"),
            preedit(""),
            Event::Ime(ImeEvent::Commit("春".to_owned())),
        ];
        assert_eq!(dropped(&state, ends.clone()), ends);
        state.ime_composing = true;
        assert_eq!(dropped(&state, idle.clone()), idle);
    }
}

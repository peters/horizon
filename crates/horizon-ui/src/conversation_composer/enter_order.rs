//! The order of Enter and the edits that arrive in the same frame.
//!
//! The composer handles Enter before the editor applies the text of the frame.
//! A slow frame can hold `text, Enter` or `text, Shift+Enter, text`. Without a
//! rule, Enter would act on the draft before that text. So a frame keeps an
//! edit or one Enter, and the keys after it wait for the next frame.

use egui::{Event, Key};

use super::ComposerWidgetState;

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
        let (later, rest) = events.split_off(first).into_iter().partition(is_keyboard_event);
        self.later = later;
        self.pass = pass;
        events.extend(rest);
        true
    }
}

impl ComposerWidgetState {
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
}

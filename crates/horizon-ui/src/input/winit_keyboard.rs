use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use egui::{Event, Key, Modifiers, RawInput};
use winit::event::KeyEvent;
use winit::keyboard::{Key as WinitKey, KeyCode, KeyLocation, NamedKey, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

use super::functional_key::KittyFunctionalKey;
use super::keyboard::ExtraModifiers;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TerminalInputEvent {
    pub(crate) event: Event,
    pub(crate) key_without_modifiers_text: Option<String>,
    pub(crate) observed_key: Option<FrameKeyEvent>,
}

impl TerminalInputEvent {
    fn new(event: Event, observed_key: Option<FrameKeyEvent>) -> Self {
        let key_without_modifiers_text = observed_key
            .as_ref()
            .and_then(|frame_key| frame_key.key_without_modifiers_text.clone());
        Self {
            event,
            key_without_modifiers_text,
            observed_key,
        }
    }

    pub(crate) fn is_plain_ctrl_c_copy_command(&self) -> bool {
        self.observed_key
            .as_ref()
            .is_some_and(FrameKeyEvent::is_plain_ctrl_c_copy_command)
    }

    pub(crate) fn extra_modifiers(&self) -> ExtraModifiers {
        self.observed_key
            .as_ref()
            .map_or_else(ExtraModifiers::default, |frame| frame.extra_modifiers)
    }

    pub(crate) fn functional_key(&self) -> Option<KittyFunctionalKey> {
        self.observed_key.as_ref().and_then(|frame| frame.functional_key)
    }

    pub(crate) fn standalone_functional_key(
        &self,
    ) -> Option<(KittyFunctionalKey, bool, bool, Modifiers, ExtraModifiers)> {
        let frame = self.observed_key.as_ref()?;
        match frame.kind {
            KeyboardOutputKind::FunctionalOnly(functional_key) => Some((
                functional_key,
                frame.pressed,
                frame.repeat,
                frame.modifiers,
                frame.extra_modifiers,
            )),
            _ => None,
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct ObservedKeyboardInputs(
    Arc<Mutex<VecDeque<ObservedKeyboardEvent>>>,
    #[cfg(target_os = "linux")] pub(super) Arc<Mutex<super::native_files::NativeFileInputs>>,
);

impl ObservedKeyboardInputs {
    pub(crate) fn observe(&self, event: &KeyEvent, modifiers: Modifiers, extra_modifiers: ExtraModifiers) {
        let Some(observed) = ObservedKeyboardEvent::from_winit(event, modifiers, extra_modifiers) else {
            return;
        };

        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(observed);
    }

    pub(crate) fn clear_standalone_functional_keys(&self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|event| !matches!(event.kind, KeyboardOutputKind::FunctionalOnly(_)));
    }

    pub(crate) fn take_frame_key_events(&self, raw_input: &RawInput) -> Vec<FrameKeyEvent> {
        let mut observed = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let focus_changed = raw_input
            .events
            .iter()
            .any(|event| matches!(event, Event::WindowFocused(_)));
        if focus_changed {
            observed.retain(|event| !matches!(event.kind, KeyboardOutputKind::FunctionalOnly(_)));
        }

        let has_egui_keyboard = raw_input.events.iter().any(EventClassifier::is_keyboard_output);
        if has_egui_keyboard {
            return align_observed_keyboard_events(&raw_input.events, std::mem::take(&mut *observed));
        }

        if !raw_input.focused {
            return Vec::new();
        }

        let mut frame_key_events = Vec::new();
        while observed
            .front()
            .is_some_and(|candidate| matches!(candidate.kind, KeyboardOutputKind::FunctionalOnly(_)))
        {
            if let Some(observed_event) = observed.pop_front() {
                frame_key_events.push(FrameKeyEvent::from_observed(observed_event));
            }
        }
        frame_key_events
    }
}

pub(crate) fn terminal_input_events(events: &[Event], frame_key_events: Vec<FrameKeyEvent>) -> Vec<TerminalInputEvent> {
    let mut frame_key_events: VecDeque<_> = frame_key_events.into();
    let mut terminal_events = Vec::with_capacity(events.len());

    for event in events {
        while frame_key_events
            .front()
            .is_some_and(|candidate| matches!(candidate.kind, KeyboardOutputKind::FunctionalOnly(_)))
        {
            if let Some(frame_key) = frame_key_events.pop_front() {
                terminal_events.push(TerminalInputEvent::new(Event::PointerGone, Some(frame_key)));
            }
        }
        let observed_key = match event {
            Event::Key {
                key,
                physical_key,
                pressed,
                modifiers,
                ..
            } => consume_matching(&mut frame_key_events, |candidate| {
                candidate.matches(*key, *physical_key, *pressed, *modifiers)
            }),
            Event::Cut => consume_matching(&mut frame_key_events, FrameKeyEvent::is_cut),
            Event::Copy => consume_matching(&mut frame_key_events, FrameKeyEvent::is_copy),
            Event::Paste(_) => consume_matching(&mut frame_key_events, FrameKeyEvent::is_paste),
            _ => None,
        };

        terminal_events.push(TerminalInputEvent::new(event.clone(), observed_key));
    }

    while let Some(frame_key) = frame_key_events.pop_front() {
        if matches!(frame_key.kind, KeyboardOutputKind::FunctionalOnly(_)) {
            terminal_events.push(TerminalInputEvent::new(Event::PointerGone, Some(frame_key)));
        }
    }

    terminal_events
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FrameKeyEvent {
    kind: KeyboardOutputKind,
    key: Key,
    physical_key: Option<Key>,
    pressed: bool,
    repeat: bool,
    modifiers: Modifiers,
    extra_modifiers: ExtraModifiers,
    functional_key: Option<KittyFunctionalKey>,
    pub(crate) key_without_modifiers_text: Option<String>,
}

impl FrameKeyEvent {
    fn from_observed(observed: ObservedKeyboardEvent) -> Self {
        Self {
            kind: observed.kind,
            key: observed.key,
            physical_key: observed.physical_key,
            pressed: observed.pressed,
            repeat: observed.repeat,
            modifiers: observed.modifiers,
            extra_modifiers: observed.extra_modifiers,
            functional_key: observed.functional_key,
            key_without_modifiers_text: observed.key_without_modifiers_text,
        }
    }

    fn matches(&self, key: Key, physical_key: Option<Key>, pressed: bool, modifiers: Modifiers) -> bool {
        self.kind == KeyboardOutputKind::Key
            && self.key == key
            && self.physical_key == physical_key
            && self.pressed == pressed
            && self.modifiers == modifiers
    }

    fn is_cut(&self) -> bool {
        self.kind == KeyboardOutputKind::Cut
    }

    fn is_copy(&self) -> bool {
        self.kind == KeyboardOutputKind::Copy
    }

    fn is_paste(&self) -> bool {
        self.kind == KeyboardOutputKind::Paste
    }

    fn is_plain_ctrl_c_copy_command(&self) -> bool {
        self.kind == KeyboardOutputKind::Copy
            && self.key == Key::C
            && self.modifiers.ctrl
            && !self.modifiers.mac_cmd
            && !self.modifiers.shift
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyboardOutputKind {
    Key,
    Cut,
    Copy,
    Paste,
    FunctionalOnly(KittyFunctionalKey),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ObservedKeyboardEvent {
    kind: KeyboardOutputKind,
    key: Key,
    physical_key: Option<Key>,
    pressed: bool,
    repeat: bool,
    modifiers: Modifiers,
    extra_modifiers: ExtraModifiers,
    functional_key: Option<KittyFunctionalKey>,
    key_without_modifiers_text: Option<String>,
}

impl ObservedKeyboardEvent {
    fn from_winit(event: &KeyEvent, modifiers: Modifiers, extra_modifiers: ExtraModifiers) -> Option<Self> {
        Self::from_keys(
            &event.logical_key,
            event.physical_key,
            event.location,
            event.state.is_pressed(),
            event.repeat,
            modifiers,
            extra_modifiers,
            &event.key_without_modifiers(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_keys(
        logical_key: &WinitKey,
        physical_key: PhysicalKey,
        location: KeyLocation,
        pressed: bool,
        repeat: bool,
        modifiers: Modifiers,
        extra_modifiers: ExtraModifiers,
        unmodified_key: &WinitKey,
    ) -> Option<Self> {
        let functional_key = KittyFunctionalKey::from_winit(logical_key, physical_key, location);
        let mapped_physical_key = physical_key_from_winit(physical_key);
        let Some(key) = key_from_winit_key(logical_key).or(mapped_physical_key) else {
            let fk = functional_key?;
            return Some(Self {
                kind: KeyboardOutputKind::FunctionalOnly(fk),
                key: Key::Escape,
                physical_key: None,
                pressed,
                repeat,
                modifiers,
                extra_modifiers,
                functional_key: Some(fk),
                key_without_modifiers_text: unmodified_key
                    .to_text()
                    .filter(|text| !text.is_empty())
                    .map(ToOwned::to_owned),
            });
        };
        let kind = if pressed && is_cut_command(modifiers, key) {
            KeyboardOutputKind::Cut
        } else if pressed && is_copy_command(modifiers, key) {
            KeyboardOutputKind::Copy
        } else if pressed && is_paste_command(modifiers, key) {
            KeyboardOutputKind::Paste
        } else {
            KeyboardOutputKind::Key
        };

        Some(Self {
            kind,
            key,
            physical_key: mapped_physical_key,
            pressed,
            repeat,
            modifiers,
            extra_modifiers,
            functional_key,
            key_without_modifiers_text: unmodified_key
                .to_text()
                .filter(|text| !text.is_empty())
                .map(ToOwned::to_owned),
        })
    }

    fn matches_key_event(&self, key: Key, physical_key: Option<Key>, pressed: bool, modifiers: Modifiers) -> bool {
        self.kind == KeyboardOutputKind::Key
            && self.key == key
            && self.physical_key == physical_key
            && self.pressed == pressed
            && self.modifiers == modifiers
    }
}

struct EventClassifier;

impl EventClassifier {
    fn is_keyboard_output(event: &Event) -> bool {
        matches!(event, Event::Key { .. } | Event::Cut | Event::Copy | Event::Paste(_))
    }
}

fn align_observed_keyboard_events(events: &[Event], observed: VecDeque<ObservedKeyboardEvent>) -> Vec<FrameKeyEvent> {
    let mut observed = observed;
    let mut frame_key_events = Vec::new();

    for event in events {
        while observed
            .front()
            .is_some_and(|candidate| matches!(candidate.kind, KeyboardOutputKind::FunctionalOnly(_)))
        {
            if let Some(observed_event) = observed.pop_front() {
                frame_key_events.push(FrameKeyEvent::from_observed(observed_event));
            }
        }
        match event {
            Event::Key {
                key,
                physical_key,
                pressed,
                modifiers,
                ..
            } => {
                if let Some(observed_event) = consume_matching(&mut observed, |candidate| {
                    candidate.matches_key_event(*key, *physical_key, *pressed, *modifiers)
                }) {
                    frame_key_events.push(FrameKeyEvent::from_observed(observed_event));
                }
            }
            Event::Cut => {
                if let Some(observed_event) =
                    consume_matching(&mut observed, |candidate| candidate.kind == KeyboardOutputKind::Cut)
                {
                    frame_key_events.push(FrameKeyEvent::from_observed(observed_event));
                }
            }
            Event::Copy => {
                if let Some(observed_event) =
                    consume_matching(&mut observed, |candidate| candidate.kind == KeyboardOutputKind::Copy)
                {
                    frame_key_events.push(FrameKeyEvent::from_observed(observed_event));
                }
            }
            Event::Paste(_) => {
                if let Some(observed_event) =
                    consume_matching(&mut observed, |candidate| candidate.kind == KeyboardOutputKind::Paste)
                {
                    frame_key_events.push(FrameKeyEvent::from_observed(observed_event));
                }
            }
            _ => {}
        }
    }

    while let Some(observed_event) = observed.pop_front() {
        if matches!(observed_event.kind, KeyboardOutputKind::FunctionalOnly(_)) {
            frame_key_events.push(FrameKeyEvent::from_observed(observed_event));
        }
    }

    frame_key_events
}

fn consume_matching<T>(queue: &mut VecDeque<T>, mut predicate: impl FnMut(&T) -> bool) -> Option<T> {
    while let Some(candidate) = queue.pop_front() {
        if predicate(&candidate) {
            return Some(candidate);
        }
    }

    None
}

fn is_cut_command(modifiers: Modifiers, keycode: Key) -> bool {
    keycode == Key::Cut || (modifiers.command && keycode == Key::X)
}

fn is_copy_command(modifiers: Modifiers, keycode: Key) -> bool {
    keycode == Key::Copy || (modifiers.command && keycode == Key::C)
}

fn is_paste_command(modifiers: Modifiers, keycode: Key) -> bool {
    keycode == Key::Paste || (modifiers.command && keycode == Key::V)
}

fn key_from_winit_key(key: &WinitKey) -> Option<Key> {
    match key {
        WinitKey::Named(named_key) => key_from_named_key(*named_key),
        WinitKey::Character(text) => Key::from_name(text.as_str()),
        WinitKey::Unidentified(_) | WinitKey::Dead(_) => None,
    }
}

fn physical_key_from_winit(key: PhysicalKey) -> Option<Key> {
    match key {
        PhysicalKey::Code(keycode) => key_from_key_code(keycode),
        PhysicalKey::Unidentified(_) => None,
    }
}

fn key_from_named_key(named_key: NamedKey) -> Option<Key> {
    Some(match named_key {
        NamedKey::Enter => Key::Enter,
        NamedKey::Tab => Key::Tab,
        NamedKey::ArrowDown => Key::ArrowDown,
        NamedKey::ArrowLeft => Key::ArrowLeft,
        NamedKey::ArrowRight => Key::ArrowRight,
        NamedKey::ArrowUp => Key::ArrowUp,
        NamedKey::End => Key::End,
        NamedKey::Home => Key::Home,
        NamedKey::PageDown => Key::PageDown,
        NamedKey::PageUp => Key::PageUp,
        NamedKey::Backspace => Key::Backspace,
        NamedKey::Delete => Key::Delete,
        NamedKey::Insert => Key::Insert,
        NamedKey::Escape => Key::Escape,
        NamedKey::Cut => Key::Cut,
        NamedKey::Copy => Key::Copy,
        NamedKey::Paste => Key::Paste,
        NamedKey::Space => Key::Space,
        NamedKey::F1 => Key::F1,
        NamedKey::F2 => Key::F2,
        NamedKey::F3 => Key::F3,
        NamedKey::F4 => Key::F4,
        NamedKey::F5 => Key::F5,
        NamedKey::F6 => Key::F6,
        NamedKey::F7 => Key::F7,
        NamedKey::F8 => Key::F8,
        NamedKey::F9 => Key::F9,
        NamedKey::F10 => Key::F10,
        NamedKey::F11 => Key::F11,
        NamedKey::F12 => Key::F12,
        NamedKey::F13 => Key::F13,
        NamedKey::F14 => Key::F14,
        NamedKey::F15 => Key::F15,
        NamedKey::F16 => Key::F16,
        NamedKey::F17 => Key::F17,
        NamedKey::F18 => Key::F18,
        NamedKey::F19 => Key::F19,
        NamedKey::F20 => Key::F20,
        NamedKey::F21 => Key::F21,
        NamedKey::F22 => Key::F22,
        NamedKey::F23 => Key::F23,
        NamedKey::F24 => Key::F24,
        NamedKey::F25 => Key::F25,
        NamedKey::F26 => Key::F26,
        NamedKey::F27 => Key::F27,
        NamedKey::F28 => Key::F28,
        NamedKey::F29 => Key::F29,
        NamedKey::F30 => Key::F30,
        NamedKey::F31 => Key::F31,
        NamedKey::F32 => Key::F32,
        NamedKey::F33 => Key::F33,
        NamedKey::F34 => Key::F34,
        NamedKey::F35 => Key::F35,
        NamedKey::BrowserBack => Key::BrowserBack,
        _ => return None,
    })
}

fn key_from_key_code(key: KeyCode) -> Option<Key> {
    if let Some(key) = function_key_from_key_code(key) {
        return Some(key);
    }
    Some(match key {
        KeyCode::ArrowDown => Key::ArrowDown,
        KeyCode::ArrowLeft => Key::ArrowLeft,
        KeyCode::ArrowRight => Key::ArrowRight,
        KeyCode::ArrowUp => Key::ArrowUp,
        KeyCode::Escape => Key::Escape,
        KeyCode::Tab => Key::Tab,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Enter | KeyCode::NumpadEnter => Key::Enter,
        KeyCode::Insert => Key::Insert,
        KeyCode::Delete => Key::Delete,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Space => Key::Space,
        KeyCode::Comma => Key::Comma,
        KeyCode::Period => Key::Period,
        KeyCode::Semicolon => Key::Semicolon,
        KeyCode::Backslash => Key::Backslash,
        KeyCode::Slash | KeyCode::NumpadDivide => Key::Slash,
        KeyCode::BracketLeft => Key::OpenBracket,
        KeyCode::BracketRight => Key::CloseBracket,
        KeyCode::Backquote => Key::Backtick,
        KeyCode::Quote => Key::Quote,
        KeyCode::Cut => Key::Cut,
        KeyCode::Copy => Key::Copy,
        KeyCode::Paste => Key::Paste,
        KeyCode::Minus | KeyCode::NumpadSubtract => Key::Minus,
        KeyCode::NumpadAdd => Key::Plus,
        KeyCode::Equal => Key::Equals,
        KeyCode::Digit0 | KeyCode::Numpad0 => Key::Num0,
        KeyCode::Digit1 | KeyCode::Numpad1 => Key::Num1,
        KeyCode::Digit2 | KeyCode::Numpad2 => Key::Num2,
        KeyCode::Digit3 | KeyCode::Numpad3 => Key::Num3,
        KeyCode::Digit4 | KeyCode::Numpad4 => Key::Num4,
        KeyCode::Digit5 | KeyCode::Numpad5 => Key::Num5,
        KeyCode::Digit6 | KeyCode::Numpad6 => Key::Num6,
        KeyCode::Digit7 | KeyCode::Numpad7 => Key::Num7,
        KeyCode::Digit8 | KeyCode::Numpad8 => Key::Num8,
        KeyCode::Digit9 | KeyCode::Numpad9 => Key::Num9,
        KeyCode::KeyA => Key::A,
        KeyCode::KeyB => Key::B,
        KeyCode::KeyC => Key::C,
        KeyCode::KeyD => Key::D,
        KeyCode::KeyE => Key::E,
        KeyCode::KeyF => Key::F,
        KeyCode::KeyG => Key::G,
        KeyCode::KeyH => Key::H,
        KeyCode::KeyI => Key::I,
        KeyCode::KeyJ => Key::J,
        KeyCode::KeyK => Key::K,
        KeyCode::KeyL => Key::L,
        KeyCode::KeyM => Key::M,
        KeyCode::KeyN => Key::N,
        KeyCode::KeyO => Key::O,
        KeyCode::KeyP => Key::P,
        KeyCode::KeyQ => Key::Q,
        KeyCode::KeyR => Key::R,
        KeyCode::KeyS => Key::S,
        KeyCode::KeyT => Key::T,
        KeyCode::KeyU => Key::U,
        KeyCode::KeyV => Key::V,
        KeyCode::KeyW => Key::W,
        KeyCode::KeyX => Key::X,
        KeyCode::KeyY => Key::Y,
        KeyCode::KeyZ => Key::Z,
        _ => return None,
    })
}

fn function_key_from_key_code(key: KeyCode) -> Option<Key> {
    Some(match key {
        KeyCode::F1 => Key::F1,
        KeyCode::F2 => Key::F2,
        KeyCode::F3 => Key::F3,
        KeyCode::F4 => Key::F4,
        KeyCode::F5 => Key::F5,
        KeyCode::F6 => Key::F6,
        KeyCode::F7 => Key::F7,
        KeyCode::F8 => Key::F8,
        KeyCode::F9 => Key::F9,
        KeyCode::F10 => Key::F10,
        KeyCode::F11 => Key::F11,
        KeyCode::F12 => Key::F12,
        KeyCode::F13 => Key::F13,
        KeyCode::F14 => Key::F14,
        KeyCode::F15 => Key::F15,
        KeyCode::F16 => Key::F16,
        KeyCode::F17 => Key::F17,
        KeyCode::F18 => Key::F18,
        KeyCode::F19 => Key::F19,
        KeyCode::F20 => Key::F20,
        KeyCode::F21 => Key::F21,
        KeyCode::F22 => Key::F22,
        KeyCode::F23 => Key::F23,
        KeyCode::F24 => Key::F24,
        KeyCode::F25 => Key::F25,
        KeyCode::F26 => Key::F26,
        KeyCode::F27 => Key::F27,
        KeyCode::F28 => Key::F28,
        KeyCode::F29 => Key::F29,
        KeyCode::F30 => Key::F30,
        KeyCode::F31 => Key::F31,
        KeyCode::F32 => Key::F32,
        KeyCode::F33 => Key::F33,
        KeyCode::F34 => Key::F34,
        KeyCode::F35 => Key::F35,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        ExtraModifiers, FrameKeyEvent, KeyboardOutputKind, KittyFunctionalKey, ObservedKeyboardEvent,
        align_observed_keyboard_events, terminal_input_events,
    };
    use egui::{Event, Key, Modifiers, RawInput};

    impl FrameKeyEvent {
        /// The native key event that comes with `Event::Copy` for `Ctrl+C`.
        pub(crate) fn plain_ctrl_c() -> Self {
            let key = Key::C;
            frame_key(KeyboardOutputKind::Copy, key, Some(key), true, Modifiers::CTRL, None)
        }
    }

    fn frame_key(
        kind: KeyboardOutputKind,
        key: Key,
        physical_key: Option<Key>,
        pressed: bool,
        modifiers: Modifiers,
        key_without_modifiers_text: Option<&str>,
    ) -> FrameKeyEvent {
        FrameKeyEvent {
            kind,
            key,
            physical_key,
            pressed,
            repeat: false,
            modifiers,
            extra_modifiers: ExtraModifiers::default(),
            functional_key: None,
            key_without_modifiers_text: key_without_modifiers_text.map(ToOwned::to_owned),
        }
    }

    fn observed_key(
        kind: KeyboardOutputKind,
        key: Key,
        physical_key: Option<Key>,
        pressed: bool,
        modifiers: Modifiers,
        key_without_modifiers_text: Option<&str>,
    ) -> ObservedKeyboardEvent {
        ObservedKeyboardEvent {
            kind,
            key,
            physical_key,
            pressed,
            repeat: false,
            modifiers,
            extra_modifiers: ExtraModifiers::default(),
            functional_key: None,
            key_without_modifiers_text: key_without_modifiers_text.map(ToOwned::to_owned),
        }
    }

    #[test]
    fn remapped_physical_function_key_keeps_unicode_metadata_through_event_alignment() {
        use winit::keyboard::{Key as WinitKey, KeyCode, KeyLocation, PhysicalKey};

        let logical = WinitKey::Character("æ".into());
        let observed = ObservedKeyboardEvent::from_keys(
            &logical,
            PhysicalKey::Code(KeyCode::F19),
            KeyLocation::Standard,
            true,
            false,
            Modifiers::NONE,
            ExtraModifiers::default(),
            &logical,
        )
        .expect("physical function key is observed");
        let events = [
            Event::Key {
                key: Key::F19,
                physical_key: Some(Key::F19),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            Event::Text("æ".into()),
        ];
        let aligned = align_observed_keyboard_events(&events, [observed].into());
        let terminal = terminal_input_events(&events, aligned);
        assert_eq!(terminal[0].key_without_modifiers_text.as_deref(), Some("æ"));
        assert!(
            super::super::translate_key_event_with_physical(
                super::super::KeyIdentity::new(
                    Key::F19,
                    Some(Key::F19),
                    terminal[0].key_without_modifiers_text.as_deref()
                ),
                super::super::KeyEventContext::new(
                    true,
                    false,
                    Modifiers::NONE,
                    alacritty_terminal::term::TermMode::NONE
                ),
            )
            .is_none(),
            "physical fallback must not emit an additional function-key sequence"
        );
        for (physical, expected) in [
            (KeyCode::F1, Key::F1),
            (KeyCode::F24, Key::F24),
            (KeyCode::F35, Key::F35),
        ] {
            assert_eq!(
                super::physical_key_from_winit(PhysicalKey::Code(physical)),
                Some(expected)
            );
        }
    }

    #[test]
    fn standalone_functional_keys_survive_event_alignment() {
        use winit::keyboard::{Key as WinitKey, KeyCode, KeyLocation, NamedKey, PhysicalKey};

        let observed = ObservedKeyboardEvent::from_keys(
            &WinitKey::Named(NamedKey::Shift),
            PhysicalKey::Code(KeyCode::ShiftLeft),
            KeyLocation::Left,
            true,
            false,
            Modifiers::SHIFT,
            ExtraModifiers::default(),
            &WinitKey::Named(NamedKey::Shift),
        )
        .expect("left shift is observed");
        let aligned = align_observed_keyboard_events(&[], [observed].into());
        let terminal = terminal_input_events(&[], aligned);
        assert_eq!(terminal.len(), 1);
        assert_eq!(
            terminal[0].standalone_functional_key(),
            Some((
                KittyFunctionalKey::LeftShift,
                true,
                false,
                Modifiers::SHIFT,
                ExtraModifiers::default()
            ))
        );
    }

    #[test]
    fn copy_command_keeps_its_origin_and_following_key_context() {
        let events = vec![
            Event::Copy,
            Event::Key {
                key: Key::OpenBracket,
                physical_key: Some(Key::OpenBracket),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::SHIFT,
            },
        ];

        let observed = [
            observed_key(
                KeyboardOutputKind::Copy,
                Key::C,
                Some(Key::C),
                true,
                Modifiers::CTRL,
                Some("c"),
            ),
            observed_key(
                KeyboardOutputKind::Key,
                Key::OpenBracket,
                Some(Key::OpenBracket),
                true,
                Modifiers::SHIFT,
                Some("å"),
            ),
        ]
        .into();

        let frame = align_observed_keyboard_events(&events, observed);

        assert_eq!(
            frame,
            vec![
                frame_key(
                    KeyboardOutputKind::Copy,
                    Key::C,
                    Some(Key::C),
                    true,
                    Modifiers::CTRL,
                    Some("c")
                ),
                frame_key(
                    KeyboardOutputKind::Key,
                    Key::OpenBracket,
                    Some(Key::OpenBracket),
                    true,
                    Modifiers::SHIFT,
                    Some("å")
                ),
            ]
        );
    }

    #[test]
    fn terminal_input_events_attach_key_without_modifiers_text() {
        let events = vec![
            Event::Key {
                key: Key::OpenBracket,
                physical_key: Some(Key::OpenBracket),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::SHIFT,
            },
            Event::Text("Å".to_owned()),
        ];

        let expected = frame_key(
            KeyboardOutputKind::Key,
            Key::OpenBracket,
            Some(Key::OpenBracket),
            true,
            Modifiers::SHIFT,
            Some("å"),
        );
        let terminal_events = terminal_input_events(&events, vec![expected.clone()]);

        assert_eq!(terminal_events[0].key_without_modifiers_text.as_deref(), Some("å"));
        assert_eq!(terminal_events[1].key_without_modifiers_text, None);
        assert_eq!(terminal_events[0].observed_key, Some(expected));
    }

    #[test]
    fn terminal_input_events_keep_copy_shortcut_origin() {
        let terminal_events = terminal_input_events(
            &[Event::Copy],
            vec![frame_key(
                KeyboardOutputKind::Copy,
                Key::C,
                Some(Key::C),
                true,
                Modifiers::CTRL,
                Some("c"),
            )],
        );

        assert!(terminal_events[0].is_plain_ctrl_c_copy_command());
    }

    #[test]
    fn empty_keyboard_frames_do_not_consume_observed_state() {
        let observed = super::ObservedKeyboardInputs::default();
        observed
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(observed_key(
                KeyboardOutputKind::Key,
                Key::A,
                Some(Key::A),
                true,
                Modifiers::NONE,
                Some("a"),
            ));

        let frame = observed.take_frame_key_events(&RawInput::default());
        assert!(frame.is_empty());

        let remaining = observed
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        assert_eq!(remaining, 1);
    }

    #[test]
    fn unfocused_viewport_does_not_drain_functional_only_or_key_events() {
        let observed = super::ObservedKeyboardInputs::default();
        {
            let mut queue = observed.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            queue.push_back(observed_key(
                KeyboardOutputKind::FunctionalOnly(KittyFunctionalKey::MediaPlay),
                Key::Escape,
                None,
                true,
                Modifiers::NONE,
                None,
            ));
            queue.push_back(observed_key(
                KeyboardOutputKind::Key,
                Key::A,
                Some(Key::A),
                true,
                Modifiers::NONE,
                Some("a"),
            ));
        }

        let unfocused = RawInput {
            focused: false,
            ..RawInput::default()
        };
        assert!(observed.take_frame_key_events(&unfocused).is_empty());
        assert_eq!(
            observed
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            2
        );

        let focused = RawInput {
            focused: true,
            ..RawInput::default()
        };
        let taken = observed.take_frame_key_events(&focused);
        assert_eq!(taken.len(), 1);
        assert_eq!(
            taken[0].kind,
            KeyboardOutputKind::FunctionalOnly(KittyFunctionalKey::MediaPlay)
        );
        assert_eq!(
            observed
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            1,
            "trailing Key observation must stay queued for its matching egui Event::Key"
        );
    }

    #[test]
    fn focus_change_discards_stale_functional_only_events_across_windows() {
        let observed = super::ObservedKeyboardInputs::default();
        observed
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(observed_key(
                KeyboardOutputKind::FunctionalOnly(KittyFunctionalKey::MediaPlay),
                Key::Escape,
                None,
                true,
                Modifiers::NONE,
                None,
            ));

        // Returning focus to another viewport must not deliver stale
        // standalone functional keys queued while a different window was active.
        let refocused = RawInput {
            focused: true,
            events: vec![Event::WindowFocused(true)],
            ..RawInput::default()
        };
        assert!(observed.take_frame_key_events(&refocused).is_empty());
        assert!(
            observed
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );

        // Native focus loss also clears queued standalone functional keys.
        observed
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(observed_key(
                KeyboardOutputKind::FunctionalOnly(KittyFunctionalKey::LeftShift),
                Key::Escape,
                None,
                true,
                Modifiers::SHIFT,
                None,
            ));
        observed.clear_standalone_functional_keys();
        assert!(
            observed
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );
    }
}

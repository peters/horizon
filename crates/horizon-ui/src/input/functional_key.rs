use winit::keyboard::{Key as WinitKey, KeyCode, KeyLocation, NamedKey, PhysicalKey};

/// Kitty keyboard protocol functional keys that use Private Use Area codepoints
/// (57358..=57454) or need disambiguation from regular `egui::Key` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KittyFunctionalKey {
    // Lock and special keys (57358..=57363)
    CapsLock,
    ScrollLock,
    NumLock,
    PrintScreen,
    Pause,
    Menu,

    // Keypad keys (57399..=57427)
    Kp0,
    Kp1,
    Kp2,
    Kp3,
    Kp4,
    Kp5,
    Kp6,
    Kp7,
    Kp8,
    Kp9,
    KpDecimal,
    KpDivide,
    KpMultiply,
    KpSubtract,
    KpAdd,
    KpEnter,
    KpEqual,
    KpSeparator,
    KpLeft,
    KpRight,
    KpUp,
    KpDown,
    KpPageUp,
    KpPageDown,
    KpHome,
    KpEnd,
    KpInsert,
    KpDelete,
    KpBegin,

    // Media keys (57428..=57440)
    MediaPlay,
    MediaPause,
    MediaPlayPause,
    // winit 0.30 has no KeyCode/NamedKey for MediaReverse; kept for Kitty spec completeness.
    #[allow(dead_code)]
    MediaReverse,
    MediaStop,
    MediaFastForward,
    MediaRewind,
    MediaTrackNext,
    MediaTrackPrevious,
    MediaRecord,
    LowerVolume,
    RaiseVolume,
    MuteVolume,

    // Left and right modifier keys (57441..=57454)
    LeftShift,
    LeftControl,
    LeftAlt,
    LeftSuper,
    LeftHyper,
    LeftMeta,
    RightShift,
    RightControl,
    RightAlt,
    RightSuper,
    RightHyper,
    RightMeta,
    IsoLevel3Shift,
    // winit 0.30 has no KeyCode/NamedKey for ISO Level 5 Shift; kept for Kitty spec completeness.
    #[allow(dead_code)]
    IsoLevel5Shift,
}

impl KittyFunctionalKey {
    /// Returns the Kitty keyboard protocol Unicode PUA codepoint for this key.
    #[must_use]
    pub const fn codepoint(self) -> u32 {
        match self {
            Self::CapsLock => 57358,
            Self::ScrollLock => 57359,
            Self::NumLock => 57360,
            Self::PrintScreen => 57361,
            Self::Pause => 57362,
            Self::Menu => 57363,
            Self::Kp0 => 57399,
            Self::Kp1 => 57400,
            Self::Kp2 => 57401,
            Self::Kp3 => 57402,
            Self::Kp4 => 57403,
            Self::Kp5 => 57404,
            Self::Kp6 => 57405,
            Self::Kp7 => 57406,
            Self::Kp8 => 57407,
            Self::Kp9 => 57408,
            Self::KpDecimal => 57409,
            Self::KpDivide => 57410,
            Self::KpMultiply => 57411,
            Self::KpSubtract => 57412,
            Self::KpAdd => 57413,
            Self::KpEnter => 57414,
            Self::KpEqual => 57415,
            Self::KpSeparator => 57416,
            Self::KpLeft => 57417,
            Self::KpRight => 57418,
            Self::KpUp => 57419,
            Self::KpDown => 57420,
            Self::KpPageUp => 57421,
            Self::KpPageDown => 57422,
            Self::KpHome => 57423,
            Self::KpEnd => 57424,
            Self::KpInsert => 57425,
            Self::KpDelete => 57426,
            Self::KpBegin => 57427,
            Self::MediaPlay => 57428,
            Self::MediaPause => 57429,
            Self::MediaPlayPause => 57430,
            Self::MediaReverse => 57431,
            Self::MediaStop => 57432,
            Self::MediaFastForward => 57433,
            Self::MediaRewind => 57434,
            Self::MediaTrackNext => 57435,
            Self::MediaTrackPrevious => 57436,
            Self::MediaRecord => 57437,
            Self::LowerVolume => 57438,
            Self::RaiseVolume => 57439,
            Self::MuteVolume => 57440,
            Self::LeftShift => 57441,
            Self::LeftControl => 57442,
            Self::LeftAlt => 57443,
            Self::LeftSuper => 57444,
            Self::LeftHyper => 57445,
            Self::LeftMeta => 57446,
            Self::RightShift => 57447,
            Self::RightControl => 57448,
            Self::RightAlt => 57449,
            Self::RightSuper => 57450,
            Self::RightHyper => 57451,
            Self::RightMeta => 57452,
            Self::IsoLevel3Shift => 57453,
            Self::IsoLevel5Shift => 57454,
        }
    }

    /// Standalone modifier and lock keys are only reported when
    /// `REPORT_ALL_KEYS_AS_ESC` is enabled.
    #[must_use]
    pub const fn requires_report_all_keys(self) -> bool {
        matches!(
            self,
            Self::CapsLock
                | Self::ScrollLock
                | Self::NumLock
                | Self::LeftShift
                | Self::LeftControl
                | Self::LeftAlt
                | Self::LeftSuper
                | Self::LeftHyper
                | Self::LeftMeta
                | Self::RightShift
                | Self::RightControl
                | Self::RightAlt
                | Self::RightSuper
                | Self::RightHyper
                | Self::RightMeta
                | Self::IsoLevel3Shift
                | Self::IsoLevel5Shift
        )
    }

    /// Printable character emitted by a keypad key so the raw `Event::Text`
    /// can be suppressed when Kitty mode encodes the key as `CSI u`.
    #[must_use]
    pub const fn keypad_text(self) -> Option<&'static str> {
        match self {
            Self::Kp0 => Some("0"),
            Self::Kp1 => Some("1"),
            Self::Kp2 => Some("2"),
            Self::Kp3 => Some("3"),
            Self::Kp4 => Some("4"),
            Self::Kp5 => Some("5"),
            Self::Kp6 => Some("6"),
            Self::Kp7 => Some("7"),
            Self::Kp8 => Some("8"),
            Self::Kp9 => Some("9"),
            Self::KpDecimal => Some("."),
            Self::KpDivide => Some("/"),
            Self::KpMultiply => Some("*"),
            Self::KpSubtract => Some("-"),
            Self::KpAdd => Some("+"),
            Self::KpEqual => Some("="),
            Self::KpSeparator => Some(","),
            _ => None,
        }
    }

    /// Maps a `winit` key event's logical key, physical key, and location into
    /// a Kitty functional key when applicable.
    #[must_use]
    pub(super) fn from_winit(logical_key: &WinitKey, physical_key: PhysicalKey, location: KeyLocation) -> Option<Self> {
        if location == KeyLocation::Numpad
            && let WinitKey::Named(named) = logical_key
            && let Some(kp) = keypad_nav_from_named(*named)
        {
            return Some(kp);
        }

        if let PhysicalKey::Code(code) = physical_key
            && let Some(key) = from_key_code(code)
        {
            return Some(key);
        }

        if let WinitKey::Named(named) = logical_key {
            return from_named_key(*named, location);
        }

        None
    }
}

const fn keypad_nav_from_named(named: NamedKey) -> Option<KittyFunctionalKey> {
    Some(match named {
        NamedKey::ArrowLeft => KittyFunctionalKey::KpLeft,
        NamedKey::ArrowRight => KittyFunctionalKey::KpRight,
        NamedKey::ArrowUp => KittyFunctionalKey::KpUp,
        NamedKey::ArrowDown => KittyFunctionalKey::KpDown,
        NamedKey::PageUp => KittyFunctionalKey::KpPageUp,
        NamedKey::PageDown => KittyFunctionalKey::KpPageDown,
        NamedKey::Home => KittyFunctionalKey::KpHome,
        NamedKey::End => KittyFunctionalKey::KpEnd,
        NamedKey::Insert => KittyFunctionalKey::KpInsert,
        NamedKey::Delete => KittyFunctionalKey::KpDelete,
        NamedKey::Clear => KittyFunctionalKey::KpBegin,
        NamedKey::Enter => KittyFunctionalKey::KpEnter,
        _ => return None,
    })
}

const fn from_key_code(code: KeyCode) -> Option<KittyFunctionalKey> {
    Some(match code {
        KeyCode::CapsLock => KittyFunctionalKey::CapsLock,
        KeyCode::ScrollLock => KittyFunctionalKey::ScrollLock,
        KeyCode::NumLock => KittyFunctionalKey::NumLock,
        KeyCode::PrintScreen => KittyFunctionalKey::PrintScreen,
        KeyCode::Pause => KittyFunctionalKey::Pause,
        KeyCode::ContextMenu => KittyFunctionalKey::Menu,
        KeyCode::Numpad0 => KittyFunctionalKey::Kp0,
        KeyCode::Numpad1 => KittyFunctionalKey::Kp1,
        KeyCode::Numpad2 => KittyFunctionalKey::Kp2,
        KeyCode::Numpad3 => KittyFunctionalKey::Kp3,
        KeyCode::Numpad4 => KittyFunctionalKey::Kp4,
        KeyCode::Numpad5 => KittyFunctionalKey::Kp5,
        KeyCode::Numpad6 => KittyFunctionalKey::Kp6,
        KeyCode::Numpad7 => KittyFunctionalKey::Kp7,
        KeyCode::Numpad8 => KittyFunctionalKey::Kp8,
        KeyCode::Numpad9 => KittyFunctionalKey::Kp9,
        KeyCode::NumpadDecimal => KittyFunctionalKey::KpDecimal,
        KeyCode::NumpadDivide => KittyFunctionalKey::KpDivide,
        KeyCode::NumpadMultiply => KittyFunctionalKey::KpMultiply,
        KeyCode::NumpadSubtract => KittyFunctionalKey::KpSubtract,
        KeyCode::NumpadAdd => KittyFunctionalKey::KpAdd,
        KeyCode::NumpadEnter => KittyFunctionalKey::KpEnter,
        KeyCode::NumpadEqual => KittyFunctionalKey::KpEqual,
        KeyCode::NumpadComma => KittyFunctionalKey::KpSeparator,
        KeyCode::MediaPlayPause => KittyFunctionalKey::MediaPlayPause,
        KeyCode::MediaStop => KittyFunctionalKey::MediaStop,
        KeyCode::MediaTrackNext => KittyFunctionalKey::MediaTrackNext,
        KeyCode::MediaTrackPrevious => KittyFunctionalKey::MediaTrackPrevious,
        KeyCode::AudioVolumeDown => KittyFunctionalKey::LowerVolume,
        KeyCode::AudioVolumeUp => KittyFunctionalKey::RaiseVolume,
        KeyCode::AudioVolumeMute => KittyFunctionalKey::MuteVolume,
        KeyCode::ShiftLeft => KittyFunctionalKey::LeftShift,
        KeyCode::ControlLeft => KittyFunctionalKey::LeftControl,
        KeyCode::AltLeft => KittyFunctionalKey::LeftAlt,
        KeyCode::SuperLeft => KittyFunctionalKey::LeftSuper,
        KeyCode::Hyper => KittyFunctionalKey::LeftHyper,
        KeyCode::Meta => KittyFunctionalKey::LeftMeta,
        KeyCode::ShiftRight => KittyFunctionalKey::RightShift,
        KeyCode::ControlRight => KittyFunctionalKey::RightControl,
        KeyCode::AltRight => KittyFunctionalKey::RightAlt,
        KeyCode::SuperRight => KittyFunctionalKey::RightSuper,
        _ => return None,
    })
}

const fn from_named_key(named: NamedKey, location: KeyLocation) -> Option<KittyFunctionalKey> {
    let right = matches!(location, KeyLocation::Right);
    Some(match named {
        NamedKey::CapsLock => KittyFunctionalKey::CapsLock,
        NamedKey::ScrollLock => KittyFunctionalKey::ScrollLock,
        NamedKey::NumLock => KittyFunctionalKey::NumLock,
        NamedKey::PrintScreen => KittyFunctionalKey::PrintScreen,
        NamedKey::Pause => KittyFunctionalKey::Pause,
        NamedKey::ContextMenu => KittyFunctionalKey::Menu,
        NamedKey::MediaPlay => KittyFunctionalKey::MediaPlay,
        NamedKey::MediaPause => KittyFunctionalKey::MediaPause,
        NamedKey::MediaPlayPause => KittyFunctionalKey::MediaPlayPause,
        NamedKey::MediaStop => KittyFunctionalKey::MediaStop,
        NamedKey::MediaFastForward => KittyFunctionalKey::MediaFastForward,
        NamedKey::MediaRewind => KittyFunctionalKey::MediaRewind,
        NamedKey::MediaTrackNext => KittyFunctionalKey::MediaTrackNext,
        NamedKey::MediaTrackPrevious => KittyFunctionalKey::MediaTrackPrevious,
        NamedKey::MediaRecord => KittyFunctionalKey::MediaRecord,
        NamedKey::AudioVolumeDown => KittyFunctionalKey::LowerVolume,
        NamedKey::AudioVolumeUp => KittyFunctionalKey::RaiseVolume,
        NamedKey::AudioVolumeMute => KittyFunctionalKey::MuteVolume,
        NamedKey::Shift => {
            if right {
                KittyFunctionalKey::RightShift
            } else {
                KittyFunctionalKey::LeftShift
            }
        }
        NamedKey::Control => {
            if right {
                KittyFunctionalKey::RightControl
            } else {
                KittyFunctionalKey::LeftControl
            }
        }
        NamedKey::Alt => {
            if right {
                KittyFunctionalKey::RightAlt
            } else {
                KittyFunctionalKey::LeftAlt
            }
        }
        NamedKey::Super => {
            if right {
                KittyFunctionalKey::RightSuper
            } else {
                KittyFunctionalKey::LeftSuper
            }
        }
        NamedKey::Hyper => {
            if right {
                KittyFunctionalKey::RightHyper
            } else {
                KittyFunctionalKey::LeftHyper
            }
        }
        NamedKey::Meta => {
            if right {
                KittyFunctionalKey::RightMeta
            } else {
                KittyFunctionalKey::LeftMeta
            }
        }
        NamedKey::AltGraph => KittyFunctionalKey::IsoLevel3Shift,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use winit::keyboard::{Key as WinitKey, KeyCode, KeyLocation, NamedKey, PhysicalKey};

    use super::KittyFunctionalKey;

    #[test]
    fn codepoints_match_kitty_keyboard_protocol_specification() {
        let table = [
            (KittyFunctionalKey::CapsLock, 57358),
            (KittyFunctionalKey::ScrollLock, 57359),
            (KittyFunctionalKey::NumLock, 57360),
            (KittyFunctionalKey::PrintScreen, 57361),
            (KittyFunctionalKey::Pause, 57362),
            (KittyFunctionalKey::Menu, 57363),
            (KittyFunctionalKey::Kp0, 57399),
            (KittyFunctionalKey::Kp9, 57408),
            (KittyFunctionalKey::KpDecimal, 57409),
            (KittyFunctionalKey::KpDivide, 57410),
            (KittyFunctionalKey::KpMultiply, 57411),
            (KittyFunctionalKey::KpSubtract, 57412),
            (KittyFunctionalKey::KpAdd, 57413),
            (KittyFunctionalKey::KpEnter, 57414),
            (KittyFunctionalKey::KpEqual, 57415),
            (KittyFunctionalKey::KpSeparator, 57416),
            (KittyFunctionalKey::KpLeft, 57417),
            (KittyFunctionalKey::KpBegin, 57427),
            (KittyFunctionalKey::MediaPlay, 57428),
            (KittyFunctionalKey::MediaReverse, 57431),
            (KittyFunctionalKey::MuteVolume, 57440),
            (KittyFunctionalKey::LeftShift, 57441),
            (KittyFunctionalKey::LeftSuper, 57444),
            (KittyFunctionalKey::RightShift, 57447),
            (KittyFunctionalKey::RightMeta, 57452),
            (KittyFunctionalKey::IsoLevel3Shift, 57453),
            (KittyFunctionalKey::IsoLevel5Shift, 57454),
        ];

        for (key, expected) in table {
            assert_eq!(key.codepoint(), expected, "{key:?}");
        }
    }

    #[test]
    fn numpad_navigation_takes_precedence_over_physical_digit_when_numlock_is_off() {
        assert_eq!(
            KittyFunctionalKey::from_winit(
                &WinitKey::Named(NamedKey::ArrowLeft),
                PhysicalKey::Code(KeyCode::Numpad4),
                KeyLocation::Numpad,
            ),
            Some(KittyFunctionalKey::KpLeft)
        );
        assert_eq!(
            KittyFunctionalKey::from_winit(
                &WinitKey::Character("4".into()),
                PhysicalKey::Code(KeyCode::Numpad4),
                KeyLocation::Numpad,
            ),
            Some(KittyFunctionalKey::Kp4)
        );
    }
}

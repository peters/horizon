//! Keyboard and paste modes that travel from a home terminal to its mirrors.

use std::fmt::Write as _;

use alacritty_terminal::term::TermMode;
use horizon_sync_protocol::{
    INPUT_MODE_ALT_SCREEN, INPUT_MODE_APP_CURSOR, INPUT_MODE_APP_KEYPAD, INPUT_MODE_BRACKETED_PASTE,
    kitty_keyboard_flags, with_kitty_keyboard_flags,
};

/// Kitty flag values in protocol order: 1, 2, 4, 8, 16.
const KITTY_FLAG_MODES: [TermMode; 5] = [
    TermMode::DISAMBIGUATE_ESC_CODES,
    TermMode::REPORT_EVENT_TYPES,
    TermMode::REPORT_ALTERNATE_KEYS,
    TermMode::REPORT_ALL_KEYS_AS_ESC,
    TermMode::REPORT_ASSOCIATED_TEXT,
];

/// Resets every mode that [`input_mode_vt_bytes`] sets.
pub(super) const INPUT_MODE_RESET: &[u8] = b"\x1b[?1l\x1b>\x1b[?2004l\x1b[=0;1u";

pub(super) fn input_modes_from_term_mode(mode: TermMode) -> u32 {
    let mut modes = 0;
    for (flag, bit) in [
        (TermMode::APP_CURSOR, INPUT_MODE_APP_CURSOR),
        (TermMode::APP_KEYPAD, INPUT_MODE_APP_KEYPAD),
        (TermMode::BRACKETED_PASTE, INPUT_MODE_BRACKETED_PASTE),
        (TermMode::ALT_SCREEN, INPUT_MODE_ALT_SCREEN),
    ] {
        if mode.contains(flag) {
            modes |= bit;
        }
    }
    let kitty = KITTY_FLAG_MODES
        .iter()
        .enumerate()
        .filter(|(_, flag)| mode.contains(**flag))
        .fold(0, |flags, (index, _)| flags | (1 << index));
    with_kitty_keyboard_flags(modes, kitty)
}

/// VT sequences that set `modes` on a terminal after [`INPUT_MODE_RESET`].
pub(super) fn input_mode_vt_bytes(modes: u32) -> Vec<u8> {
    let mut out = String::new();
    if modes & INPUT_MODE_APP_CURSOR != 0 {
        out.push_str("\x1b[?1h");
    }
    if modes & INPUT_MODE_APP_KEYPAD != 0 {
        out.push_str("\x1b=");
    }
    if modes & INPUT_MODE_BRACKETED_PASTE != 0 {
        out.push_str("\x1b[?2004h");
    }
    let kitty = kitty_keyboard_flags(modes);
    if kitty != 0 {
        let _ = write!(out, "\x1b[={kitty};1u");
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi;

    use super::*;
    use crate::terminal::TerminalDimensions;

    fn term_after(bytes: &[u8]) -> Term<alacritty_terminal::event::VoidListener> {
        let config = Config {
            kitty_keyboard: true,
            ..Config::default()
        };
        let mut term = Term::new(
            config,
            &TerminalDimensions::new(4, 20),
            alacritty_terminal::event::VoidListener,
        );
        ansi::Processor::<ansi::StdSyncHandler>::default().advance(&mut term, bytes);
        term
    }

    #[test]
    fn home_modes_survive_the_trip_to_a_mirror() {
        let home = term_after(b"\x1b[?1h\x1b=\x1b[?2004h\x1b[>11u");
        let modes = input_modes_from_term_mode(*home.mode());
        assert_eq!(kitty_keyboard_flags(modes), 11);

        let mut bytes = INPUT_MODE_RESET.to_vec();
        bytes.extend(input_mode_vt_bytes(modes));
        let mirror = term_after(&bytes);
        let carried =
            TermMode::APP_CURSOR | TermMode::APP_KEYPAD | TermMode::BRACKETED_PASTE | TermMode::KITTY_KEYBOARD_PROTOCOL;
        assert_eq!(*mirror.mode() & carried, *home.mode() & carried);
    }

    #[test]
    fn reset_clears_modes_that_the_home_turned_off() {
        let mut bytes = input_mode_vt_bytes(input_modes_from_term_mode(
            TermMode::APP_CURSOR | TermMode::BRACKETED_PASTE | TermMode::DISAMBIGUATE_ESC_CODES,
        ));
        bytes.extend_from_slice(INPUT_MODE_RESET);
        let mirror = term_after(&bytes);
        assert!(!mirror.mode().intersects(
            TermMode::APP_CURSOR | TermMode::APP_KEYPAD | TermMode::BRACKETED_PASTE | TermMode::KITTY_KEYBOARD_PROTOCOL
        ));
    }
}

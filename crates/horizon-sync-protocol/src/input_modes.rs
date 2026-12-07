//! Bits of `ScreenSnapshot::input_modes`: the keyboard and paste modes of the home terminal.
//!
//! A viewer applies them to its mirror so that it encodes keys and pastes as the home terminal does.

/// Application cursor keys (`DECCKM`, `CSI ? 1 h`).
pub const INPUT_MODE_APP_CURSOR: u32 = 1 << 0;
/// Application keypad (`DECKPAM`, `ESC =`).
pub const INPUT_MODE_APP_KEYPAD: u32 = 1 << 1;
/// Bracketed paste (`CSI ? 2004 h`).
pub const INPUT_MODE_BRACKETED_PASTE: u32 = 1 << 2;
const KITTY_FLAGS_SHIFT: u32 = 3;
const KITTY_FLAGS_MASK: u32 = 0x1f;
/// Alternate screen buffer (`CSI ? 1049 h`).
pub const INPUT_MODE_ALT_SCREEN: u32 = 1 << 8;
/// Every bit that the protocol defines. Sanitization clears the other bits.
pub const INPUT_MODES_KNOWN: u32 = INPUT_MODE_APP_CURSOR
    | INPUT_MODE_APP_KEYPAD
    | INPUT_MODE_BRACKETED_PASTE
    | (KITTY_FLAGS_MASK << KITTY_FLAGS_SHIFT)
    | INPUT_MODE_ALT_SCREEN;

/// Kitty keyboard protocol flags (`CSI = flags u`, values 1 to 31) stored in `modes`.
#[must_use]
pub const fn kitty_keyboard_flags(modes: u32) -> u32 {
    (modes >> KITTY_FLAGS_SHIFT) & KITTY_FLAGS_MASK
}

/// `modes` with the Kitty keyboard protocol flags replaced by `flags`. Flags above 31 are dropped.
#[must_use]
pub const fn with_kitty_keyboard_flags(modes: u32, flags: u32) -> u32 {
    (modes & !(KITTY_FLAGS_MASK << KITTY_FLAGS_SHIFT)) | ((flags & KITTY_FLAGS_MASK) << KITTY_FLAGS_SHIFT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kitty_flags_round_trip_without_touching_other_bits() {
        let modes = with_kitty_keyboard_flags(INPUT_MODE_BRACKETED_PASTE, 0b1_1011);
        assert_eq!(kitty_keyboard_flags(modes), 0b1_1011);
        assert_eq!(modes & INPUT_MODE_BRACKETED_PASTE, INPUT_MODE_BRACKETED_PASTE);
        assert_eq!(modes & !INPUT_MODES_KNOWN, 0);
        assert_eq!(kitty_keyboard_flags(with_kitty_keyboard_flags(modes, 0)), 0);
        assert_eq!(kitty_keyboard_flags(with_kitty_keyboard_flags(0, 0xff)), 0x1f);
    }
}

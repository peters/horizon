//! Shared classification of terminal foreground and background colors.

use super::TerminalColor;

const XTERM_CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
const MIN_SPREAD: u8 = 20;

/// Use the same threshold for truecolor and the xterm color cube.
/// Default colors carry no evidence of an accent.
pub(crate) const fn is_chromatic_color(color: TerminalColor) -> bool {
    let (r, g, b) = match color {
        TerminalColor::Rgb(r, g, b) => (r, g, b),
        TerminalColor::Ansi(1..=6 | 9..=14) => return true,
        TerminalColor::Ansi(index @ 16..=231) => {
            let cube = (index - 16) as usize;
            (
                XTERM_CUBE_LEVELS[cube / 36],
                XTERM_CUBE_LEVELS[(cube / 6) % 6],
                XTERM_CUBE_LEVELS[cube % 6],
            )
        }
        TerminalColor::Ansi(0 | 7 | 8 | 15 | 232..=255)
        | TerminalColor::DefaultForeground
        | TerminalColor::DefaultBackground => return false,
    };
    r.abs_diff(g) >= MIN_SPREAD || g.abs_diff(b) >= MIN_SPREAD || b.abs_diff(r) >= MIN_SPREAD
}

/// Return `true` for the default foreground or a gray that a color theme
/// writes in its place, for example Codex's own text color in a themed
/// terminal.
pub(crate) const fn is_neutral_foreground(color: TerminalColor) -> bool {
    !matches!(color, TerminalColor::DefaultBackground) && !is_chromatic_color(color)
}

#[cfg(test)]
mod tests {
    use super::{TerminalColor, is_chromatic_color, is_neutral_foreground};

    #[test]
    fn only_ansi_accents_have_color() {
        for index in 0..=u8::MAX {
            let neutral = matches!(index, 0 | 7 | 8 | 15 | 16 | 59 | 102 | 145 | 188 | 231..=255);
            assert_eq!(is_chromatic_color(TerminalColor::Ansi(index)), !neutral, "{index}");
        }
        assert!(!is_chromatic_color(TerminalColor::DefaultForeground));
        assert!(!is_chromatic_color(TerminalColor::DefaultBackground));
    }

    #[test]
    fn any_two_channels_twenty_apart_are_enough() {
        for (high, expected) in [(119, false), (120, true)] {
            for (r, g, b) in [(100, high, 110), (110, 100, high), (high, 110, 100)] {
                assert_eq!(is_chromatic_color(TerminalColor::Rgb(r, g, b)), expected);
            }
        }
    }

    #[test]
    fn a_theme_gray_is_a_neutral_foreground() {
        for color in [
            TerminalColor::DefaultForeground,
            TerminalColor::Rgb(224, 230, 241),
            TerminalColor::Ansi(7),
            TerminalColor::Ansi(250),
        ] {
            assert!(is_neutral_foreground(color), "{color:?}");
        }
        for color in [
            TerminalColor::DefaultBackground,
            TerminalColor::Rgb(99, 168, 248),
            TerminalColor::Ansi(4),
        ] {
            assert!(!is_neutral_foreground(color), "{color:?}");
        }
    }
}

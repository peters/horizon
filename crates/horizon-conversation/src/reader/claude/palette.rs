//! The color sets that Claude Code paints its prompts and controls with.
//!
//! The colors change with the theme and with the program version, so each
//! entry is one theme of one version. A screen must match one entry in full.

use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine};

use TerminalColor::{Ansi, Rgb};

// Color roles change together. In particular only the dark indexed palette
// dims the hook, field marker and hints, never the prompts on the band.
pub(super) struct Palette {
    pub(super) band: TerminalColor,
    pub(super) muted: TerminalColor,
    pub(super) automatic: &'static [TerminalColor],
    pub(super) plan: &'static [TerminalColor],
    pub(super) sent: TerminalColor,
    pub(super) rule: TerminalColor,
    pub(super) hint: CellAttributes,
}

const DARK: Palette = Palette {
    band: Rgb(50, 50, 50),
    muted: Rgb(168, 168, 168),
    automatic: &[Rgb(255, 193, 7), Rgb(255, 204, 0)],
    plan: &[Rgb(72, 150, 140), Rgb(102, 153, 153)],
    sent: Rgb(255, 255, 255),
    rule: Rgb(136, 136, 136),
    hint: CellAttributes::NONE,
};
const LIGHT: Palette = Palette {
    band: Rgb(240, 240, 240),
    muted: Rgb(95, 95, 95),
    automatic: &[Rgb(128, 76, 0)],
    plan: &[Rgb(0, 76, 76)],
    sent: Rgb(0, 0, 0),
    rule: Rgb(138, 138, 138),
    hint: CellAttributes::NONE,
};
const INDEXED_DARK: Palette = Palette {
    band: Ansi(8),
    muted: Ansi(7),
    automatic: &[Ansi(11)],
    plan: &[Ansi(14)],
    sent: Ansi(15),
    rule: Ansi(7),
    hint: CellAttributes::DIM,
};
const INDEXED_LIGHT: Palette = Palette {
    band: Ansi(7),
    muted: Ansi(8),
    automatic: &[Ansi(3)],
    plan: &[Ansi(6)],
    sent: Ansi(0),
    rule: Ansi(7),
    hint: CellAttributes::NONE,
};

/// The light themes do not dim the hint text in an empty input field. They
/// paint it in the muted color, which typed text never has.
pub(super) fn is_field_hint(run: &StyleRun) -> bool {
    run.attributes.is_empty()
        && (run.fg == Ansi(8) || matches!(run.fg, Rgb(..)) && PALETTES.iter().any(|colors| colors.muted == run.fg))
}

/// The input field row with its hint text dimmed, as the dark themes paint it.
pub(crate) fn with_dim_field_hint(field: &TerminalLine) -> TerminalLine {
    let mut field = field.clone();
    for run in &mut field.runs {
        if is_field_hint(run) {
            run.fg = TerminalColor::DefaultForeground;
            run.attributes = CellAttributes::DIM;
        }
    }
    field
}

/// Two entries can share a band, so a search must try each entry.
pub(super) const PALETTES: [Palette; 8] = [
    // Claude Code 2.1.355.
    DARK,
    LIGHT,
    Palette {
        band: Rgb(232, 232, 232),
        automatic: &[Rgb(178, 76, 0)],
        plan: &[Rgb(45, 76, 90)],
        ..LIGHT
    },
    INDEXED_DARK,
    INDEXED_LIGHT,
    // Earlier versions. A restored terminal can still show them.
    Palette {
        band: Rgb(55, 55, 55),
        muted: Rgb(153, 153, 153),
        ..DARK
    },
    Palette {
        muted: Rgb(102, 102, 102),
        automatic: &[Rgb(150, 108, 30)],
        plan: &[Rgb(0, 102, 102)],
        ..LIGHT
    },
    Palette {
        band: Rgb(220, 220, 220),
        muted: Rgb(102, 102, 102),
        automatic: &[Rgb(255, 153, 0)],
        plan: &[Rgb(51, 102, 102)],
        ..LIGHT
    },
];

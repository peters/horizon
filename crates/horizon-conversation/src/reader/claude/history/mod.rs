//! Claude Code history integrity: start-screen / redrawn-banner chrome removal,
//! `/clear` and `/compact` session dividers, and Ink viewport redraw turn
//! deduplication.
//!
//! Every drop or divider rule here requires a structural signal (column
//! position, terminal cell styling, and surrounding banner/block context)
//! proved from real Claude Code recordings and preserves equal-looking real
//! user or agent content, including unfenced continuation lines.

pub(super) mod banners;
pub(super) mod dedup;
pub(super) mod local_commands;

use crate::reader::common::{parse_tool_call, trim_spaces};
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine};

use super::is_result_hook;

pub(crate) use banners::{
    CONVERSATION_CLEARED_LABEL, CONVERSATION_COMPACTED_LABEL, ClaudeHistoryPrepass, is_banner_notice_line,
    is_proved_compacted_saved_path_line, preprocess_claude_history,
};
pub(crate) use dedup::{ClaudeTurn, dedup_claude_redraw_turns};
pub(crate) use local_commands::{
    CLAUDE_LOCAL_HOOK_PREFIX, is_inside_claude_agent_turn, is_proved_claude_local_command_echo,
    is_proved_claude_person_prompt_line, is_proved_paired_local_command_result, update_claude_tool_call_state,
};

pub(super) fn starts_with_col0_claude_marker(plain: &str) -> bool {
    plain.starts_with("❯ ")
        || plain.starts_with("❯\u{00A0}")
        || plain.starts_with("● ")
        || plain.starts_with("⏺ ")
        || is_result_hook(plain)
}

pub(super) fn marker_opens_prose(plain: &str, plain_slice: &[String], idx: usize, body_end: usize) -> bool {
    if plain.starts_with("❯ ") || plain.starts_with("❯\u{00A0}") {
        return true;
    }
    if let Some(rest) = plain.strip_prefix("● ").or_else(|| plain.strip_prefix("⏺ ")) {
        if parse_tool_call(rest).is_some() {
            return false;
        }
        let trimmed = trim_spaces(rest);
        if trimmed.chars().count() <= 40 && idx + 1 < body_end && is_result_hook(&plain_slice[idx + 1]) {
            return false;
        }
        return !trimmed.is_empty();
    }
    false
}

pub(super) fn leading_spaces(plain: &str) -> usize {
    plain.bytes().take_while(|&b| b == b' ').count()
}

pub(super) fn is_block_drawing_char(ch: char) -> bool {
    ('\u{2580}'..='\u{259F}').contains(&ch)
}

/// Minimum RGB channel spread (`max - min`) required to classify a color as a
/// chromatic Claude Code accent rather than a grey/white/black tone.
const ACCENT_MIN_CHROMA: u8 = 20;

/// Standard xterm 6-level channel values for the 256-color 6x6x6 cube (`16..=231`).
const XTERM_CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

pub(super) fn is_muted_fg(color: TerminalColor, attrs: CellAttributes) -> bool {
    if attrs.contains(CellAttributes::DIM) {
        return true;
    }
    match color {
        TerminalColor::Ansi(8 | 240..=250) => true,
        TerminalColor::Rgb(r, g, b) => r.abs_diff(g) <= 8 && g.abs_diff(b) <= 8 && (80..=195).contains(&r),
        TerminalColor::DefaultForeground | TerminalColor::DefaultBackground | TerminalColor::Ansi(_) => false,
    }
}

/// Return `true` when `color` is a non-muted chromatic accent foreground color
/// across Claude Code's recorded color depths:
/// - Truecolor (24-bit RGB): chromatic non-grey RGB (`max - min >= 20`, e.g.
///   recorded `RGB(177, 185, 249)`), excluding muted grey `RGB(153, 153, 153)`
///   and near-achromatic greys/white/black.
/// - 256-color (`16..=231` 6x6x6 cube): mapped to its xterm RGB triplet and
///   checked with the same chroma threshold (e.g. recorded `Ansi(153)`),
///   excluding the six grey cube entries (`16, 59, 102, 145, 188, 231`) and the
///   entire greyscale ramp (`232..=255`, including recorded muted `Ansi(246)`).
/// - 16-color (`0..=15`): chromatic ANSI indices (`1..=6 | 9..=14`), excluding
///   black/white/grey (`0, 7, 8, 15`, where `8` is 16-color muted grey).
/// - Never matches `DefaultForeground` or `DefaultBackground`.
pub(super) const fn is_claude_accent_fg(color: TerminalColor) -> bool {
    match color {
        TerminalColor::Rgb(r, g, b) => is_chromatic_rgb(r, g, b),
        TerminalColor::Ansi(index) => match index {
            1..=6 | 9..=14 => true,
            16..=231 => {
                let cube = (index - 16) as usize;
                let r = XTERM_CUBE_LEVELS[cube / 36];
                let g = XTERM_CUBE_LEVELS[(cube / 6) % 6];
                let b = XTERM_CUBE_LEVELS[cube % 6];
                is_chromatic_rgb(r, g, b)
            }
            0 | 7 | 8 | 15 | 232..=255 => false,
        },
        TerminalColor::DefaultForeground | TerminalColor::DefaultBackground => false,
    }
}

const fn is_chromatic_rgb(r: u8, g: u8, b: u8) -> bool {
    let max = if r >= g && r >= b {
        r
    } else if g >= b {
        g
    } else {
        b
    };
    let min = if r <= g && r <= b {
        r
    } else if g <= b {
        g
    } else {
        b
    };
    max.saturating_sub(min) >= ACCENT_MIN_CHROMA
}

pub(super) fn run_at_byte(line: &TerminalLine, byte_offset: usize) -> Option<&StyleRun> {
    line.runs
        .iter()
        .find(|run| byte_offset >= run.start && byte_offset < run.end)
}

pub(super) fn all_visible_runs_match(
    line: &TerminalLine,
    start: usize,
    end: usize,
    pred: impl Fn(&StyleRun) -> bool,
) -> bool {
    let clamped_end = end.min(line.text.len());
    if start >= clamped_end {
        return false;
    }
    let mut saw_visible = false;
    for run in &line.runs {
        if run.end <= start || run.start >= clamped_end {
            continue;
        }
        let lo = run.start.max(start);
        let hi = run.end.min(clamped_end);
        let Some(slice) = line.text.get(lo..hi) else {
            continue;
        };
        if slice.chars().any(|ch| !ch.is_whitespace()) {
            saw_visible = true;
            if !pred(run) {
                return false;
            }
        }
    }
    saw_visible
}

pub(super) fn starts_with_list_or_box(trimmed: &str) -> bool {
    trimmed.starts_with("- ")
        || trimmed.starts_with("• ")
        || trimmed.starts_with('│')
        || trimmed.starts_with('┌')
        || trimmed.starts_with('╭')
}

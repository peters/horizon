//! Claude Code history integrity: start-screen / redrawn-banner chrome removal,
//! the dividers of a clear and of a `/compact`, and Ink viewport redraw turn
//! deduplication.
//!
//! Every drop or divider rule here requires a structural signal (column
//! position, terminal cell styling, and surrounding banner/block context)
//! proved from real Claude Code recordings and preserves equal-looking real
//! user or agent content, including unfenced continuation lines.

pub(super) mod banners;
mod clear_mark;
pub(super) mod dedup;
mod local_actions;
mod local_command_wrap;
pub(super) mod local_commands;
pub(super) mod notices;
mod open_notice;
pub(super) mod position;
mod session_dedup;
mod session_parts;
mod thinking;
mod time_row;
pub(super) mod welcome;

pub(crate) use crate::reader::input::is_chromatic_color as is_claude_accent_fg;
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine};

use super::is_result_hook;

pub(crate) use banners::{
    CONVERSATION_CLEARED_LABEL, CONVERSATION_COMPACTED_LABEL, ClaudeHistoryPrepass, preprocess_claude_history,
};
pub(crate) use clear_mark::{floor_below_clear, take_clears};
pub(crate) use dedup::{ClaudeTurn, RedrawSeam};
pub(crate) use local_commands::{
    ProvedLocalCommandResultKind, is_proved_claude_person_prompt_line, prove_claude_local_command_pair_for_result,
    prove_claude_orphaned_model_result,
};
pub(crate) use notices::{CompactedPathNote, claude_banner_preamble_end_after, is_proved_compacted_notice_line};
pub(crate) use position::{ClaudeLinePosition, ClaudeLinePositions};
pub(crate) use session_dedup::dedup_sessions;

pub(super) fn starts_with_col0_claude_marker(plain: &str) -> bool {
    plain.starts_with("❯ ")
        || plain.starts_with("❯\u{00A0}")
        || plain.starts_with("● ")
        || plain.starts_with("⏺ ")
        || is_result_hook(plain)
}

pub(super) fn leading_spaces(plain: &str) -> usize {
    plain.bytes().take_while(|&b| b == b' ').count()
}

pub(super) fn is_block_drawing_char(ch: char) -> bool {
    ('\u{2580}'..='\u{259F}').contains(&ch)
}

pub(crate) fn is_muted_fg(color: TerminalColor, attrs: CellAttributes) -> bool {
    if attrs.contains(CellAttributes::DIM) {
        return true;
    }
    match color {
        TerminalColor::Ansi(8 | 240..=250) => true,
        TerminalColor::Rgb(r, g, b) => r.abs_diff(g) <= 8 && g.abs_diff(b) <= 8 && (80..=195).contains(&r),
        TerminalColor::DefaultForeground | TerminalColor::DefaultBackground | TerminalColor::Ansi(_) => false,
    }
}

pub(crate) fn run_at_byte(line: &TerminalLine, byte_offset: usize) -> Option<&StyleRun> {
    line.runs
        .iter()
        .find(|run| byte_offset >= run.start && byte_offset < run.end)
}

pub(crate) fn all_visible_runs_match(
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

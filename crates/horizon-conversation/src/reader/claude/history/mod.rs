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
pub(super) mod notices;

use crate::reader::common::{parse_tool_call, trim_spaces};
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine};

use super::is_result_hook;

pub(crate) use banners::{
    CONVERSATION_CLEARED_LABEL, CONVERSATION_COMPACTED_LABEL, ClaudeHistoryPrepass, preprocess_claude_history,
};
pub(crate) use dedup::{ClaudeTurn, dedup_claude_redraw_turns};
pub(crate) use notices::{claude_banner_notices_end, is_proved_compacted_saved_path_line};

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

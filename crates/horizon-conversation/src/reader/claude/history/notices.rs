//! Claude Code start-screen and redrawn-banner notice chrome classification.
//!
//! Used by both [`super::banners`] (to strip start-screen notice chrome after a
//! proved banner and establish banner-to-`/clear` and banner-to-`/compact`
//! adjacency) and [`crate::reader::model_info`] (to keep the redrawn banner's
//! model evidence across notices immediately before `❯ /clear`).
//!
//! Two layers classify notice lines after a proved banner:
//! 1. **Recorded text/style-specific notices**: `∷ Auto mode ...` (column 0,
//!    muted `∷` and muted italic body/continuations), `⚠ ... · run /...`
//!    (column 0, colored warning glyph), `<N> more notice(s) hidden (ctrl+o to
//!    expand)` (indent 2, muted), and indented update/limit notices.
//! 2. **Bounded generic start-screen notices**: unknown start-screen notices
//!    (for example a privacy or seasonal banner notice) that appear between a
//!    proved banner and the first column-0 conversation marker, have
//!    notice-like layout (indent 1..=2 non-list text, left-bar callout lines
//!    `│`/`┃`/`▎`/`▏`/`▍` at indent 0..=2, or column-0 `⚠ `/`ℹ `/`∷ ` lines),
//!    are not conversation markers, borders, hints, or code fences, and stay
//!    within [`MAX_GENERIC_BANNER_NOTICE_LINES`] non-empty lines and
//!    [`MAX_GENERIC_BANNER_NOTICE_SCAN_LINES`] total lines. If a generic block
//!    exceeds the bound, none of its lines are stripped.

use crate::reader::common::{is_banner_line, is_border, is_empty_prompt_line, is_hint_line, parse_status, trim_spaces};
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;

use super::local_commands::is_proved_claude_person_prompt_line;
use super::open_notice::open_notice_end;
use super::position::{ClaudeLinePosition, ClaudeLinePositions};
use super::{
    all_visible_runs_match, is_claude_accent_fg, is_muted_fg, leading_spaces, run_at_byte,
    starts_with_col0_claude_marker, starts_with_list_or_box,
};

/// Maximum number of non-empty generic (unknown-text) notice lines accepted
/// between a proved Claude Code startup/redrawn banner and the first
/// conversation marker.
pub(crate) const MAX_GENERIC_BANNER_NOTICE_LINES: usize = 8;

/// Maximum total lines (including blank separators) scanned when checking a
/// generic start-screen notice run after a proved banner.
const MAX_GENERIC_BANNER_NOTICE_SCAN_LINES: usize = 16;

/// Maximum consecutive blank lines permitted inside a generic notice run.
const MAX_GENERIC_BANNER_NOTICE_BLANK_GAP: usize = 2;

/// Return `true` when `plain` + `terminal_line` match Claude Code's proved
/// `∷ Conversation compacted` divider line: column 0, muted `∷` glyph, and
/// italic muted body text.
#[must_use]
pub(crate) fn is_proved_compacted_notice_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with("∷ Conversation compacted") {
        return false;
    }
    let Some(glyph_run) = run_at_byte(terminal_line, 0) else {
        return false;
    };
    if !is_muted_fg(glyph_run.fg, glyph_run.attributes) {
        return false;
    }
    let body_start = "∷ ".len();
    all_visible_runs_match(terminal_line, body_start, plain.len(), |run| {
        run.attributes.contains(CellAttributes::ITALIC) && is_muted_fg(run.fg, run.attributes)
    })
}

/// The muted note below a proved `∷ Conversation compacted` divider. It names
/// the file with the earlier messages. A long path starts on its own row.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum CompactedPathNote {
    #[default]
    None,
    /// The row above is the divider.
    Expected,
    /// The row above is part of the note.
    Open,
}

impl CompactedPathNote {
    /// Return `true` when the row is part of the note, and go to the next row.
    #[must_use]
    pub(crate) fn skips(&mut self, terminal_line: &TerminalLine) -> bool {
        // The layout pass marks two indented rows as code, so read the cells.
        let row = terminal_line.text.trim_end();
        let is_part =
            match self {
                Self::None => return false,
                Self::Expected => row
                    .strip_prefix("  Earlier messages are saved in")
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(' ')),
                Self::Open => row
                    .strip_prefix("  ")
                    .is_some_and(|rest| !rest.is_empty() && !rest.starts_with(' ')),
            } && all_visible_runs_match(terminal_line, 2, row.len(), |run| is_muted_fg(run.fg, run.attributes));
        *self = if is_part { Self::Open } else { Self::None };
        is_part
    }
}

/// Return `true` when `trimmed` is a `<N> more notice[s] hidden (ctrl+o to expand)` line.
#[must_use]
pub(crate) fn is_hidden_notice_count_line(trimmed: &str) -> bool {
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return false;
    }
    let rest = &trimmed[digits..];
    rest == " more notice hidden (ctrl+o to expand)" || rest == " more notices hidden (ctrl+o to expand)"
}

/// Result of checking for a standalone ANSI-proved start-screen notice block
/// (without a preceding 3-line logo banner).
pub(super) enum StandaloneNoticeOutcome {
    None,
    PendingAtTail,
    Stripped(usize),
}

/// Return the exclusive end index of the Claude Code startup/redrawn banner
/// lines and immediately following start-screen notices starting after
/// `header_idx`.
#[must_use]
pub(crate) fn claude_banner_preamble_end_after(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    header_idx: usize,
) -> usize {
    let mut after_banner = header_idx + 1;
    while after_banner < plain_slice.len() {
        let next_plain = &plain_slice[after_banner];
        let next = trim_spaces(next_plain);
        if next.is_empty()
            || starts_with_col0_claude_marker(next_plain)
            || !(is_banner_line(next) || next.to_lowercase().starts_with("tip:"))
        {
            break;
        }
        after_banner += 1;
    }
    claude_banner_notices_end(plain_slice, terminal_slice, positions, after_banner, plain_slice.len())
}

/// Return the exclusive end index of start-screen notice chrome immediately
/// following a proved Claude Code banner starting at `start_idx` within
/// `plain_slice[..body_end]`.
///
/// Shared by history banner stripping (`banners.rs`) and banner-to-`/clear`
/// model evidence (`model_info.rs`) so both enforce the exact same notice,
/// position, and bound rules.
#[must_use]
pub(crate) fn claude_banner_notices_end(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    start_idx: usize,
    body_end: usize,
) -> usize {
    let mut idx = start_idx;
    let mut last_notice_end = start_idx;
    let mut generic_used = 0usize;

    while idx < body_end {
        if !positions.is_boundary_or_preamble(idx) {
            break;
        }
        let plain = &plain_slice[idx];
        let trimmed = trim_spaces(plain);
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if is_notice_section_stop(plain, &terminal_slice[idx]) {
            break;
        }
        if let Some(next_idx) = match_notice_after_banner(plain_slice, terminal_slice, idx, body_end) {
            idx = next_idx;
            last_notice_end = idx;
            continue;
        }
        if let Some((next_idx, consumed)) =
            match_bounded_generic_notices(plain_slice, terminal_slice, positions, idx, body_end, generic_used)
        {
            generic_used += consumed;
            idx = next_idx;
            last_notice_end = idx;
            continue;
        }
        break;
    }

    last_notice_end
}

/// Clear all proved and bounded generic start-screen notice lines immediately
/// following a proved Claude Code banner at `start_idx`, returning the
/// exclusive index of the last cleared notice line.
pub(super) fn strip_banner_notices(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    start_idx: usize,
    body_end: usize,
) -> usize {
    let end = claude_banner_notices_end(plain_slice, terminal_slice, positions, start_idx, body_end);
    for line in &mut plain_slice[start_idx..end] {
        line.clear();
    }
    end
}

/// Strip an ANSI-proved start-screen notice block without a preceding 3-line
/// logo banner (when the logo scrolled off the top of a long session in
/// `LeadingPreamble`, or when an Ink resize/overlay redraw cuts in at the
/// notices at a `TurnBoundary` right before a proved column-0 `❯ ` prompt).
pub(super) fn try_strip_standalone_start_notices(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    idx: usize,
    body_end: usize,
) -> StandaloneNoticeOutcome {
    let pos = positions.at(idx);
    if !matches!(
        pos,
        ClaudeLinePosition::LeadingPreamble | ClaudeLinePosition::TurnBoundary
    ) {
        return StandaloneNoticeOutcome::None;
    }
    let is_leading_start =
        pos == ClaudeLinePosition::LeadingPreamble && (0..idx).all(|j| trim_spaces(&plain_slice[j]).is_empty());
    if is_leading_start && let Some(end) = open_notice_end(&terminal_slice[..body_end], idx) {
        for line in &mut plain_slice[idx..end] {
            line.clear();
        }
        return StandaloneNoticeOutcome::Stripped(end);
    }
    if !is_ansi_proved_start_notice_entry(plain_slice, terminal_slice, idx, body_end, is_leading_start) {
        return StandaloneNoticeOutcome::None;
    }
    let notice_end =
        scan_known_banner_notices_end(plain_slice, terminal_slice, positions, idx, body_end, is_leading_start);
    if notice_end <= idx {
        return StandaloneNoticeOutcome::None;
    }
    if pos == ClaudeLinePosition::TurnBoundary {
        let next_non_empty = (notice_end..body_end).find(|&j| !trim_spaces(&plain_slice[j]).is_empty());
        let Some(next_idx) = next_non_empty else {
            return StandaloneNoticeOutcome::PendingAtTail;
        };
        if !is_proved_claude_person_prompt_line(&plain_slice[next_idx], &terminal_slice[next_idx]) {
            return StandaloneNoticeOutcome::None;
        }
    }
    for line in &mut plain_slice[idx..notice_end] {
        line.clear();
    }
    StandaloneNoticeOutcome::Stripped(notice_end)
}

fn scan_known_banner_notices_end(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    mut idx: usize,
    body_end: usize,
    allow_leading_col0_update_tail: bool,
) -> usize {
    let mut last_matched = idx;
    let mut is_first = true;
    while idx < body_end {
        if !positions.is_boundary_or_preamble(idx) {
            break;
        }
        let plain = &plain_slice[idx];
        let trimmed = trim_spaces(plain);
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if is_notice_section_stop(plain, &terminal_slice[idx]) {
            break;
        }
        let allow_col0_tail = is_first && allow_leading_col0_update_tail;
        let next_idx = if allow_col0_tail {
            match_known_notice(plain_slice, terminal_slice, idx, body_end).or_else(|| {
                (!starts_with_list_or_box(trimmed) && leading_spaces(plain) <= 2)
                    .then(|| match_proved_wrapped_update_notice(plain_slice, terminal_slice, idx, body_end, true))
                    .flatten()
            })
        } else {
            match_known_notice(plain_slice, terminal_slice, idx, body_end)
        };
        let Some(next_idx) = next_idx else {
            break;
        };
        is_first = false;
        idx = next_idx;
        last_matched = idx;
    }
    last_matched
}

/// Advance past blank lines and proved known start-screen notices starting at
/// `start_idx` without consulting [`ClaudeLinePositions`].
///
/// Used by partial-banner proof (which runs during line-position classification
/// to verify that a mid-body partial banner tail is followed only by proved
/// start-screen notices before a proved column-0 `❯ ` person prompt).
pub(super) fn scan_known_notices_without_positions(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    mut idx: usize,
    body_end: usize,
) -> usize {
    let limit = body_end.min(idx + MAX_GENERIC_BANNER_NOTICE_SCAN_LINES + 8);
    let mut last_matched = idx;
    while idx < limit {
        let plain = &plain_slice[idx];
        let trimmed = trim_spaces(plain);
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if is_notice_section_stop(plain, &terminal_slice[idx]) {
            break;
        }
        let Some(next_idx) = match_notice_after_banner(plain_slice, terminal_slice, idx, body_end) else {
            break;
        };
        idx = next_idx;
        last_matched = idx;
    }
    last_matched
}

/// A known notice, or a notice row behind a colored bar. Only a proved banner
/// above it makes a colored bar a notice: a reply can also paint one.
fn match_notice_after_banner(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
) -> Option<usize> {
    if is_accent_bar_notice(&plain_slice[idx], &terminal_slice[idx]) {
        return Some(idx + 1);
    }
    match_known_notice(plain_slice, terminal_slice, idx, body_end)
}

/// A start-screen notice row behind a bar in the logo color at column 0.
fn is_accent_bar_notice(plain: &str, terminal_line: &TerminalLine) -> bool {
    plain.starts_with("▎ ")
        && run_at_byte(terminal_line, 0)
            .is_some_and(|run| run.fg != TerminalColor::DefaultForeground && !is_muted_fg(run.fg, run.attributes))
}

fn is_ansi_proved_start_notice_entry(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
    allow_leading_col0_update_tail: bool,
) -> bool {
    let plain = &plain_slice[idx];
    let terminal_line = &terminal_slice[idx];
    let trimmed = trim_spaces(plain);
    let indent_ok = if allow_leading_col0_update_tail {
        leading_spaces(plain) <= 2
    } else {
        leading_spaces(plain) == 2
    };
    if indent_ok
        && !starts_with_list_or_box(trimmed)
        && match_proved_wrapped_update_notice(plain_slice, terminal_slice, idx, body_end, true).is_some()
    {
        return true;
    }
    if !terminal_line.has_ansi() {
        return false;
    }
    is_proved_mcp_warning_notice(plain, terminal_line)
        || is_proved_auto_mode_notice_start(plain, terminal_line)
        || is_proved_hidden_notice_count_line(plain, terminal_line)
}

fn is_notice_section_stop(plain: &str, terminal_line: &TerminalLine) -> bool {
    starts_with_col0_claude_marker(plain)
        || is_proved_compacted_notice_line(plain, terminal_line)
        || parse_status(plain).is_some()
        || collapsed_tool(plain).is_some()
        || is_border(plain)
        || is_empty_prompt_line(plain)
        || is_hint_line(plain, false)
        || plain.starts_with('╭')
        || plain.starts_with('┌')
}

fn match_known_notice(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
) -> Option<usize> {
    let plain = &plain_slice[idx];
    let trimmed = trim_spaces(plain);

    // `∷ Auto mode ...` system notice and its italic muted continuation lines.
    if is_proved_auto_mode_notice_start(plain, &terminal_slice[idx]) {
        let mut next = idx + 1;
        while next < body_end && is_proved_auto_mode_notice_cont(&plain_slice[next], &terminal_slice[next]) {
            next += 1;
        }
        return Some(next);
    }
    // `⚠ N MCP servers need authentication · run /mcp`
    if is_proved_mcp_warning_notice(plain, &terminal_slice[idx]) {
        return Some(idx + 1);
    }
    // `<N> more notice(s) hidden (ctrl+o to expand)` (single or wrapped at narrow width).
    if let Some(next_idx) = match_proved_hidden_notice_count_span(plain_slice, terminal_slice, idx, body_end) {
        return Some(next_idx);
    }
    // Indented notice line (single or wrapped) immediately above
    // `<N> more notice(s) hidden` or matching a recorded banner notice suffix.
    if leading_spaces(plain) == 2
        && !starts_with_list_or_box(trimmed)
        && let Some(next_idx) = match_proved_wrapped_update_notice(plain_slice, terminal_slice, idx, body_end, false)
    {
        return Some(next_idx);
    }
    None
}

/// Match a bounded run of generic (unknown-text) start-screen notice lines
/// starting at `start_idx`.
///
/// Returns `Some((end_idx, non_empty_count))` only if the entire contiguous
/// generic notice run stays within `MAX_GENERIC_BANNER_NOTICE_LINES` (accounting
/// for `generic_used` already consumed after this banner) and
/// `MAX_GENERIC_BANNER_NOTICE_SCAN_LINES`. If the run exceeds either bound,
/// returns `None` so none of its lines are stripped.
fn match_bounded_generic_notices(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    start_idx: usize,
    body_end: usize,
    generic_used: usize,
) -> Option<(usize, usize)> {
    let remaining_budget = MAX_GENERIC_BANNER_NOTICE_LINES.saturating_sub(generic_used);
    if remaining_budget == 0 {
        return None;
    }

    let scan_limit = body_end.min(start_idx + MAX_GENERIC_BANNER_NOTICE_SCAN_LINES + 1);
    let mut scan = start_idx;
    let mut count = 0usize;
    let mut last_non_empty_end = start_idx;
    let mut blank_run = 0usize;

    while scan < scan_limit {
        if !positions.is_boundary_or_preamble(scan) {
            break;
        }
        let plain = &plain_slice[scan];
        let trimmed = trim_spaces(plain);
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run > MAX_GENERIC_BANNER_NOTICE_BLANK_GAP {
                break;
            }
            scan += 1;
            continue;
        }
        if is_notice_section_stop(plain, &terminal_slice[scan])
            || match_known_notice(plain_slice, terminal_slice, scan, body_end).is_some()
            || (count > 0 && is_banner_line(trimmed))
        {
            break;
        }
        if !is_generic_banner_notice_candidate(plain) {
            return None;
        }
        if scan - start_idx >= MAX_GENERIC_BANNER_NOTICE_SCAN_LINES || count >= remaining_budget {
            return None;
        }
        blank_run = 0;
        count += 1;
        scan += 1;
        last_non_empty_end = scan;
    }

    (count > 0).then_some((last_non_empty_end, count))
}

fn is_generic_banner_notice_candidate(plain: &str) -> bool {
    let trimmed = trim_spaces(plain);
    if trimmed.is_empty() || trimmed.starts_with("```") || trimmed.starts_with("~~~") || is_banner_line(trimmed) {
        return false;
    }
    let indent = leading_spaces(plain);
    let after_indent = &plain[indent..];

    // Left-bar callout / quote-style start-screen notice (`│ ...`, `┃ ...`, `▎ ...`).
    if indent <= 2 && matches!(after_indent.chars().next(), Some('│' | '┃' | '▎' | '▏' | '▍')) {
        return true;
    }
    // Column-0 notice glyph (`⚠ ...`, `ℹ ...`, `∷ ...`).
    if indent == 0 && (plain.starts_with("⚠ ") || plain.starts_with("ℹ ") || plain.starts_with("∷ ")) {
        return true;
    }
    // Standard Claude Code 1- or 2-space indented start-screen notice text.
    (1..=2).contains(&indent) && !starts_with_list_or_box(trimmed)
}

fn is_proved_hidden_notice_count_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if leading_spaces(plain) != 2 {
        return false;
    }
    let trimmed = &plain[2..];
    if !is_hidden_notice_count_line(trimmed) {
        return false;
    }
    all_visible_runs_match(terminal_line, 2, plain.len(), |run| is_muted_fg(run.fg, run.attributes))
}

fn is_proved_mcp_warning_notice(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with("⚠ ") || !plain.contains("· run /") {
        return false;
    }
    run_at_byte(terminal_line, 0).is_some_and(|run| run.fg != TerminalColor::DefaultForeground)
}

fn is_proved_auto_mode_notice_start(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with("∷ ") || plain.starts_with("∷ Conversation compacted") {
        return false;
    }
    let Some(glyph_run) = run_at_byte(terminal_line, 0) else {
        return false;
    };
    if glyph_run.bg != TerminalColor::DefaultBackground
        || (glyph_run.fg != TerminalColor::DefaultForeground && !is_muted_fg(glyph_run.fg, glyph_run.attributes))
    {
        return false;
    }
    all_visible_runs_match(terminal_line, "∷ ".len(), plain.len(), |run| {
        run.attributes.contains(CellAttributes::ITALIC) && is_muted_fg(run.fg, run.attributes)
    })
}

fn match_proved_hidden_notice_count_span(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
) -> Option<usize> {
    if is_proved_hidden_notice_count_line(&plain_slice[idx], &terminal_slice[idx]) {
        return Some(idx + 1);
    }
    if idx + 1 >= body_end || leading_spaces(&plain_slice[idx]) != 2 {
        return None;
    }
    let next_plain = &plain_slice[idx + 1];
    let next_indent = leading_spaces(next_plain);
    if next_indent > 2 || trim_spaces(next_plain).is_empty() || starts_with_col0_claude_marker(next_plain) {
        return None;
    }
    let first_muted = all_visible_runs_match(&terminal_slice[idx], 2, plain_slice[idx].len(), |run| {
        is_muted_fg(run.fg, run.attributes) && run.bg == TerminalColor::DefaultBackground
    });
    let second_muted = all_visible_runs_match(&terminal_slice[idx + 1], next_indent, next_plain.len(), |run| {
        is_muted_fg(run.fg, run.attributes) && run.bg == TerminalColor::DefaultBackground
    });
    if !first_muted || !second_muted {
        return None;
    }
    let first = &plain_slice[idx][2..];
    let second = &next_plain[next_indent..];
    let direct = format!("{first}{second}");
    let spaced = format!("{first} {second}");
    (is_hidden_notice_count_line(trim_spaces(&direct)) || is_hidden_notice_count_line(trim_spaces(&spaced)))
        .then_some(idx + 2)
}

fn match_proved_wrapped_update_notice(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
    require_ansi: bool,
) -> Option<usize> {
    if require_ansi {
        if is_proved_indented_update_notice_ansi(&plain_slice[idx], &terminal_slice[idx]) {
            return Some(idx + 1);
        }
    } else if is_proved_indented_update_notice(&plain_slice[idx], &terminal_slice[idx]) {
        return Some(idx + 1);
    }

    let max_span = body_end.min(idx + 6);
    let mut joined = String::new();
    let mut saw_accent_run = false;

    for row in idx..max_span {
        let plain = &plain_slice[row];
        let term = &terminal_slice[row];
        let indent = leading_spaces(plain);
        let trimmed = trim_spaces(plain);
        if trimmed.is_empty()
            || indent > 2
            || starts_with_col0_claude_marker(plain)
            || is_notice_section_stop(plain, term)
        {
            break;
        }
        if row > idx && match_proved_hidden_notice_count_span(plain_slice, terminal_slice, row, body_end).is_some() {
            if !require_ansi || term.has_ansi() {
                return Some(row);
            }
            break;
        }
        if term.has_ansi() {
            let styled_ok = all_visible_runs_match(term, indent, plain.len(), |run| {
                if run.bg != TerminalColor::DefaultBackground || !run.attributes.is_empty() {
                    return false;
                }
                if is_claude_accent_fg(run.fg) {
                    return true;
                }
                run.fg == TerminalColor::DefaultForeground || is_muted_fg(run.fg, run.attributes)
            });
            if !styled_ok {
                break;
            }
            if term.runs.iter().any(|run| is_claude_accent_fg(run.fg)) {
                saw_accent_run = true;
            }
        }

        if row == idx {
            joined.push_str(&plain[indent..]);
        } else if indent == 2 {
            if !joined.ends_with(' ') {
                joined.push(' ');
            }
            joined.push_str(&plain[2..]);
        } else {
            joined.push_str(plain);
        }

        let lower = trim_spaces(&joined).to_lowercase();
        if lower.ends_with("switch with /model.") && (!require_ansi || saw_accent_run) {
            return Some(row + 1);
        }
        if !require_ansi && (lower.contains("of your weekly limit") || lower.contains("· run /mcp")) {
            return Some(row + 1);
        }
    }
    None
}

fn is_proved_auto_mode_notice_cont(plain: &str, terminal_line: &TerminalLine) -> bool {
    let indent = leading_spaces(plain);
    if indent > 2 || trim_spaces(plain).is_empty() || starts_with_col0_claude_marker(plain) {
        return false;
    }
    all_visible_runs_match(terminal_line, indent, plain.len(), |run| {
        run.attributes.contains(CellAttributes::ITALIC) && is_muted_fg(run.fg, run.attributes)
    })
}

fn is_proved_indented_update_notice_ansi(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !terminal_line.has_ansi() || leading_spaces(plain) != 2 {
        return false;
    }
    let trimmed = &plain[2..];
    if starts_with_list_or_box(trimmed) {
        return false;
    }
    let lower = trimmed.to_lowercase();
    if !lower.ends_with("switch with /model.") {
        return false;
    }
    let Some(slash_pos) = plain.rfind("/model") else {
        return false;
    };
    let slash_end = slash_pos + "/model".len();
    let is_plain_notice_body = |run: &StyleRun| {
        run.bg == TerminalColor::DefaultBackground
            && run.attributes.is_empty()
            && (run.fg == TerminalColor::DefaultForeground || is_muted_fg(run.fg, run.attributes))
    };
    all_visible_runs_match(terminal_line, 2, slash_pos, is_plain_notice_body)
        && all_visible_runs_match(terminal_line, slash_pos, slash_end, |run| {
            is_claude_accent_fg(run.fg) && run.bg == TerminalColor::DefaultBackground && run.attributes.is_empty()
        })
        && all_visible_runs_match(terminal_line, slash_end, plain.len(), is_plain_notice_body)
}

fn is_proved_indented_update_notice(plain: &str, terminal_line: &TerminalLine) -> bool {
    if leading_spaces(plain) != 2 {
        return false;
    }
    let trimmed = &plain[2..];
    if starts_with_list_or_box(trimmed) {
        return false;
    }
    let lower = trimmed.to_lowercase();
    if lower.ends_with("switch with /model.") {
        return !terminal_line.has_ansi() || is_proved_indented_update_notice_ansi(plain, terminal_line);
    }
    lower.contains("of your weekly limit") || lower.contains("· run /mcp")
}

pub(super) fn strip_compact_echoes(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    start: usize,
    body_end: usize,
    has_compacted_notice: bool,
) -> (Option<usize>, Option<usize>) {
    let mut fallback_idx = None;
    let mut pending_compact_echo_start: Option<usize> = None;
    let mut idx = start;
    while idx < body_end {
        if !positions.is_boundary_or_preamble(idx) {
            idx += 1;
            continue;
        }
        let plain = &plain_slice[idx];
        let is_compact_cmd = plain
            .strip_prefix("❯ ")
            .or_else(|| plain.strip_prefix("❯\u{00A0}"))
            .is_some_and(|rest| trim_spaces(rest) == "/compact")
            && run_at_byte(&terminal_slice[idx], 0).is_some_and(|run| {
                run.fg != TerminalColor::DefaultForeground || run.bg != TerminalColor::DefaultBackground
            });
        if !is_compact_cmd {
            idx += 1;
            continue;
        }
        let next_non_empty = ((idx + 1)..body_end.min(idx + 3)).find(|&j| !trim_spaces(&plain_slice[j]).is_empty());
        let Some(res_idx) = next_non_empty else {
            if idx + 3 > body_end {
                pending_compact_echo_start = Some(pending_compact_echo_start.map_or(idx, |cur| cur.min(idx)));
            }
            idx += 1;
            continue;
        };
        if !is_proved_compact_result_line(&plain_slice[res_idx], &terminal_slice[res_idx]) {
            idx += 1;
            continue;
        }
        plain_slice[idx].clear();
        if !has_compacted_notice {
            fallback_idx = Some(idx);
        }
        let mut scan = res_idx;
        while scan < body_end && is_proved_compact_hook_line(&plain_slice[scan], &terminal_slice[scan]) {
            plain_slice[scan].clear();
            scan += 1;
        }
        if scan >= body_end {
            pending_compact_echo_start = Some(pending_compact_echo_start.map_or(idx, |cur| cur.min(idx)));
        }
        idx = scan;
    }
    (fallback_idx, pending_compact_echo_start)
}

fn is_proved_compact_hook_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    let indent = leading_spaces(plain);
    if indent > 2 {
        return false;
    }
    let rest = &plain[indent..];
    if !rest.starts_with('⎿') {
        return false;
    }
    run_at_byte(terminal_line, indent).is_some_and(|run| is_muted_fg(run.fg, run.attributes))
}

fn is_proved_compact_result_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !is_proved_compact_hook_line(plain, terminal_line) {
        return false;
    }
    let Some(pos) = plain.find("Compacted") else {
        return false;
    };
    let before = trim_spaces(&plain[leading_spaces(plain) + '⎿'.len_utf8()..pos]);
    if !before.is_empty() {
        return false;
    }
    run_at_byte(terminal_line, pos).is_some_and(|run| is_muted_fg(run.fg, run.attributes))
}

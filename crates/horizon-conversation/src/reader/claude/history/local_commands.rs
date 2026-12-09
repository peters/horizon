//! Claude Code local slash-command echo and result proof, hiding, and orphan
//! cleanup.
//!
//! # Proved local command pair rule
//!
//! Real Claude Code 2.1.340 recordings show that local commands do not all use
//! an accent foreground on their result value:
//! - `/model`: `❯ /model` + `  ⎿ \u{00A0}Set model to <accent>Sonnet 5.5`
//! - `/effort`: `❯ /effort` + `  ⎿ \u{00A0}Cancelled` or
//!   `  ⎿ \u{00A0}Set effort level to low ...` (plain default foreground)
//! - `/config`: `❯ /config` + `  ⎿ \u{00A0}Config dialog dismissed` (default fg)
//! - `/status`: `❯ /status` + `  ⎿ \u{00A0}Settings dialog dismissed` (default fg)
//!
//! Therefore, the value's foreground colour is NOT part of the proof for a
//! paired local command. Instead, the proved pair requires:
//! 1. **Echo row**: `has_ansi()`, column-0 `❯ ` / `❯\u{00A0}` with a non-default
//!    prompt background band (`RGB(55,55,55)`, `Ansi(237)`, or 16-color bg)
//!    spanning every visible run on the row, muted/default foreground on `❯`,
//!    and text containing only a known local command (`classify_local_command_echo`).
//! 2. **Turn-structure position**: outside fenced code blocks, not under a
//!    `● ToolName(...)` or collapsed tool header (`!in_tool_call`, which a local
//!    command echo does not clear), and not inside an agent turn closed by a
//!    subsequent `✻ <status>` footer with no intervening `●` / `⏺` / `❯` marker.
//! 3. **Result row directly below (`row + 1`)**: `has_ansi()`, exact
//!    `"  ⎿ \u{00A0}"` prefix, muted `⎿` glyph at byte 2 with default background
//!    and no bold/italic, and non-empty body on default background (any
//!    foreground colour). Any immediately following wrapped continuation lines
//!    at indent `>= 5` without a conversation marker belong to that result row.
//!
//! # Limits
//!
//! - Plain (unstyled) recordings without ANSI cell attributes never fire local
//!   command hiding or orphan stripping.
//! - A tool can emit arbitrary SGR including background colours, so turn-structure
//!   gating (`!in_tool_call`, `!in_fence`, not inside an agent turn) is required
//!   alongside the ANSI prompt band; in real Claude Code, tool output is also
//!   indented (`  ⎿ \u{00A0}` / 5 spaces) and agent continuation lines are
//!   indented by 2 spaces.
//! - Paired local command echoes are ordinary flow and never mark a redraw seam.

use crate::reader::common::{
    LocalCommandEcho, classify_local_command_echo, match_local_command_model_result_prefix, parse_status,
    parse_tool_call, trim_spaces, update_fence,
};
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;

use super::{
    all_visible_runs_match, is_claude_accent_fg, is_muted_fg, leading_spaces, run_at_byte,
    starts_with_col0_claude_marker,
};

/// Exact recorded Claude Code result-hook prefix: 2 spaces, `⎿`, space, NBSP.
pub(crate) const CLAUDE_LOCAL_HOOK_PREFIX: &str = "  ⎿ \u{00A0}";

/// Column indent of wrapped continuation lines under a `"  ⎿ \u{00A0}"` result row.
const RESULT_CONTINUATION_INDENT: usize = 5;

/// Return `true` when `plain` + `terminal_line` match a recorded Claude Code
/// person input-echo row: column-0 `❯ ` with non-empty text and the prompt
/// echo background band (`bg != DefaultBackground`, recorded as `RGB(55,55,55)`
/// or `Ansi(237)`) spanning every visible run on the row, with muted or default
/// foreground on `❯`.
#[must_use]
pub(crate) fn is_proved_claude_person_prompt_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !terminal_line.has_ansi() {
        return false;
    }
    let Some(rest) = plain.strip_prefix("❯ ").or_else(|| plain.strip_prefix("❯\u{00A0}")) else {
        return false;
    };
    if trim_spaces(rest).is_empty() {
        return false;
    }
    let Some(first_run) = run_at_byte(terminal_line, 0) else {
        return false;
    };
    let prompt_bg = first_run.bg;
    if prompt_bg == TerminalColor::DefaultBackground
        || (first_run.fg != TerminalColor::DefaultForeground && !is_muted_fg(first_run.fg, first_run.attributes))
    {
        return false;
    }
    all_visible_runs_match(terminal_line, 0, plain.len(), |run| run.bg == prompt_bg)
}

/// Return `Some(LocalCommandEcho)` when `plain` + `terminal_line` match a
/// proved Claude Code column-0 local slash-command echo row.
#[must_use]
pub(crate) fn is_proved_claude_local_command_echo(
    plain: &str,
    terminal_line: &TerminalLine,
) -> Option<LocalCommandEcho> {
    if !is_proved_claude_person_prompt_line(plain, terminal_line) {
        return None;
    }
    classify_local_command_echo(plain)
}

/// Return `true` when `plain` + `terminal_line` match a recorded Claude Code
/// local-command result row directly below a proved command echo row.
///
/// Requires `has_ansi()`, exact `"  ⎿ \u{00A0}"` prefix, muted `⎿` at byte 2
/// with default background and no bold/italic, and non-empty body on default
/// background. The value's foreground colour is intentionally unconstrained so
/// plain-foreground results (`/effort` `Cancelled` / `Set effort level to ...`,
/// `/config`, `/status`) and accented results (`/model`) share one proof.
#[must_use]
pub(crate) fn is_proved_paired_local_command_result(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !terminal_line.has_ansi() {
        return false;
    }
    let Some(body) = plain.strip_prefix(CLAUDE_LOCAL_HOOK_PREFIX) else {
        return false;
    };
    if trim_spaces(body).is_empty() {
        return false;
    }
    if !has_proved_muted_hook_glyph(terminal_line) {
        return false;
    }
    all_visible_runs_match(terminal_line, CLAUDE_LOCAL_HOOK_PREFIX.len(), plain.len(), |run| {
        run.bg == TerminalColor::DefaultBackground
    })
}

/// Track whether scanning is currently inside a Claude Code tool call
/// (`● ToolName(...)` or collapsed tool line).
///
/// A local slash-command echo (`❯ /model`, `❯ /effort`, ...) does NOT clear
/// `in_tool_call`, so tool output forging a command echo cannot escape the
/// active tool header.
pub(crate) fn update_claude_tool_call_state(in_tool_call: &mut bool, plain: &str, terminal_line: &TerminalLine) {
    if parse_status(plain).is_some() {
        *in_tool_call = false;
        return;
    }
    if let Some(rest) = plain.strip_prefix("● ").or_else(|| plain.strip_prefix("⏺ ")) {
        *in_tool_call = parse_tool_call(rest).is_some();
        return;
    }
    if collapsed_tool(plain).is_some() {
        *in_tool_call = true;
        return;
    }
    if let Some(body) = plain.strip_prefix(CLAUDE_LOCAL_HOOK_PREFIX)
        && (body.starts_with("Interrupted") || body.starts_with("User rejected"))
    {
        *in_tool_call = false;
        return;
    }
    let is_non_command_person_prompt = if terminal_line.has_ansi() {
        is_proved_claude_person_prompt_line(plain, terminal_line) && classify_local_command_echo(plain).is_none()
    } else {
        (plain.starts_with("❯ ") || plain.starts_with("❯\u{00A0}")) && classify_local_command_echo(plain).is_none()
    };
    if is_non_command_person_prompt {
        *in_tool_call = false;
    }
}

/// Check whether lines at `candidate_end..body_end` show a turn-completion
/// status (`✻ <Verb> for <dur>`) before any next `❯`, `●`, or `⏺` marker.
///
/// Returns `(inside_agent_turn, undecided)` where `undecided` is `true` when
/// the scan reached `body_end` without seeing either a status footer or a next
/// conversation marker (so a future appended status footer could still flip
/// the decision).
#[must_use]
fn check_inside_claude_agent_turn(plain_slice: &[String], candidate_end: usize, body_end: usize) -> (bool, bool) {
    for line in &plain_slice[candidate_end..body_end] {
        let trimmed = trim_spaces(line);
        if trimmed.is_empty() {
            continue;
        }
        if parse_status(line).is_some() {
            return (true, false);
        }
        if line.starts_with("❯ ") || line.starts_with("❯\u{00A0}") || line.starts_with("● ") || line.starts_with("⏺ ")
        {
            return (false, false);
        }
    }
    (false, true)
}

/// Return `true` when lines at `candidate_end..body_end` show a turn-completion
/// status (`✻ <Verb> for <dur>`) before any next `❯`, `●`, or `⏺` marker,
/// proving the candidate sat inside an open agent turn rather than at a turn
/// boundary.
#[must_use]
pub(crate) fn is_inside_claude_agent_turn(plain_slice: &[String], candidate_end: usize, body_end: usize) -> bool {
    check_inside_claude_agent_turn(plain_slice, candidate_end, body_end).0
}

/// Hide paired Claude Code local command echoes (`❯ /model`, `❯ /effort`,
/// `❯ /config`, `❯ /status`, etc.) and their immediate proved result rows
/// (plus wrapped result continuation lines).
///
/// Plain (unstyled) recordings are left untouched, and paired echoes never mark
/// a redraw seam.
///
/// Returns the earliest local command echo line index whose pairing, wrapped
/// continuation, or `is_inside_claude_agent_turn` boundary check could still be
/// affected by lines appended after `body_end`.
pub(crate) fn hide_proved_claude_local_command_echoes(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    start: usize,
    body_end: usize,
) -> Option<usize> {
    let mut pending_start: Option<usize> = None;
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_tool_call = false;
    let mut row = start;
    while row < body_end {
        let fence_before = in_fence;
        update_fence(&mut in_fence, trim_spaces(&plain_slice[row]));
        if in_fence != fence_before || in_fence.is_some() {
            row += 1;
            continue;
        }
        update_claude_tool_call_state(&mut in_tool_call, &plain_slice[row], &terminal_slice[row]);
        if in_tool_call {
            row += 1;
            continue;
        }
        let Some(cmd_kind) = is_proved_claude_local_command_echo(&plain_slice[row], &terminal_slice[row]) else {
            row += 1;
            continue;
        };
        let answer_row = (row + 1 < body_end
            && is_proved_paired_local_command_result(&plain_slice[row + 1], &terminal_slice[row + 1]))
        .then_some(row + 1);

        if matches!(cmd_kind, LocalCommandEcho::BareOverlay) && answer_row.is_none() {
            if row + 1 >= body_end {
                pending_start = Some(pending_start.map_or(row, |cur| cur.min(row)));
            }
            row += 1;
            continue;
        }

        let mut end_row = answer_row.map_or(row + 1, |idx| idx + 1);
        if answer_row.is_some() {
            while end_row < body_end && is_result_continuation_line(&plain_slice[end_row]) {
                end_row += 1;
            }
        }
        let (inside_agent_turn, undecided) = check_inside_claude_agent_turn(plain_slice, end_row, body_end);
        if end_row >= body_end || undecided {
            pending_start = Some(pending_start.map_or(row, |cur| cur.min(row)));
        }
        if inside_agent_turn {
            row += 1;
            continue;
        }

        for line in &mut plain_slice[row..end_row] {
            line.clear();
        }
        row = end_row;
    }
    pending_start
}

/// Strip proved unpaired local command result rows that remain after paired
/// local command echo hiding:
/// - Orphaned model/effort confirmations (`Set model to `, `Kept model as `,
///   `Set effort level to `) with the full recorded accent signature.
/// - Orphaned dismissal/cancel hook remnants (`<Name> dialog dismissed`,
///   `Cancelled`) only when immediately followed (skipping blank lines in the
///   original terminal slice) by a proved column-0 `❯` prompt row.
///
/// Rows inside code fences, rows under a tool header (`● ToolName(...)`), and
/// plain (unstyled) rows are never stripped. A stripped row is recorded as a
/// redraw seam only when it appeared *after* earlier non-empty body content in
/// the parse window AND the next non-empty line in the original terminal slice
/// is a proved Claude person prompt row.
/// Returns `(cleared_seams, pending_orphan_start)` where `pending_orphan_start`
/// is the earliest candidate orphan result row that had only blank lines after
/// it through `body_end` (so a future proved `❯` prompt could still trigger
/// stripping or seam marking).
pub(crate) fn strip_orphaned_local_command_results(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    start: usize,
    body_end: usize,
    first_non_empty_before_echo_hide: Option<usize>,
) -> (Vec<usize>, Option<usize>) {
    let mut cleared_seams = Vec::new();
    let mut pending_orphan_start: Option<usize> = None;
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_tool_call = false;
    for idx in start..body_end {
        let fence_before = in_fence;
        update_fence(&mut in_fence, trim_spaces(&plain_slice[idx]));
        if in_fence != fence_before || in_fence.is_some() {
            continue;
        }
        update_claude_tool_call_state(&mut in_tool_call, &plain_slice[idx], &terminal_slice[idx]);
        if in_tool_call {
            continue;
        }
        let is_model_orphan = is_proved_orphaned_model_result(&plain_slice[idx], &terminal_slice[idx]);
        let is_dismissed_orphan = !is_model_orphan
            && is_proved_orphaned_dismissed_or_cancelled_result(&plain_slice[idx], &terminal_slice[idx]);
        if !is_model_orphan && !is_dismissed_orphan {
            continue;
        }
        let next_non_empty = ((idx + 1)..body_end).find(|&j| !trim_spaces(&terminal_slice[j].text).is_empty());
        if next_non_empty.is_none() {
            pending_orphan_start = Some(pending_orphan_start.map_or(idx, |cur| cur.min(idx)));
        }
        let followed_by_person_prompt = next_non_empty.is_some_and(|j| {
            let raw_plain = terminal_slice[j].text.trim_end_matches([' ', '\t', '\r', '\u{00A0}']);
            is_proved_claude_person_prompt_line(raw_plain, &terminal_slice[j])
        });
        if is_dismissed_orphan && !followed_by_person_prompt {
            continue;
        }
        plain_slice[idx].clear();
        if first_non_empty_before_echo_hide.is_some_and(|first| first < idx) && followed_by_person_prompt {
            cleared_seams.push(idx);
        }
    }
    (cleared_seams, pending_orphan_start)
}

fn is_result_continuation_line(plain: &str) -> bool {
    let trimmed = trim_spaces(plain);
    !trimmed.is_empty()
        && leading_spaces(plain) >= RESULT_CONTINUATION_INDENT
        && !starts_with_col0_claude_marker(plain)
        && !trimmed.starts_with('⎿')
}

fn has_proved_muted_hook_glyph(terminal_line: &TerminalLine) -> bool {
    let Some(hook_run) = run_at_byte(terminal_line, 2) else {
        return false;
    };
    is_muted_fg(hook_run.fg, hook_run.attributes)
        && hook_run.bg == TerminalColor::DefaultBackground
        && !hook_run
            .attributes
            .intersects(CellAttributes::BOLD | CellAttributes::ITALIC)
}

/// Positively match the full recorded Claude Code style signature for an
/// *unpaired* (orphaned) local command model/effort confirmation row across
/// color depths (truecolor, 256-color, and 16-color).
fn is_proved_orphaned_model_result(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !terminal_line.has_ansi() {
        return false;
    }
    let Some(body) = plain.strip_prefix(CLAUDE_LOCAL_HOOK_PREFIX) else {
        return false;
    };
    if !has_proved_muted_hook_glyph(terminal_line) {
        return false;
    }
    let Some(prefix) = match_local_command_model_result_prefix(body) else {
        return false;
    };
    let prefix_start = CLAUDE_LOCAL_HOOK_PREFIX.len();
    let value_start = prefix_start + prefix.len();
    if value_start >= plain.len() {
        return false;
    }
    if !all_visible_runs_match(terminal_line, prefix_start, value_start, |run| {
        run.fg == TerminalColor::DefaultForeground
            && run.bg == TerminalColor::DefaultBackground
            && run.attributes.is_empty()
    }) {
        return false;
    }
    let Some(value_run) = run_at_byte(terminal_line, value_start) else {
        return false;
    };
    if !is_claude_accent_fg(value_run.fg)
        || value_run.bg != TerminalColor::DefaultBackground
        || !value_run.attributes.is_empty()
    {
        return false;
    }
    all_visible_runs_match(terminal_line, value_start, plain.len(), |run| {
        run.bg == TerminalColor::DefaultBackground
            && run.attributes.is_empty()
            && (run.fg == TerminalColor::DefaultForeground || is_claude_accent_fg(run.fg))
    })
}

/// Positively match an orphaned `<Name> dialog dismissed` or `Cancelled` hook
/// row emitted by Claude Code local overlays (`/config`, `/status`, `/effort`).
fn is_proved_orphaned_dismissed_or_cancelled_result(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !terminal_line.has_ansi() {
        return false;
    }
    let Some(body) = plain.strip_prefix(CLAUDE_LOCAL_HOOK_PREFIX) else {
        return false;
    };
    let trimmed = trim_spaces(body);
    if trimmed != "Cancelled" && !trimmed.to_lowercase().ends_with("dialog dismissed") {
        return false;
    }
    if !has_proved_muted_hook_glyph(terminal_line) {
        return false;
    }
    all_visible_runs_match(terminal_line, CLAUDE_LOCAL_HOOK_PREFIX.len(), plain.len(), |run| {
        run.fg == TerminalColor::DefaultForeground
            && run.bg == TerminalColor::DefaultBackground
            && run.attributes.is_empty()
    })
}

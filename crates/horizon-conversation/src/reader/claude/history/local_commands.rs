//! Claude Code local slash-command echo and result proof, hiding, and orphan
//! cleanup.
//!
//! # Single shared proof rule (transcript hiding and model chip)
//!
//! Both the transcript reader ([`hide_proved_claude_local_command_echoes`],
//! [`strip_orphaned_local_command_results`]) and the model-info extractor
//! ([`crate::reader::model_info::extract_model_info`]) consume the same two
//! predicates in this module:
//! - [`prove_claude_local_command_pair`] for a proved local command echo at
//!   `echo_row` paired with a proved result row at `echo_row + 1`.
//! - [`prove_claude_orphaned_model_result`] for an unpaired (orphaned)
//!   accented model/effort confirmation row at `TurnBoundary` (for example
//!   after the echo scrolled off the top of the parse window or was dropped at
//!   an Ink redraw seam).
//!
//! Because both consumers share one definition, a row that is hidden as a
//! model or effort change always updates the model chip (no silent loss), and
//! quoted `Set model to ...` text inside agent prose, tool output, code
//! fences, or person messages is neither hidden nor allowed to mutate the chip.
//!
//! Real Claude Code 2.1.340 recordings show that local commands do not all use
//! an accent foreground on their result value:
//! - `/model`: `❯ /model` + `  ⎿ \u{00A0}Set model to <accent>Sonnet 5.5`
//! - `/effort`: `❯ /effort` + `  ⎿ \u{00A0}Cancelled` or
//!   `  ⎿ \u{00A0}Set effort level to low ...` (plain default foreground)
//! - `/config`: `❯ /config` + `  ⎿ \u{00A0}Config dialog dismissed` (default fg)
//!   or `  ⎿ \u{00A0}Set model to <accent>Sonnet 5.5 ...`
//! - `/status`: `❯ /status` + `  ⎿ \u{00A0}Settings dialog dismissed` (default fg)
//!   or `  ⎿ \u{00A0}Set model to <accent>Sonnet 5.5 ...`
//!
//! Therefore, the value's foreground colour is NOT part of the proof for a
//! paired local command. Instead, a proved pair requires:
//! 1. **Echo row**: `has_ansi()`, column-0 `❯ ` / `❯\u{00A0}` with a non-default
//!    prompt background band (`RGB(55,55,55)`, `Ansi(237)`, or 16-color bg)
//!    spanning every visible run on the row, muted/default foreground on `❯`,
//!    and text containing only a known local command (`classify_local_command_echo`).
//! 2. **Turn-structure position**: both `echo_row` and `echo_row + 1` at
//!    `TurnBoundary` (outside fenced code blocks, tool headers/results, agent
//!    prose, and person messages), and not inside an agent turn closed by a
//!    subsequent `✻ <status>` footer with no intervening `●` / `⏺` / `❯` marker.
//! 3. **Result row directly below (`echo_row + 1`)**: `has_ansi()`, exact
//!    `"  ⎿ \u{00A0}"` prefix, muted `⎿` glyph at byte 2 with default background
//!    and no bold/italic, and non-empty body on default background (any
//!    foreground colour). Any immediately following wrapped continuation lines
//!    at indent `>= 5` at `TurnBoundary` without a conversation marker belong to
//!    that result row.
//!
//! # Behavior table (`LOCAL_BARE_OVERLAY_COMMANDS` x result row kind)
//!
//! For a styled Claude Code session at `TurnBoundary` (outside prose, code
//! fences, tool calls/results, and person messages):
//!
//! | Command | Result row kind | Transcript | Model chip effect |
//! |---|---|---|---|
//! | `/model` | `Set model to <X>` | Hidden | Model -> `<X>`, effort -> `None` |
//! | `/model` | `Kept model as <X>` | Hidden | Model -> `<X>`, effort -> `None` (cleared by `/model`) |
//! | `/model` | `Set effort level to <L>` | Hidden | Neutral (`None`; `/model` cleared model) |
//! | `/model` | Cancelled / dismissed overlay | Hidden | Neutral (`None`; `/model` cleared model & effort) |
//! | `/model` | No result | Shown | Neutral (`None`; `/model` cleared model & effort) |
//! | `/effort` | `Set model to <X>` | Hidden | Model -> `<X>`, effort -> `None` |
//! | `/effort` | `Kept model as <X>` | Hidden | Model -> `<X>`, effort -> `None` (cleared by `/effort`) |
//! | `/effort` | `Set effort level to <L>` | Hidden | Model unchanged, effort -> `<L>` |
//! | `/effort` | Cancelled / dismissed overlay | Hidden | Model unchanged, effort -> `None` (cleared by `/effort`) |
//! | `/effort` | No result | Shown | Model unchanged, effort -> `None` (cleared by `/effort`) |
//! | `/status` | `Set model to <X>` | Hidden | Model -> `<X>`, effort -> `None` |
//! | `/status` | `Kept model as <X>` | Hidden | Model -> `<X>`, effort unchanged |
//! | `/status` | `Set effort level to <L>` | Hidden | Model unchanged, effort -> `<L>` |
//! | `/status` | Cancelled / dismissed overlay | Hidden | Unchanged |
//! | `/status` | No result | Shown | Unchanged |
//! | `/config` | `Set model to <X>` | Hidden | Model -> `<X>`, effort -> `None` |
//! | `/config` | `Kept model as <X>` | Hidden | Model -> `<X>`, effort unchanged |
//! | `/config` | `Set effort level to <L>` | Hidden | Model unchanged, effort -> `<L>` |
//! | `/config` | Cancelled / dismissed overlay | Hidden | Unchanged |
//! | `/config` | No result | Shown | Unchanged |
//! | `/rewind` | `Set model to <X>` | Hidden | Model -> `<X>`, effort -> `None` |
//! | `/rewind` | `Kept model as <X>` | Hidden | Model -> `<X>`, effort unchanged |
//! | `/rewind` | `Set effort level to <L>` | Hidden | Model unchanged, effort -> `<L>` |
//! | `/rewind` | Cancelled / dismissed overlay | Hidden | Unchanged |
//! | `/rewind` | No result | Shown | Unchanged |
//! | `/usage` | `Set model to <X>` | Hidden | Model -> `<X>`, effort -> `None` |
//! | `/usage` | `Kept model as <X>` | Hidden | Model -> `<X>`, effort unchanged |
//! | `/usage` | `Set effort level to <L>` | Hidden | Model unchanged, effort -> `<L>` |
//! | `/usage` | Cancelled / dismissed overlay | Hidden | Unchanged |
//! | `/usage` | No result | Shown | Unchanged |
//! | `/stats` | `Set model to <X>` | Hidden | Model -> `<X>`, effort -> `None` |
//! | `/stats` | `Kept model as <X>` | Hidden | Model -> `<X>`, effort unchanged |
//! | `/stats` | `Set effort level to <L>` | Hidden | Model unchanged, effort -> `<L>` |
//! | `/stats` | Cancelled / dismissed overlay | Hidden | Unchanged |
//! | `/stats` | No result | Shown | Unchanged |
//! | `/permissions` | `Set model to <X>` | Hidden | Model -> `<X>`, effort -> `None` |
//! | `/permissions` | `Kept model as <X>` | Hidden | Model -> `<X>`, effort unchanged |
//! | `/permissions` | `Set effort level to <L>` | Hidden | Model unchanged, effort -> `<L>` |
//! | `/permissions` | Cancelled / dismissed overlay | Hidden | Unchanged |
//! | `/permissions` | No result | Shown | Unchanged |
//! | `/mcp` | `Set model to <X>` | Hidden | Model -> `<X>`, effort -> `None` |
//! | `/mcp` | `Kept model as <X>` | Hidden | Model -> `<X>`, effort unchanged |
//! | `/mcp` | `Set effort level to <L>` | Hidden | Model unchanged, effort -> `<L>` |
//! | `/mcp` | Cancelled / dismissed overlay | Hidden | Unchanged |
//! | `/mcp` | No result | Shown | Unchanged |
//! | `/help` | `Set model to <X>` | Hidden | Model -> `<X>`, effort -> `None` |
//! | `/help` | `Kept model as <X>` | Hidden | Model -> `<X>`, effort unchanged |
//! | `/help` | `Set effort level to <L>` | Hidden | Model unchanged, effort -> `<L>` |
//! | `/help` | Cancelled / dismissed overlay | Hidden | Unchanged |
//! | `/help` | No result | Shown | Unchanged |
//!
//! For an unpaired (orphaned) result row at `TurnBoundary`:
//! - Proved accented `Set model to <X>`, `Kept model as <X>`, or
//!   `Set effort level to <L>`: Hidden in transcript; updates chip identically.
//! - Proved `Cancelled` or `<Name> dialog dismissed` followed by a proved `❯`
//!   prompt: Hidden in transcript; chip unchanged.
//! - Unproved or non-`TurnBoundary` row (for example quoted in an answer or
//!   printed by a tool): Shown in transcript; chip unchanged.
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

use crate::reader::common::{LocalCommandEcho, classify_local_command_echo, parse_status, trim_spaces};
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine};

use super::position::ClaudeLinePositions;
use super::{
    all_visible_runs_match, is_claude_accent_fg, is_muted_fg, leading_spaces, run_at_byte,
    starts_with_col0_claude_marker,
};

/// Exact recorded Claude Code result-hook prefix: 2 spaces, `⎿`, space, NBSP.
pub(super) const CLAUDE_LOCAL_HOOK_PREFIX: &str = "  ⎿ \u{00A0}";

/// Recorded Claude Code model and effort result prefixes on `⎿` rows.
const CLAUDE_MODEL_RESULT_PREFIXES: &[&str] = &["Set model to ", "Kept model as ", "Set effort level to "];

/// Column indent of wrapped continuation lines under a `"  ⎿ \u{00A0}"` result row.
const RESULT_CONTINUATION_INDENT: usize = 5;

/// Classification of the result row directly below a proved Claude Code local
/// command echo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProvedLocalCommandResultKind {
    /// Model confirmation (`Set model to <name>...` or `Kept model as <name>`).
    Model,
    /// Effort confirmation (`Set effort level to <level>...`).
    Effort,
    /// Cancelled or dismissed overlay (`Cancelled`, `<Name> dialog dismissed`,
    /// or another non-model, non-effort local command result).
    OverlayDismissedOrOther,
}

/// A proved Claude Code local command echo paired with its immediate result
/// row at `TurnBoundary`.
///
/// Returned by [`prove_claude_local_command_pair`] and consumed by both
/// [`hide_proved_claude_local_command_echoes`] (transcript visibility) and
/// [`crate::reader::model_info::extract_model_info`] (model chip updates).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProvedClaudeLocalCommandPair<'a> {
    /// Exclusive end row after the result row and any wrapped continuation lines.
    pub end_row: usize,
    /// Result row body text after the hook prefix.
    pub result_body: &'a str,
    /// Classification of the result row (model change, effort change, or other).
    pub result_kind: ProvedLocalCommandResultKind,
    /// Whether the `is_inside_claude_agent_turn` scan reached `body_end`
    /// without seeing a `✻` status or next conversation marker.
    pub turn_boundary_undecided: bool,
}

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

fn classify_claude_local_command_result_kind(body: &str) -> ProvedLocalCommandResultKind {
    if body.starts_with("Set model to ") || body.starts_with("Kept model as ") {
        ProvedLocalCommandResultKind::Model
    } else if body.starts_with("Set effort level to ") {
        ProvedLocalCommandResultKind::Effort
    } else {
        ProvedLocalCommandResultKind::OverlayDismissedOrOther
    }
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
fn is_proved_paired_local_command_result(plain: &str, terminal_line: &TerminalLine) -> bool {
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

/// Prove a Claude Code local command echo at `echo_row` paired with its
/// immediate result row at `echo_row + 1`.
///
/// Single shared predicate for both transcript hiding
/// ([`hide_proved_claude_local_command_echoes`]) and model-chip updates
/// ([`crate::reader::model_info::extract_model_info`]).
#[must_use]
pub(crate) fn prove_claude_local_command_pair<'a>(
    plain_slice: &'a [String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    echo_row: usize,
    body_end: usize,
    require_ansi: bool,
) -> Option<ProvedClaudeLocalCommandPair<'a>> {
    let result_row = echo_row + 1;
    if result_row >= body_end || !positions.is_turn_boundary(echo_row) || !positions.is_turn_boundary(result_row) {
        return None;
    }
    let echo_plain = &plain_slice[echo_row];
    let echo_term = &terminal_slice[echo_row];
    let result_plain = &plain_slice[result_row];
    let result_term = &terminal_slice[result_row];

    let result_body = if require_ansi {
        is_proved_claude_local_command_echo(echo_plain, echo_term)?;
        if !is_proved_paired_local_command_result(result_plain, result_term) {
            return None;
        }
        result_plain.strip_prefix(CLAUDE_LOCAL_HOOK_PREFIX)?
    } else {
        if echo_plain.starts_with(' ') || classify_local_command_echo(echo_plain).is_none() {
            return None;
        }
        let body = trim_spaces(result_plain.strip_prefix("  ⎿ ")?);
        if body.is_empty() {
            return None;
        }
        body
    };

    let mut end_row = result_row + 1;
    while end_row < body_end
        && positions.is_turn_boundary(end_row)
        && is_result_continuation_line(&plain_slice[end_row])
    {
        end_row += 1;
    }

    let (inside_agent_turn, turn_boundary_undecided) = check_inside_claude_agent_turn(plain_slice, end_row, body_end);
    if inside_agent_turn {
        return None;
    }

    Some(ProvedClaudeLocalCommandPair {
        end_row,
        result_body,
        result_kind: classify_claude_local_command_result_kind(result_body),
        turn_boundary_undecided,
    })
}

/// Prove an unpaired (orphaned) Claude Code model or effort result row at
/// `row` (for example after the echo scrolled off the top of the parse window
/// or was dropped at an Ink redraw seam).
///
/// Single shared predicate for both [`strip_orphaned_local_command_results`]
/// and [`crate::reader::model_info::extract_model_info`].
#[must_use]
pub(crate) fn prove_claude_orphaned_model_result<'a>(
    plain_slice: &'a [String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    row: usize,
) -> Option<&'a str> {
    if !positions.is_turn_boundary(row) {
        return None;
    }
    let plain = plain_slice.get(row)?;
    let term = terminal_slice.get(row)?;
    if !is_proved_orphaned_model_result(plain, term) {
        return None;
    }
    plain.strip_prefix(CLAUDE_LOCAL_HOOK_PREFIX)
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
pub(super) fn is_inside_claude_agent_turn(plain_slice: &[String], candidate_end: usize, body_end: usize) -> bool {
    check_inside_claude_agent_turn(plain_slice, candidate_end, body_end).0
}

/// Hide paired Claude Code local command echoes (`❯ /model`, `❯ /effort`,
/// `❯ /config`, `❯ /status`, etc.) and their immediate proved result rows
/// (plus wrapped result continuation lines).
///
/// Consults the shared [`ClaudeLinePositions`] pass: only echoes at
/// `TurnBoundary` (never inside agent prose, a code fence, a tool call/result,
/// or a person message) are eligible. Plain (unstyled) recordings are left
/// untouched, and paired echoes never mark a redraw seam.
///
/// Returns the earliest local command echo line index whose pairing, wrapped
/// continuation, or `is_inside_claude_agent_turn` boundary check could still be
/// affected by lines appended after `body_end`.
pub(crate) fn hide_proved_claude_local_command_echoes(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    start: usize,
    body_end: usize,
) -> Option<usize> {
    let mut pending_start: Option<usize> = None;
    let mut row = start;
    while row < body_end {
        if let Some(pair) = prove_claude_local_command_pair(plain_slice, terminal_slice, positions, row, body_end, true)
        {
            let end_row = pair.end_row;
            let undecided = pair.turn_boundary_undecided;
            if end_row >= body_end || undecided {
                pending_start = Some(pending_start.map_or(row, |cur| cur.min(row)));
            }
            for line in &mut plain_slice[row..end_row] {
                line.clear();
            }
            row = end_row;
            continue;
        }

        if positions.is_turn_boundary(row)
            && let Some(cmd_kind) = is_proved_claude_local_command_echo(&plain_slice[row], &terminal_slice[row])
        {
            if matches!(cmd_kind, LocalCommandEcho::BareOverlay) {
                if row + 1 >= body_end {
                    pending_start = Some(pending_start.map_or(row, |cur| cur.min(row)));
                }
                row += 1;
                continue;
            }

            let end_row = row + 1;
            let (inside_agent_turn, undecided) = check_inside_claude_agent_turn(plain_slice, end_row, body_end);
            if end_row >= body_end || undecided {
                pending_start = Some(pending_start.map_or(row, |cur| cur.min(row)));
            }
            if !inside_agent_turn {
                plain_slice[row].clear();
            }
        }
        row += 1;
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
/// Consults the shared [`ClaudeLinePositions`] pass: only rows at
/// `TurnBoundary` (never inside agent prose, a code fence, a tool header or
/// result, or a person message) are eligible. Plain (unstyled) rows are never
/// stripped. A stripped row is recorded as a redraw seam only when it appeared
/// *after* earlier non-empty body content in the parse window AND the next
/// non-empty line in the original terminal slice is a proved Claude person
/// prompt row.
///
/// Returns `(cleared_seams, pending_orphan_start)` where `pending_orphan_start`
/// is the earliest candidate orphan result row that had only blank lines after
/// it through `body_end` (so a future proved `❯` prompt could still trigger
/// stripping or seam marking).
pub(crate) fn strip_orphaned_local_command_results(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    start: usize,
    body_end: usize,
    first_non_empty_before_echo_hide: Option<usize>,
) -> (Vec<usize>, Option<usize>) {
    let mut cleared_seams = Vec::new();
    let mut pending_orphan_start: Option<usize> = None;
    for idx in start..body_end {
        if !positions.is_turn_boundary(idx) {
            continue;
        }
        let is_model_orphan = prove_claude_orphaned_model_result(plain_slice, terminal_slice, positions, idx).is_some();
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

pub(super) fn has_proved_muted_hook_glyph(terminal_line: &TerminalLine) -> bool {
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
    let Some(prefix) = CLAUDE_MODEL_RESULT_PREFIXES
        .iter()
        .copied()
        .find(|p| body.starts_with(p))
    else {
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

#[cfg(test)]
mod tests {
    use crate::document::build;
    use crate::model::{AgentKind, BlockBody, Node};
    use crate::reader::common::LOCAL_BARE_OVERLAY_COMMANDS;
    use crate::reader::input::TerminalLines;
    use crate::reader::model_info::{ModelInfo, extract_model_info};

    const BANNER_0: &str = " \x1b[38;2;215;119;87m▐▛███▛█\x1b[39m   Claude Code v2.1.340";
    const BANNER_1: &str = "\x1b[38;2;215;119;87m▝▜██████▀\x1b[39m  Opus 5.5 with medium effort · Claude Ultra";
    const BANNER_2: &str = " \x1b[38;2;215;119;87m▝▝   ▝▝\x1b[39m   /home/demo/tide-pool";
    const PERSON_HI: &str = "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mhi\x1b[39m";
    const AGENT_OK: &str = "\x1b[38;2;255;255;255m●\x1b[39m ok";
    const STATUS_DONE: &str = "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:00 AM\x1b[39m";
    const SET_MODEL_RESULT: &str = "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mSonnet 5.5\x1b[39m and saved as your default for new sessions";
    const KEPT_MODEL_RESULT: &str =
        "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mKept model as \x1b[38;2;177;185;249mHaiku 5.5\x1b[39m";
    const SET_EFFORT_RESULT: &str = "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet effort level to low";
    const CANCELLED_RESULT: &str = "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mCancelled";

    fn styled_echo(cmd: &str) -> String {
        format!("\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m{cmd}\x1b[39m")
    }

    fn doc_contains_text(doc: &crate::model::ConversationDocument, needle: &str) -> bool {
        fn nodes_contain(nodes: &[Node], needle: &str) -> bool {
            nodes.iter().any(|node| match node {
                Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } => inlines
                    .iter()
                    .map(|i| i.text.as_str())
                    .collect::<String>()
                    .contains(needle),
                Node::List { items, .. } => items.iter().any(|item| nodes_contain(&item.nodes, needle)),
                Node::Quote(children) => nodes_contain(children, needle),
                Node::Code { text, .. } => text.contains(needle),
                Node::Table { head, rows } => head.iter().chain(rows.iter().flatten()).any(|cell| {
                    cell.iter()
                        .map(|i| i.text.as_str())
                        .collect::<String>()
                        .contains(needle)
                }),
                Node::Embed(embed) => embed.asset.as_str().contains(needle),
            })
        }
        doc.blocks.iter().any(|block| match &block.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => nodes_contain(nodes, needle),
            BlockBody::Divider(label) => label.contains(needle),
            BlockBody::Question(question) => question.prompt.as_deref().is_some_and(|p| p.contains(needle)),
            BlockBody::ToolRun(calls) => calls.iter().any(|c| {
                c.name.contains(needle) || c.argument.contains(needle) || c.preview.iter().any(|p| p.contains(needle))
            }),
        })
    }

    fn assert_pair_case(
        cmd: &str,
        result: Option<&str>,
        result_needle: Option<&str>,
        expected_chip: Option<&ModelInfo>,
    ) {
        let echo = styled_echo(cmd);
        let mut raw = vec![BANNER_0, BANNER_1, BANNER_2, PERSON_HI, AGENT_OK, STATUS_DONE, &echo];
        if let Some(res) = result {
            raw.push(res);
        }
        let input = TerminalLines::from_raw_lines(0, raw);
        let doc = build(AgentKind::Claude, &input, None);
        let expect_hidden = result.is_some();
        assert_eq!(
            !doc_contains_text(&doc, cmd),
            expect_hidden,
            "{cmd} echo visibility mismatch (result={result:?})"
        );
        if let Some(needle) = result_needle {
            assert!(
                !doc_contains_text(&doc, needle),
                "{cmd} + {needle} must be hidden in transcript"
            );
        }
        assert_eq!(
            extract_model_info(AgentKind::Claude, &input).as_ref(),
            expected_chip,
            "{cmd} chip effect mismatch (result={result:?})"
        );
    }

    #[test]
    fn every_bare_overlay_command_and_result_kind_agrees_between_transcript_and_model_info() {
        let baseline = Some(ModelInfo {
            model: "Opus 5.5".to_owned(),
            effort: Some("medium".to_owned()),
        });
        let sonnet = ModelInfo {
            model: "Sonnet 5.5".to_owned(),
            effort: None,
        };

        for &cmd in LOCAL_BARE_OVERLAY_COMMANDS {
            let expected_kept = ModelInfo {
                model: "Haiku 5.5".to_owned(),
                effort: (!matches!(cmd, "/model" | "/effort")).then(|| "medium".to_owned()),
            };
            let expected_effort_chip = (cmd != "/model").then(|| ModelInfo {
                model: "Opus 5.5".to_owned(),
                effort: Some("low".to_owned()),
            });
            let expected_cancel_chip = match cmd {
                "/model" => None,
                "/effort" => Some(ModelInfo {
                    model: "Opus 5.5".to_owned(),
                    effort: None,
                }),
                _ => baseline.clone(),
            };

            assert_pair_case(
                cmd,
                Some(SET_MODEL_RESULT),
                Some("Set model to Sonnet 5.5"),
                Some(&sonnet),
            );
            assert_pair_case(
                cmd,
                Some(KEPT_MODEL_RESULT),
                Some("Kept model as Haiku 5.5"),
                Some(&expected_kept),
            );
            assert_pair_case(
                cmd,
                Some(SET_EFFORT_RESULT),
                Some("Set effort level to low"),
                expected_effort_chip.as_ref(),
            );
            assert_pair_case(
                cmd,
                Some(CANCELLED_RESULT),
                Some("Cancelled"),
                expected_cancel_chip.as_ref(),
            );
            assert_pair_case(cmd, None, None, expected_cancel_chip.as_ref());
        }
    }
}

//! Positive structural proof for wrapped Claude Code local-command echo bands
//! and wrapped local-command result continuations.
//!
//! # Wrapping proof (no `WRAPLINE` flag in `TerminalLine`)
//!
//! `TerminalLine` and recorded `.txt` fixtures do not carry a per-row terminal
//! `WRAPLINE` bit (when `horizon-core` reads a live grid, `WRAPLINE`-connected
//! rows are already joined before reaching `horizon-conversation`, whereas
//! narrow-width reflows and Ink repaints emit separate rows). Therefore, this
//! module defines wrapping strictly by positive recorded structure:
//!
//! 1. **Wrapped echo prompt band**: between a proved column-0 local command
//!    echo (`❯ /model   ...   `) and its `  ⎿ \u{00A0}` result row, only
//!    visually blank `TurnBoundary` rows whose runs all carry the echo row's
//!    exact non-default prompt background (`RGB(55,55,55)`, `Ansi(237)`, etc.)
//!    are skipped (up to [`MAX_WRAPPED_PROMPT_BAND_ROWS`]). A row that repeats
//!    the echo (same text, same prompt band) is a repaint of that echo and is
//!    skipped in the same way.
//! 2. **Indented Ink result continuations**: immediately following `TurnBoundary`
//!    rows indented by at least [`RESULT_CONTINUATION_INDENT`] (5) spaces with
//!    default background and no conversation marker.
//! 3. **Column-0 / `< 5`-space soft-wrapped result continuations**: accepted
//!    ONLY when ALL of the following hold:
//!    - Every continuation row sits at `TurnBoundary`, is non-empty, starts
//!      with no conversation marker (`❯`, `●`, `⏺`, `⎿`, `✻`), border, or
//!      collapsed tool, and (when styled) has default background, empty
//!      attributes, and only default or Claude accent foreground.
//!    - Every wrapped break sits at the panel width `W` (character wrap where
//!      the preceding row fills `W` or `W - 1` columns, or word wrap where the
//!      next word would exceed `W`), where `W` is taken from the echo row's
//!      padded prompt band when present or inferred from the result row width
//!      (`>= 10` columns).
//!    - The joined text of the result row plus continuation rows equals a
//!      **complete known Claude Code result sentence** (`Set model to <Model>...`,
//!      `Kept model as <Model>`, `Set effort level to <level>...`, `Cancelled`,
//!      or `<Name> dialog dismissed`).
//!    - When the first row is already a complete short `Set model to <Model>`
//!      or `Kept model as <Model>` sentence, a column-0 continuation is accepted
//!      only if it completes a known longer suffix (`and saved as your default...`,
//!      `for this session only`) or continues the accented model name in Claude
//!      accent foreground.
//!
//! Because real person prompts start with `❯` on a non-default prompt band
//! (`PersonMessage`), agent prose starts with `●`/`⏺` (`AgentProse`), tool
//! output sits in `ToolCallOrResult`, and arbitrary unstyled text does not
//! complete a known result sentence at the panel width, this rule can never
//! swallow a real person prompt or agent text that happens to follow.

use std::borrow::Cow;

use crate::reader::common::{is_border, parse_status, trim_spaces};
use crate::reader::input::{TerminalColor, TerminalLine, display_width};
use crate::reader::layout::collapsed_tool;

use super::local_commands::is_proved_claude_person_prompt_line;
use super::position::ClaudeLinePositions;
use super::{all_visible_runs_match, is_claude_accent_fg, leading_spaces, run_at_byte, starts_with_col0_claude_marker};

/// Column indent of Ink-wrapped continuation lines under a `"  ⎿ \u{00A0}"` result row.
pub(super) const RESULT_CONTINUATION_INDENT: usize = 5;

/// Maximum wrapped blank prompt-band rows between a local command echo and its
/// `  ⎿ ` result row (covers a 200-column prompt wrapped down to 16 columns, or
/// a 120-column prompt wrapped down to 10 columns).
pub(super) const MAX_WRAPPED_PROMPT_BAND_ROWS: usize = 12;

/// Maximum soft-wrapped continuation rows joined onto a single local command
/// result row (covers a 140-column effort confirmation wrapped down to 30 cols).
const MAX_RESULT_SOFT_WRAP_ROWS: usize = 6;

/// Minimum padded echo-row width accepted as a panel width.
const MIN_PADDED_WRAP_WIDTH: usize = 8;

/// Minimum unpadded result-row width accepted as an inferred wrap width.
const MIN_UNPADDED_WRAP_WIDTH: usize = 10;

/// Recorded Claude Code effort level tokens.
const EFFORT_LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max", "minimal"];

/// Recorded Claude Code effort confirmation descriptions (2.1.340).
const RECORDED_EFFORT_DESCRIPTIONS: &[&str] = &[
    "Quick, straightforward implementation with minimal overhead",
    "Balanced approach with standard implementation and testing",
    "Comprehensive implementation with extensive testing and documentation",
];

/// Return `true` when `plain` + `terminal_line` is a visually blank wrapped
/// continuation of a proved echo row's non-default prompt background band.
fn is_wrapped_blank_prompt_band_row(plain: &str, terminal_line: &TerminalLine, prompt_bg: TerminalColor) -> bool {
    trim_spaces(plain).is_empty()
        && !terminal_line.runs.is_empty()
        && terminal_line.runs.iter().all(|run| run.bg == prompt_bg)
}

/// Return `true` when `row` repeats the proved echo at `echo_row`: the same
/// text on the same prompt background band, with no result row between the
/// two. Each echo that the person sent has its own result row, so the repeat
/// is a repaint of one echo.
fn is_repainted_echo_row(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    echo_row: usize,
    row: usize,
    prompt_bg: TerminalColor,
) -> bool {
    plain_slice[row] == plain_slice[echo_row]
        && run_at_byte(&terminal_slice[row], 0).is_some_and(|run| run.bg == prompt_bg)
        && is_proved_claude_person_prompt_line(&plain_slice[row], &terminal_slice[row])
}

/// Advance past any proved wrapped blank prompt-band rows and repainted copies
/// of the echo after `echo_row` to locate the candidate `result_row`.
#[must_use]
pub(super) fn find_result_row_after_echo(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    echo_row: usize,
    body_end: usize,
    require_ansi: bool,
) -> usize {
    let mut row = echo_row + 1;
    if require_ansi {
        let Some(prompt_bg) = run_at_byte(&terminal_slice[echo_row], 0)
            .map(|run| run.bg)
            .filter(|&bg| bg != TerminalColor::DefaultBackground)
        else {
            return row;
        };
        let limit = body_end.min(row + MAX_WRAPPED_PROMPT_BAND_ROWS);
        while row < limit
            && positions.is_turn_boundary(row)
            && (is_wrapped_blank_prompt_band_row(&plain_slice[row], &terminal_slice[row], prompt_bg)
                || is_repainted_echo_row(plain_slice, terminal_slice, echo_row, row, prompt_bg))
        {
            row += 1;
        }
    } else if row < body_end && positions.is_turn_boundary(row) && trim_spaces(&plain_slice[row]).is_empty() {
        row += 1;
    }
    row
}

/// Return `true` when `plain` + `terminal_line` is a 5+-space Ink-indented
/// continuation line under a local command result row.
#[must_use]
pub(super) fn is_indented_result_continuation_line(
    plain: &str,
    terminal_line: &TerminalLine,
    require_ansi: bool,
) -> bool {
    let trimmed = trim_spaces(plain);
    if trimmed.is_empty()
        || leading_spaces(plain) < RESULT_CONTINUATION_INDENT
        || starts_with_col0_claude_marker(plain)
        || trimmed.starts_with('⎿')
    {
        return false;
    }
    if !require_ansi {
        return true;
    }
    all_visible_runs_match(terminal_line, leading_spaces(plain), plain.len(), |run| {
        run.bg == TerminalColor::DefaultBackground && run.attributes.is_empty()
    })
}

/// Return `true` when `plain` + `terminal_line` is eligible as a soft-wrapped
/// continuation row (`leading_spaces < 5`, including column 0) of a proved
/// local command result row.
fn is_soft_wrap_result_continuation_candidate(plain: &str, terminal_line: &TerminalLine, require_ansi: bool) -> bool {
    let trimmed = trim_spaces(plain);
    if trimmed.is_empty()
        || starts_with_col0_claude_marker(plain)
        || trimmed.starts_with('⎿')
        || parse_status(plain).is_some()
        || is_border(plain)
        || collapsed_tool(plain).is_some()
    {
        return false;
    }
    if !require_ansi {
        return true;
    }
    all_visible_runs_match(terminal_line, 0, plain.len(), |run| {
        run.bg == TerminalColor::DefaultBackground
            && run.attributes.is_empty()
            && (run.fg == TerminalColor::DefaultForeground || is_claude_accent_fg(run.fg))
    })
}

fn str_display_width(s: &str) -> usize {
    s.chars().map(display_width).sum()
}

fn padded_echo_panel_width(plain_slice: &[String], terminal_slice: &[TerminalLine], echo_row: usize) -> Option<usize> {
    let raw_text = &terminal_slice[echo_row].text;
    if raw_text.len() <= plain_slice[echo_row].len() {
        return None;
    }
    let width = str_display_width(raw_text);
    (width >= MIN_PADDED_WRAP_WIDTH).then_some(width)
}

fn first_word_width(plain: &str) -> usize {
    let trimmed = plain.trim_start_matches([' ', '\u{00A0}']);
    let word = trimmed.split([' ', '\u{00A0}']).next().unwrap_or("");
    str_display_width(word)
}

fn breaks_at_wrap_width(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    prev_row: usize,
    cand_row: usize,
    wrap_width: usize,
) -> bool {
    let prev_raw_w = str_display_width(&terminal_slice[prev_row].text);
    let prev_plain_w = str_display_width(&plain_slice[prev_row]);
    if prev_raw_w == wrap_width
        || prev_plain_w == wrap_width
        || prev_raw_w + 1 == wrap_width
        || prev_plain_w + 1 == wrap_width
    {
        return true;
    }
    prev_plain_w <= wrap_width && prev_plain_w + 1 + first_word_width(&plain_slice[cand_row]) > wrap_width
}

fn all_visible_runs_accent(plain: &str, terminal_line: &TerminalLine) -> bool {
    terminal_line.has_ansi()
        && all_visible_runs_match(terminal_line, 0, plain.len(), |run| {
            run.bg == TerminalColor::DefaultBackground && run.attributes.is_empty() && is_claude_accent_fg(run.fg)
        })
}

/// Slice and position context for collecting wrapped local-command result rows.
pub(super) struct WrappedResultCtx<'a> {
    pub plain_slice: &'a [String],
    pub terminal_slice: &'a [TerminalLine],
    pub positions: &'a ClaudeLinePositions,
    pub body_end: usize,
    pub require_ansi: bool,
}

/// Collect proved wrapped continuation rows (both column-0 soft-wraps proved
/// by panel-width break + complete known result sentence, and 5+-space
/// Ink-indented continuations) immediately following `result_row`.
///
/// Returns `(end_row, joined_body)`.
#[must_use]
pub(super) fn collect_wrapped_result_body<'a>(
    ctx: &WrappedResultCtx<'_>,
    echo_row: Option<usize>,
    result_row: usize,
    first_body: &'a str,
) -> (usize, Cow<'a, str>) {
    let mut end_row = result_row + 1;
    let mut joined: Option<String> = None;

    if let Some((soft_end, soft_body)) = try_collect_soft_wrapped_result(ctx, echo_row, result_row, first_body) {
        end_row = soft_end;
        joined = Some(soft_body);
    }

    while end_row < ctx.body_end
        && ctx.positions.is_turn_boundary(end_row)
        && is_indented_result_continuation_line(
            &ctx.plain_slice[end_row],
            &ctx.terminal_slice[end_row],
            ctx.require_ansi,
        )
    {
        let buf = joined.get_or_insert_with(|| first_body.to_owned());
        if !buf.ends_with(' ') {
            buf.push(' ');
        }
        buf.push_str(trim_spaces(&ctx.plain_slice[end_row]));
        end_row += 1;
    }

    let body = match joined {
        Some(owned) => Cow::Owned(owned),
        None => Cow::Borrowed(first_body),
    };
    (end_row, body)
}

fn try_collect_soft_wrapped_result(
    ctx: &WrappedResultCtx<'_>,
    echo_row: Option<usize>,
    result_row: usize,
    first_body: &str,
) -> Option<(usize, String)> {
    let WrappedResultCtx {
        plain_slice,
        terminal_slice,
        positions,
        body_end,
        require_ansi,
    } = *ctx;
    let next_row = result_row + 1;
    if next_row >= body_end
        || !positions.is_turn_boundary(next_row)
        || leading_spaces(&plain_slice[next_row]) >= RESULT_CONTINUATION_INDENT
    {
        return None;
    }

    let first_is_short_model = is_complete_short_model_sentence(first_body);
    let first_is_complete = is_complete_known_claude_result_sentence(first_body);
    let result_w = str_display_width(&terminal_slice[result_row].text);
    let padded_width = echo_row.and_then(|e| padded_echo_panel_width(plain_slice, terminal_slice, e));
    let wrap_width = if let Some(echo_w) = padded_width {
        if !first_is_complete && result_w < echo_w && result_w >= MIN_UNPADDED_WRAP_WIDTH {
            result_w
        } else {
            echo_w
        }
    } else {
        if result_w < MIN_UNPADDED_WRAP_WIDTH {
            return None;
        }
        result_w
    };
    let mut candidates = vec![first_body.to_owned()];
    let mut all_soft_accent = true;
    let mut best: Option<(usize, String)> = None;
    let max_end = body_end.min(result_row + 1 + MAX_RESULT_SOFT_WRAP_ROWS);
    let mut prev_row = result_row;
    let mut saw_soft_row = false;

    for row in next_row..max_end {
        if !positions.is_turn_boundary(row) {
            break;
        }
        let plain = &plain_slice[row];
        let term = &terminal_slice[row];
        let is_indented = is_indented_result_continuation_line(plain, term, require_ansi);

        if is_indented {
            if !saw_soft_row {
                break;
            }
            let trimmed = trim_spaces(plain);
            for cand in &mut candidates {
                if !cand.ends_with(' ') {
                    cand.push(' ');
                }
                cand.push_str(trimmed);
            }
        } else {
            if !is_soft_wrap_result_continuation_candidate(plain, term, require_ansi) {
                break;
            }
            if !breaks_at_wrap_width(plain_slice, terminal_slice, prev_row, row, wrap_width) {
                break;
            }
            saw_soft_row = true;
            if require_ansi && !all_visible_runs_accent(plain, term) {
                all_soft_accent = false;
            }
            let prev_plain_w = str_display_width(&plain_slice[prev_row]);
            let allow_space_join = prev_plain_w < wrap_width;
            candidates = extend_soft_wrap_candidates(&candidates, plain, allow_space_join);
        }

        if let Some(matched) = candidates.iter().find(|cand| {
            is_complete_known_claude_result_sentence(cand)
                && (!first_is_short_model
                    || has_long_model_confirmation_suffix(cand)
                    || (require_ansi && all_soft_accent))
        }) {
            best = Some((row + 1, matched.clone()));
        }

        prev_row = row;
    }

    best
}

fn extend_soft_wrap_candidates(existing: &[String], next_plain: &str, allow_space_join: bool) -> Vec<String> {
    let mut next = Vec::with_capacity(existing.len() * 2);
    for base in existing {
        let mut direct = String::with_capacity(base.len() + next_plain.len());
        direct.push_str(base);
        direct.push_str(next_plain);
        next.push(direct);

        if allow_space_join && !base.ends_with(' ') && !next_plain.starts_with(' ') {
            let mut spaced = String::with_capacity(base.len() + 1 + next_plain.len());
            spaced.push_str(base);
            spaced.push(' ');
            spaced.push_str(next_plain);
            next.push(spaced);
        }
    }
    // Keep candidate count bounded even across 6 wrapped rows.
    next.sort();
    next.dedup();
    if next.len() > 8 {
        next.truncate(8);
    }
    next
}

/// Return `true` when `text` equals a complete recorded Claude Code local
/// command dismissal or cancellation sentence (`Cancelled` or
/// `<Name> dialog dismissed`).
#[must_use]
pub(super) fn is_dismissed_or_cancelled_sentence(text: &str) -> bool {
    let trimmed = trim_spaces(text);
    if trimmed == "Cancelled" {
        return true;
    }
    let Some(prefix_len) = trimmed.len().checked_sub(" dialog dismissed".len()) else {
        return false;
    };
    if !trimmed.is_char_boundary(prefix_len) || !trimmed[prefix_len..].eq_ignore_ascii_case(" dialog dismissed") {
        return false;
    }
    let name = trim_spaces(&trimmed[..prefix_len]);
    let words: Vec<&str> = name.split_whitespace().collect();
    (1..=3).contains(&words.len())
        && words
            .iter()
            .all(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphabetic() || c == '-'))
}

fn is_valid_claude_model_name(name: &str) -> bool {
    let trimmed = trim_spaces(name);
    if trimmed.is_empty() || trimmed.len() > 64 {
        return false;
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if !(1..=5).contains(&words.len()) {
        return false;
    }
    if words.iter().any(|w| {
        matches!(
            w.to_ascii_lowercase().as_str(),
            "and" | "saved" | "default" | "for" | "session" | "sessions"
        )
    }) {
        return false;
    }
    words.iter().all(|w| {
        w.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '(' | ')' | '/' | '+'))
    })
}

fn is_complete_short_model_sentence(text: &str) -> bool {
    let trimmed = trim_spaces(text).trim_end_matches('.');
    if let Some(rest) = trimmed.strip_prefix("Set model to ") {
        return is_valid_claude_model_name(rest);
    }
    if let Some(rest) = trimmed.strip_prefix("Kept model as ") {
        return is_valid_claude_model_name(rest);
    }
    false
}

fn has_long_model_confirmation_suffix(text: &str) -> bool {
    let trimmed = trim_spaces(text).trim_end_matches('.');
    let Some(rest) = trimmed.strip_prefix("Set model to ") else {
        return false;
    };
    if let Some((model, after)) = rest.split_once(" and saved as your default for new sessions with ") {
        return is_valid_claude_model_name(model)
            && after
                .strip_suffix(" effort")
                .is_some_and(|e| EFFORT_LEVELS.iter().any(|l| l.eq_ignore_ascii_case(trim_spaces(e))));
    }
    for suffix in [
        " and saved as your default for new sessions",
        " and saved as your default",
        " for this session only",
    ] {
        if let Some(model) = rest.strip_suffix(suffix) {
            return is_valid_claude_model_name(model);
        }
    }
    false
}

fn is_complete_effort_sentence(text: &str) -> bool {
    let trimmed = trim_spaces(text).trim_end_matches('.');
    let Some(rest) = trimmed.strip_prefix("Set effort level to ") else {
        return false;
    };
    let rest = trim_spaces(rest);
    let Some(level) = rest.split_whitespace().next() else {
        return false;
    };
    if !EFFORT_LEVELS.iter().any(|l| l.eq_ignore_ascii_case(level)) {
        return false;
    }
    let after = trim_spaces(&rest[level.len()..]);
    if after.is_empty() || after == "(saved as your default for new sessions)" || after == "(this session only)" {
        return true;
    }
    for prefix in ["(saved as your default for new sessions): ", "(this session only): "] {
        if let Some(desc) = after.strip_prefix(prefix) {
            let desc = trim_spaces(desc).trim_end_matches('.');
            return RECORDED_EFFORT_DESCRIPTIONS.contains(&desc);
        }
    }
    false
}

/// Return `true` when `text` equals a complete known Claude Code local-command
/// result sentence.
#[must_use]
pub(super) fn is_complete_known_claude_result_sentence(text: &str) -> bool {
    has_long_model_confirmation_suffix(text)
        || is_complete_short_model_sentence(text)
        || is_complete_effort_sentence(text)
        || is_dismissed_or_cancelled_sentence(text)
}

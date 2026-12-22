//! Position-based, positive-structure live working-state detection for all
//! supported conversation readers.
//!
//! Working state is derived **only** from the program's own live region (below
//! the last transcript block, in the fixed rows directly above or below the
//! input box) and only when a line matches that program's recorded positive
//! structure. Status-like text inside an answer, a quote, a tool result, a
//! code block, or a wrapped draft in the input box never counts as working,
//! and a completed turn marker or idle footer below a candidate row always
//! wins.
//!
//! # Per-agent working-state rules
//!
//! ## Claude Code (`AgentKind::Claude`)
//!
//! | Signal | Position relative to input box | Positive structure | Means working | Must not count |
//! |---|---|---|---|---|
//! | Live status row | Directly above the `❯` input box (final column-0 non-empty row before `body_end`, followed by any number of contiguous indented status/todo sub-lines ending only on a blank or column-0 row, outside any open code fence, and with no completed summary row below it) | Column 0, Claude spinner glyph (`·`, `✢`, `*`, `✳`, `✶`, `✻`, `✽`, or braille `⠋`–`⠏`) + space + non-empty text with an alphabetic first word and an ellipsis word (`…` or `...` for Unicode glyphs; Unicode `…` plus either end-of-line or a balanced parenthesised timer/token/interrupt/hook clause for ASCII `*`), and not a completed summary (`<Word> for <duration>`) | Yes | Indented `* ` Markdown bullets, column-0 `* ` bullets without `…` or with non-status prose/parenthesised notes such as `* Loading… (see below)`, lines inside answers/quotes/tool results/code fences, completed summaries (`✻ Worked for 42s`, `✻ Crunched for 1s · done 6:18 PM`), any row above a completed summary or another transcript block |
//! | Waiting row (`claude/waiting_row.rs`) | Directly above the top rule of the `❯` input box, with a blank row above it | Two-space indent, each visible cell muted, and a trailing `…` | Yes (text of the row) | The same words in reply color, a row of a tool result, a row without a blank row above it |
//! | Footer interrupt hint | Directly below the `❯` input box lower border (or below the last border after `body_end`), when no permission prompt or question card is open and `doc.status` is `None` | Segment (split on `"  "` or `·`, ASCII case-insensitive) equals `esc to interrupt`, no segment equals `? for shortcuts`, and line has no conversation/prompt prefix (`• `, `● `, `⏺ `, `› `, `❯ `, `└`, `⎿`) | Yes (`Working…`) | Any footer with `? for shortcuts`, wrapped drafts inside the input box, idle prose/code quoting `esc to interrupt`, screens with a completed summary row |
//!
//! ## Codex (`AgentKind::Codex`)
//!
//! | Signal | Position relative to input box | Positive structure | Means working | Must not count |
//! |---|---|---|---|---|
//! | Live status row | Directly above the `›` input box (final non-empty row before `body_end`, preceded by a blank line or `body_start`, outside any open code fence, and with no `Worked for <duration>` completed marker at or below it) | Column 0: either (a) `• `, `● `, or spinner (`⠋`–`⠏`, `✻`, `✽`, `◦`) + space + non-empty header + balanced trailing `(... esc to interrupt)` where `esc to interrupt` sits inside parentheses (optionally preceded by `<duration> • ` or `<duration> · `), or (b) spinner (`⠋`–`⠏`, `✻`, `✽`, `◦`) + space + ellipsis word (`…`/`...`) | Yes | Indented lines (2-space code blocks or quotes), `• ✽ esc to interrupt` (no parenthesized hint), `  ✻ Working (12s) esc to interrupt` (indented and hint outside parentheses), `• Working...` (Codex prose bullet without parenthesized hint), any row above a `Worked for` completed marker or another transcript block |
//! | Footer interrupt hint | Directly below the `›` input box, when no permission prompt is open, no `Worked for` completed marker ends the body, and `doc.status` is `None` | Segment (split on `"  "` or `·`, ASCII case-insensitive) equals `esc to interrupt`, no segment equals `? for shortcuts`, and line has no conversation/prompt prefix (`• `, `● `, `› `, `❯ `, `└`, `⎿`) | Yes (`Working…`) | Idle footer (`← for agents · ? for shortcuts`), wrapped drafts inside the input box, prose/code quoting `esc to interrupt`, screens ending with `Worked for` |
//!
//! ## Agy (`AgentKind::Agy`)
//!
//! | Signal | Position relative to input box | Positive structure | Means working | Must not count |
//! |---|---|---|---|---|
//! | Live status row | Directly above the `>` input box (final non-empty row before `body_end`, preceded by a blank line or `body_start`, outside any open code fence, and with no `▸ Thought for` / `○ Thought for` / `▾ Worked for` completed marker at or below it) | Indent 0–2, spinner (`⠋`–`⠏`, `·`, `✢`, `✳`, `✶`, `✻`, `✽`, `◦`) + space + either ellipsis word (`…`/`...`) or balanced trailing `(... esc to interrupt)` / `(... esc to cancel)`; or a Braille glyph at column 0 and a text that ends in `...`, with or without a duration after it. A tip or a task list can follow the row | Yes | `● `, `⏺ `, `• `, `> `, `│`, `▎`, `┃`, prose/code/quotes mid-body, completed timing markers (`▸ Thought for 5s`, `○ Thought for 5.3s`) |
//!
//! ## Grok (`AgentKind::Grok`)
//!
//! | Signal | Position relative to input box | Positive structure | Means working | Must not count |
//! |---|---|---|---|---|
//! | Live status row | Directly above the `❯` / `>` input box (final non-empty row before `body_end`, preceded by a blank line or `body_start`, outside any open code fence, and with no completed timing marker at or below it) | Indent 0–2, spinner (`⠋`–`⠏`, `✢`, `✳`, `✶`, `✻`, `✽`, `◦`) + space + either ellipsis word (`…`/`...`) or balanced trailing `(... esc to interrupt)` / `(... ctrl+c to ...)` | Yes | `❯ `, `> `, `┃`, `│`, `▎`, `• `, `● `, `◆ `, `◈ `, `╶╶ `, `▾ `, prose/code/quotes mid-body |
//!
//! ## `OpenCode` and Kilo Code (`AgentKind::OpenCode`, `AgentKind::KiloCode`)
//!
//! | Signal | Position relative to input box | Positive structure | Means working | Must not count |
//! |---|---|---|---|---|
//! | Live status row | Directly above the composer rail (`╹▀▀▀▀`), final non-empty row before `body_end`, outside any `BoxSpan` and open code fence, preceded by a blank line or start of window, and not preceded/followed by a `▣` completed turn footer at the tail | Indent 0–5, braille (`\u{2800}`–`\u{28FF}`) or star spinner (`✢`, `✳`, `✶`, `✻`, `✽`, `◦`) + space + either ellipsis word (`…`/`...`) or balanced trailing `(... esc to interrupt)` / `(... esc to cancel)` | Yes | `▣` completed footers, `+ Thought` lines, `┃` rail boxes, `│` quotes, code fences, prose mid-body |
//!
//! ## Pi (`AgentKind::Pi`)
//!
//! | Signal | Position relative to input box | Positive structure | Means working | Must not count |
//! |---|---|---|---|---|
//! | Live status row | Directly above the horizontal-rule composer box, final non-empty row before `body_end`, outside any full-row band `BoxSpan` and open code fence, preceded by a blank line or start of window | Indent 0–2, braille (`\u{2800}`–`\u{28FF}`) or star spinner (`✢`, `✳`, `✶`, `✻`, `✽`, `◦`) + space + either ellipsis word (`…`/`...`) or balanced trailing `(... esc to interrupt)` / `(... esc to cancel)` | Yes | Band boxes, `│` quotes, code fences, prose mid-body |

use std::ops::Range;

use crate::model::AgentKind;
use crate::reader::agent_common::MAX_RAIL_INDENT;
use crate::reader::agent_common::codex::codex_footer_start;
use crate::reader::claude::input_box_span;
use crate::reader::common::{has_ellipsis_word, is_border, parse_status, trim_spaces};
use crate::reader::input::{ReaderLimits, TerminalLine, clamp_utf8};
use crate::reader::raw::RawStatus;
use crate::reader::timing::is_duration_token;

/// Maximum leading spaces allowed before an `OpenCode`/Kilo Code live status row.
const MAX_OPEN_CODE_STATUS_INDENT: usize = 5;

/// Spinner glyphs used by Claude Code active status rows, including ASCII `*`
/// (observed in Claude Code 2.1.340 alongside `·`, `✢`, `✶`, `✻`, `✽`).
const CLAUDE_ACTIVE_SPINNERS: &[char] = &['·', '✢', '*', '✳', '✶', '✻', '✽'];

/// Unicode spinner glyphs used by Codex/Agy/Grok/Boxed active status rows.
const AGENT_ACTIVE_SPINNERS: &[char] = &['✢', '✳', '✶', '✻', '✽', '◦'];

const fn is_braille_spinner(ch: char) -> bool {
    matches!(ch, '\u{2800}'..='\u{28FF}')
}

fn is_claude_active_spinner(ch: char) -> bool {
    CLAUDE_ACTIVE_SPINNERS.contains(&ch) || is_braille_spinner(ch)
}

fn is_agent_active_spinner(ch: char) -> bool {
    AGENT_ACTIVE_SPINNERS.contains(&ch) || is_braille_spinner(ch)
}

/// Return `true` when `text` has the completed-turn summary structure
/// (`<Verb> for <duration>`, for example `Cooked for 14m 0s · done 6:49 AM ·
/// 1 shell still running` or `Worked for 42s`, without an ellipsis word in
/// the first 6 words or `esc to interrupt`).
///
/// Matches [`crate::model::StatusLine::is_completed_summary`].
#[must_use]
pub(crate) fn is_completed_summary_text(text: &str) -> bool {
    let mut words = text.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    let Some(second) = words.next() else {
        return false;
    };
    let Some(third) = words.next() else {
        return false;
    };
    !has_ellipsis_word(text)
        && !contains_ascii_icase(text.as_bytes(), b"esc to interrupt")
        && first.chars().any(char::is_alphabetic)
        && second.eq_ignore_ascii_case("for")
        && is_duration_token(third)
}

/// Parse a Claude Code completed turn summary row (for example
/// `✻ Worked for 42s` or `✻ Crunched for 1s · done 6:18 PM`).
///
/// Only matches column-0 lines whose text satisfies [`is_completed_summary_text`].
#[must_use]
pub(crate) fn parse_claude_completed_status(plain: &str) -> Option<RawStatus> {
    if plain.starts_with(' ') {
        return None;
    }
    let (symbol, text) = parse_status(plain)?;
    if symbol == "*" || !is_completed_summary_text(&text) {
        return None;
    }
    Some(RawStatus {
        symbol,
        text: clamp_utf8(&text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
    })
}

/// Parse a Claude Code active working status row (for example
/// `✻ Working… (4s)`, `✽ Unraveling… (7s · ↓ 275 tokens)`, or
/// `* Bootstrapping… (5s · ↓ 21 tokens)`).
///
/// Requires column 0, a Claude spinner glyph, a space, an alphabetic first
/// word, an ellipsis word in the first 6 words, and not a completed summary.
/// For ASCII `*`, requires the Unicode ellipsis `…` and either end-of-line or
/// a balanced parenthesised Claude status clause (timer, token count,
/// interrupt/key hint, `thinking`, or `hooks`) so Markdown bullets such as
/// `* Working...` or `* Loading… (see below)` stay prose.
#[must_use]
pub(crate) fn parse_claude_live_status(plain: &str) -> Option<RawStatus> {
    if plain.starts_with(' ') {
        return None;
    }
    let first = plain.chars().next()?;
    if !is_claude_active_spinner(first) {
        return None;
    }
    let after = &plain[first.len_utf8()..];
    if !after.starts_with(' ') {
        return None;
    }
    let text = trim_spaces(&after[1..]);
    let first_word = text.split_whitespace().next()?;
    if !first_word.chars().any(char::is_alphabetic) {
        return None;
    }
    if is_completed_summary_text(text) {
        return None;
    }
    if first == '*' {
        if !matches_asterisk_claude_status_structure(text) {
            return None;
        }
    } else if !has_ellipsis_word(text) {
        return None;
    }
    Some(RawStatus {
        symbol: first.to_string(),
        text: clamp_utf8(text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
    })
}

/// Positive-structure check for Claude Code's ASCII `*` spinner frame.
///
/// Accepts `Bootstrapping…` or `Bootstrapping… (5s · ↓ 21 tokens)` and rejects
/// Markdown bullets such as `Working...`, `Loading… (see below)`, or
/// `Loading… wait for it`.
fn matches_asterisk_claude_status_structure(text: &str) -> bool {
    let mut byte_pos = 0usize;
    let mut word_count = 0usize;
    let mut ellipsis_word_end = None;
    while byte_pos < text.len() && word_count < 6 {
        let rest = &text[byte_pos..];
        let ws_len = rest
            .char_indices()
            .find(|(_, ch)| !ch.is_whitespace())
            .map_or(rest.len(), |(idx, _)| idx);
        byte_pos += ws_len;
        if byte_pos >= text.len() {
            break;
        }
        let word_slice = &text[byte_pos..];
        let word_len = word_slice
            .char_indices()
            .find(|(_, ch)| ch.is_whitespace())
            .map_or(word_slice.len(), |(idx, _)| idx);
        let word = &word_slice[..word_len];
        byte_pos += word_len;
        word_count += 1;
        if word.contains('…') {
            ellipsis_word_end = Some(byte_pos);
            break;
        }
    }
    let Some(end_idx) = ellipsis_word_end else {
        return false;
    };
    let rest = trim_spaces(&text[end_idx..]);
    if rest.is_empty() {
        return true;
    }
    let Some(inner) = rest.strip_prefix('(').and_then(|s| s.strip_suffix(')')) else {
        return false;
    };
    is_claude_status_paren_clause(inner)
}

fn is_claude_status_paren_clause(inner: &str) -> bool {
    let trimmed = trim_spaces(inner);
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains('↓')
        || trimmed.contains('↑')
        || contains_ascii_icase(trimmed.as_bytes(), b"tokens")
        || contains_ascii_icase(trimmed.as_bytes(), b"esc to interrupt")
        || contains_ascii_icase(trimmed.as_bytes(), b"ctrl+")
        || contains_ascii_icase(trimmed.as_bytes(), b"thinking")
        || contains_ascii_icase(trimmed.as_bytes(), b"hooks")
        || contains_ascii_icase(trimmed.as_bytes(), b"thought for")
    {
        return true;
    }
    trimmed
        .split(['·', '•', ','])
        .any(|seg| is_duration_token(trim_spaces(seg)))
}

/// Locate the live active status row and its contiguous indented sub-lines
/// (`status_idx..end_exclusive`) directly above Claude Code's input box, if
/// one exists in `plain_slice[body_start..body_end]`.
///
/// Walks upward over any number of contiguous indented sub-lines (such as `⎿`
/// and active todo rows) without a fixed cap, ending only on a blank row
/// (returning `None`) or a column-0 row. Returns `None` when the column-0 row
/// is a completed summary (`✻ Worked for ...`) or does not match
/// [`parse_claude_live_status`].
#[must_use]
pub(crate) fn claude_live_status_span(
    plain_slice: &[String],
    body_start: usize,
    body_end: usize,
) -> Option<Range<usize>> {
    let last_non_empty = (body_start..body_end).rev().find(|&i| !plain_slice[i].is_empty())?;
    let mut candidate = last_non_empty;
    while candidate > body_start && plain_slice[candidate].starts_with(' ') {
        candidate -= 1;
        if plain_slice[candidate].is_empty() {
            return None;
        }
    }
    if plain_slice[candidate].starts_with(' ') {
        return None;
    }
    if parse_claude_completed_status(&plain_slice[candidate]).is_some() {
        return None;
    }
    parse_claude_live_status(&plain_slice[candidate]).map(|_| candidate..(last_non_empty + 1))
}

/// Return `true` when Claude Code's footer below the input box carries a live
/// `esc to interrupt` segment and no idle `? for shortcuts` segment.
#[must_use]
pub(crate) fn has_claude_interrupt_footer(lines: &[String], terminal_slice: &[TerminalLine], body_end: usize) -> bool {
    let footer_start = if let Some((_upper, lower)) = input_box_span(lines, terminal_slice) {
        lower + 1
    } else {
        let Some(rel_border) = lines[body_end..].iter().rposition(|line| is_border(line)) else {
            return false;
        };
        body_end + rel_border + 1
    };
    let footer_lines = &lines[footer_start..];
    if footer_lines
        .iter()
        .any(|line| is_footer_segment(line, "? for shortcuts"))
    {
        return false;
    }
    footer_lines
        .iter()
        .any(|line| is_footer_segment(line, "esc to interrupt"))
}

/// Parse a live working status row for a line-format agent (`Codex`, `Agy`,
/// `Grok`). Callers must invoke this **only** on the isolated final non-empty
/// row directly above the input box.
#[must_use]
pub(crate) fn parse_line_format_live_status(kind: AgentKind, plain: &str) -> Option<RawStatus> {
    match kind {
        AgentKind::Codex => parse_codex_live_status(plain),
        AgentKind::Agy => {
            parse_spinner_live_status(plain, MAX_RAIL_INDENT, true, &["esc to interrupt", "esc to cancel"])
                .or_else(|| parse_agy_live_thought(plain))
        }
        AgentKind::Grok => parse_spinner_live_status(plain, MAX_RAIL_INDENT, false, &["esc to interrupt", "ctrl+c to"]),
        _ => None,
    }
}

/// Agy 1.6 cuts its current thought to one spinner row, thus the ellipsis can
/// stand after any number of words, with the time of the thought behind it
/// (CONV-176).
fn parse_agy_live_thought(plain: &str) -> Option<RawStatus> {
    let glyph = plain.chars().next().filter(|&ch| is_braille_spinner(ch))?;
    let text = trim_spaces(plain[glyph.len_utf8()..].strip_prefix(' ')?);
    let thought = text
        .split_whitespace()
        .rev()
        .find(|word| !is_duration_token(word))
        .is_some_and(|word| word.ends_with("...") || word.ends_with('…'));
    thought.then(|| RawStatus {
        symbol: glyph.to_string(),
        text: clamp_utf8(text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
    })
}

/// Parse a live working status row for a boxed-format agent (`OpenCode`,
/// `KiloCode`, `Pi`). Callers must invoke this **only** on the isolated final
/// non-empty row directly above the composer box.
#[must_use]
pub(crate) fn parse_boxed_live_status(kind: AgentKind, plain: &str) -> Option<RawStatus> {
    let max_indent = match kind {
        AgentKind::OpenCode | AgentKind::KiloCode => MAX_OPEN_CODE_STATUS_INDENT,
        AgentKind::Pi => MAX_RAIL_INDENT,
        _ => return None,
    };
    parse_spinner_live_status(plain, max_indent, false, &["esc to interrupt", "esc to cancel"])
}

/// Return `true` when `plain` matches the positive live-status structure for
/// `kind` (used by tail-trimming so a live status row directly above the input
/// box is not dropped as a footer hint).
#[must_use]
pub(crate) fn is_live_status_line(kind: AgentKind, plain: &str) -> bool {
    match kind {
        AgentKind::Claude => parse_claude_live_status(plain).is_some(),
        AgentKind::Codex | AgentKind::Agy | AgentKind::Grok => parse_line_format_live_status(kind, plain).is_some(),
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi => parse_boxed_live_status(kind, plain).is_some(),
    }
}

/// Locate the single live status row directly above the input box in a
/// line-format window (`Codex`, `Agy`, `Grok`), if present and not overridden
/// by a completed marker.
#[must_use]
pub(crate) fn line_format_live_status_index(
    kind: AgentKind,
    plain_slice: &[String],
    body_start: usize,
    body_end: usize,
    ended_with_completed: bool,
) -> Option<usize> {
    if ended_with_completed {
        return None;
    }
    let last_non_empty = (body_start..body_end).rev().find(|&i| !plain_slice[i].is_empty())?;
    if kind != AgentKind::Codex && last_non_empty > body_start && !plain_slice[last_non_empty - 1].is_empty() {
        return None;
    }
    parse_line_format_live_status(kind, &plain_slice[last_non_empty]).map(|_| last_non_empty)
}

/// Return `true` when Codex's footer strictly below the input box carries a
/// live `esc to interrupt` segment and no idle `? for shortcuts` segment.
#[must_use]
pub(crate) fn has_codex_interrupt_footer(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
) -> bool {
    let Some(footer_start) = codex_footer_start(terminal_slice, plain_slice) else {
        return false;
    };
    let footer_lines = &plain_slice[footer_start.max(body_end)..];
    if footer_lines
        .iter()
        .any(|line| is_footer_segment(line, "? for shortcuts"))
    {
        return false;
    }
    footer_lines
        .iter()
        .any(|line| is_footer_segment(line, "esc to interrupt"))
}

fn parse_codex_live_status(plain: &str) -> Option<RawStatus> {
    if plain.starts_with(' ') {
        return None;
    }
    let first = plain.chars().next()?;
    let after = &plain[first.len_utf8()..];
    if !after.starts_with(' ') {
        return None;
    }
    let text = trim_spaces(&after[1..]);
    if text.is_empty() {
        return None;
    }
    let is_bullet = matches!(first, '•' | '●');
    let is_spinner = is_agent_active_spinner(first);
    if !is_bullet && !is_spinner {
        return None;
    }
    if has_parenthesized_interrupt_hint(text, &["esc to interrupt"]) {
        return Some(RawStatus {
            symbol: first.to_string(),
            text: clamp_utf8(text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
        });
    }
    if is_spinner && has_ellipsis_word(text) && !is_completed_summary_text(text) {
        return Some(RawStatus {
            symbol: first.to_string(),
            text: clamp_utf8(text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
        });
    }
    None
}

fn parse_spinner_live_status(
    plain: &str,
    max_indent: usize,
    allow_middle_dot: bool,
    hint_phrases: &[&str],
) -> Option<RawStatus> {
    let indent = plain.bytes().take_while(|&b| b == b' ').count();
    if indent > max_indent {
        return None;
    }
    let trimmed = trim_spaces(&plain[indent..]);
    let first = trimmed.chars().next()?;
    let valid_glyph = is_agent_active_spinner(first) || (allow_middle_dot && first == '·');
    if !valid_glyph {
        return None;
    }
    let after = &trimmed[first.len_utf8()..];
    if !after.starts_with(' ') {
        return None;
    }
    let text = trim_spaces(&after[1..]);
    if text.is_empty() || is_completed_summary_text(text) {
        return None;
    }
    if has_ellipsis_word(text) || has_parenthesized_interrupt_hint(text, hint_phrases) {
        return Some(RawStatus {
            symbol: first.to_string(),
            text: clamp_utf8(text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
        });
    }
    None
}

/// Return `true` when `text` has a non-empty alphabetic header followed by a
/// balanced parenthesized clause `(...)` (within the first 256 bytes)
/// containing one of `hint_phrases` (case-insensitive), for example
/// `Working (4s • esc to interrupt)` or `Checking parse(config) (5s • esc to interrupt)`.
fn has_parenthesized_interrupt_hint(text: &str, hint_phrases: &[&str]) -> bool {
    let window = clamp_utf8(text, 256);
    let mut search_from = 0usize;
    while let Some(rel_open) = window[search_from..].find('(') {
        let open_idx = search_from + rel_open;
        let Some(rel_close) = window[open_idx + 1..].find(')') else {
            break;
        };
        let close_idx = open_idx + 1 + rel_close;
        let header = trim_spaces(&window[..open_idx]);
        let inside = trim_spaces(&window[open_idx + 1..close_idx]);
        if !header.is_empty()
            && header.chars().any(char::is_alphabetic)
            && !inside.is_empty()
            && hint_phrases
                .iter()
                .any(|phrase| contains_ascii_icase(inside.as_bytes(), phrase.as_bytes()))
        {
            return true;
        }
        search_from = close_idx + 1;
    }
    false
}

fn is_footer_segment(line: &str, expected: &str) -> bool {
    let trimmed = trim_spaces(line);
    if trimmed.is_empty()
        || ["• ", "● ", "⏺ ", "› ", "❯ ", "└", "⎿"]
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
    {
        return false;
    }
    trimmed
        .split("  ")
        .flat_map(|col| col.split('·'))
        .any(|seg| trim_spaces(seg).eq_ignore_ascii_case(expected))
}

fn contains_ascii_icase(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

#[cfg(test)]
mod tests {
    use crate::document::build;
    use crate::model::{AgentKind, StatusLine};
    use crate::reader::TerminalLines;

    use super::{is_completed_summary_text, parse_claude_completed_status, parse_claude_live_status};

    #[test]
    fn completed_summary_recognizes_real_done_rows_with_and_without_background_shells() {
        let completed_forms = [
            "Cooked for 14m 0s · done 6:49 AM · 1 shell still running",
            "Cooked for 2s · done 6:10 AM · 1 shell still running",
            "Churned for 1m 12s · done 9:05 AM · 2 shells still running",
            "Brewed for 7s · done 6:11 AM",
            "Worked for 42s",
            "Baked for 5.3s · done 8:15 AM",
            "Crunched for 1h 2m · done 11:00 PM · 3 shells still running",
            "Worked for 8s • 6:14 AM",
            "Worked for <1s • 7:27 AM",
        ];
        for text in completed_forms {
            assert!(is_completed_summary_text(text), "expected completed summary: {text:?}");
            let status = StatusLine { text: text.to_owned() };
            assert!(status.is_completed_summary(), "StatusLine must be completed: {text:?}");
            assert!(!status.is_active_work(), "StatusLine must not be active work: {text:?}");
            let claude_row = format!("✻ {text}");
            assert!(
                parse_claude_completed_status(&claude_row).is_some(),
                "Claude completed parser must match {claude_row:?}"
            );
            assert!(
                parse_claude_live_status(&claude_row).is_none(),
                "Claude live parser must reject {claude_row:?}"
            );
        }

        let not_completed = [
            "Waiting for approval",
            "Searching for files",
            "Flambéing… (2s · ↓ 82 tokens)",
            "Working (1s • esc to interrupt) · 1 background terminal running · /ps to view · /stop to close",
            "Working…",
        ];
        for text in not_completed {
            assert!(
                !is_completed_summary_text(text),
                "must not match completed summary: {text:?}"
            );
            let status = StatusLine { text: text.to_owned() };
            assert!(status.is_active_work(), "must stay active work: {text:?}");
        }
    }

    #[test]
    fn real_claude_phases_with_background_shell_classify_working_then_idle_then_done() {
        // Phase 1: turn running with live spinner + tip + esc to interrupt footer.
        let running = TerminalLines::from_raw_lines(
            1,
            [
                "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231mCheck tide-pool status\x1b[39m",
                "\x1b[49m\x1b[1mBash\x1b[0m(sleep 6)",
                "\x1b[38;5;246m  ⎿ \u{00a0}Running…\x1b[39m",
                "\x1b[38;5;174m✢\x1b[39m \x1b[38;5;180mFlambéing…\x1b[38;5;174m \x1b[38;5;246m(2s · ↓\x1b[39m \x1b[38;5;246m82 tokens)\x1b[39m",
                "\x1b[38;5;246m  ⎿ \u{00a0}Tip: Start small, ask Claude for a plan\x1b[39m",
                "\x1b[38;5;244m────────────────────────────────────────────────────────────\x1b[39m",
                "\x1b[38;5;246m❯\u{00a0}\x1b[39m",
                "\x1b[38;5;244m────────────────────────────────────────────────────────────\x1b[39m",
                "  \x1b[38;5;220m⏵⏵ auto mode on\x1b[38;5;246m (shift+tab to cycle) · esc to interrupt\x1b[39m",
            ],
        );
        let running_doc = build(AgentKind::Claude, &running, None);
        let running_status = running_doc.status.as_ref().expect("live status present while running");
        assert!(running_status.is_active_work());
        assert!(!running_status.is_completed_summary());

        // Phase 2: turn done while 1 background shell still runs.
        let done_with_shell = TerminalLines::from_raw_lines(
            1,
            [
                "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231mStart sleep 40 in background for tide-pool\x1b[39m",
                "\x1b[49m\x1b[38;5;114m●\x1b[39m \x1b[1mBash\x1b[0m(sleep 40)",
                "\x1b[38;5;246m  ⎿ \u{00a0}Running in the background (↓ to manage)\x1b[39m",
                "\x1b[38;5;231m●\x1b[39m started",
                "\x1b[38;5;246m✻\x1b[39m \x1b[38;5;246mCooked for 2s · done 6:10 AM · 1 shell still running\x1b[39m",
                "\x1b[38;5;244m────────────────────────────────────────────────────────────\x1b[39m",
                "❯\u{00a0}",
                "\x1b[38;5;244m────────────────────────────────────────────────────────────\x1b[39m",
                "  \x1b[38;5;220m⏵⏵ auto mode on\x1b[38;5;246m ·\x1b[39m \x1b[38;5;44m1 shell\x1b[38;5;246m · ↓ to manage\x1b[39m",
            ],
        );
        let done_shell_doc = build(AgentKind::Claude, &done_with_shell, None);
        let done_shell_status = done_shell_doc
            .status
            .as_ref()
            .expect("completed summary preserved as info");
        assert_eq!(
            done_shell_status.text,
            "Cooked for 2s · done 6:10 AM · 1 shell still running"
        );
        assert!(done_shell_status.is_completed_summary());
        assert!(!done_shell_status.is_active_work());

        // Phase 3: shell finished and next turn done.
        let shell_done = TerminalLines::from_raw_lines(
            1,
            [
                "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231mReply ok for tide-pool\x1b[39m",
                "\x1b[49m\x1b[38;5;231m●\x1b[39m Background command \"Sleep for 40 seconds\" completed (exit code 0)",
                "\x1b[38;5;231m●\x1b[39m ok",
                "\x1b[38;5;246m✻\x1b[39m \x1b[38;5;246mBrewed for 7s · done 6:11 AM\x1b[39m",
                "\x1b[38;5;244m────────────────────────────────────────────────────────────\x1b[39m",
                "❯\u{00a0}",
                "\x1b[38;5;244m────────────────────────────────────────────────────────────\x1b[39m",
                "  \x1b[38;5;220m⏵⏵ auto mode on\x1b[38;5;246m (shift+tab to cycle)\x1b[39m",
            ],
        );
        let shell_done_doc = build(AgentKind::Claude, &shell_done, None);
        let shell_done_status = shell_done_doc.status.as_ref().expect("completed summary preserved");
        assert_eq!(shell_done_status.text, "Brewed for 7s · done 6:11 AM");
        assert!(shell_done_status.is_completed_summary());
        assert!(!shell_done_status.is_active_work());
    }

    #[test]
    fn real_codex_phases_with_background_terminal_classify_working_then_idle() {
        let running = TerminalLines::from_raw_lines(
            1,
            [
                "\x1b[1;2m\x1b[38;2;238;238;238m› \x1b[0m\x1b[38;2;238;238;238m\x1b[48;2;68;68;68mRun sleep 6 in tide-pool\x1b[39m",
                "\x1b[1m\x1b[38;2;128;128;128m•\x1b[0m \x1b[1mRunning\x1b[0m sleep 6",
                "\x1b[1m\x1b[38;2;128;128;128m•\x1b[0m \x1b[2mWorking\x1b[0m \x1b[2m(1s • \x1b[0;1mesc\x1b[0;2m to interrupt) · 1 background terminal running · /ps to view · /stop to close\x1b[0m",
                "\x1b[38;2;128;128;128m────────────────────────────────────────────────────────────\x1b[39m",
                "\x1b[1m\x1b[39m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m",
                "\x1b[38;2;128;128;128m────────────────────────────────────────────────────────────\x1b[39m",
                "  \x1b[1m←\x1b[0m for agents · \x1b[1m?\x1b[0m for shortcuts",
            ],
        );
        let running_doc = build(AgentKind::Codex, &running, None);
        let running_status = running_doc.status.as_ref().expect("live Codex status present");
        assert!(running_status.is_active_work());

        let done = TerminalLines::from_raw_lines(
            1,
            [
                "\x1b[1;2m\x1b[38;2;238;238;238m› \x1b[0m\x1b[38;2;238;238;238m\x1b[48;2;68;68;68mRun sleep 6 in tide-pool\x1b[39m",
                "\x1b[2m• \x1b[0mok",
                "\x1b[2m  Worked for 8s • 6:14 AM\x1b[0m",
                "\x1b[38;2;128;128;128m────────────────────────────────────────────────────────────\x1b[39m",
                "\x1b[1m\x1b[39m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m",
                "\x1b[38;2;128;128;128m────────────────────────────────────────────────────────────\x1b[39m",
                "  \x1b[1m←\x1b[0m for agents · \x1b[1m?\x1b[0m for shortcuts",
            ],
        );
        let done_doc = build(AgentKind::Codex, &done, None);
        assert!(
            done_doc.status.as_ref().is_none_or(StatusLine::is_completed_summary),
            "finished Codex turn must not report active work: {:?}",
            done_doc.status
        );
    }
}

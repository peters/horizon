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
//! | Live status row | Directly above the `❯` input box (final column-0 non-empty row before `body_end`, preceded by a blank line or `body_start`, followed by at most 2 indented status sub-lines, outside any open code fence, and with no completed summary row below it) | Column 0, Unicode spinner glyph (`·`, `✢`, `✳`, `✶`, `✻`, `✽`, or braille `⠋`–`⠏`) + space + non-empty text containing an ellipsis word (`…` or `...`) in the first 6 words, and not a completed summary (`<Word> for <duration>`) | Yes | ASCII `* ` bullets, indented lines, lines inside answers/quotes/tool results/code fences, completed summaries (`✻ Worked for 42s`, `✻ Crunched for 1s · done 6:18 PM`), any row above a completed summary or another transcript block |
//! | Footer interrupt hint | Directly below the `❯` input box lower border (or below the last border after `body_end`), when no permission prompt or question card is open and `doc.status` is `None` | Segment (split on `"  "` or `·`, ASCII case-insensitive) equals `esc to interrupt`, no segment equals `? for shortcuts`, and line has no conversation/prompt prefix (`• `, `● `, `⏺ `, `› `, `❯ `, `└`, `⎿`) | Yes (`Working…`) | Any footer with `? for shortcuts`, wrapped drafts inside the input box, idle prose/code quoting `esc to interrupt`, screens with a completed summary row |
//!
//! ## Codex (`AgentKind::Codex`)
//!
//! | Signal | Position relative to input box | Positive structure | Means working | Must not count |
//! |---|---|---|---|---|
//! | Live status row | Directly above the `›` input box (final non-empty row before `body_end`, preceded by a blank line or `body_start`, outside any open code fence, and with no `Worked for <duration> • <clock>` / `· <clock>` completed marker at or below it) | Column 0: either (a) `• `, `● `, or spinner (`⠋`–`⠏`, `✻`, `✽`, `◦`) + space + non-empty header + balanced trailing `(... esc to interrupt)` where `esc to interrupt` sits inside parentheses (optionally preceded by `<duration> • ` or `<duration> · `), or (b) spinner (`⠋`–`⠏`, `✻`, `✽`, `◦`) + space + ellipsis word (`…`/`...`) | Yes | Indented lines (2-space code blocks or quotes), `• ✽ esc to interrupt` (no parenthesized hint), `  ✻ Working (12s) esc to interrupt` (indented and hint outside parentheses), `• Working...` (Codex prose bullet without parenthesized hint), any row above a `Worked for` completed marker or another transcript block |
//! | Footer interrupt hint | Directly below the `›` input box, when no permission prompt is open, no `Worked for` completed marker ends the body, and `doc.status` is `None` | Segment (split on `"  "` or `·`, ASCII case-insensitive) equals `esc to interrupt`, no segment equals `? for shortcuts`, and line has no conversation/prompt prefix (`• `, `● `, `› `, `❯ `, `└`, `⎿`) | Yes (`Working…`) | Idle footer (`← for agents · ? for shortcuts`), wrapped drafts inside the input box, prose/code quoting `esc to interrupt`, screens ending with `Worked for` |
//!
//! ## Agy (`AgentKind::Agy`)
//!
//! | Signal | Position relative to input box | Positive structure | Means working | Must not count |
//! |---|---|---|---|---|
//! | Live status row | Directly above the `>` input box (final non-empty row before `body_end`, preceded by a blank line or `body_start`, outside any open code fence, and with no `▸ Thought for` / `▾ Worked for` completed marker at or below it) | Indent 0–2, spinner (`⠋`–`⠏`, `·`, `✢`, `✳`, `✶`, `✻`, `✽`, `◦`) + space + either ellipsis word (`…`/`...`) or balanced trailing `(... esc to interrupt)` / `(... esc to cancel)` | Yes | `● `, `⏺ `, `• `, `> `, `│`, `▎`, `┃`, prose/code/quotes mid-body, completed timing markers (`▸ Thought for 5s`) |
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

use crate::model::AgentKind;
use crate::reader::agent_common::MAX_RAIL_INDENT;
use crate::reader::claude::input_box_span;
use crate::reader::common::{has_ellipsis_word, is_border, parse_status, trim_spaces};
use crate::reader::input::{ReaderLimits, TerminalLine, clamp_utf8};
use crate::reader::raw::RawStatus;

/// Maximum leading spaces allowed before an `OpenCode`/Kilo Code live status row.
const MAX_OPEN_CODE_STATUS_INDENT: usize = 5;

/// Maximum number of indented status sub-lines allowed directly beneath a
/// Claude Code live status row before the input box.
const MAX_CLAUDE_STATUS_SUBLINES: usize = 2;

/// Unicode star/dot spinner glyphs used by Claude Code active status rows
/// (excludes ASCII `*` so Markdown bullets never trigger active work).
const CLAUDE_ACTIVE_SPINNERS: &[char] = &['·', '✢', '✳', '✶', '✻', '✽'];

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

/// Return `true` when `text` has the completed-summary shape (`<Word> for ...`
/// without an ellipsis word or `esc to interrupt`), matching
/// [`crate::model::StatusLine::is_completed_summary`].
#[must_use]
pub(crate) fn is_completed_summary_text(text: &str) -> bool {
    let mut words = text.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    let Some(second) = words.next() else {
        return false;
    };
    !has_ellipsis_word(text)
        && !contains_ascii_icase(text.as_bytes(), b"esc to interrupt")
        && first.chars().any(char::is_alphabetic)
        && second.eq_ignore_ascii_case("for")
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
/// `✻ Working… (4s)` or `✽ Unraveling… (7s · ↓ 275 tokens)`).
///
/// Requires column 0, a Unicode spinner glyph (never ASCII `*`), a space,
/// an alphabetic first word, an ellipsis word (`…` or `...`) in the first 6
/// words, and not a completed summary.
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
    if !has_ellipsis_word(text) || is_completed_summary_text(text) {
        return None;
    }
    Some(RawStatus {
        symbol: first.to_string(),
        text: clamp_utf8(text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
    })
}

/// Locate the single live active status row directly above Claude Code's input
/// box, if one exists in `plain_slice[body_start..body_end]`.
///
/// Returns `None` when:
/// - the body ends with a completed summary row (`✻ Worked for ...`),
/// - more than [`MAX_CLAUDE_STATUS_SUBLINES`] indented lines follow the candidate,
/// - the candidate is not preceded by a blank line or `body_start`, or
/// - the candidate does not match [`parse_claude_live_status`].
#[must_use]
pub(crate) fn claude_live_status_index(plain_slice: &[String], body_start: usize, body_end: usize) -> Option<usize> {
    let last_non_empty = (body_start..body_end).rev().find(|&i| !plain_slice[i].is_empty())?;
    let mut candidate = last_non_empty;
    let mut sublines = 0usize;
    while candidate > body_start && plain_slice[candidate].starts_with(' ') {
        sublines += 1;
        if sublines > MAX_CLAUDE_STATUS_SUBLINES {
            return None;
        }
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
    parse_claude_live_status(&plain_slice[candidate]).map(|_| candidate)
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
        }
        AgentKind::Grok => parse_spinner_live_status(plain, MAX_RAIL_INDENT, false, &["esc to interrupt", "ctrl+c to"]),
        _ => None,
    }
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

/// Return `true` when Codex's footer below the input box carries a live
/// `esc to interrupt` segment and no idle `? for shortcuts` segment.
#[must_use]
pub(crate) fn has_codex_interrupt_footer(tail: &[String]) -> bool {
    let scan_start = tail
        .iter()
        .rposition(|line| {
            let t = trim_spaces(line);
            t == "›" || t.starts_with("› ") || t.starts_with("›\u{00A0}") || t == ">" || t.starts_with("> ")
        })
        .map_or(0, |prompt_idx| {
            tail[prompt_idx + 1..]
                .iter()
                .position(|line| trim_spaces(line).is_empty() || is_border(line))
                .map_or(tail.len(), |sep| prompt_idx + 1 + sep + 1)
        });

    let footer_lines = &tail[scan_start..];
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

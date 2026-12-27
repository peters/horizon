//! Structural and style-based classification of program-authored notices,
//! collapsed thinking previews, and parenthesised key hints inside agent
//! transcripts.
//!
//! One function owns each class and is shared by the one-shot, incremental,
//! and paged readers:
//! - [`parse_claude_background_notice`]: background command/agent/monitor
//!   completion notices (single-line or wrapped), emitted as tool events.
//! - [`is_claude_collapsed_thinking_line`]: collapsed thinking previews and
//!   standalone `Thought for <duration>` rows, dropped as chrome.
//! - [`strip_program_key_hint_suffix`]: trailing muted parenthesised key hints
//!   appended by the program to tool headers, tool results, and notices.
//!
//! Program notice spans (hook results, unknown command statuses and collapsed
//! message notifications) are owned by `reader::claude::notice_span`.

use crate::model::BACKGROUND_NOTICE_TOOL_NAME;
use crate::reader::claude::history::{all_visible_runs_match, is_claude_accent_fg, is_muted_fg, run_at_byte};
use crate::reader::common::{is_border, trim_spaces};
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine, advance_escape};

/// Maximum number of terminal rows of a notice whose marker glyph has the
/// accent color of the program. The notice holds the complete command, so a
/// long command on a narrow terminal takes many rows.
const MAX_STYLED_BACKGROUND_NOTICE_LINES: usize = 256;

/// Maximum number of terminal rows of a notice without styles. Only the text
/// tells it from agent prose, so the limit stays low.
const MAX_PLAIN_BACKGROUND_NOTICE_LINES: usize = 5;

/// Parsed background command/task completion notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BackgroundNotice {
    /// Quoted command or task label (without surrounding quotes).
    pub label: String,
    /// Outcome text after the closing quote (with any trailing key hint stripped).
    pub result: String,
    /// Exclusive line index after the last consumed row of this notice.
    pub next_idx: usize,
}

const BACKGROUND_PREFIXES: &[&str] = &["Background command \"", "Agent \"", "Monitor \"", "Task \""];

const BACKGROUND_OUTCOME_PREFIXES: &[&str] = &[
    "completed",
    "failed",
    "finished",
    "was stopped",
    "stopped",
    "exited",
    "killed",
];

/// Return the canonical tool name used for background completion notices.
#[must_use]
pub(crate) const fn background_notice_tool_name() -> &'static str {
    BACKGROUND_NOTICE_TOOL_NAME
}

/// Parse a Claude Code background command or task completion notice starting at
/// `idx` in `plain_slice[..body_end]`.
///
/// Recognised by structure and style:
/// - Outside any open code fence (`!in_fence`).
/// - Column-0 `● ` or `⏺ ` marker.
/// - When ANSI styling is present, the leading marker glyph must carry a
///   chromatic accent foreground (green for success/finished, red for failure),
///   never the neutral white/default foreground used for ordinary agent prose.
/// - Starts with `"Background command \""`, `"Agent \""`, `"Monitor \""`, or
///   `"Task \""`, followed by a quoted label (which may wrap onto contiguous
///   2-space-indented continuation rows). When the first word of the label is
///   too long for the first row, the program puts it on the next row together
///   with its opening quote; only a styled row can start such a notice.
/// - Has a known outcome phrase after the closing quote
///   (`completed`, `failed`, `finished`, `was stopped`, `stopped`, `exited`,
///   `killed`).
#[must_use]
pub(crate) fn parse_claude_background_notice(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
    in_fence: bool,
) -> Option<BackgroundNotice> {
    if in_fence || idx >= body_end {
        return None;
    }
    let first_plain = &plain_slice[idx];
    let first_rest = strip_claude_bullet(first_plain)?;
    let first_term = &terminal_slice[idx];
    if !can_start_background_notice(first_rest, first_term) {
        return None;
    }
    if first_term.has_ansi() && !has_chromatic_bullet_glyph(first_term) {
        return None;
    }

    let mut joined = first_rest.trim_end().to_owned();
    let max_end = body_end.min(idx + max_background_notice_lines(first_term));
    let mut end_idx = idx + 1;
    while end_idx < max_end {
        let Some(cont) = background_notice_continuation(&plain_slice[end_idx]) else {
            break;
        };
        joined.push(' ');
        joined.push_str(trim_spaces(cont));
        end_idx += 1;
    }
    if !has_background_prefix(&joined) {
        return None;
    }

    // The outcome can wrap too, and a command can hold the words of an outcome.
    // Read all rows first, then take the last closing quote with an outcome.
    let (label, result) = split_background_notice_parts(&joined)?;
    let clean_result = strip_program_key_hint_suffix(&result, Some(&terminal_slice[end_idx - 1]));
    Some(BackgroundNotice {
        label,
        result: clean_result.to_owned(),
        next_idx: end_idx,
    })
}

fn max_background_notice_lines(first_term: &TerminalLine) -> usize {
    if first_term.has_ansi() {
        MAX_STYLED_BACKGROUND_NOTICE_LINES
    } else {
        MAX_PLAIN_BACKGROUND_NOTICE_LINES
    }
}

/// Return the text of a 2-space-indented continuation row of a notice.
pub(crate) fn background_notice_continuation(plain: &str) -> Option<&str> {
    let cont = plain.strip_prefix("  ")?;
    let ends_notice = trim_spaces(cont).is_empty()
        || cont.starts_with(' ')
        || cont.starts_with('⎿')
        || is_border(plain)
        || strip_claude_bullet(plain).is_some();
    (!ends_notice).then_some(cont)
}

/// Return `true` when line `idx` near `body_end` begins a proved background
/// notice whose closing quote and outcome have not arrived yet (so incremental
/// and paged stability clamp before `idx`).
#[must_use]
pub(crate) fn is_claude_background_notice_pending_at_tail(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
) -> bool {
    if idx >= body_end || body_end - idx > max_background_notice_lines(&terminal_slice[idx]) {
        return false;
    }
    let Some(rest) = strip_claude_bullet(&plain_slice[idx]) else {
        return false;
    };
    let term = &terminal_slice[idx];
    if !can_start_background_notice(rest, term) {
        return false;
    }
    if !has_background_prefix(rest) {
        // Only the name is on this row. The next row must bring the quote.
        let mut start = rest.trim_end().to_owned();
        for row in &plain_slice[idx + 1..body_end] {
            let Some(cont) = background_notice_continuation(row) else {
                return false;
            };
            start.push(' ');
            start.push_str(trim_spaces(cont));
            if has_background_prefix(&start) {
                break;
            }
            if !is_cut_background_prefix(&start) {
                return false;
            }
        }
    }
    !term.has_ansi() || has_chromatic_bullet_glyph(term)
}

/// Return `true` when `plain` + `terminal_line` represent a Claude Code
/// collapsed thinking preview or standalone `Thought for <duration>` chrome
/// row.
///
/// Recognised by structure and style:
/// 1. Collapsed thinking preview ending with `(ctrl+o to expand)` where:
///    - ANSI styling is present,
///    - the trailing `(ctrl+o to expand)` span is muted (`is_muted_fg`), and
///    - either the row starts with `∴ ` (thinking glyph), or every visible run
///      of the preview body is italic (`ITALIC`), or the body is a muted
///      `Thinking…` / `Thinking...` / `Thought for <duration>` summary.
/// 2. Standalone 2-space-indented `Thought for <duration>` row (e.g.
///    `  Thought for 5s` emitted by Claude Code when thinking summaries are on)
///    where every visible run is muted (`is_muted_fg`, allowing bold digits),
///    outside code fences and outside open agent prose.
#[must_use]
pub(crate) fn is_claude_collapsed_thinking_line(
    plain: &str,
    terminal_line: &TerminalLine,
    in_fence: bool,
    allow_bare_thought_for: bool,
) -> bool {
    if in_fence {
        return false;
    }
    let trimmed = trim_spaces(plain);
    if trimmed.is_empty() {
        return false;
    }

    // Form 1: Collapsed thinking preview with trailing `(ctrl+o to expand)`.
    if trimmed.ends_with("(ctrl+o to expand)") {
        if !terminal_line.has_ansi() {
            return false;
        }
        let Some(hint_start) = plain.rfind("(ctrl+o to expand)") else {
            return false;
        };
        if !all_visible_runs_match(terminal_line, hint_start, plain.len(), |run| {
            is_muted_fg(run.fg, run.attributes)
        }) {
            return false;
        }
        let body_start = find_thinking_body_start(plain, hint_start);
        if body_start >= hint_start {
            return false;
        }
        let body_plain = trim_spaces(&plain[body_start..hint_start]);
        if body_plain.is_empty() {
            return false;
        }

        // `∴ ... (ctrl+o to expand)` with muted glyph/hint.
        if trimmed.starts_with("∴ ") {
            return true;
        }
        // Italic preview body (e.g. `  *product, and I have merged...* (ctrl+o to expand)`).
        // Require either non-bullet indent (`  `), `∴ `, or a muted/italic bullet so
        // normal agent prose starting with a white `● ` bullet is never matched.
        let bullet_is_prose_white = strip_claude_bullet(plain).is_some() && !has_muted_or_italic_bullet(terminal_line);
        if !bullet_is_prose_white
            && all_visible_runs_match(terminal_line, body_start, hint_start, |run| {
                run.attributes.contains(CellAttributes::ITALIC)
            })
        {
            return true;
        }
        // Muted `Thinking… (ctrl+o to expand)` or `Thought for 5s (ctrl+o to expand)`.
        if !bullet_is_prose_white
            && (is_thinking_label(body_plain) || is_thought_for_duration(body_plain))
            && all_visible_runs_match(terminal_line, body_start, hint_start, |run| {
                is_muted_fg(run.fg, run.attributes)
            })
        {
            return true;
        }
        return false;
    }

    // Form 2: Standalone 2-space-indented muted `Thought for <duration>` row.
    allow_bare_thought_for
        && plain.starts_with("  ")
        && !plain.starts_with("   ")
        && terminal_line.has_ansi()
        && is_thought_for_duration(trimmed)
        && all_visible_runs_match(terminal_line, 2, plain.len(), |run| is_muted_fg(run.fg, run.attributes))
}

/// Strip a trailing program-appended parenthesised key hint (such as
/// `(ctrl+o to expand)`, `(↓ to manage)`, `(↓ to manage · ctrl+o to expand)`,
/// `(^t to view transcript)`, or `(ctrl+r to expand)`) from `plain`.
///
/// When `terminal_line` is provided and carries ANSI styling, the trailing
/// `(...)` span must be styled muted/dim/secondary (never bright prose color).
/// Returns the trimmed prefix before the hint, or `plain` unchanged when no
/// proved key hint is present.
#[must_use]
pub(crate) fn strip_program_key_hint_suffix<'a>(plain: &'a str, terminal_line: Option<&TerminalLine>) -> &'a str {
    let trimmed = plain.trim_end();
    if !trimmed.ends_with(')') {
        return plain;
    }
    let Some(open_idx) = trimmed.rfind('(') else {
        return plain;
    };
    let inner = &trimmed[open_idx + 1..trimmed.len() - 1];
    if !is_program_key_hint_clause(inner) {
        return plain;
    }
    if let Some(line) = terminal_line
        && line.has_ansi()
        && let Some(raw_pos) = line.text.rfind(&trimmed[open_idx..])
        && !all_visible_runs_match(line, raw_pos, raw_pos + (trimmed.len() - open_idx), |run| {
            is_hint_span_style(run.fg, run.attributes)
        })
    {
        return plain;
    }
    trimmed[..open_idx].trim_end()
}

/// Strip a trailing program-appended parenthesised key hint from both `plain`
/// and its matching ANSI `raw` line so both keep identical visible text.
#[must_use]
pub(crate) fn strip_program_key_hint_plain_and_raw<'a>(
    plain: &'a str,
    raw: &str,
    terminal_line: Option<&TerminalLine>,
) -> (&'a str, String) {
    let clean_plain = strip_program_key_hint_suffix(plain, terminal_line);
    if clean_plain.len() == plain.len() || raw.is_empty() {
        return (clean_plain, raw.to_owned());
    }
    let clean_raw = truncate_raw_to_visible_len(raw, clean_plain.len());
    (clean_plain, clean_raw)
}

fn truncate_raw_to_visible_len(raw: &str, keep_bytes: usize) -> String {
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    let mut visible = 0usize;
    let mut out = String::with_capacity(raw.len().min(keep_bytes + 32));
    let mut saw_escape = false;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            let next = advance_escape(raw, i);
            if visible < keep_bytes {
                out.push_str(&raw[i..next]);
                saw_escape = true;
            }
            i = next;
            continue;
        }
        let Some(ch) = raw[i..].chars().next() else {
            break;
        };
        let len = ch.len_utf8();
        if visible + len > keep_bytes {
            break;
        }
        out.push(ch);
        visible += len;
        i += len;
    }
    if saw_escape {
        out.push_str("\x1b[0m");
    }
    out
}

/// Return `true` when `inner` (the text inside a trailing `(...)`) consists of
/// one or more `·`- or `•`-separated key-hint segments of the form
/// `<key> to <action>` (for example `ctrl+o to expand`, `↓ to manage`,
/// `↓ to manage · ctrl+o to expand`, `^t to view transcript`).
#[must_use]
pub(crate) fn is_program_key_hint_clause(inner: &str) -> bool {
    let trimmed = trim_spaces(inner);
    if trimmed.is_empty() || trimmed.len() > 80 {
        return false;
    }
    let mut saw_segment = false;
    for raw_seg in trimmed.split(['·', '•']) {
        let seg = trim_spaces(raw_seg);
        if seg.is_empty() {
            return false;
        }
        let Some((key, action)) = split_key_to_action(seg) else {
            return false;
        };
        if !is_terminal_key_token(key) || !is_hint_action(action) {
            return false;
        }
        saw_segment = true;
    }
    saw_segment
}

fn split_key_to_action(seg: &str) -> Option<(&str, &str)> {
    let idx = seg.find(" to ")?;
    let key = trim_spaces(&seg[..idx]);
    let action = trim_spaces(&seg[idx + 4..]);
    if key.is_empty() || action.is_empty() {
        None
    } else {
        Some((key, action))
    }
}

fn is_terminal_key_token(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "esc" | "enter" | "tab" | "space" | "shift+tab" | "↓" | "↑" | "←" | "→" | "←/→" | "↑/↓"
    ) {
        return true;
    }
    if let Some(ch) = lower.strip_prefix('^') {
        return ch.len() == 1 && ch.bytes().all(|b| b.is_ascii_lowercase());
    }
    if let Some(rest) = lower
        .strip_prefix("ctrl+")
        .or_else(|| lower.strip_prefix("alt+"))
        .or_else(|| lower.strip_prefix("shift+"))
    {
        return (rest.len() == 1 && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
            || matches!(rest, "tab" | "enter" | "esc" | "up" | "down" | "left" | "right");
    }
    false
}

fn is_hint_action(action: &str) -> bool {
    let words: Vec<&str> = action.split_whitespace().collect();
    !words.is_empty()
        && words.len() <= 4
        && words
            .iter()
            .all(|w| w.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-'))
}

fn is_hint_span_style(fg: TerminalColor, attrs: CellAttributes) -> bool {
    is_muted_fg(fg, attrs) || matches!(fg, TerminalColor::Ansi(7))
}

pub(crate) fn strip_claude_bullet(plain: &str) -> Option<&str> {
    plain.strip_prefix("● ").or_else(|| plain.strip_prefix("⏺ "))
}

fn has_background_prefix(rest: &str) -> bool {
    BACKGROUND_PREFIXES.iter().any(|prefix| rest.starts_with(prefix))
}

/// Whether `rest` is the start of a notice prefix, cut between two words.
fn is_cut_background_prefix(rest: &str) -> bool {
    BACKGROUND_PREFIXES
        .iter()
        .any(|prefix| prefix.strip_prefix(rest).is_some_and(|tail| tail.starts_with(' ')))
}

/// Whether the text after the marker can start a notice. Without styles, only
/// the complete prefix tells a notice from agent prose.
fn can_start_background_notice(rest: &str, line: &TerminalLine) -> bool {
    has_background_prefix(rest) || (line.has_ansi() && is_cut_background_prefix(rest.trim_end()))
}

pub(crate) fn has_chromatic_bullet_glyph(line: &TerminalLine) -> bool {
    let Some(run) = run_at_byte(line, 0) else {
        return false;
    };
    is_claude_accent_fg(run.fg)
}

fn has_muted_or_italic_bullet(line: &TerminalLine) -> bool {
    let Some(run) = run_at_byte(line, 0) else {
        return false;
    };
    is_muted_fg(run.fg, run.attributes) || run.attributes.contains(CellAttributes::ITALIC)
}

fn split_background_notice_parts(joined: &str) -> Option<(String, String)> {
    let open_quote = joined.find('"')?;
    let after_open = &joined[open_quote + 1..];
    // Search from the end for `" <outcome>` so a label containing escaped or
    // inner quotes still matches the real closing quote before the outcome.
    for (rel_idx, ch) in after_open.char_indices().rev() {
        if ch != '"' {
            continue;
        }
        let after_quote = &after_open[rel_idx + 1..];
        let Some(outcome) = after_quote.strip_prefix(' ') else {
            continue;
        };
        let outcome_trimmed = trim_spaces(outcome);
        if BACKGROUND_OUTCOME_PREFIXES
            .iter()
            .any(|prefix| outcome_trimmed.starts_with(prefix))
        {
            let label = trim_spaces(&after_open[..rel_idx]);
            if !label.is_empty() {
                return Some((label.to_owned(), outcome_trimmed.to_owned()));
            }
        }
    }
    None
}

fn find_thinking_body_start(plain: &str, hint_start: usize) -> usize {
    let prefix = &plain[..hint_start];
    let after_spaces = prefix.len() - prefix.trim_start_matches(' ').len();
    let rest = &prefix[after_spaces..];
    if let Some(after) = rest
        .strip_prefix("∴ ")
        .or_else(|| rest.strip_prefix("● "))
        .or_else(|| rest.strip_prefix("⏺ "))
    {
        prefix.len() - after.len()
    } else {
        after_spaces
    }
}

fn is_thinking_label(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower == "thinking" || lower == "thinking…" || lower == "thinking..."
}

fn is_thought_for_duration(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("Thought for ") else {
        return false;
    };
    let dur = trim_spaces(rest);
    let bytes = dur.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_digit)
        && bytes.last().is_some_and(u8::is_ascii_alphabetic)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'.' || *b == b' ')
}

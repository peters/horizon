//! Bounded extraction and sanitization of dim prompt suggestions visible
//! inside an agent's empty terminal input box.
//!
//! Terminal bytes are untrusted input. Extracted text is stripped of control
//! and deceptive display characters, rejected if it contains hyperlinks, and
//! capped at [`MAX_PROMPT_SUGGESTION_BYTES`]. It is only ever displayed as a
//! local composer hint or copied into the editable draft on explicit user
//! acceptance; it is never written directly to the PTY.

use crate::model::{AgentKind, is_deceptive_display_char};
use crate::reader::claude;
use crate::reader::common::{strip_left, trim_spaces};
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine, clamp_utf8, display_width, is_zero_width};

/// Maximum UTF-8 byte length kept for an extracted prompt suggestion.
pub const MAX_PROMPT_SUGGESTION_BYTES: usize = 1024;

/// Maximum columns scanned on a single line when classifying dim style.
const MAX_STYLE_SCAN_COLS: usize = 260;

/// Style classification of the prompt body on line 0 of an agent input box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FirstLineDimKind {
    /// Body contains non-dim user text or no dim proof.
    NotDim,
    /// Body has no non-space cells (empty prompt line).
    Empty,
    /// Every non-space body cell is dimmed or dark gray.
    AllDim,
    /// Cell 0 is cursor-inverted (`INVERSE`) and every remaining non-space
    /// body cell on this line is dimmed or dark gray (with at least one such
    /// dim cell on this line).
    CursorThenDim,
    /// Only cell 0 is present on this line and it is cursor-inverted; requires
    /// at least one dim continuation line to prove a dim suggestion.
    CursorOnly,
}

const fn is_achromatic_rgb(r: u8, g: u8, b: u8) -> bool {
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
    max - min <= 20
}

const fn is_achromatic_fg(fg: TerminalColor) -> bool {
    match fg {
        TerminalColor::DefaultForeground | TerminalColor::Ansi(0 | 7 | 8 | 15) => true,
        TerminalColor::DefaultBackground | TerminalColor::Ansi(_) => false,
        TerminalColor::Rgb(r, g, b) => is_achromatic_rgb(r, g, b),
    }
}

const fn is_achromatic_bg(bg: TerminalColor) -> bool {
    match bg {
        TerminalColor::DefaultBackground | TerminalColor::Ansi(0 | 7 | 8 | 15) => true,
        TerminalColor::DefaultForeground | TerminalColor::Ansi(_) => false,
        TerminalColor::Rgb(r, g, b) => is_achromatic_rgb(r, g, b),
    }
}

const fn is_dim_style(attributes: CellAttributes, fg: TerminalColor, bg: TerminalColor) -> bool {
    if attributes.contains(CellAttributes::INVERSE)
        || attributes.contains(CellAttributes::BOLD)
        || !is_achromatic_bg(bg)
    {
        return false;
    }
    (attributes.contains(CellAttributes::DIM) && is_achromatic_fg(fg)) || matches!(fg, TerminalColor::Ansi(8))
}

const fn is_suggestion_dim_style(attributes: CellAttributes, fg: TerminalColor, bg: TerminalColor) -> bool {
    !attributes.contains(CellAttributes::ITALIC) && is_dim_style(attributes, fg, bg)
}

fn classify_first_line_dim(line: &TerminalLine) -> FirstLineDimKind {
    if !line.has_ansi() || line.has_links() || line.wrapped_message().is_some() {
        return FirstLineDimKind::NotDim;
    }
    let mut col = 0usize;
    let mut saw_body_cell = false;
    let mut first_was_inverse = false;
    let mut dim_body_cells = 0usize;

    for run in &line.runs {
        let Some(slice) = line.text.get(run.start..run.end) else {
            continue;
        };
        for ch in slice.chars() {
            if is_zero_width(ch) {
                continue;
            }
            let w = display_width(ch);
            if col + w > MAX_STYLE_SCAN_COLS {
                break;
            }
            col += w;
            if !saw_body_cell && matches!(ch, ' ' | '\u{00A0}' | '›' | '»' | '>' | '❯') {
                continue;
            }
            if matches!(ch, ' ' | '\u{00A0}') {
                continue;
            }
            if !saw_body_cell {
                saw_body_cell = true;
                if is_dim_style(run.attributes, run.fg, run.bg) {
                    dim_body_cells += 1;
                } else if run.attributes.contains(CellAttributes::INVERSE)
                    && !run.attributes.contains(CellAttributes::BOLD)
                    && !run.attributes.contains(CellAttributes::DIM)
                    && run.fg == TerminalColor::DefaultForeground
                    && is_achromatic_bg(run.bg)
                {
                    first_was_inverse = true;
                } else {
                    return FirstLineDimKind::NotDim;
                }
            } else if is_dim_style(run.attributes, run.fg, run.bg) {
                dim_body_cells += 1;
            } else {
                return FirstLineDimKind::NotDim;
            }
        }
    }

    if !saw_body_cell {
        FirstLineDimKind::Empty
    } else if !first_was_inverse {
        FirstLineDimKind::AllDim
    } else if dim_body_cells > 0 {
        FirstLineDimKind::CursorThenDim
    } else {
        FirstLineDimKind::CursorOnly
    }
}

/// Return `true` when every non-space cell on a continuation row is dimmed or
/// dark gray (or the row has no non-space cells), and carries no links.
fn continuation_line_dim_state(line: &TerminalLine) -> Option<bool> {
    if line.has_links() || line.wrapped_message().is_some() {
        return None;
    }
    let mut col = 0usize;
    let mut saw_non_space = false;
    for run in &line.runs {
        let Some(slice) = line.text.get(run.start..run.end) else {
            continue;
        };
        for ch in slice.chars() {
            if is_zero_width(ch) {
                continue;
            }
            let w = display_width(ch);
            if col + w > MAX_STYLE_SCAN_COLS {
                break;
            }
            col += w;
            if matches!(ch, ' ' | '\u{00A0}') {
                continue;
            }
            saw_non_space = true;
            if !line.has_ansi() || !is_dim_style(run.attributes, run.fg, run.bg) {
                return None;
            }
        }
    }
    Some(saw_non_space)
}

/// Return `true` when the prompt body of `line` starts with dimmed/dark-gray
/// placeholder styling.
#[must_use]
pub(crate) fn is_dim_placeholder_line(line: &TerminalLine) -> bool {
    if !line.has_ansi() {
        return false;
    }
    let mut col = 0usize;
    for run in &line.runs {
        let Some(slice) = line.text.get(run.start..run.end) else {
            continue;
        };
        for ch in slice.chars() {
            if is_zero_width(ch) {
                continue;
            }
            let w = display_width(ch);
            if col + w > 80 {
                return false;
            }
            if !matches!(ch, ' ' | '\u{00A0}' | '›' | '»' | '>' | '❯') {
                return is_dim_style(run.attributes, run.fg, run.bg);
            }
            col += w;
        }
    }
    false
}

/// Return `true` when the entire input-box span (`first_term` plus any
/// `cont_terms`) contains only dimmed placeholder/suggestion text (or, when
/// `allow_inverse_cursor` is `true`, an inverse cursor on cell 0 followed by
/// dimmed text), with no plain user-typed text or links.
#[must_use]
pub(crate) fn is_all_dim_suggestion_span(
    first_term: &TerminalLine,
    cont_terms: &[TerminalLine],
    allow_inverse_cursor: bool,
) -> bool {
    let first = classify_first_line_dim(first_term);
    let mut saw_dim_cont = false;
    for cont in cont_terms {
        let Some(non_empty) = continuation_line_dim_state(cont) else {
            return false;
        };
        saw_dim_cont |= non_empty;
    }
    match first {
        FirstLineDimKind::AllDim => true,
        FirstLineDimKind::CursorThenDim => allow_inverse_cursor,
        FirstLineDimKind::CursorOnly => allow_inverse_cursor && saw_dim_cont,
        FirstLineDimKind::Empty | FirstLineDimKind::NotDim => false,
    }
}

/// Extract, sanitize, and filter a dim prompt suggestion from an empty agent
/// input box span. Returns `None` for non-dim text, static placeholders, links,
/// or unsupported agents.
#[must_use]
pub(crate) fn extract_dim_prompt_suggestion(
    kind: AgentKind,
    first_term: &TerminalLine,
    first_body: &str,
    cont_terms: &[TerminalLine],
    cont_plain: &[String],
    gutter_spaces: usize,
    allow_inverse_cursor: bool,
) -> Option<String> {
    if !matches!(kind, AgentKind::Claude | AgentKind::Codex | AgentKind::Agy) {
        return None;
    }
    if !is_all_dim_suggestion_span(first_term, cont_terms, allow_inverse_cursor) {
        return None;
    }
    if line_has_italic_body(first_term) || cont_terms.iter().any(line_has_italic_body) {
        return None;
    }
    let mut raw = String::new();
    let first_trimmed = trim_spaces(first_body);
    if !first_trimmed.is_empty() {
        raw.push_str(first_trimmed);
    }
    for line in cont_plain {
        let piece = trim_spaces(strip_left(line, gutter_spaces));
        if piece.is_empty() {
            continue;
        }
        if !raw.is_empty() {
            raw.push(' ');
        }
        raw.push_str(piece);
        if raw.len() > MAX_PROMPT_SUGGESTION_BYTES.saturating_mul(2) {
            break;
        }
    }
    let sanitized = sanitize_prompt_suggestion(&raw)?;
    if is_static_placeholder(kind, &sanitized) {
        return None;
    }
    Some(sanitized)
}

/// Sanitize untrusted terminal text into a bounded single-line prompt
/// suggestion, stripping control and deceptive display characters.
#[must_use]
pub(crate) fn sanitize_prompt_suggestion(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len().min(MAX_PROMPT_SUGGESTION_BYTES));
    let mut pending_space = false;

    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t' | ' ' | '\u{00A0}') {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_deceptive_display_char(ch) {
            continue;
        }
        if pending_space {
            if out.len().saturating_add(1) > MAX_PROMPT_SUGGESTION_BYTES {
                break;
            }
            out.push(' ');
            pending_space = false;
        }
        let len = ch.len_utf8();
        if out.len().saturating_add(len) > MAX_PROMPT_SUGGESTION_BYTES {
            break;
        }
        out.push(ch);
    }

    let trimmed = clamp_utf8(out.trim(), MAX_PROMPT_SUGGESTION_BYTES);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn line_has_italic_body(line: &TerminalLine) -> bool {
    line.runs.iter().any(|run| {
        !is_suggestion_dim_style(run.attributes, run.fg, run.bg)
            && is_dim_style(run.attributes, run.fg, run.bg)
            && line.text.get(run.start..run.end).is_some_and(|s| {
                s.chars()
                    .any(|ch| !matches!(ch, ' ' | '\u{00A0}' | '›' | '»' | '>' | '❯'))
            })
    })
}

fn is_static_placeholder(kind: AgentKind, text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    match kind {
        AgentKind::Claude => {
            claude::is_queue_edit_hint_text(text)
                || lower.starts_with("try \"")
                || lower == "ask claude..."
                || lower == "message claude..."
                || lower == "type a message..."
        }
        AgentKind::Codex => {
            matches!(
                lower.as_str(),
                "ask codex to do anything"
                    | "ask codex anything"
                    | "ask codex to do anything..."
                    | "type a message..."
                    | "explain this codebase"
                    | "summarize recent commits"
                    | "implement {feature}"
                    | "find and fix a bug in @filename"
                    | "write tests for @filename"
                    | "improve documentation in @filename"
                    | "run /review on my current changes"
                    | "use /skills to list available skills"
            ) || lower.contains("{feature}")
                || lower.contains("@filename")
        }
        AgentKind::Agy => matches!(
            lower.as_str(),
            "ask anything"
                | "ask anything..."
                | "type a message"
                | "type a message..."
                | "type your message"
                | "type your message..."
                | "message..."
                | "send a message..."
        ),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_PROMPT_SUGGESTION_BYTES, extract_dim_prompt_suggestion, is_dim_placeholder_line, sanitize_prompt_suggestion,
    };
    use crate::AgentKind;
    use crate::reader::TerminalLine;

    #[test]
    fn accepts_plain_dim_ansi8_and_inverse_cursor_suggestions() {
        let dim = TerminalLine::from_raw("\x1b[39m❯\u{00A0}\x1b[2mRun the unit tests\x1b[0m");
        assert!(is_dim_placeholder_line(&dim));
        assert_eq!(
            extract_dim_prompt_suggestion(AgentKind::Claude, &dim, "Run the unit tests", &[], &[], 2, true).as_deref(),
            Some("Run the unit tests")
        );

        let ansi8 = TerminalLine::from_raw("\x1b[39m❯ \x1b[90mCommit the changes\x1b[0m");
        assert!(is_dim_placeholder_line(&ansi8));
        assert_eq!(
            extract_dim_prompt_suggestion(AgentKind::Claude, &ansi8, "Commit the changes", &[], &[], 2, true)
                .as_deref(),
            Some("Commit the changes")
        );

        // Claude Code places an inverse cursor on cell 0 and may leave plain spaces between words.
        let cursor = TerminalLine::from_raw(
            "\x1b[38;2;153;153;153m❯\u{00A0}\x1b[39;7mR\x1b[27;2mun\x1b[0m \x1b[2mthe\x1b[0m \x1b[2mtests\x1b[0m",
        );
        assert_eq!(
            extract_dim_prompt_suggestion(AgentKind::Claude, &cursor, "Run the tests", &[], &[], 2, true).as_deref(),
            Some("Run the tests")
        );
        assert_eq!(
            extract_dim_prompt_suggestion(AgentKind::Claude, &cursor, "Run the tests", &[], &[], 2, false),
            None
        );
    }

    #[test]
    fn rejects_typed_text_lone_cursor_mixed_completion_and_links() {
        let typed = TerminalLine::from_raw("\x1b[39m❯\u{00A0}Run the tests");
        assert!(!is_dim_placeholder_line(&typed));
        assert_eq!(
            extract_dim_prompt_suggestion(AgentKind::Claude, &typed, "Run the tests", &[], &[], 2, true),
            None
        );

        let lone_cursor = TerminalLine::from_raw("\x1b[39m❯\u{00A0}\x1b[7ma\x1b[0m");
        assert!(!is_dim_placeholder_line(&lone_cursor));
        assert_eq!(
            extract_dim_prompt_suggestion(AgentKind::Claude, &lone_cursor, "a", &[], &[], 2, true),
            None
        );

        let cursor_on_typed = TerminalLine::from_raw("\x1b[39m❯\u{00A0}\x1b[7mh\x1b[0mello");
        assert!(!is_dim_placeholder_line(&cursor_on_typed));
        assert_eq!(
            extract_dim_prompt_suggestion(AgentKind::Claude, &cursor_on_typed, "hello", &[], &[], 2, true),
            None
        );

        let mixed = TerminalLine::from_raw("\x1b[39m❯\u{00A0}hello\x1b[2m world\x1b[0m");
        assert!(!is_dim_placeholder_line(&mixed));
        assert_eq!(
            extract_dim_prompt_suggestion(AgentKind::Claude, &mixed, "hello world", &[], &[], 2, true),
            None
        );

        let dim_inverse = TerminalLine::from_raw("\x1b[39m❯\u{00A0}\x1b[7mR\x1b[2;7mun\x1b[0m");
        assert_eq!(
            extract_dim_prompt_suggestion(AgentKind::Claude, &dim_inverse, "Run", &[], &[], 2, true),
            None
        );

        let linked =
            TerminalLine::from_raw("\x1b[39m❯\u{00A0}\x1b[2m\x1b]8;;https://example.com\x07Click\x1b]8;;\x07\x1b[0m");
        assert_eq!(
            extract_dim_prompt_suggestion(AgentKind::Claude, &linked, "Click", &[], &[], 2, true),
            None
        );
    }

    #[test]
    fn filters_static_placeholders_for_each_agent() {
        let claude_tip = TerminalLine::from_raw("\x1b[39m❯\u{00A0}\x1b[2mTry \"refactor notes.txt\"\x1b[0m");
        assert_eq!(
            extract_dim_prompt_suggestion(
                AgentKind::Claude,
                &claude_tip,
                "Try \"refactor notes.txt\"",
                &[],
                &[],
                2,
                true,
            ),
            None
        );

        let claude_queue =
            TerminalLine::from_raw("\x1b[39m❯\u{00A0}\x1b[7mP\x1b[27;2mress up to edit queued messages\x1b[0m");
        assert_eq!(
            extract_dim_prompt_suggestion(
                AgentKind::Claude,
                &claude_queue,
                "Press up to edit queued messages",
                &[],
                &[],
                2,
                true,
            ),
            None
        );

        for codex_placeholder in [
            "Ask Codex to do anything",
            "Explain this codebase",
            "Summarize recent commits",
            "Implement {feature}",
            "Find and fix a bug in @filename",
            "Write tests for @filename",
            "Improve documentation in @filename",
            "Run /review on my current changes",
            "Use /skills to list available skills",
        ] {
            let plain_dim = TerminalLine::from_raw(&format!("\x1b[1m›\x1b[0m \x1b[2m{codex_placeholder}\x1b[0m"));
            assert_eq!(
                extract_dim_prompt_suggestion(AgentKind::Codex, &plain_dim, codex_placeholder, &[], &[], 2, true),
                None,
                "static Codex placeholder must be filtered: {codex_placeholder}"
            );
            let italic_dim = TerminalLine::from_raw(&format!("\x1b[1m›\x1b[0m \x1b[2;3m{codex_placeholder}\x1b[0m"));
            assert_eq!(
                extract_dim_prompt_suggestion(AgentKind::Codex, &italic_dim, codex_placeholder, &[], &[], 2, true),
                None,
                "italic dim Codex placeholder must be filtered: {codex_placeholder}"
            );
        }

        // Dim + italic text on Codex is also rejected as a static placeholder style.
        let codex_italic_any = TerminalLine::from_raw("\x1b[1m›\x1b[0m \x1b[2;3mCheck the harbour tide log\x1b[0m");
        assert!(is_dim_placeholder_line(&codex_italic_any));
        assert_eq!(
            extract_dim_prompt_suggestion(
                AgentKind::Codex,
                &codex_italic_any,
                "Check the harbour tide log",
                &[],
                &[],
                2,
                true,
            ),
            None
        );

        let agy_default = TerminalLine::from_raw("\x1b[94m>\x1b[0m \x1b[2mType a message...\x1b[0m");
        assert_eq!(
            extract_dim_prompt_suggestion(AgentKind::Agy, &agy_default, "Type a message...", &[], &[], 2, true),
            None
        );
    }

    #[test]
    fn sanitizes_control_deceptive_bidi_and_oversized_text() {
        let dirty = "  Run\x00\x07 \u{202E}tests\r\n\tnow\x7f\u{200B}  ";
        assert_eq!(sanitize_prompt_suggestion(dirty).as_deref(), Some("Run tests now"));

        let only_control = "\x00\x07\u{202E}\u{200B}   \r\n";
        assert_eq!(sanitize_prompt_suggestion(only_control), None);

        let huge = "a".repeat(MAX_PROMPT_SUGGESTION_BYTES + 200);
        let bounded = sanitize_prompt_suggestion(&huge).expect("bounded");
        assert_eq!(bounded.len(), MAX_PROMPT_SUGGESTION_BYTES);
    }
}

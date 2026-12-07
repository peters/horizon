//! Bounded prompt detail and tool name sanitization shared by the wire
//! protocol, the home publisher, and the home transcript extractor.

use super::brief::skip_ansi_escape;

/// Maximum number of Unicode scalar values in `PanelSummary.prompt_detail`.
pub const MAX_PROMPT_DETAIL_CHARS: usize = 512;

/// Maximum UTF-8 byte length of `PanelSummary.prompt_detail` after sanitization.
pub const MAX_PROMPT_DETAIL_BYTES: usize = 512;

/// Maximum number of lines kept in `PanelSummary.prompt_detail`.
pub const MAX_PROMPT_DETAIL_LINES: usize = 12;

/// Maximum number of Unicode scalar values in one formatted question option
/// label before its `N. ` prefix.
pub const MAX_PROMPT_OPTION_LABEL_CHARS: usize = 60;

/// Maximum number of Unicode scalar values in `PanelSummary.prompt_tool`.
pub const MAX_PROMPT_TOOL_CHARS: usize = 40;

/// Maximum UTF-8 byte length of `PanelSummary.prompt_tool` after sanitization.
pub const MAX_PROMPT_TOOL_BYTES: usize = 64;

const ELLIPSIS: char = '\u{2026}';
const ELLIPSIS_BYTES: usize = ELLIPSIS.len_utf8();

/// Sanitizes `PanelSummary.prompt_detail`:
/// strips ANSI escape sequences and control characters, normalizes line breaks,
/// keeps at most [`MAX_PROMPT_DETAIL_LINES`] non-empty lines, and caps the
/// total result at [`MAX_PROMPT_DETAIL_CHARS`] characters and
/// [`MAX_PROMPT_DETAIL_BYTES`] UTF-8 bytes (appending `…` when truncated).
#[must_use]
pub fn sanitize_prompt_detail(raw: &str) -> String {
    let stripped = strip_ansi(raw);
    let mut lines: Vec<String> = Vec::with_capacity(MAX_PROMPT_DETAIL_LINES);
    let mut dropped_lines = false;

    for segment in stripped.split(['\n', '\r']) {
        let cleaned = collapse_line(segment);
        if cleaned.is_empty() {
            continue;
        }
        if lines.len() < MAX_PROMPT_DETAIL_LINES {
            lines.push(cleaned);
        } else {
            dropped_lines = true;
            break;
        }
    }

    if lines.is_empty() {
        return String::new();
    }

    let joined = lines.join("\n");
    truncate_with_ellipsis(&joined, MAX_PROMPT_DETAIL_CHARS, MAX_PROMPT_DETAIL_BYTES, dropped_lines)
}

/// Flattens prompt text to a single plain-text line with ANSI escape
/// sequences and control characters removed and whitespace collapsed to
/// single ASCII spaces.
#[must_use]
pub fn sanitize_prompt_line(raw: &str) -> String {
    let stripped = strip_ansi(raw);
    collapse_line(&stripped)
}

/// Sanitizes one question option label to a single plain-text line capped at
/// [`MAX_PROMPT_OPTION_LABEL_CHARS`] characters (appending `…` when truncated).
#[must_use]
pub fn sanitize_prompt_option_label(raw: &str) -> String {
    let line = sanitize_prompt_line(raw);
    truncate_with_ellipsis(&line, MAX_PROMPT_OPTION_LABEL_CHARS, MAX_PROMPT_DETAIL_BYTES, false)
}

/// Sanitizes `PanelSummary.prompt_tool` to one plain-text line:
/// strips ANSI escape sequences and control characters, collapses whitespace
/// to single ASCII spaces, trims ends, and caps the result at
/// [`MAX_PROMPT_TOOL_CHARS`] characters and [`MAX_PROMPT_TOOL_BYTES`] UTF-8 bytes.
#[must_use]
pub fn sanitize_prompt_tool(raw: &str) -> String {
    let collapsed = sanitize_prompt_line(raw);
    truncate_with_ellipsis(&collapsed, MAX_PROMPT_TOOL_CHARS, MAX_PROMPT_TOOL_BYTES, false)
}

fn strip_ansi(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len().min(MAX_PROMPT_DETAIL_BYTES + 64));
    let mut idx = 0usize;

    while idx < bytes.len() {
        if bytes[idx] == 0x1b {
            idx = skip_ansi_escape(bytes, idx);
            continue;
        }
        let Some(ch) = raw[idx..].chars().next() else {
            break;
        };
        idx += ch.len_utf8();
        out.push(ch);
    }

    out
}

fn collapse_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_PROMPT_DETAIL_BYTES));
    let mut pending_space = false;

    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }

    out
}

fn truncate_with_ellipsis(text: &str, max_chars: usize, max_bytes: usize, force_ellipsis: bool) -> String {
    let fits = text.len() <= max_bytes && text.chars().count() <= max_chars;
    if fits && !force_ellipsis {
        return text.to_owned();
    }

    let char_budget = max_chars.saturating_sub(1);
    let byte_budget = max_bytes.saturating_sub(ELLIPSIS_BYTES);
    let mut hard_end = 0usize;
    let mut last_break = None;

    for (chars_seen, (byte_idx, ch)) in text.char_indices().enumerate() {
        let next_end = byte_idx + ch.len_utf8();
        if chars_seen >= char_budget || next_end > byte_budget {
            break;
        }
        if ch == ' ' || ch == '\n' {
            last_break = Some(byte_idx);
        }
        hard_end = next_end;
    }

    let cut = if hard_end == text.len() || text[hard_end..].starts_with([' ', '\n']) {
        hard_end
    } else if let Some(break_idx) = last_break.filter(|&idx| idx > 0) {
        break_idx
    } else {
        hard_end
    };

    let prefix = text[..cut].trim_end();
    let mut out = String::with_capacity(prefix.len() + ELLIPSIS_BYTES);
    out.push_str(prefix);
    out.push(ELLIPSIS);
    out
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_PROMPT_DETAIL_BYTES, MAX_PROMPT_DETAIL_CHARS, MAX_PROMPT_DETAIL_LINES, MAX_PROMPT_OPTION_LABEL_CHARS,
        MAX_PROMPT_TOOL_BYTES, MAX_PROMPT_TOOL_CHARS, sanitize_prompt_detail, sanitize_prompt_line,
        sanitize_prompt_option_label, sanitize_prompt_tool,
    };

    #[test]
    fn preserves_up_to_twelve_lines_and_strips_ansi_and_control_chars() {
        let raw = "\n\x1b[31mcargo test\x1b[0m\r\n  -p horizon-core\x07\n\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n";
        let clean = sanitize_prompt_detail(raw);
        assert_eq!(
            clean,
            "cargo test\n-p horizon-core\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\u{2026}"
        );
        assert_eq!(clean.lines().count(), MAX_PROMPT_DETAIL_LINES);
        assert!(!clean.contains('\x1b'));
        assert!(!clean.contains('\x07'));
    }

    #[test]
    fn enforces_char_and_byte_caps_on_prompt_detail() {
        let long_ascii = "token ".repeat(100);
        let clean_ascii = sanitize_prompt_detail(&long_ascii);
        assert!(clean_ascii.ends_with('\u{2026}'));
        assert!(clean_ascii.chars().count() <= MAX_PROMPT_DETAIL_CHARS);
        assert!(clean_ascii.len() <= MAX_PROMPT_DETAIL_BYTES);

        let long_multibyte = "🔥".repeat(200);
        let clean_mb = sanitize_prompt_detail(&long_multibyte);
        assert!(clean_mb.ends_with('\u{2026}'));
        assert!(clean_mb.chars().count() <= MAX_PROMPT_DETAIL_CHARS);
        assert!(clean_mb.len() <= MAX_PROMPT_DETAIL_BYTES);
    }

    #[test]
    fn sanitizes_prompt_line_and_option_label_within_bounds() {
        assert_eq!(
            sanitize_prompt_line("  \x1b[31mPick one:\x1b[0m\r\n1. fake\x07\t2. fake  "),
            "Pick one: 1. fake 2. fake"
        );
        let long_label = format!("Deploy to {}", "production ".repeat(8));
        let clean = sanitize_prompt_option_label(&long_label);
        assert!(clean.ends_with('\u{2026}'));
        assert!(clean.chars().count() <= MAX_PROMPT_OPTION_LABEL_CHARS);
        assert!(!clean.contains('\n'));
    }

    #[test]
    fn sanitizes_prompt_tool_to_single_line_within_bounds() {
        assert_eq!(sanitize_prompt_tool("  \x1b[32mBash\x1b[0m\n\t "), "Bash");
        let long_tool = format!("mcp__{}", "tool".repeat(15));
        let clean = sanitize_prompt_tool(&long_tool);
        assert!(clean.ends_with('\u{2026}'));
        assert!(clean.chars().count() <= MAX_PROMPT_TOOL_CHARS);
        assert!(clean.len() <= MAX_PROMPT_TOOL_BYTES);
        assert!(!clean.contains('\n'));
    }
}

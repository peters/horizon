//! Markdown escaping, structural writing, and bounded parsing into [`Node`]s.
//!
//! Plain terminal text passes through [`escape`] before entering Markdown so
//! untrusted agent output can never inject headings, lists, quotes, tables,
//! code blocks, links, embeds, emphasis, HTML, or entities. [`write`] provides
//! explicit helpers for readers that emit real structure, and [`to_nodes`]
//! parses Markdown back into [`Node`] values while enforcing every bound in
//! [`DocumentLimits`] and every rule of the conversation trust boundary.

pub mod parse;
pub mod write;

pub use parse::to_nodes;

/// Escape plain terminal text so it parses back as plain paragraph text in
/// Markdown.
///
/// # Whitespace and control normalization
///
/// To match `CommonMark` paragraph semantics and prevent indented code blocks:
/// - `\r\n` and `\r` are normalized to `\n`.
/// - `\0` is replaced with `\u{FFFD}` (`CommonMark` §2.3).
/// - Leading and trailing ASCII horizontal/page whitespace (`' '`, `'\t'`,
///   `'\x0b'`, `'\x0c'`) is trimmed from each line.
/// - Leading and trailing empty lines are omitted.
/// - Internal line breaks are written as `CommonMark` hard breaks (`\\\n`) so
///   [`to_nodes`] preserves them as `\n` inside a single paragraph.
/// - Every ASCII punctuation character is backslash-escaped so no Markdown
///   construct, raw HTML tag, or HTML entity can start.
#[must_use]
pub fn escape(text: &str) -> String {
    let normalized = normalize_line_endings_and_nul(text);
    let raw_lines: Vec<&str> = normalized.split('\n').map(trim_ascii_line_ws).collect();
    let lines = trim_edge_empty_lines(&raw_lines);

    if lines.is_empty() {
        return String::new();
    }

    let mut out = String::with_capacity(text.len() + lines.len() * 2);
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push_str("\\\n");
        }
        push_escaped_inline(&mut out, line);
    }
    out
}

/// Normalize plain text with the exact whitespace and NUL rule used by
/// [`escape`].
///
/// Useful for comparing plain text before [`escape`] with the joined text
/// extracted from [`to_nodes`].
#[must_use]
pub fn normalize_plain_text(text: &str) -> String {
    let normalized = normalize_line_endings_and_nul(text);
    let raw_lines: Vec<&str> = normalized.split('\n').map(trim_ascii_line_ws).collect();
    let lines = trim_edge_empty_lines(&raw_lines);

    lines.join("\n")
}

pub(crate) fn trim_edge_empty_lines<'a>(lines: &'a [&'a str]) -> &'a [&'a str] {
    let Some(start) = lines.iter().position(|line| !line.is_empty()) else {
        return &[];
    };
    let end = lines.iter().rposition(|line| !line.is_empty()).unwrap_or(start);
    &lines[start..=end]
}

pub(crate) fn push_escaped_inline(out: &mut String, text: &str) {
    for ch in text.chars() {
        if ch == '\0' {
            out.push('\u{FFFD}');
        } else if ch.is_ascii_punctuation() {
            out.push('\\');
            out.push(ch);
        } else {
            out.push(ch);
        }
    }
}

pub(crate) fn normalize_line_endings_and_nul(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\0' => out.push('\u{FFFD}'),
            other => out.push(other),
        }
    }
    out
}

pub(crate) fn is_ascii_line_ws(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\x0b' | '\x0c')
}

pub(crate) fn trim_ascii_line_ws(line: &str) -> &str {
    line.trim_matches(is_ascii_line_ws)
}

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
    let mut lines: Vec<&str> = normalized.split('\n').map(trim_ascii_line_ws).collect();

    while lines.first().is_some_and(|line| line.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }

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
    let mut lines: Vec<&str> = normalized.split('\n').map(trim_ascii_line_ws).collect();

    while lines.first().is_some_and(|line| line.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }

    lines.join("\n")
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

fn normalize_line_endings_and_nul(text: &str) -> String {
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

fn trim_ascii_line_ws(line: &str) -> &str {
    line.trim_matches(|ch: char| matches!(ch, ' ' | '\t' | '\x0b' | '\x0c'))
}

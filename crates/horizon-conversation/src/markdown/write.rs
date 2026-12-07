//! Structured Markdown writers used by conversation readers.
//!
//! Each helper emits `CommonMark`/GFM syntax that round-trips cleanly through
//! [`crate::markdown::to_nodes`] while keeping untrusted text properly escaped.

use std::fmt::Write as _;

use crate::model::{AssetRef, DocumentLimits, Inline};

use super::push_escaped_inline;

/// Format a Markdown ATX heading (`#`..`######`) from inline runs.
///
/// `level` is clamped to `1..=6` and line breaks inside runs are replaced with
/// spaces so the heading stays on one line.
#[must_use]
pub fn heading(level: u8, runs: &[Inline]) -> String {
    let clamped = level.clamp(DocumentLimits::MIN_HEADING_LEVEL, DocumentLimits::MAX_HEADING_LEVEL);
    let mut out = String::new();
    for _ in 0..clamped {
        out.push('#');
    }
    let body = format_inlines(runs, true, false);
    if !body.is_empty() {
        out.push(' ');
        out.push_str(&body);
    }
    out
}

/// Format a Markdown paragraph from inline runs (plain, bold, italic,
/// strikethrough, inline code, and links).
#[must_use]
pub fn paragraph(runs: &[Inline]) -> String {
    format_inlines(runs, false, false)
}

/// Format a sequence of [`Inline`] runs into Markdown inline syntax.
#[must_use]
pub fn inline_runs(runs: &[Inline]) -> String {
    format_inlines(runs, false, false)
}

/// Format an unordered (bullet) list where each item is already formatted
/// Markdown (or escaped plain text).
#[must_use]
pub fn bullet_list<S: AsRef<str>>(items: &[S]) -> String {
    let mut out = String::new();
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        write_list_item(&mut out, "- ", "  ", item.as_ref());
    }
    out
}

/// Format an ordered list starting at `start`.
#[must_use]
pub fn ordered_list<S: AsRef<str>>(start: u64, items: &[S]) -> String {
    let mut out = String::new();
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let number = start.saturating_add(u64::try_from(idx).unwrap_or(u64::MAX));
        let marker = format!("{number}. ");
        let indent = " ".repeat(marker.len());
        write_list_item(&mut out, &marker, &indent, item.as_ref());
    }
    out
}

/// Format a GitHub-style task list from `(checked, item_markdown)` pairs.
#[must_use]
pub fn task_list<S: AsRef<str>>(items: &[(bool, S)]) -> String {
    let mut out = String::new();
    for (idx, (checked, item)) in items.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let marker = if *checked { "- [x] " } else { "- [ ] " };
        write_list_item(&mut out, marker, "  ", item.as_ref());
    }
    out
}

/// Format a Markdown block quote by prefixing every line of `body` with `>`.
#[must_use]
pub fn quote(body: &str) -> String {
    if body.is_empty() {
        return String::from(">");
    }
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len() + 8);
    for (idx, line) in normalized.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if line.is_empty() {
            out.push('>');
        } else {
            out.push_str("> ");
            out.push_str(line);
        }
    }
    out
}

/// Format a fenced code block with an optional language info string.
///
/// The backtick fence length is always at least 3 and strictly longer than any
/// contiguous backtick run inside `code`.
#[must_use]
pub fn code_block(language: Option<&str>, code: &str) -> String {
    let fence_len = longest_backtick_run(code).max(2) + 1;
    let fence = "`".repeat(fence_len);

    let mut out = String::with_capacity(code.len() + fence_len * 2 + 16);
    out.push_str(&fence);
    if let Some(lang) = language {
        let sanitized: String = lang
            .trim()
            .chars()
            .filter(|&ch| !matches!(ch, '\r' | '\n' | '`'))
            .collect();
        if !sanitized.is_empty() {
            out.push_str(&sanitized);
        }
    }
    out.push('\n');
    out.push_str(code);
    if !code.is_empty() && !code.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&fence);
    out
}

/// Format a GFM pipe table from header cells and body rows.
///
/// Returns an empty string when `head` is empty.
#[must_use]
pub fn table(head: &[Vec<Inline>], rows: &[Vec<Vec<Inline>>]) -> String {
    if head.is_empty() {
        return String::new();
    }
    let col_count = head.len();
    let mut out = String::new();

    write_table_row(&mut out, head, col_count);
    out.push('\n');

    out.push('|');
    for _ in 0..col_count {
        out.push_str(" --- |");
    }

    for row in rows {
        out.push('\n');
        write_table_row(&mut out, row, col_count);
    }
    out
}

/// Format an opaque panel asset embed as a Markdown image with the `asset:`
/// scheme (`![alt](asset:<id>)`).
#[must_use]
pub fn embed(asset: &AssetRef, alt: &str) -> String {
    let mut out = String::from("![");
    push_single_line_escaped(&mut out, alt);
    out.push_str("](");
    let raw = asset.as_str();
    let dest = if raw.starts_with("asset:") {
        raw.to_owned()
    } else {
        format!("asset:{raw}")
    };
    push_link_destination(&mut out, &dest);
    out.push(')');
    out
}

fn write_list_item(out: &mut String, marker: &str, indent: &str, item: &str) {
    let normalized = item.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = normalized.split('\n');
    out.push_str(marker);
    if let Some(first) = lines.next() {
        out.push_str(first);
    }
    for line in lines {
        out.push('\n');
        if !line.is_empty() {
            out.push_str(indent);
            out.push_str(line);
        }
    }
}

fn write_table_row(out: &mut String, cells: &[Vec<Inline>], col_count: usize) {
    out.push('|');
    for col in 0..col_count {
        out.push(' ');
        if let Some(cell) = cells.get(col) {
            let formatted = format_inlines(cell, true, true);
            out.push_str(&formatted);
        }
        out.push_str(" |");
    }
}

fn format_inlines(runs: &[Inline], single_line: bool, in_table: bool) -> String {
    let mut out = String::new();
    for run in runs {
        format_inline(&mut out, run, single_line, in_table);
    }
    out
}

fn format_inline(out: &mut String, run: &Inline, single_line: bool, in_table: bool) {
    if run.text.is_empty() {
        return;
    }

    let style = run.style;
    let has_emphasis = style.is_bold() || style.is_italic() || style.is_strikethrough();

    // CommonMark emphasis delimiters cannot be flanked by whitespace. Move
    // leading and trailing spaces outside emphasis markers so styled text
    // always parses with the intended style.
    let (lead_ws, core, trail_ws) = if has_emphasis && !style.is_code() {
        split_edge_spaces(&run.text)
    } else {
        ("", run.text.as_str(), "")
    };

    if core.is_empty() && has_emphasis && !style.is_code() {
        push_inline_text(out, &run.text, single_line, in_table);
        return;
    }

    let mut inner = String::new();
    if style.is_code() {
        push_code_span(&mut inner, &run.text, single_line, in_table);
    } else {
        push_inline_text(&mut inner, core, single_line, in_table);
    }

    let mut styled = String::new();
    if style.is_strikethrough() {
        styled.push_str("~~");
    }
    if style.is_bold() {
        styled.push_str("**");
    }
    if style.is_italic() {
        styled.push('*');
    }
    styled.push_str(&inner);
    if style.is_italic() {
        styled.push('*');
    }
    if style.is_bold() {
        styled.push_str("**");
    }
    if style.is_strikethrough() {
        styled.push_str("~~");
    }

    if let Some(link) = &run.link {
        out.push_str(lead_ws);
        out.push('[');
        out.push_str(&styled);
        out.push_str("](");
        push_link_destination(out, link);
        out.push(')');
        out.push_str(trail_ws);
    } else {
        out.push_str(lead_ws);
        out.push_str(&styled);
        out.push_str(trail_ws);
    }
}

fn push_inline_text(out: &mut String, text: &str, single_line: bool, in_table: bool) {
    if single_line {
        push_single_line_escaped(out, text);
        return;
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for (idx, line) in normalized.split('\n').enumerate() {
        if idx > 0 {
            out.push_str("\\\n");
        }
        push_escaped_inline(out, line);
    }
    let _ = in_table;
}

fn push_single_line_escaped(out: &mut String, text: &str) {
    let mut prev_cr = false;
    for ch in text.chars() {
        if ch == '\n' {
            if !prev_cr {
                out.push(' ');
            }
            prev_cr = false;
        } else if ch == '\r' {
            out.push(' ');
            prev_cr = true;
        } else {
            prev_cr = false;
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
}

fn push_code_span(out: &mut String, text: &str, single_line: bool, in_table: bool) {
    let mut prepared = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\0' => prepared.push('\u{FFFD}'),
            '\r' | '\n' if single_line => prepared.push(' '),
            '|' if in_table => prepared.push_str("\\|"),
            other => prepared.push(other),
        }
    }

    let delim_len = longest_backtick_run(&prepared) + 1;
    let needs_pad = prepared.starts_with('`')
        || prepared.ends_with('`')
        || (prepared.starts_with(' ') && prepared.ends_with(' ') && prepared.chars().any(|ch| ch != ' '));

    for _ in 0..delim_len {
        out.push('`');
    }
    if needs_pad {
        out.push(' ');
    }
    out.push_str(&prepared);
    if needs_pad {
        out.push(' ');
    }
    for _ in 0..delim_len {
        out.push('`');
    }
}

fn push_link_destination(out: &mut String, dest: &str) {
    out.push('<');
    for ch in dest.chars() {
        match ch {
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '\r' | '\n' => {}
            ' ' => out.push_str("%20"),
            '\\' => out.push_str("%5C"),
            other => {
                let _ = write!(out, "{other}");
            }
        }
    }
    out.push('>');
}

fn split_edge_spaces(text: &str) -> (&str, &str, &str) {
    let trimmed_start = text.trim_start_matches([' ', '\t']);
    let lead_len = text.len() - trimmed_start.len();
    let trimmed = trimmed_start.trim_end_matches([' ', '\t']);
    let core_end = lead_len + trimmed.len();
    (&text[..lead_len], &text[lead_len..core_end], &text[core_end..])
}

fn longest_backtick_run(text: &str) -> usize {
    let mut max_run = 0;
    let mut current = 0;
    for byte in text.bytes() {
        if byte == b'`' {
            current += 1;
            max_run = max_run.max(current);
        } else {
            current = 0;
        }
    }
    max_run
}

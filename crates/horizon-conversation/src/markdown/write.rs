//! Structured Markdown writers used by conversation readers.
//!
//! Each helper emits `CommonMark`/GFM syntax that round-trips cleanly through
//! [`crate::markdown::to_nodes`] while keeping untrusted text properly escaped.

use std::fmt::Write as _;

use crate::model::{AssetRef, DocumentLimits, Inline};

use super::{is_ascii_line_ws, normalize_line_endings_and_nul, push_escaped_inline};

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
    numbered_items(items.iter().enumerate().map(|(index, item)| {
        (
            start.saturating_add(u64::try_from(index).unwrap_or(u64::MAX)),
            item.as_ref(),
        )
    }))
}

/// A new delimiter starts a separate `CommonMark` list, so an explicit restart
/// survives parsing even when the previous item is also numbered.
pub(crate) fn numbered_items<'a>(items: impl IntoIterator<Item = (u64, &'a str)>) -> String {
    let mut out = String::new();
    let mut expected = None;
    let mut delimiter = '.';
    for (number, item) in items {
        if let Some(next) = expected {
            out.push('\n');
            if next != number {
                out.push('\n');
                delimiter = if delimiter == '.' { ')' } else { '.' };
            }
        }
        let marker = format!("{number}{delimiter} ");
        let indent = " ".repeat(marker.len());
        write_list_item(&mut out, &marker, &indent, item);
        expected = Some(number.saturating_add(1));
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
/// scheme (`![alt](<asset:id>)`).
#[must_use]
pub fn embed(asset: &AssetRef, alt: &str) -> String {
    let mut out = String::from("![");
    push_single_line_escaped(&mut out, alt);
    out.push_str("](<asset:");
    push_asset_destination(&mut out, asset.as_str());
    out.push_str(">)");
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
    if single_line {
        let mut line_runs = Vec::with_capacity(runs.len());
        for run in runs {
            if run.text.is_empty() {
                continue;
            }
            if run.style.is_code() {
                line_runs.push(run.clone());
            } else {
                line_runs.push(Inline {
                    text: normalize_single_line_text(&run.text),
                    style: run.style,
                    link: run.link.clone(),
                });
            }
        }
        trim_line_runs(&mut line_runs);
        coalesce_line_runs(&mut line_runs);
        let mut out = String::new();
        format_line_runs(&mut out, &line_runs, true, in_table);
        return out;
    }

    let mut lines: Vec<Vec<Inline>> = vec![Vec::new()];
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        if run.style.is_code() {
            if let Some(current) = lines.last_mut() {
                current.push(run.clone());
            }
            continue;
        }
        let normalized = normalize_line_endings_and_nul(&run.text);
        for (idx, part) in normalized.split('\n').enumerate() {
            if idx > 0 {
                lines.push(Vec::new());
            }
            if !part.is_empty()
                && let Some(current) = lines.last_mut()
            {
                current.push(Inline {
                    text: part.to_owned(),
                    style: run.style,
                    link: run.link.clone(),
                });
            }
        }
    }

    for line in &mut lines {
        trim_line_runs(line);
        coalesce_line_runs(line);
    }

    let Some(first) = lines.iter().position(|line| !line.is_empty()) else {
        return String::new();
    };
    let last = lines.iter().rposition(|line| !line.is_empty()).unwrap_or(first);

    let mut out = String::new();
    for (idx, line_runs) in lines[first..=last].iter().enumerate() {
        if idx > 0 {
            out.push_str("\\\n");
        }
        format_line_runs(&mut out, line_runs, false, in_table);
    }
    out
}

fn trim_line_runs(line: &mut Vec<Inline>) {
    let mut start = 0;
    while let Some(run) = line.get_mut(start) {
        if run.style.is_code() {
            break;
        }
        let trimmed = run.text.trim_start_matches(is_ascii_line_ws);
        if trimmed.is_empty() {
            start += 1;
        } else {
            if trimmed.len() != run.text.len() {
                run.text = trimmed.to_owned();
            }
            break;
        }
    }
    if start > 0 {
        line.drain(..start);
    }

    while let Some(run) = line.last_mut() {
        if run.style.is_code() {
            break;
        }
        let trimmed = run.text.trim_end_matches(is_ascii_line_ws);
        if trimmed.is_empty() {
            line.pop();
        } else {
            if trimmed.len() != run.text.len() {
                run.text.truncate(trimmed.len());
            }
            break;
        }
    }
}

fn normalize_single_line_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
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
        } else if ch == '\0' {
            prev_cr = false;
            out.push('\u{FFFD}');
        } else {
            prev_cr = false;
            out.push(ch);
        }
    }
    out
}

/// Empty inline link used as an inert `CommonMark` delimiter boundary.
///
/// Its outer characters (`[` and `)`) are ASCII punctuation, which satisfies
/// `CommonMark`/GFM left- and right-flanking rules and separates adjacent
/// delimiter runs without producing any text or link in [`crate::markdown::to_nodes`].
const INERT_BOUNDARY: &str = "[]()";

fn coalesce_line_runs(line: &mut Vec<Inline>) {
    if line.len() < 2 {
        return;
    }
    let mut write_idx = 0;
    for read_idx in 1..line.len() {
        if line[write_idx].style == line[read_idx].style && line[write_idx].link == line[read_idx].link {
            let extra = std::mem::take(&mut line[read_idx].text);
            line[write_idx].text.push_str(&extra);
        } else {
            write_idx += 1;
            if write_idx != read_idx {
                line.swap(write_idx, read_idx);
            }
        }
    }
    line.truncate(write_idx + 1);
}

fn format_line_runs(out: &mut String, line_runs: &[Inline], single_line: bool, in_table: bool) {
    for (idx, run) in line_runs.iter().enumerate() {
        if run.text.is_empty() {
            continue;
        }
        let next = line_runs.get(idx + 1);
        format_inline_on_line(out, run, next, single_line, in_table);
    }
}

fn format_inline_on_line(out: &mut String, run: &Inline, next: Option<&Inline>, single_line: bool, in_table: bool) {
    let style = run.style;
    let has_emphasis = has_emphasis_style(style);
    let is_code = style.is_code();
    let has_link = run.link.is_some();
    let is_plain_inner = !is_code && !has_link;

    let first_ch = run.text.chars().next();
    let last_ch = run.text.chars().next_back();
    let inner_starts_with_ws = is_plain_inner && first_ch.is_some_and(char::is_whitespace);
    let inner_ends_with_ws = is_plain_inner && last_ch.is_some_and(char::is_whitespace);
    let has_nested_delims = style.is_strikethrough() && (style.is_bold() || style.is_italic());
    let delim_followed_by_alnum =
        is_plain_inner && !has_nested_delims && first_ch.is_some_and(|ch| ch.is_ascii_alphanumeric());
    let delim_preceded_by_alnum =
        is_plain_inner && !has_nested_delims && last_ch.is_some_and(|ch| ch.is_ascii_alphanumeric());

    let prev_ch = out.chars().next_back();
    if has_emphasis {
        if let Some(prev) = prev_ch
            && (matches!(prev, '*' | '~') || (!delim_followed_by_alnum && !is_safe_flank_neighbor(prev)))
        {
            out.push_str(INERT_BOUNDARY);
        }
    } else if is_code && !has_link && prev_ch == Some('`') {
        out.push_str(INERT_BOUNDARY);
    }

    if style.is_strikethrough() {
        out.push_str("~~");
    }
    if style.is_bold() {
        out.push_str("**");
    }
    if style.is_italic() {
        out.push('*');
    }
    if has_emphasis && inner_starts_with_ws {
        out.push_str(INERT_BOUNDARY);
    }

    if let Some(link) = &run.link {
        out.push('[');
        if is_code {
            push_code_span(out, &run.text, single_line, in_table);
        } else {
            push_escaped_inline(out, &run.text);
        }
        out.push_str("](");
        push_link_destination(out, link);
        out.push(')');
    } else if is_code {
        push_code_span(out, &run.text, single_line, in_table);
    } else {
        push_escaped_inline(out, &run.text);
    }

    if has_emphasis && inner_ends_with_ws {
        out.push_str(INERT_BOUNDARY);
    }
    if style.is_italic() {
        out.push('*');
    }
    if style.is_bold() {
        out.push_str("**");
    }
    if style.is_strikethrough() {
        out.push_str("~~");
    }

    if has_emphasis
        && let Some(next_run) = next
        && needs_right_boundary(next_run, delim_preceded_by_alnum)
    {
        out.push_str(INERT_BOUNDARY);
    }
}

fn has_emphasis_style(style: crate::model::InlineStyle) -> bool {
    style.is_bold() || style.is_italic() || style.is_strikethrough()
}

fn is_safe_flank_neighbor(ch: char) -> bool {
    matches!(ch, ' ' | '\t') || (ch.is_ascii_punctuation() && !matches!(ch, '*' | '~'))
}

fn needs_right_boundary(next: &Inline, delim_preceded_by_alnum: bool) -> bool {
    if has_emphasis_style(next.style) {
        return true;
    }
    if next.link.is_some() || next.style.is_code() {
        return false;
    }
    !delim_preceded_by_alnum && !next_plain_starts_safe(&next.text)
}

fn next_plain_starts_safe(text: &str) -> bool {
    let Some(ch) = text.chars().next() else {
        return true;
    };
    matches!(ch, ' ' | '\t') || ch.is_ascii_punctuation()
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

fn push_asset_destination(out: &mut String, asset: &str) {
    for ch in asset.chars() {
        if (ch as u32) < 0x20 || ch == '\x7f' {
            continue;
        }
        if matches!(ch, '<' | '>' | '\\' | '&') {
            out.push('\\');
        }
        out.push(ch);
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

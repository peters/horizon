//! Bounded in-memory extraction of agent `show` lines from session transcripts.
//!
//! Reads only assistant prose in Claude Code, Codex, and Pi `.jsonl` session
//! logs (never tool calls, tool results, person messages, sidechains, quotes,
//! or code blocks). Uses a fast `[show ` byte gate before JSON parsing so
//! sessions without show lines pay zero extra JSON work.

use std::sync::Arc;

use horizon_conversation::{ShowLine, parse_show_line};
use serde_json::Value;

use super::session_pull_requests::record_timestamp_ms;

/// Maximum number of `show` lines retained per session (newest win).
pub const MAX_SESSION_SHOWS: usize = 32;

/// One valid `show` line extracted from an agent session transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionShow {
    pub line: ShowLine,
    pub shown_ms: Option<i64>,
}

/// Bounded in-memory list of `show` lines observed in one session.
///
/// Uses copy-on-write sharing (`Option<Arc<Vec<...>>>`) so a session without
/// show lines allocates nothing and clones/compares in O(1).
#[derive(Clone, Debug, Default)]
pub struct SessionShows {
    entries: Option<Arc<Vec<SessionShow>>>,
}

impl PartialEq for SessionShows {
    fn eq(&self, other: &Self) -> bool {
        match (&self.entries, &other.entries) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            (Some(a), None) => a.is_empty(),
            (None, Some(b)) => b.is_empty(),
        }
    }
}

impl Eq for SessionShows {}

impl<'a> IntoIterator for &'a SessionShows {
    type Item = &'a SessionShow;
    type IntoIter = std::slice::Iter<'a, SessionShow>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl SessionShows {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries().is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries().len()
    }

    #[must_use]
    pub fn entries(&self) -> &[SessionShow] {
        self.entries.as_deref().map_or(&[], Vec::as_slice)
    }

    pub fn iter(&self) -> std::slice::Iter<'_, SessionShow> {
        self.entries().iter()
    }

    /// Records a parsed `show` line with its optional record timestamp.
    ///
    /// Reading the same line twice yields one entry; at most
    /// [`MAX_SESSION_SHOWS`] newest entries are retained.
    pub fn record(&mut self, line: ShowLine, shown_ms: Option<i64>) {
        if let Some(idx) = self.entries().iter().position(|existing| existing.line == line) {
            if self.entries()[idx].shown_ms.is_none() && shown_ms.is_some() {
                self.entries_mut()[idx].shown_ms = shown_ms;
            }
            return;
        }
        let list = self.entries_mut();
        if list.len() >= MAX_SESSION_SHOWS {
            list.remove(0);
        }
        list.push(SessionShow { line, shown_ms });
    }

    /// Merges all entries from `other` into `self`.
    pub fn merge_from(&mut self, other: &Self) {
        if other.is_empty() {
            return;
        }
        if self.is_empty() {
            self.entries.clone_from(&other.entries);
            return;
        }
        for entry in other.entries() {
            self.record(entry.line.clone(), entry.shown_ms);
        }
    }

    fn entries_mut(&mut self) -> &mut Vec<SessionShow> {
        let arc = self.entries.get_or_insert_with(|| Arc::new(Vec::new()));
        Arc::make_mut(arc)
    }
}

/// Fast byte pre-filter before JSON decoding during incremental transcript scans.
#[must_use]
pub(super) fn line_may_contain_show(bytes: &[u8]) -> bool {
    const NEEDLE: &[u8] = b"[show ";
    bytes.windows(NEEDLE.len()).any(|window| window == NEEDLE)
}

/// Extracts valid `show` lines from one non-sidechain JSONL transcript record
/// (Claude Code, Codex, or Pi) into `shows`.
pub(super) fn apply_jsonl_shows(shows: &mut SessionShows, val: &Value) {
    if val.get("isSidechain").and_then(Value::as_bool) == Some(true)
        || val.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true)
    {
        return;
    }
    let shown_ms = record_timestamp_ms(val);

    match val.get("type").and_then(Value::as_str) {
        Some("assistant") => {
            extract_text_blocks(shows, val.pointer("/message/content"), &["text"], shown_ms);
        }
        Some("message") => {
            let Some(message) = val.get("message") else {
                return;
            };
            if message.get("role").and_then(Value::as_str) == Some("assistant") {
                extract_text_blocks(shows, message.get("content"), &["text"], shown_ms);
            }
        }
        Some("response_item") => {
            let Some(payload) = val.get("payload") else {
                return;
            };
            if payload.get("type").and_then(Value::as_str) == Some("message")
                && payload.get("role").and_then(Value::as_str) == Some("assistant")
            {
                extract_text_blocks(shows, payload.get("content"), &["output_text", "text"], shown_ms);
            }
        }
        Some("event_msg") => {
            let Some(payload) = val.get("payload") else {
                return;
            };
            if payload.get("type").and_then(Value::as_str) == Some("agent_message")
                && let Some(text) = payload.get("message").and_then(Value::as_str)
            {
                extract_shows_from_markdown(shows, text, shown_ms);
            }
        }
        _ => {}
    }
}

fn extract_text_blocks(
    shows: &mut SessionShows,
    content: Option<&Value>,
    allowed_types: &[&str],
    shown_ms: Option<i64>,
) {
    let Some(content) = content else {
        return;
    };
    match content {
        Value::String(text) => extract_shows_from_markdown(shows, text, shown_ms),
        Value::Array(blocks) => {
            for block in blocks {
                let Some(block_type) = block.get("type").and_then(Value::as_str) else {
                    continue;
                };
                if !allowed_types.contains(&block_type) {
                    continue;
                }
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    extract_shows_from_markdown(shows, text, shown_ms);
                }
            }
        }
        _ => {}
    }
}

/// Scans agent markdown text for standalone single-line `[show ...]` paragraphs,
/// ignoring fenced code blocks, indented code blocks, and blockquotes. A `show`
/// line can have another `show` line or the lane line directly below it.
fn extract_shows_from_markdown(shows: &mut SessionShows, text: &str, shown_ms: Option<i64>) {
    if !text.contains("[show ") {
        return;
    }

    let mut fence: Option<(u8, usize)> = None;
    let mut para_lines = 0usize;
    let mut first_line: Option<&str> = None;

    let flush_para = |shows: &mut SessionShows, para_lines: &mut usize, first_line: &mut Option<&str>| {
        if *para_lines == 1
            && let Some(line) = *first_line
            && !is_indented_code_line(line)
            && !line.trim_start().starts_with('>')
            && let Some(parsed) = parse_show_line(line)
        {
            shows.record(parsed, shown_ms);
        }
        *para_lines = 0;
        *first_line = None;
    };

    for line in text.lines() {
        if let Some((fence_char, fence_len)) = fence {
            if is_closing_fence(line, fence_char, fence_len) {
                fence = None;
            }
            continue;
        }
        if let Some(opened) = opening_fence(line) {
            flush_para(shows, &mut para_lines, &mut first_line);
            fence = Some(opened);
            continue;
        }
        if line.trim().is_empty() {
            flush_para(shows, &mut para_lines, &mut first_line);
            continue;
        }
        if first_line.is_some_and(is_show_line_start) && (is_show_line_start(line) || line.starts_with("[lane ")) {
            flush_para(shows, &mut para_lines, &mut first_line);
        }
        if para_lines == 0 {
            first_line = Some(line);
        }
        para_lines += 1;
    }

    flush_para(shows, &mut para_lines, &mut first_line);
}

fn is_show_line_start(line: &str) -> bool {
    line.starts_with("[show ")
}

fn is_indented_code_line(line: &str) -> bool {
    line.starts_with("    ") || line.starts_with('\t')
}

fn strip_up_to_three_spaces(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let spaces = bytes.iter().take_while(|&&b| b == b' ').count();
    (spaces <= 3).then(|| &line[spaces..])
}

fn opening_fence(line: &str) -> Option<(u8, usize)> {
    let rest = strip_up_to_three_spaces(line)?;
    let first = *rest.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = rest.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    let info = &rest[count..];
    if first == b'`' && info.contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_closing_fence(line: &str, fence_char: u8, min_len: usize) -> bool {
    let Some(rest) = strip_up_to_three_spaces(line) else {
        return false;
    };
    let count = rest.bytes().take_while(|&b| b == fence_char).count();
    count >= min_len && rest[count..].trim().is_empty()
}

#[cfg(test)]
mod tests;

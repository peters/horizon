//! Claude Code history integrity: start-screen / redrawn-banner chrome removal,
//! `/clear` and `/compact` session dividers, and Ink viewport redraw turn
//! deduplication.
//!
//! Every drop rule here requires a structural signal proved from real Claude
//! Code recordings and preserves equal-looking real user or agent content.

use crate::reader::common::{is_banner_line, trim_spaces};
use crate::reader::raw::{RawBlock, RawBlockContent};

/// Label emitted for a `/clear` session boundary divider.
pub(crate) const CONVERSATION_CLEARED_LABEL: &str = "Conversation cleared";
/// Label emitted for a `/compact` session boundary divider.
pub(crate) const CONVERSATION_COMPACTED_LABEL: &str = "Conversation compacted";

/// Result of pre-scanning Claude Code session chrome and `/clear` / `/compact`
/// boundaries over `plain_slice[..body_end]`.
pub(crate) struct ClaudeHistoryPrepass {
    /// If `/clear` followed a redrawn startup banner, the index of that
    /// `❯ /clear` line. Lines before it belong to the cleared session.
    pub clear_divider_idx: Option<usize>,
    /// Line index of a `❯ /compact` command echo whose `⎿ Compacted...`
    /// result should become a divider (only when no `∷ Conversation compacted`
    /// notice already appeared in the window).
    pub fallback_compact_divider_idx: Option<usize>,
}

/// Strip Claude Code startup/redrawn banners and their immediately following
/// start-screen notices, locate any `/clear` boundary paired with a startup
/// banner, and hide `/compact` command echoes when paired with `⎿ Compacted`.
pub(crate) fn preprocess_claude_history(plain_slice: &mut [String], body_end: usize) -> ClaudeHistoryPrepass {
    let mut banner_notice_end = vec![false; body_end];
    let mut in_fence = false;
    let mut idx = 0usize;

    while idx < body_end {
        let trimmed = trim_spaces(&plain_slice[idx]);
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            idx += 1;
            continue;
        }
        if in_fence || trimmed.is_empty() || starts_with_claude_marker(trimmed) {
            idx += 1;
            continue;
        }
        if !is_claude_banner_header(trimmed) {
            idx += 1;
            continue;
        }

        // Clear the contiguous banner block (including consecutive redrawn
        // banners such as after `/clear`).
        plain_slice[idx].clear();
        idx += 1;
        while idx < body_end {
            let next = trim_spaces(&plain_slice[idx]);
            if next.is_empty() || starts_with_claude_marker(next) {
                break;
            }
            if is_claude_banner_header(next) || is_banner_line(next) || next.to_lowercase().starts_with("tip:") {
                plain_slice[idx].clear();
                idx += 1;
            } else {
                break;
            }
        }

        // Clear proved start-screen notice chrome immediately following the
        // banner, before the first conversation marker.
        idx = strip_banner_notices(plain_slice, idx, body_end);
        if idx <= body_end {
            let mark = idx.saturating_sub(1);
            if mark < body_end {
                banner_notice_end[mark] = true;
            }
        }
    }

    // Locate the latest standalone `❯ /clear` immediately preceded by a
    // stripped Claude Code startup banner (only blank lines between them).
    let clear_divider_idx = find_latest_clear_after_banner(plain_slice, body_end, &banner_notice_end);
    if let Some(clear_idx) = clear_divider_idx {
        for line in &mut plain_slice[..=clear_idx] {
            line.clear();
        }
    }

    // Check whether a `∷ Conversation compacted` notice is present in the
    // surviving window; hide `❯ /compact` + its `⎿ Compacted...` echo lines.
    let start = clear_divider_idx.map_or(0, |i| i + 1);
    let has_compacted_notice = (start..body_end).any(|i| is_compacted_notice_line(&plain_slice[i]));
    let fallback_compact_divider_idx = strip_compact_echoes(plain_slice, start, body_end, has_compacted_notice);

    ClaudeHistoryPrepass {
        clear_divider_idx,
        fallback_compact_divider_idx,
    }
}

/// Return `true` when `plain` is Claude Code's `∷ Conversation compacted`
/// divider line (at column 0).
#[must_use]
pub(crate) fn is_compacted_notice_line(plain: &str) -> bool {
    let trimmed = plain.trim_start_matches(' ');
    plain.len() - trimmed.len() <= 2 && trimmed.starts_with("∷ Conversation compacted")
}

/// Return `true` when `plain` is the indented path continuation line right
/// below `∷ Conversation compacted`.
#[must_use]
pub(crate) fn is_compacted_saved_path_line(plain: &str) -> bool {
    plain.starts_with("  ") && trim_spaces(plain).starts_with("Earlier messages are saved in ")
}

/// Return `true` when `trimmed` is a Claude Code startup/redrawn banner header.
#[must_use]
pub(crate) fn is_claude_banner_header(trimmed: &str) -> bool {
    if trimmed.is_empty() || starts_with_claude_marker(trimmed) {
        return false;
    }
    let lower = trimmed.to_lowercase();
    lower.starts_with("welcome to claude")
        || lower.starts_with("✻ welcome to claude")
        || lower.starts_with("claude code v")
        || (trimmed.chars().any(|ch| ('\u{2580}'..='\u{259F}').contains(&ch)) && lower.contains("claude code"))
}

/// Return `true` when `trimmed` is a `<N> more notice[s] hidden (ctrl+o to expand)` line.
#[must_use]
pub(crate) fn is_hidden_notice_count_line(trimmed: &str) -> bool {
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return false;
    }
    let rest = &trimmed[digits..];
    rest == " more notice hidden (ctrl+o to expand)" || rest == " more notices hidden (ctrl+o to expand)"
}

/// Return `true` when `plain` is a banner-attached notice line (used by both
/// history stripping and `model_info` banner-to-`/clear` adjacency checks).
#[must_use]
pub(crate) fn is_banner_notice_line(plain: &str) -> bool {
    let trimmed = trim_spaces(plain);
    if trimmed.is_empty() {
        return false;
    }
    if is_hidden_notice_count_line(trimmed) {
        return true;
    }
    if trimmed.starts_with("⚠ ") && trimmed.contains("· run /") {
        return true;
    }
    if trimmed.starts_with("∷ ") && !trimmed.starts_with("∷ Conversation compacted") {
        return true;
    }
    if plain.starts_with("  ") {
        let lower = trimmed.to_lowercase();
        if lower.ends_with("switch with /model.")
            || lower.contains("of your weekly limit")
            || lower.contains("· run /mcp")
        {
            return true;
        }
    }
    false
}

fn strip_banner_notices(plain_slice: &mut [String], mut idx: usize, body_end: usize) -> usize {
    let mut last_cleared = idx;
    while idx < body_end {
        let trimmed = trim_spaces(&plain_slice[idx]);
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if starts_with_claude_marker(trimmed) || is_compacted_notice_line(&plain_slice[idx]) {
            break;
        }
        // `∷ Auto mode ...` system notice and its indented continuation lines.
        if trimmed.starts_with("∷ ") {
            plain_slice[idx].clear();
            idx += 1;
            last_cleared = idx;
            while idx < body_end && plain_slice[idx].starts_with("  ") {
                let cont = trim_spaces(&plain_slice[idx]);
                if cont.is_empty() || starts_with_claude_marker(cont) {
                    break;
                }
                plain_slice[idx].clear();
                idx += 1;
                last_cleared = idx;
            }
            continue;
        }
        // `⚠ N MCP servers need authentication · run /mcp`
        if trimmed.starts_with("⚠ ") && trimmed.contains("· run /") {
            plain_slice[idx].clear();
            idx += 1;
            last_cleared = idx;
            continue;
        }
        // `<N> more notice(s) hidden (ctrl+o to expand)`
        if is_hidden_notice_count_line(trimmed) {
            plain_slice[idx].clear();
            idx += 1;
            last_cleared = idx;
            continue;
        }
        // Indented notice line immediately above `<N> more notice(s) hidden`
        // or matching a recorded banner notice suffix.
        if plain_slice[idx].starts_with("  ") && !starts_with_list_or_box(trimmed) {
            let followed_by_hidden =
                ((idx + 1)..body_end.min(idx + 3)).any(|j| is_hidden_notice_count_line(trim_spaces(&plain_slice[j])));
            if followed_by_hidden || is_banner_notice_line(&plain_slice[idx]) {
                plain_slice[idx].clear();
                idx += 1;
                last_cleared = idx;
                continue;
            }
        }
        break;
    }
    last_cleared
}

fn find_latest_clear_after_banner(
    plain_slice: &[String],
    body_end: usize,
    banner_notice_end: &[bool],
) -> Option<usize> {
    let mut latest = None;
    for idx in 0..body_end {
        if !is_standalone_clear_command(&plain_slice[idx]) {
            continue;
        }
        // Walk backwards across blank lines to verify a Claude Code startup
        // banner (and its optional notices) immediately preceded `/clear`.
        let mut scan = idx;
        let mut saw_banner = false;
        while scan > 0 {
            scan -= 1;
            if banner_notice_end[scan] {
                saw_banner = true;
                break;
            }
            if !trim_spaces(&plain_slice[scan]).is_empty() {
                break;
            }
        }
        if saw_banner {
            latest = Some(idx);
        }
    }
    latest
}

fn is_standalone_clear_command(line: &str) -> bool {
    let trimmed = trim_spaces(line);
    let Some(rest) = trimmed.strip_prefix("❯ ").or_else(|| trimmed.strip_prefix("❯\u{00A0}")) else {
        return false;
    };
    trim_spaces(rest) == "/clear"
}

fn strip_compact_echoes(
    plain_slice: &mut [String],
    start: usize,
    body_end: usize,
    has_compacted_notice: bool,
) -> Option<usize> {
    let mut fallback_idx = None;
    let mut idx = start;
    while idx < body_end {
        let trimmed = trim_spaces(&plain_slice[idx]);
        let is_compact_cmd = trimmed
            .strip_prefix("❯ ")
            .or_else(|| trimmed.strip_prefix("❯\u{00A0}"))
            .is_some_and(|rest| trim_spaces(rest) == "/compact");
        if !is_compact_cmd {
            idx += 1;
            continue;
        }
        let next_non_empty = ((idx + 1)..body_end.min(idx + 3)).find(|&j| !trim_spaces(&plain_slice[j]).is_empty());
        let Some(res_idx) = next_non_empty else {
            idx += 1;
            continue;
        };
        let res_trimmed = trim_spaces(&plain_slice[res_idx]);
        let is_compact_result = res_trimmed
            .strip_prefix('⎿')
            .map(trim_spaces)
            .is_some_and(|body| body.starts_with("Compacted"));
        if !is_compact_result {
            idx += 1;
            continue;
        }
        plain_slice[idx].clear();
        if !has_compacted_notice {
            fallback_idx = Some(idx);
        }
        let mut scan = res_idx;
        while scan < body_end {
            let line_t = trim_spaces(&plain_slice[scan]);
            if line_t.starts_with('⎿') {
                plain_slice[scan].clear();
                scan += 1;
            } else {
                break;
            }
        }
        idx = scan;
    }
    fallback_idx
}

fn starts_with_claude_marker(trimmed: &str) -> bool {
    trimmed.starts_with("❯ ")
        || trimmed.starts_with("❯\u{00A0}")
        || trimmed.starts_with("● ")
        || trimmed.starts_with("⏺ ")
        || trimmed.starts_with('⎿')
}

fn starts_with_list_or_box(trimmed: &str) -> bool {
    trimmed.starts_with("- ")
        || trimmed.starts_with("• ")
        || trimmed.starts_with('│')
        || trimmed.starts_with('┌')
        || trimmed.starts_with('╭')
}

/// One parsed Claude turn (or standalone boundary/preamble block) with its
/// optional completion status line (`✻ <Verb> for <dur> · done <clock>`).
pub(crate) struct ClaudeTurn {
    pub blocks: Vec<RawBlock>,
    pub status: Option<String>,
    /// Whether this entry starts with a `Person` block (`❯ ...`).
    pub starts_with_person: bool,
    /// Whether this entry is a hard boundary (`Divider` or `Question`) that
    /// never merges across.
    pub is_boundary: bool,
}

impl ClaudeTurn {
    fn person_text(&self) -> Option<String> {
        let first = self.blocks.first()?;
        let RawBlockContent::Person { paragraphs } = &first.content else {
            return None;
        };
        Some(join_paragraph_texts(paragraphs))
    }

    fn has_agent_block(&self) -> bool {
        self.blocks
            .iter()
            .any(|b| matches!(b.content, RawBlockContent::Agent { .. }))
    }

    fn agent_texts(&self) -> Vec<String> {
        self.blocks
            .iter()
            .filter_map(|b| match &b.content {
                RawBlockContent::Agent { paragraphs, .. } => Some(join_paragraph_texts(paragraphs)),
                _ => None,
            })
            .collect()
    }

    fn non_person_signatures(&self) -> Vec<BlockSignature> {
        self.blocks
            .iter()
            .skip(usize::from(self.starts_with_person))
            .map(block_signature)
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BlockSignature {
    Agent(String),
    Tool { name: String, arg: String },
    Result(Vec<String>),
    Other,
}

fn block_signature(block: &RawBlock) -> BlockSignature {
    match &block.content {
        RawBlockContent::Agent { paragraphs, .. } => BlockSignature::Agent(join_paragraph_texts(paragraphs)),
        RawBlockContent::Tool { name, argument, .. } => BlockSignature::Tool {
            name: name.clone(),
            arg: argument.clone(),
        },
        RawBlockContent::Result { plain_lines, .. } => BlockSignature::Result(plain_lines.clone()),
        RawBlockContent::Person { .. } | RawBlockContent::Question(_) | RawBlockContent::Divider(_) => {
            BlockSignature::Other
        }
    }
}

fn join_paragraph_texts(paragraphs: &[crate::reader::raw::RawParagraph]) -> String {
    paragraphs
        .iter()
        .map(|p| trim_spaces(&p.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Remove superseded Claude Code Ink viewport redraw frames from `turns` while
/// preserving every genuine repeated user turn and every unique agent block.
///
/// Two proved redraw rules:
/// - **R1 (Multi-turn viewport replay, `len >= 2`):** A contiguous slice of
///   `len >= 2` person turns `prev` is immediately followed by `next` of equal
///   length where every `prev[j]` has the identical `Person` prompt and is a
///   content subset of `next[j]`, AND either `prev[len - 1]` was cut off
///   mid-turn (strictly fewer blocks than `next[len - 1]`) or some `prev[j]`
///   repeats the exact same completion status (`✻ ...`) as `next[j]`.
/// - **R2 (Single-turn interrupted/stale redraw, `len == 1`):** Two adjacent
///   person turns share the identical `Person` prompt, `prev` has NO `Agent`
///   prose and is a content subset of `next`, AND either `next` has strictly
///   more blocks than `prev` (cut off before tool result / agent reply) or
///   `prev` repeats the stale completion status of the turn before `prev`.
pub(crate) fn dedup_claude_redraw_turns(mut turns: Vec<ClaudeTurn>) -> Vec<ClaudeTurn> {
    // Pass A: collapse an orphaned Agent-only tail that immediately follows
    // a sequence of turns when it duplicates an earlier turn's Agent block
    // with the exact same completion status AND is immediately followed by a
    // replay of the next turn (e.g. `/model` redraw starting mid-turn).
    collapse_orphaned_agent_tails(&mut turns);

    // Pass B (R1) + Pass C (R2), repeated until fixed point.
    loop {
        if let Some(range) = find_multi_turn_replay(&turns) {
            turns.drain(range);
            continue;
        }
        if let Some(drop_idx) = find_single_turn_incomplete_redraw(&turns) {
            turns.remove(drop_idx);
            continue;
        }
        break;
    }

    turns
}

fn collapse_orphaned_agent_tails(turns: &mut Vec<ClaudeTurn>) {
    let mut i = 1usize;
    while i + 1 < turns.len() {
        let Some(orphan_status) = turns[i].status.as_deref() else {
            i += 1;
            continue;
        };
        let next_person = turns[i + 1].person_text();
        if next_person.is_none() {
            i += 1;
            continue;
        }
        let search_lo = i.saturating_sub(6);

        // Case 1: Standalone Agent-only turn (not starting with Person).
        let is_standalone_orphan = !turns[i].starts_with_person
            && !turns[i].is_boundary
            && turns[i].blocks.len() == 1
            && matches!(turns[i].blocks[0].content, RawBlockContent::Agent { .. });
        if is_standalone_orphan {
            let orphan_text = turns[i].agent_texts();
            let matched = (search_lo..i).any(|k| {
                turns[k].starts_with_person
                    && turns[k].status.as_deref() == Some(orphan_status)
                    && turns[k].agent_texts() == orphan_text
                    && k + 1 < i
                    && turns[k + 1].person_text() == next_person
            });
            if matched {
                turns.remove(i);
                continue;
            }
        }

        // Case 2: Trailing Agent block absorbed onto the end of a tool-only
        // Person turn (for example when `/model` echoes between them were
        // stripped) that duplicates an earlier turn's Agent block + status
        // right before a replay of `turns[k + 1]`.
        if turns[i].starts_with_person
            && !turns[i].is_boundary
            && turns[i].blocks.len() >= 2
            && let Some(last_block) = turns[i].blocks.last()
            && let RawBlockContent::Agent { paragraphs, .. } = &last_block.content
        {
            let tail_text = join_paragraph_texts(paragraphs);
            let cur_person = turns[i].person_text();
            let matched = (search_lo..i).any(|k| {
                turns[k].starts_with_person
                    && turns[k].person_text() != cur_person
                    && turns[k].status.as_deref() == Some(orphan_status)
                    && turns[k].agent_texts().last().map(String::as_str) == Some(tail_text.as_str())
                    && k + 1 < i
                    && turns[k + 1].person_text() == next_person
            });
            if matched {
                turns[i].blocks.pop();
                turns[i].status = None;
                continue;
            }
        }

        i += 1;
    }
}

fn find_multi_turn_replay(turns: &[ClaudeTurn]) -> Option<std::ops::Range<usize>> {
    let n = turns.len();
    for start in 0..n {
        if !turns[start].starts_with_person || turns[start].is_boundary {
            continue;
        }
        let max_len = ((n - start) / 2).min(8);
        for len in (2..=max_len).rev() {
            let mid = start + len;
            let prev = &turns[start..mid];
            let next = &turns[mid..(mid + len)];
            if prev.iter().any(|t| !t.starts_with_person || t.is_boundary)
                || next.iter().any(|t| !t.starts_with_person || t.is_boundary)
            {
                continue;
            }
            let all_match = (0..len)
                .all(|j| prev[j].person_text() == next[j].person_text() && turn_is_subset_or_equal(&prev[j], &next[j]));
            if !all_match {
                continue;
            }
            let last_cut_off = turn_is_strict_subset(&prev[len - 1], &next[len - 1]);
            let shared_status = (0..len).any(|j| prev[j].status.is_some() && prev[j].status == next[j].status);
            let tool_only_replay = (0..len).all(|j| {
                !prev[j].has_agent_block()
                    && prev[j].status.is_none()
                    && next[j].status.is_none()
                    && prev[j].non_person_signatures() == next[j].non_person_signatures()
            });
            if last_cut_off || shared_status || tool_only_replay {
                return Some(start..mid);
            }
        }
    }
    None
}

fn find_single_turn_incomplete_redraw(turns: &[ClaudeTurn]) -> Option<usize> {
    for i in 0..turns.len().saturating_sub(1) {
        let prev = &turns[i];
        let next = &turns[i + 1];
        if !prev.starts_with_person || !next.starts_with_person || prev.is_boundary || next.is_boundary {
            continue;
        }
        if prev.has_agent_block() {
            continue;
        }
        if prev.person_text() != next.person_text() || !turn_is_subset_or_equal(prev, next) {
            continue;
        }
        let cut_off = turn_is_strict_subset(prev, next);
        let stale_prev_status = i > 0 && prev.status.is_some() && prev.status == turns[i - 1].status;
        if cut_off || stale_prev_status {
            return Some(i);
        }
    }
    None
}

fn turn_is_subset_or_equal(prev: &ClaudeTurn, next: &ClaudeTurn) -> bool {
    let prev_sigs = prev.non_person_signatures();
    let next_sigs = next.non_person_signatures();
    if prev_sigs.len() > next_sigs.len() {
        return false;
    }
    // Every non-person block in `prev` must appear in `next` in order.
    let mut cursor = 0usize;
    for sig in &prev_sigs {
        let Some(pos) = next_sigs[cursor..].iter().position(|n| n == sig) else {
            return false;
        };
        cursor += pos + 1;
    }
    true
}

fn turn_is_strict_subset(prev: &ClaudeTurn, next: &ClaudeTurn) -> bool {
    prev.non_person_signatures().len() < next.non_person_signatures().len() && turn_is_subset_or_equal(prev, next)
}

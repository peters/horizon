//! Claude Code history integrity: start-screen / redrawn-banner chrome removal,
//! `/clear` and `/compact` session dividers, and Ink viewport redraw turn
//! deduplication.
//!
//! Every drop or divider rule here requires a structural signal (column
//! position, terminal cell styling, and surrounding banner/block context)
//! proved from real Claude Code recordings and preserves equal-looking real
//! user or agent content, including unfenced continuation lines.

use crate::reader::common::{is_banner_line, parse_status, parse_tool_call, trim_spaces, update_fence};
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;
use crate::reader::raw::{RawBlock, RawBlockContent};

use super::is_result_hook;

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
    /// Line indices of proved `∷ Conversation compacted` notices that appeared
    /// at column 0 with muted/italic cells immediately after a redrawn banner.
    pub compacted_divider_indices: Vec<usize>,
    /// Line indices where a proved redrawn startup banner started mid-body,
    /// closing any prior active block.
    pub redrawn_banner_starts: Vec<usize>,
    /// Line index of a `❯ /compact` command echo whose `⎿ Compacted...`
    /// result should become a divider (only when no `∷ Conversation compacted`
    /// notice already appeared in the window).
    pub fallback_compact_divider_idx: Option<usize>,
}

impl ClaudeHistoryPrepass {
    #[must_use]
    pub(crate) fn is_compacted_divider(&self, idx: usize) -> bool {
        self.compacted_divider_indices.binary_search(&idx).is_ok()
    }

    #[must_use]
    pub(crate) fn is_redrawn_banner_start(&self, idx: usize) -> bool {
        self.redrawn_banner_starts.binary_search(&idx).is_ok()
    }
}

/// Strip Claude Code startup/redrawn banners and their immediately following
/// start-screen notices, locate any `/clear` or `/compact` boundaries paired
/// with a startup banner, and hide proved `/compact` command echoes.
pub(crate) fn preprocess_claude_history(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    body_end: usize,
) -> ClaudeHistoryPrepass {
    let (banner_notice_end, mut redrawn_banner_starts) =
        strip_claude_banners_and_notices(plain_slice, terminal_slice, body_end);

    // Locate the latest standalone `❯ /clear` at column 0 immediately preceded
    // by a stripped Claude Code startup banner (only blank lines between them).
    let clear_divider_idx = find_latest_clear_after_banner(plain_slice, terminal_slice, body_end, &banner_notice_end);
    if let Some(clear_idx) = clear_divider_idx {
        for line in &mut plain_slice[..=clear_idx] {
            line.clear();
        }
    }

    let start = clear_divider_idx.map_or(0, |i| i + 1);
    redrawn_banner_starts.retain(|&i| i >= start);

    // Locate proved `∷ Conversation compacted` notices (column 0, muted/italic
    // cells, immediately after a stripped redrawn banner).
    let compacted_divider_indices =
        find_compacted_dividers_after_banner(plain_slice, terminal_slice, start, body_end, &banner_notice_end);
    let has_compacted_notice = !compacted_divider_indices.is_empty();
    let fallback_compact_divider_idx =
        strip_compact_echoes(plain_slice, terminal_slice, start, body_end, has_compacted_notice);

    ClaudeHistoryPrepass {
        clear_divider_idx,
        compacted_divider_indices,
        redrawn_banner_starts,
        fallback_compact_divider_idx,
    }
}

fn strip_claude_banners_and_notices(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    body_end: usize,
) -> (Vec<bool>, Vec<usize>) {
    let mut banner_notice_end = vec![false; body_end];
    let mut redrawn_banner_starts = Vec::new();
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_prose = false;
    let mut saw_conversation_marker = false;
    let mut idx = 0usize;

    while idx < body_end {
        let plain = &plain_slice[idx];
        let trimmed = trim_spaces(plain);
        let fence_before = in_fence;
        update_fence(&mut in_fence, trimmed);
        if in_fence != fence_before || in_fence.is_some() || trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if starts_with_col0_claude_marker(plain) {
            saw_conversation_marker = true;
            in_prose = marker_opens_prose(plain, plain_slice, idx, body_end);
            idx += 1;
            continue;
        }
        if parse_status(plain).is_some() || collapsed_tool(plain).is_some() {
            saw_conversation_marker = true;
            in_prose = false;
            idx += 1;
            continue;
        }

        // Boxed startup banner at column 0 (`╭...╮` or `┌...┐`).
        if !in_prose
            && (plain.starts_with('╭') || plain.starts_with('┌'))
            && let Some(close) = find_claude_banner_box_close(plain_slice, idx, body_end)
        {
            if saw_conversation_marker {
                redrawn_banner_starts.push(idx);
            }
            for line in &mut plain_slice[idx..=close] {
                line.clear();
            }
            in_prose = false;
            idx = strip_banner_notices(plain_slice, terminal_slice, close + 1, body_end);
            let mark = idx.saturating_sub(1);
            if mark < body_end {
                banner_notice_end[mark] = true;
            }
            continue;
        }

        if !is_proved_claude_banner_header(
            plain,
            &terminal_slice[idx],
            plain_slice.get(idx + 1).map(String::as_str),
            !saw_conversation_marker,
        ) {
            idx += 1;
            continue;
        }

        // Clear the contiguous banner block (including consecutive redrawn
        // banners such as after `/clear`).
        if saw_conversation_marker {
            redrawn_banner_starts.push(idx);
        }
        in_prose = false;
        plain_slice[idx].clear();
        idx += 1;
        while idx < body_end {
            let next_plain = &plain_slice[idx];
            let next = trim_spaces(next_plain);
            if next.is_empty() || starts_with_col0_claude_marker(next_plain) || leading_spaces(next_plain) > 1 {
                break;
            }
            if is_proved_claude_banner_header(
                next_plain,
                &terminal_slice[idx],
                plain_slice.get(idx + 1).map(String::as_str),
                !saw_conversation_marker,
            ) || is_banner_line(next)
                || next.to_lowercase().starts_with("tip:")
            {
                plain_slice[idx].clear();
                idx += 1;
            } else {
                break;
            }
        }

        // Clear proved start-screen notice chrome immediately following the
        // banner, before the first conversation marker.
        idx = strip_banner_notices(plain_slice, terminal_slice, idx, body_end);
        let mark = idx.saturating_sub(1);
        if mark < body_end {
            banner_notice_end[mark] = true;
        }
    }

    (banner_notice_end, redrawn_banner_starts)
}

/// Return `true` when `plain` + `terminal_line` match Claude Code's proved
/// `∷ Conversation compacted` divider line: column 0, muted `∷` glyph, and
/// italic muted body text.
#[must_use]
pub(crate) fn is_proved_compacted_notice_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with("∷ Conversation compacted") {
        return false;
    }
    let Some(glyph_run) = run_at_byte(terminal_line, 0) else {
        return false;
    };
    if !is_muted_fg(glyph_run.fg, glyph_run.attributes) {
        return false;
    }
    let body_start = "∷ ".len();
    all_visible_runs_match(terminal_line, body_start, plain.len(), |run| {
        run.attributes.contains(CellAttributes::ITALIC) && is_muted_fg(run.fg, run.attributes)
    })
}

/// Return `true` when `plain` + `terminal_line` match the muted indented path
/// continuation line right below a proved `∷ Conversation compacted` divider.
#[must_use]
pub(crate) fn is_proved_compacted_saved_path_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with("  Earlier messages are saved in ") {
        return false;
    }
    all_visible_runs_match(terminal_line, 2, plain.len(), |run| is_muted_fg(run.fg, run.attributes))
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

/// Return `true` when `plain` + `terminal_line` match a proved banner-attached
/// notice line (used by both history stripping and `model_info` banner-to-`/clear`
/// adjacency checks).
#[must_use]
pub(crate) fn is_banner_notice_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    let trimmed = trim_spaces(plain);
    if trimmed.is_empty() {
        return false;
    }
    if is_proved_hidden_notice_count_line(plain, terminal_line) {
        return true;
    }
    if is_proved_mcp_warning_notice(plain, terminal_line) {
        return true;
    }
    if is_proved_auto_mode_notice_start(plain, terminal_line) {
        return true;
    }
    is_proved_indented_update_notice(plain, terminal_line)
}

fn is_proved_hidden_notice_count_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if leading_spaces(plain) != 2 {
        return false;
    }
    let trimmed = &plain[2..];
    if !is_hidden_notice_count_line(trimmed) {
        return false;
    }
    all_visible_runs_match(terminal_line, 2, plain.len(), |run| is_muted_fg(run.fg, run.attributes))
}

fn is_proved_mcp_warning_notice(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with("⚠ ") || !plain.contains("· run /") {
        return false;
    }
    run_at_byte(terminal_line, 0).is_some_and(|run| run.fg != TerminalColor::DefaultForeground)
}

fn is_proved_auto_mode_notice_start(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with("∷ ") || plain.starts_with("∷ Conversation compacted") {
        return false;
    }
    let Some(glyph_run) = run_at_byte(terminal_line, 0) else {
        return false;
    };
    if !is_muted_fg(glyph_run.fg, glyph_run.attributes) {
        return false;
    }
    all_visible_runs_match(terminal_line, "∷ ".len(), plain.len(), |run| {
        run.attributes.contains(CellAttributes::ITALIC) && is_muted_fg(run.fg, run.attributes)
    })
}

fn is_proved_auto_mode_notice_cont(plain: &str, terminal_line: &TerminalLine) -> bool {
    if leading_spaces(plain) != 2 || starts_with_col0_claude_marker(plain) {
        return false;
    }
    all_visible_runs_match(terminal_line, 2, plain.len(), |run| {
        run.attributes.contains(CellAttributes::ITALIC) && is_muted_fg(run.fg, run.attributes)
    })
}

fn is_proved_indented_update_notice(plain: &str, terminal_line: &TerminalLine) -> bool {
    if leading_spaces(plain) != 2 {
        return false;
    }
    let trimmed = &plain[2..];
    if starts_with_list_or_box(trimmed) {
        return false;
    }
    let lower = trimmed.to_lowercase();
    if lower.ends_with("switch with /model.") {
        return !terminal_line.has_ansi()
            || plain
                .rfind("/model")
                .and_then(|pos| run_at_byte(terminal_line, pos))
                .is_some_and(|run| run.fg != TerminalColor::DefaultForeground);
    }
    lower.contains("of your weekly limit") || lower.contains("· run /mcp")
}

fn is_proved_claude_banner_header(
    plain: &str,
    terminal_line: &TerminalLine,
    next_plain: Option<&str>,
    is_leading_preamble: bool,
) -> bool {
    let indent = leading_spaces(plain);
    if indent > 1 || starts_with_col0_claude_marker(plain) {
        return false;
    }
    let trimmed = trim_spaces(plain);
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_lowercase();

    // Modern 3-line block-drawing logo banner (` ▐▛███▛█   Claude Code v...`).
    if trimmed.chars().any(is_block_drawing_char) && lower.contains("claude code") {
        if terminal_line.has_ansi() {
            let styled_logo = plain
                .char_indices()
                .find(|&(_, ch)| is_block_drawing_char(ch))
                .and_then(|(byte_idx, _)| run_at_byte(terminal_line, byte_idx))
                .is_some_and(|run| run.fg != TerminalColor::DefaultForeground);
            if styled_logo {
                return true;
            }
        }
        // Plain-text (non-ANSI) leading banner capture (e.g. c21): require the
        // column-0 second logo row immediately below.
        if is_leading_preamble
            && next_plain.is_some_and(|next| !next.starts_with(' ') && next.chars().any(is_block_drawing_char))
        {
            return true;
        }
        return false;
    }

    // Legacy plain banner headers only at column 0 before any conversation turn,
    // or at column 0 when immediately followed by a column-0 banner line (such
    // as `/help for help, /status for your current setup`).
    if indent == 0
        && (lower.starts_with("welcome to claude")
            || lower.starts_with("✻ welcome to claude")
            || lower.starts_with("claude code v"))
    {
        return is_leading_preamble
            || next_plain.is_some_and(|next| !next.starts_with(' ') && is_banner_line(trim_spaces(next)));
    }
    false
}

fn find_claude_banner_box_close(plain_slice: &[String], open_idx: usize, body_end: usize) -> Option<usize> {
    let limit = body_end.min(open_idx + 12);
    let close =
        ((open_idx + 1)..limit).find(|&j| plain_slice[j].starts_with('╰') || plain_slice[j].starts_with('└'))?;
    let has_header = ((open_idx + 1)..close).any(|j| {
        let inner = plain_slice[j]
            .trim_start_matches(['│', '┃', ' '])
            .trim_end_matches(['│', '┃', ' '])
            .to_lowercase();
        inner.starts_with("welcome to claude")
            || inner.starts_with("✻ welcome to claude")
            || inner.starts_with("claude code v")
            || inner.contains("/help for help")
    });
    has_header.then_some(close)
}

fn strip_banner_notices(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    mut idx: usize,
    body_end: usize,
) -> usize {
    let mut last_cleared = idx;
    while idx < body_end {
        let plain = &plain_slice[idx];
        let trimmed = trim_spaces(plain);
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if starts_with_col0_claude_marker(plain) || is_proved_compacted_notice_line(plain, &terminal_slice[idx]) {
            break;
        }
        // `∷ Auto mode ...` system notice and its italic muted continuation lines.
        if is_proved_auto_mode_notice_start(plain, &terminal_slice[idx]) {
            plain_slice[idx].clear();
            idx += 1;
            last_cleared = idx;
            while idx < body_end && is_proved_auto_mode_notice_cont(&plain_slice[idx], &terminal_slice[idx]) {
                plain_slice[idx].clear();
                idx += 1;
                last_cleared = idx;
            }
            continue;
        }
        // `⚠ N MCP servers need authentication · run /mcp`
        if is_proved_mcp_warning_notice(plain, &terminal_slice[idx]) {
            plain_slice[idx].clear();
            idx += 1;
            last_cleared = idx;
            continue;
        }
        // `<N> more notice(s) hidden (ctrl+o to expand)`
        if is_proved_hidden_notice_count_line(plain, &terminal_slice[idx]) {
            plain_slice[idx].clear();
            idx += 1;
            last_cleared = idx;
            continue;
        }
        // Indented notice line immediately above `<N> more notice(s) hidden`
        // or matching a recorded banner notice suffix.
        if leading_spaces(plain) == 2 && !starts_with_list_or_box(trimmed) {
            let followed_by_hidden = ((idx + 1)..body_end.min(idx + 3))
                .any(|j| is_proved_hidden_notice_count_line(&plain_slice[j], &terminal_slice[j]));
            if followed_by_hidden || is_proved_indented_update_notice(plain, &terminal_slice[idx]) {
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
    terminal_slice: &[TerminalLine],
    body_end: usize,
    banner_notice_end: &[bool],
) -> Option<usize> {
    let mut latest = None;
    let mut in_fence: Option<(char, usize)> = None;
    for idx in 0..body_end {
        let fence_before = in_fence;
        update_fence(&mut in_fence, trim_spaces(&plain_slice[idx]));
        if in_fence != fence_before
            || in_fence.is_some()
            || !is_proved_standalone_clear_command(&plain_slice[idx], &terminal_slice[idx])
        {
            continue;
        }
        if immediately_follows_banner(plain_slice, idx, banner_notice_end) {
            latest = Some(idx);
        }
    }
    latest
}

fn find_compacted_dividers_after_banner(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    start: usize,
    body_end: usize,
    banner_notice_end: &[bool],
) -> Vec<usize> {
    let mut indices = Vec::new();
    let mut in_fence: Option<(char, usize)> = None;
    for idx in start..body_end {
        let fence_before = in_fence;
        update_fence(&mut in_fence, trim_spaces(&plain_slice[idx]));
        if in_fence != fence_before || in_fence.is_some() {
            continue;
        }
        if is_proved_compacted_notice_line(&plain_slice[idx], &terminal_slice[idx])
            && immediately_follows_banner(plain_slice, idx, banner_notice_end)
        {
            indices.push(idx);
        }
    }
    indices
}

fn immediately_follows_banner(plain_slice: &[String], idx: usize, banner_notice_end: &[bool]) -> bool {
    let mut scan = idx;
    while scan > 0 {
        scan -= 1;
        if banner_notice_end[scan] {
            return true;
        }
        if !trim_spaces(&plain_slice[scan]).is_empty() {
            return false;
        }
    }
    false
}

fn is_proved_standalone_clear_command(line: &str, terminal_line: &TerminalLine) -> bool {
    let Some(rest) = line.strip_prefix("❯ ").or_else(|| line.strip_prefix("❯\u{00A0}")) else {
        return false;
    };
    if trim_spaces(rest) != "/clear" {
        return false;
    }
    !terminal_line.has_ansi()
        || run_at_byte(terminal_line, 0)
            .is_some_and(|run| run.fg != TerminalColor::DefaultForeground || run.bg != TerminalColor::DefaultBackground)
}

fn strip_compact_echoes(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    start: usize,
    body_end: usize,
    has_compacted_notice: bool,
) -> Option<usize> {
    let mut fallback_idx = None;
    let mut in_fence: Option<(char, usize)> = None;
    let mut idx = start;
    while idx < body_end {
        let fence_before = in_fence;
        update_fence(&mut in_fence, trim_spaces(&plain_slice[idx]));
        if in_fence != fence_before || in_fence.is_some() {
            idx += 1;
            continue;
        }
        let plain = &plain_slice[idx];
        let is_compact_cmd = plain
            .strip_prefix("❯ ")
            .or_else(|| plain.strip_prefix("❯\u{00A0}"))
            .is_some_and(|rest| trim_spaces(rest) == "/compact")
            && run_at_byte(&terminal_slice[idx], 0).is_some_and(|run| {
                run.fg != TerminalColor::DefaultForeground || run.bg != TerminalColor::DefaultBackground
            });
        if !is_compact_cmd {
            idx += 1;
            continue;
        }
        let next_non_empty = ((idx + 1)..body_end.min(idx + 3)).find(|&j| !trim_spaces(&plain_slice[j]).is_empty());
        let Some(res_idx) = next_non_empty else {
            idx += 1;
            continue;
        };
        if !is_proved_compact_result_line(&plain_slice[res_idx], &terminal_slice[res_idx]) {
            idx += 1;
            continue;
        }
        plain_slice[idx].clear();
        if !has_compacted_notice {
            fallback_idx = Some(idx);
        }
        let mut scan = res_idx;
        while scan < body_end && is_proved_compact_hook_line(&plain_slice[scan], &terminal_slice[scan]) {
            plain_slice[scan].clear();
            scan += 1;
        }
        idx = scan;
    }
    fallback_idx
}

fn is_proved_compact_hook_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    let indent = leading_spaces(plain);
    if indent > 2 {
        return false;
    }
    let rest = &plain[indent..];
    if !rest.starts_with('⎿') {
        return false;
    }
    run_at_byte(terminal_line, indent).is_some_and(|run| is_muted_fg(run.fg, run.attributes))
}

fn is_proved_compact_result_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !is_proved_compact_hook_line(plain, terminal_line) {
        return false;
    }
    let Some(pos) = plain.find("Compacted") else {
        return false;
    };
    let before = trim_spaces(&plain[leading_spaces(plain) + '⎿'.len_utf8()..pos]);
    if !before.is_empty() {
        return false;
    }
    run_at_byte(terminal_line, pos).is_some_and(|run| is_muted_fg(run.fg, run.attributes))
}

fn starts_with_col0_claude_marker(plain: &str) -> bool {
    plain.starts_with("❯ ")
        || plain.starts_with("❯\u{00A0}")
        || plain.starts_with("● ")
        || plain.starts_with("⏺ ")
        || is_result_hook(plain)
}

fn marker_opens_prose(plain: &str, plain_slice: &[String], idx: usize, body_end: usize) -> bool {
    if plain.starts_with("❯ ") || plain.starts_with("❯\u{00A0}") {
        return true;
    }
    if let Some(rest) = plain.strip_prefix("● ").or_else(|| plain.strip_prefix("⏺ ")) {
        if parse_tool_call(rest).is_some() {
            return false;
        }
        let trimmed = trim_spaces(rest);
        if trimmed.chars().count() <= 40 && idx + 1 < body_end && is_result_hook(&plain_slice[idx + 1]) {
            return false;
        }
        return !trimmed.is_empty();
    }
    false
}

fn leading_spaces(plain: &str) -> usize {
    plain.bytes().take_while(|&b| b == b' ').count()
}

fn is_block_drawing_char(ch: char) -> bool {
    ('\u{2580}'..='\u{259F}').contains(&ch)
}

pub(crate) fn is_muted_fg(color: TerminalColor, attrs: CellAttributes) -> bool {
    if attrs.contains(CellAttributes::DIM) {
        return true;
    }
    match color {
        TerminalColor::Ansi(8 | 240..=250) => true,
        TerminalColor::Rgb(r, g, b) => r.abs_diff(g) <= 8 && g.abs_diff(b) <= 8 && (80..=195).contains(&r),
        TerminalColor::DefaultForeground | TerminalColor::DefaultBackground | TerminalColor::Ansi(_) => false,
    }
}

pub(crate) fn run_at_byte(line: &TerminalLine, byte_offset: usize) -> Option<&StyleRun> {
    line.runs
        .iter()
        .find(|run| byte_offset >= run.start && byte_offset < run.end)
}

pub(crate) fn all_visible_runs_match(
    line: &TerminalLine,
    start: usize,
    end: usize,
    pred: impl Fn(&StyleRun) -> bool,
) -> bool {
    let clamped_end = end.min(line.text.len());
    if start >= clamped_end {
        return false;
    }
    let mut saw_visible = false;
    for run in &line.runs {
        if run.end <= start || run.start >= clamped_end {
            continue;
        }
        let lo = run.start.max(start);
        let hi = run.end.min(clamped_end);
        let Some(slice) = line.text.get(lo..hi) else {
            continue;
        };
        if slice.chars().any(|ch| !ch.is_whitespace()) {
            saw_visible = true;
            if !pred(run) {
                return false;
            }
        }
    }
    saw_visible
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
    /// Whether an Ink redraw seam (stripped `/model` echo or collapsed orphan
    /// tail) occurred immediately before this turn.
    pub had_redraw_seam_before: bool,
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
pub(crate) fn dedup_claude_redraw_turns(mut turns: Vec<ClaudeTurn>) -> Vec<ClaudeTurn> {
    collapse_orphaned_agent_tails(&mut turns);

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
                turns[i].had_redraw_seam_before = true;
                continue;
            }
        }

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
                turns[i + 1].had_redraw_seam_before = true;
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
            let tool_only_replay = next[0].had_redraw_seam_before
                && (0..len).all(|j| {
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
        let cut_off = prev.status.is_none() && turn_is_strict_subset(prev, next);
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

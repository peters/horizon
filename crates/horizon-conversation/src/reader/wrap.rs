//! Single unified wrapped-continuation detector shared across all readers and
//! layout passes.
//!
//! Both Claude Code and Codex word-wrap long prose lines with hard newlines
//! (`WRAPLINE=false`) and a fixed continuation indent rather than relying on
//! terminal soft wrap. Block kind is decided at the row where a block starts;
//! any row detected as a wrapped continuation belongs to the active block
//! regardless of its leading characters (`|`, `- `, `1. `, `> `, ```` ``` ````,
//! indented syntax colors, tool/result hooks, borders, or chrome).

use std::collections::HashSet;

use super::agent_common::full_row_band_bg;
use super::common::{is_border, trim_spaces};
use super::input::{TerminalColor, TerminalLine, display_width};
use super::layout::tables::is_table_rule;
use super::layout::{CODE_MARK, QUOTE_BAR};

mod columns;

pub(crate) use columns::{ItemMarker, item_marker};

/// Minimum terminal column width considered plausible for agent word-wrapping.
///
/// Prevents short lead-in lines in compact snapshots (such as `"● Pipe rows:"`
/// followed by `"  | 0 | x |"`) from looking width-wrapped.
pub(crate) const MIN_WRAP_COLS: usize = 40;

/// Return the display width in terminal columns of `s` (zero-width combining
/// scalars count as 0, CJK and wide emoji count as 2).
#[must_use]
pub(crate) fn str_display_width(s: &str) -> usize {
    s.chars().map(display_width).sum()
}

/// Return the display width of the first whitespace-delimited token after any
/// leading horizontal spaces in `plain`.
#[must_use]
pub(crate) fn first_word_display_width(plain: &str) -> usize {
    let body = plain.trim_start_matches([' ', '\u{00A0}']);
    let word = body.split([' ', '\u{00A0}']).next().unwrap_or("");
    str_display_width(word)
}

/// Return `true` when `trimmed` has the shape of a pipe-delimited table row
/// (`| ... |` or `|---|`).
///
/// Both normalized boxed/rule tables and raw Markdown pipe tables start and end
/// with `|`. Wrapped or standalone prose starting with `| ` without a closing
/// `|` is never a pipe table row.
#[must_use]
pub(crate) fn is_pipe_table_row(trimmed: &str) -> bool {
    trimmed.len() >= 2 && trimmed.starts_with('|') && trimmed.ends_with('|')
}

/// Return `true` when `trimmed` is a Markdown pipe-table separator row
/// (`|---|---|`, `| :---: | --- |`, etc.).
#[must_use]
fn is_pipe_table_separator(trimmed: &str) -> bool {
    is_pipe_table_row(trimmed)
        && trimmed.bytes().any(|b| b == b'-')
        && trimmed
            .chars()
            .all(|ch| matches!(ch, '|' | '-' | ':' | ' ' | '\u{00A0}' | '\t'))
}

/// Return `true` when `trimmed` starts a standalone list item, pipe table row,
/// or code block line (when the row is not a wrapped continuation).
#[must_use]
pub(crate) fn is_standalone(trimmed: &str) -> bool {
    if ["- ", "• ", "◦ "].iter().any(|p| trimmed.starts_with(p))
        || is_pipe_table_row(trimmed)
        || trimmed.starts_with(CODE_MARK)
        || trimmed == "-"
    {
        return true;
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && trimmed[digits..].starts_with(". ")
}

/// Update an active Markdown code fence state from the start of `line`.
pub(crate) fn update_fence(in_fence: &mut Option<(char, usize)>, line: &str) {
    let Some(first) = line.chars().next() else {
        return;
    };
    if first != '`' && first != '~' {
        return;
    }
    let count = line.bytes().take_while(|&b| b == first as u8).count();
    if count < 3 {
        return;
    }
    let rest = trim_spaces(&line[count..]);
    match *in_fence {
        None => *in_fence = Some((first, count)),
        Some((fence_ch, fence_len)) if first == fence_ch && count >= fence_len && rest.is_empty() => {
            *in_fence = None;
        }
        Some(_) => {}
    }
}

// A reply's first sentence can be the widest row in a short transcript. In
// that case even a short fence appears to overflow the inferred width.
fn starts_reply_fence(prev: &str, current: &str) -> bool {
    if !current.starts_with(['`', '~']) || reply_marker_body(prev).is_none() {
        return false;
    }
    let mut fence = None;
    update_fence(&mut fence, current);
    fence.is_some_and(|(_, len)| {
        let language = trim_spaces(&current[len..]);
        language
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'#' | b'.'))
    })
}

/// How a row relates to the row above it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RowFlow {
    /// The program wrapped the row above into this row.
    Wrapped,
    /// The program broke a word between the row above and this row.
    SplitWord,
    /// The first word fits on the row above, in the width that the prompt band
    /// of the turn proves. Thus the author started this row.
    Authored,
    /// No prompt band proves the width, or the first word almost fits. Below a
    /// lane line, the widest row of the window is also a proof (`Authored`).
    #[default]
    Unproved,
}

impl RowFlow {
    #[must_use]
    pub(crate) const fn is_wrapped(self) -> bool {
        matches!(self, Self::Wrapped | Self::SplitWord)
    }
}

/// Per-line wrapped-continuation classification and width stability bounds
/// computed for a terminal slice.
#[derive(Clone, Debug, Default)]
pub(crate) struct WrapInfo {
    flow: Vec<RowFlow>,
    /// Maximum non-border display width observed in `0..end`.
    pub(crate) max_line_width: usize,
    /// Earliest index achieving `max_line_width`, if any.
    pub(crate) earliest_max_line_width_idx: Option<usize>,
    /// Latest index achieving `max_line_width`, if any.
    pub(crate) max_line_width_idx: Option<usize>,
    /// Smallest `prev_width + 1 + first_word_width` that relied on the
    /// window-wide `max_line_width` fallback and evaluated as wrapped.
    pub(crate) min_soft_wrap_threshold: Option<usize>,
}

impl WrapInfo {
    /// Return `true` when `plain_slice[idx]` is a wrapped continuation of
    /// `plain_slice[idx - 1]`.
    #[must_use]
    pub(crate) fn is_wrapped(&self, idx: usize) -> bool {
        self.flow(idx).is_wrapped()
    }

    #[must_use]
    pub(crate) fn flow(&self, idx: usize) -> RowFlow {
        self.flow.get(idx).copied().unwrap_or_default()
    }

    pub(super) fn mark_split_word(&mut self, idx: usize) {
        if let Some(flow) = self.flow.get_mut(idx) {
            *flow = RowFlow::SplitWord;
        }
    }
}

/// Quote rail kind carried at the start of a real blockquote row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum QuoteRail {
    Bar,
    Ascii,
}

fn quote_rail_prefix(trimmed: &str) -> Option<(QuoteRail, &str)> {
    if let Some(rest) = trimmed.strip_prefix(QUOTE_BAR) {
        return Some((QuoteRail::Bar, rest));
    }
    if trimmed == ">" {
        return Some((QuoteRail::Ascii, ""));
    }
    if let Some(rest) = trimmed.strip_prefix("> ") {
        return Some((QuoteRail::Ascii, rest));
    }
    None
}

/// The bullet of an Agy item whose text starts on the next row. The common
/// test does not take it: Codex draws the same sign before a reply or a tool.
pub(super) const LONE_BULLET: &str = "•";

/// Display width of a leading bullet, painted checkbox or number,
/// if `body` starts a list item.
pub(super) fn list_marker_display_width(body: &str) -> Option<usize> {
    for prefix in ["- ", "• ", "◦ ", "☑ ", "☐ "] {
        if body.starts_with(prefix) {
            return Some(str_display_width(prefix));
        }
    }
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && body[digits..].starts_with(". ") {
        return Some(digits + 2);
    }
    None
}

/// Match a column-0 conversation marker prefix (`● `, `⏺ `, `• `, `❯ `, `› `,
/// `■ `, and optionally `> ` for Agy/Grok) and return the slice after it.
fn strip_col0_conversation_marker(plain: &str, allow_col0_prose: bool) -> Option<&str> {
    for prefix in ["● ", "⏺ ", "• ", "❯ ", "❯\u{00A0}", "› ", "›\u{00A0}", "■ "] {
        if let Some(rest) = plain.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    if allow_col0_prose {
        for prefix in ["> ", ">\u{00A0}"] {
            if let Some(rest) = plain.strip_prefix(prefix) {
                return Some(rest);
            }
        }
    }
    None
}

pub(super) fn reply_marker_body(plain: &str) -> Option<&str> {
    if is_col0_person_prompt(plain) {
        return None;
    }
    strip_col0_conversation_marker(plain, false)
}

fn is_col0_person_prompt(plain: &str) -> bool {
    plain.starts_with("❯ ")
        || plain.starts_with("❯\u{00A0}")
        || plain.starts_with("› ")
        || plain.starts_with("›\u{00A0}")
}

/// Return the terminal width of a full-row background-shaded prompt band row
/// when it is padded with trailing spaces (or is an all-space Codex band row).
fn padded_band_width(plain: &str, terminal_line: &TerminalLine) -> Option<usize> {
    if !terminal_line.has_ansi() || full_row_band_bg(terminal_line).is_none() {
        return None;
    }
    let raw_w = str_display_width(&terminal_line.text);
    if raw_w < MIN_WRAP_COLS {
        return None;
    }
    let trimmed_w = str_display_width(plain);
    (trimmed_w == 0 || raw_w >= trimmed_w + 2).then_some(raw_w)
}

/// Compute the expected leading-space indent of a wrapped continuation row
/// following `prev`, given whether `prev` itself was a wrapped continuation.
fn expected_continuation_indent(prev: &str, prev_was_wrapped: bool, allow_col0_prose: bool) -> Option<usize> {
    let prev_indent = prev.bytes().take_while(|&b| b == b' ').count();
    if prev_indent == 0 {
        if let Some(after_marker) = strip_col0_conversation_marker(prev, allow_col0_prose) {
            if let Some(list_w) = list_marker_display_width(after_marker) {
                return Some(2 + list_w);
            }
            return Some(2);
        }
        if allow_col0_prose {
            if !prev_was_wrapped && let Some(list_w) = list_marker_display_width(prev) {
                return Some(list_w);
            }
            return Some(0);
        }
        return None;
    }

    if prev_indent < 2 && !allow_col0_prose {
        return None;
    }

    let prev_body = &prev[prev_indent..];
    if !prev_was_wrapped {
        if prev_body.starts_with('⎿') || prev_body.starts_with("└ ") {
            return None;
        }
        if let Some(list_w) = list_marker_display_width(prev_body) {
            return Some(prev_indent + list_w);
        }
    }
    Some(prev_indent)
}

/// Context passed to [`is_wrapped_continuation`] for a single row check.
pub(crate) struct WrapCheck<'a> {
    pub(crate) plain_slice: &'a [String],
    pub(crate) idx: usize,
    pub(crate) prev_was_wrapped: bool,
    prev_quote_rail: Option<QuoteRail>,
    pub(crate) in_table: Option<&'a HashSet<usize>>,
    pub(crate) wrap_cols: usize,
    pub(crate) uses_window_width: bool,
    pub(crate) allow_col0_prose: bool,
}

/// Single authoritative test deciding whether `ctx.plain_slice[ctx.idx]` is a
/// hard-newlined wrapped continuation of `ctx.plain_slice[ctx.idx - 1]`.
///
/// Combines the Step 0 evidence:
/// - (b) no blank row between them, and neither row is a normalized table or
///   border/rule;
/// - (c) continuation indent matches the expected continuation indent of the
///   block that started on (or before) `idx - 1`;
/// - (a) display-width test: `prev_display_width + 1 + first_word_width >= wrap_cols`.
///
/// When `ctx.uses_window_width` is `true` and the row is classified as wrapped,
/// records `needed` in `min_soft_wrap_threshold` so paged and incremental
/// splicing preserve exact one-shot equivalence.
#[must_use]
pub(crate) fn is_wrapped_continuation(ctx: &WrapCheck<'_>, min_soft_wrap_threshold: &mut Option<usize>) -> bool {
    let idx = ctx.idx;
    if idx == 0 || idx >= ctx.plain_slice.len() {
        return false;
    }
    if ctx
        .in_table
        .is_some_and(|tables| tables.contains(&idx) || tables.contains(&(idx - 1)))
    {
        return false;
    }

    let prev = &ctx.plain_slice[idx - 1];
    let cur = &ctx.plain_slice[idx];
    let prev_trimmed = trim_spaces(prev);
    let cur_trimmed = trim_spaces(cur);
    if prev_trimmed.is_empty() || cur_trimmed.is_empty() {
        return false;
    }
    if is_border(prev) || is_table_rule(prev) {
        return false;
    }
    if !ctx.prev_was_wrapped && is_pipe_table_row(prev_trimmed) {
        return false;
    }
    if is_pipe_table_row(cur_trimmed)
        && ctx
            .plain_slice
            .get(idx + 1)
            .is_some_and(|next| is_pipe_table_separator(trim_spaces(next)))
    {
        return false;
    }

    let Some(expected_indent) = expected_continuation_indent(prev, ctx.prev_was_wrapped, ctx.allow_col0_prose) else {
        return false;
    };
    let cur_indent = cur.bytes().take_while(|&b| b == b' ').count();
    if cur_indent != expected_indent {
        return false;
    }
    if !ctx.prev_was_wrapped && starts_reply_fence(prev, cur_trimmed) {
        return false;
    }
    // Claude Code's TUI result hook uses `⎿` followed by two spaces or NBSP
    // (`  ⎿  ...` / `  ⎿ \u{00A0}...`), which single-space word-wrapping never
    // emits at the start of a prose continuation row.
    if cur_trimmed.starts_with("⎿  ") || cur_trimmed.starts_with("⎿ \u{00A0}") {
        return false;
    }

    // Inside a real blockquote that repeats its quote rail (`▎` or `> `) on
    // every wrapped row, measure the first word of the quoted body rather than
    // the repeated rail glyph itself.
    let first_word_source = match ctx.prev_quote_rail {
        Some(rail) => match quote_rail_prefix(cur_trimmed) {
            Some((cur_rail, rest)) if cur_rail == rail => rest,
            _ => cur_trimmed,
        },
        None => cur_trimmed,
    };

    let first_word_w = first_word_display_width(first_word_source);
    if first_word_w == 0 {
        return false;
    }
    let prev_w = str_display_width(prev);
    let needed = prev_w.saturating_add(1).saturating_add(first_word_w);
    if needed >= ctx.wrap_cols {
        if ctx.uses_window_width {
            *min_soft_wrap_threshold = Some(min_soft_wrap_threshold.map_or(needed, |cur_min| cur_min.min(needed)));
        }
        true
    } else {
        false
    }
}

/// Pre-compute [`WrapInfo`] across `plain_slice[..end]` using
/// [`is_wrapped_continuation`] as the sole wrap predicate.
#[must_use]
pub(crate) fn compute_wrap_info(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    end: usize,
    in_table: Option<&HashSet<usize>>,
    allow_col0_prose: bool,
) -> WrapInfo {
    compute_wrap_info_with_min_width(plain_slice, terminal_slice, end, in_table, allow_col0_prose, 0)
}

/// Same as [`compute_wrap_info`], applying an externally proved lower bound
/// `min_window_width` on the full window's maximum display width (used by
/// incremental tail/head splicing when the full window's widest line is known
/// to lie unchanged inside the reused prefix).
#[must_use]
pub(crate) fn compute_wrap_info_with_min_width(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    end: usize,
    in_table: Option<&HashSet<usize>>,
    allow_col0_prose: bool,
    min_window_width: usize,
) -> WrapInfo {
    let end = end.min(plain_slice.len()).min(terminal_slice.len());
    let mut max_line_width = 0usize;
    let mut earliest_max_line_width_idx = None;
    let mut max_line_width_idx = None;
    for (i, line) in plain_slice.iter().enumerate().take(end) {
        let w = if is_border(line) {
            0
        } else if in_table.is_some_and(|tables| tables.contains(&i)) {
            // A joined record is much wider than the terminal.
            str_display_width(line).min(str_display_width(terminal_slice[i].text.trim_end()))
        } else {
            str_display_width(line)
        };
        if w > max_line_width {
            max_line_width = w;
            earliest_max_line_width_idx = Some(i);
            max_line_width_idx = Some(i);
        } else if w > 0 && w == max_line_width {
            max_line_width_idx = Some(i);
        }
    }

    let window_wrap_cols = max_line_width.max(min_window_width).max(MIN_WRAP_COLS);
    let mut flow = vec![RowFlow::Unproved; end];
    let mut min_soft_wrap_threshold: Option<usize> = None;
    let mut cur_band = PromptBand::default();
    let mut prev_quote_rail: Option<QuoteRail> = None;
    let mut in_fence: Option<(char, usize)> = None;
    let mut fence_band: Option<TerminalColor> = None;
    let mut in_result = false;
    let mut in_lane_line = false;

    for i in 0..end {
        let is_claude_person = plain_slice[i].starts_with("❯ ") || plain_slice[i].starts_with("❯\u{00A0}");
        if is_claude_person || (in_fence.is_some() && leaves_fence(plain_slice, terminal_slice, i, fence_band)) {
            in_fence = None;
            in_result = false;
            prev_quote_rail = None;
        }
        if in_fence.is_some() {
            let trimmed = trim_spaces(&plain_slice[i]);
            update_fence(&mut in_fence, trimmed);
            prev_quote_rail = None;
            continue;
        }
        if is_col0_person_prompt(&plain_slice[i]) {
            cur_band = scan_turn_prompt_band(plain_slice, terminal_slice, i, end);
        }

        let (wrap_cols, uses_window_width) = match cur_band.width {
            Some(bw) => (bw, false),
            None => (window_wrap_cols, true),
        };
        let prev_was_wrapped = i > 0 && flow[i - 1].is_wrapped();
        let check = WrapCheck {
            plain_slice,
            idx: i,
            prev_was_wrapped,
            prev_quote_rail,
            in_table,
            wrap_cols,
            uses_window_width,
            allow_col0_prose,
        };
        let wrapped = is_wrapped_continuation(&check, &mut min_soft_wrap_threshold);
        flow[i] = if wrapped {
            RowFlow::Wrapped
        } else {
            unwrapped_row_flow(&check, cur_band.is_even, in_lane_line, &mut min_soft_wrap_threshold)
        };

        if !wrapped {
            let trimmed = trim_spaces(&plain_slice[i]);
            let col0_after = strip_col0_conversation_marker(&plain_slice[i], allow_col0_prose);
            let row_text = col0_after.map_or(trimmed, trim_spaces);
            in_lane_line = row_text.starts_with("[lane ") || row_text.starts_with("[show ");
            if col0_after.is_some() {
                in_result = false;
            } else if trimmed.starts_with("⎿  ") || trimmed.starts_with("⎿ \u{00A0}") || trimmed.starts_with("└ ")
            {
                in_result = true;
            }
            prev_quote_rail = if trimmed.is_empty() || is_border(&plain_slice[i]) {
                None
            } else {
                quote_rail_prefix(trimmed).map(|(rail, _)| rail)
            };
            if !in_result && prev_quote_rail.is_none() {
                let fence_target = col0_after.map_or(trimmed, trim_spaces);
                update_fence(&mut in_fence, fence_target);
                if in_fence.is_some() {
                    fence_band = full_row_band_bg(&terminal_slice[i]);
                }
            }
        }
    }

    WrapInfo {
        flow,
        max_line_width,
        earliest_max_line_width_idx,
        max_line_width_idx,
        min_soft_wrap_threshold,
    }
}

/// The program keeps some columns free at the right edge, and more in a nested
/// block. A row that ends this near to the edge does not prove a line break.
const WRAP_MARGIN_COLS: usize = 8;

/// Return the relation of a row that is not a wrap to the row above it.
fn unwrapped_row_flow(
    check: &WrapCheck<'_>,
    is_even_band: bool,
    in_lane_line: bool,
    min_soft_wrap_threshold: &mut Option<usize>,
) -> RowFlow {
    let (plain, idx) = (check.plain_slice, check.idx);
    // Joined text would become part of the lane or show line, so there the widest row is sufficient proof.
    let below_lane_line = in_lane_line && !trim_spaces(&plain[idx]).starts_with('|');
    if (is_even_band || below_lane_line) && starts_below_a_short_row(plain, idx, check.wrap_cols) {
        return RowFlow::Authored;
    }
    if below_lane_line && check.uses_window_width {
        // A wider row that arrives later can prove the break.
        let first_word = first_word_display_width(trim_spaces(&plain[idx]));
        let fits_from = str_display_width(&plain[idx - 1]) + 1 + first_word + WRAP_MARGIN_COLS;
        *min_soft_wrap_threshold = Some(min_soft_wrap_threshold.map_or(fits_from, |min| min.min(fits_from)));
    }
    RowFlow::Unproved
}

/// Return `true` when the first word of row `idx` fits on the row above it.
fn starts_below_a_short_row(plain: &[String], idx: usize, wrap_cols: usize) -> bool {
    let Some(prev) = idx.checked_sub(1).and_then(|prev| plain.get(prev)) else {
        return false;
    };
    let first_word = first_word_display_width(trim_spaces(&plain[idx]));
    !trim_spaces(prev).is_empty()
        && first_word > 0
        && str_display_width(prev) + 1 + first_word + WRAP_MARGIN_COLS < wrap_cols
}

/// An open fence cannot cross to the other speaker. A fence that the person
/// left open ends with the band of the prompt, and a prompt with a band ends
/// a fence that a reply left open.
fn leaves_fence(plain: &[String], lines: &[TerminalLine], idx: usize, fence_band: Option<TerminalColor>) -> bool {
    let band = full_row_band_bg(&lines[idx]);
    band != fence_band && (fence_band.is_some() || is_col0_person_prompt(&plain[idx]))
}

/// The padded width of a prompt band.
#[derive(Clone, Copy, Default)]
struct PromptBand {
    width: Option<usize>,
    /// The program drew the band at this width. The rows have equal widths, and
    /// the terminal did not continue a row, which would fill it to the edge.
    is_even: bool,
}

/// Inspect the `Person` prompt band starting at `person_idx` (looking only at
/// `>= person_idx` so `Person`-aligned paged joins stay bit-for-bit identical
/// to one-shot builds) and return its padded terminal width when present.
fn scan_turn_prompt_band(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    person_idx: usize,
    end: usize,
) -> PromptBand {
    let mut band = PromptBand::default();
    let Some(band_bg) = full_row_band_bg(&terminal_slice[person_idx]) else {
        return band;
    };
    for j in person_idx..end {
        if full_row_band_bg(&terminal_slice[j]) != Some(band_bg) {
            break;
        }
        if let Some(w) = padded_band_width(&plain_slice[j], &terminal_slice[j]) {
            band.is_even =
                !terminal_slice[j].is_soft_wrapped() && band.width.is_none_or(|cur| band.is_even && cur == w);
            band.width = Some(band.width.map_or(w, |cur| cur.max(w)));
        }
    }
    band
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_width_counts_combining_zero_and_cjk_emoji_two() {
        assert_eq!(str_display_width("hello"), 5);
        assert_eq!(str_display_width("e\u{0301}"), 1);
        assert_eq!(str_display_width("潮位観測"), 8);
        assert_eq!(str_display_width("🌊"), 2);
        assert_eq!(first_word_display_width("  潮位 | next"), 4);
        assert_eq!(first_word_display_width("  | next"), 1);
    }

    #[test]
    fn pipe_table_row_and_separator_require_closing_pipe() {
        assert!(is_pipe_table_row("| a | b |"));
        assert!(is_pipe_table_row("|---|---|"));
        assert!(!is_pipe_table_row("|"));
        assert!(!is_pipe_table_row("| next: check logs | 1 done"));
        assert!(is_pipe_table_separator("|---|---|"));
        assert!(is_pipe_table_separator("| :---: | ---: |"));
        assert!(!is_pipe_table_separator("| a | b |"));
    }

    #[test]
    fn wrapped_continuation_respects_display_width_indent_and_claude_result_hook() {
        let plain = vec![
            "● Station 潮位観測データ buoy 🌊 checks every coastal gauge now".to_owned(),
            "  | next: check tide_table".to_owned(),
            "  ⎿  Read 12 lines".to_owned(),
        ];
        // Display width of row 0: 2 + 8 + 14 + 6 + 2 + 31 = 63 cols (chars = 55).
        // At wrap_cols = 64, display width wraps (63 + 1 + 1 = 65 >= 64), whereas
        // naive char count (55 + 1 + 1 = 57 < 64) would miss the wrap.
        let mut threshold = None;
        let check_pipe = WrapCheck {
            plain_slice: &plain,
            idx: 1,
            prev_was_wrapped: false,
            prev_quote_rail: None,
            in_table: None,
            wrap_cols: 64,
            uses_window_width: true,
            allow_col0_prose: false,
        };
        assert!(is_wrapped_continuation(&check_pipe, &mut threshold));
        assert_eq!(threshold, Some(65));

        let check_hook = WrapCheck {
            plain_slice: &plain,
            idx: 2,
            prev_was_wrapped: true,
            prev_quote_rail: None,
            in_table: None,
            wrap_cols: 40,
            uses_window_width: false,
            allow_col0_prose: false,
        };
        assert!(!is_wrapped_continuation(&check_hook, &mut threshold));
    }
}

//! Newest-first, single-pass, bounded-slice search for path tokens in a terminal grid.
//!
//! Used by the home panel-file server to verify that a requested path appeared in the panel's
//! retained scrollback or live screen without holding the terminal mutex for the full history or
//! scanning the grid twice.

use alacritty_terminal::grid::{Dimensions as _, Grid, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::{Cell, Flags as F};
use horizon_sync_protocol::{MAX_SYNC_SCROLLBACK_LINES, MAX_TERMINAL_ROWS};
use horizon_terminal::wrapped_path::MAX_WRAPPED_PATH_ROWS;

use super::wrapped_path::{wrapped_path_candidate_follows, wrapped_path_starts_at};
use super::{
    MAX_COMBINING_CHARS_PER_CELL, TerminalEventProxy, clamped_cols, contains_path_token, floor_char_boundary,
    row_ptr_token,
};

/// Maximum grid rows copied under a single terminal lock acquisition (excluding bounded soft-wrap
/// extension so a soft-wrapped logical line is not split across slices).
pub(crate) const OUTPUT_SEARCH_SLICE_ROWS: usize = 256;

/// Maximum extra rows extended upward under one lock acquisition to keep a soft-wrapped logical
/// line intact across slice boundaries.
pub(crate) const MAX_SOFT_WRAP_EXTEND_ROWS: usize = 512;

/// Hard upper bound on grid rows visited per `contains_output_text` request.
pub(crate) const MAX_OUTPUT_SEARCH_ROWS: usize = MAX_SYNC_SCROLLBACK_LINES + MAX_TERMINAL_ROWS as usize;

pub(crate) const MAX_PLAIN_LOGICAL_LINE_BYTES: usize = 64 * 1024;
const PATH_TOKEN_CONTEXT_BYTES: usize = 8;

/// Work counters recorded for one terminal output search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OutputSearchStats {
    pub(crate) rows_visited: usize,
    pub(crate) lock_acquisitions: usize,
}

#[derive(Default)]
pub(super) struct SliceRow {
    /// Row text: trailing blank cells stripped unless `soft_wrapped` is true.
    pub(super) text: String,
    /// Byte length of `text` with trailing blank cells stripped (identical to `append_plain_row`
    /// with `wrapped = false`).
    pub(super) trimmed_len: usize,
    /// Number of trailing blank columns on this row.
    pub(super) free_columns: usize,
    /// Whether the terminal soft-wrapped this row onto the next row (`WRAPLINE`).
    pub(super) soft_wrapped: bool,
}

impl SliceRow {
    pub(super) fn trimmed_text(&self) -> &str {
        &self.text[..self.trimmed_len]
    }
}

/// Context from the row immediately above a slice cut, captured under the same lock as the slice.
#[derive(Clone, Copy, Debug, Default)]
struct AboveSliceContext {
    /// Whether row `copy_start - 1` exists and has `WRAPLINE` set.
    soft_wrapped: bool,
    /// Last visible char of row `copy_start - 1` (with trailing blanks kept, for plain lines).
    last_char: Option<char>,
    /// Last visible char of row `copy_start - 1` with trailing blanks stripped (for wrapped paths).
    trimmed_last_char: Option<char>,
}

/// Context carried from a newer slice to the next older slice when a soft-wrapped logical line
/// crosses a slice cut.
#[derive(Default)]
struct SoftWrapCarry {
    /// Prefix of the newer continuation starting at the cut: at least
    /// `needle.len() + PATH_TOKEN_CONTEXT_BYTES` bytes (on a char boundary), or the full
    /// continuation when shorter.
    tail: String,
    /// Whether `tail` reaches the actual end of the logical line.
    line_complete: bool,
    /// Total bytes of this soft-wrapped logical line already scanned in newer slices.
    bytes_consumed: usize,
    /// `row_ptr_token` of the cut row (`copy_start` of the newer slice), so a concurrent scroll
    /// between lock acquisitions never stitches unrelated rows together.
    anchor_row_ptr: usize,
}

/// Search `term` newest-first in bounded slices, releasing the lock between slices.
///
/// Handles both terminal soft wraps (`WRAPLINE`) and program hard wraps (`2..=MAX_WRAPPED_PATH_ROWS`
/// indented rows) in a single pass per slice, carrying soft-wrap boundary and continuation context
/// across every slice cut so the result matches an unsliced scan (returning `false` at the row cap).
pub(super) fn search_term_for_path(
    term: &FairMutex<Term<TerminalEventProxy>>,
    needle: &str,
) -> (bool, OutputSearchStats) {
    search_term_for_path_with_cap(term, needle, MAX_OUTPUT_SEARCH_ROWS)
}

pub(super) fn search_term_for_path_with_cap(
    term: &FairMutex<Term<TerminalEventProxy>>,
    needle: &str,
    max_rows: usize,
) -> (bool, OutputSearchStats) {
    let Some(first_char) = needle.chars().next() else {
        return (false, OutputSearchStats::default());
    };
    let mut stats = OutputSearchStats::default();
    let mut slice_rows: Vec<SliceRow> = Vec::new();
    let mut logical_scratch = String::new();
    let mut carry: Option<SoftWrapCarry> = None;
    let mut dist_from_bottom = 0usize;
    let mut covered_rows = 0usize;

    while covered_rows < max_rows {
        let remaining = max_rows.saturating_sub(covered_rows);
        let copy = {
            let guard = term.lock();
            stats.lock_acquisitions = stats.lock_acquisitions.saturating_add(1);
            copy_next_slice(guard.grid(), dist_from_bottom, remaining, &mut slice_rows)
        };
        let Some(copy) = copy else {
            break;
        };
        stats.rows_visited = stats.rows_visited.saturating_add(copy.count);
        let (found, next_carry) = slice_contains_path(
            &slice_rows[..copy.count],
            &copy,
            needle,
            first_char,
            carry.as_ref(),
            &mut logical_scratch,
        );
        if found {
            return (true, stats);
        }
        carry = next_carry;
        if copy.reached_top || copy.window_len == 0 {
            break;
        }
        dist_from_bottom = dist_from_bottom.saturating_add(copy.window_len);
        covered_rows = covered_rows.saturating_add(copy.window_len);
    }

    (false, stats)
}

struct SliceCopy {
    count: usize,
    window_len: usize,
    at_grid_bottom: bool,
    reached_top: bool,
    above: AboveSliceContext,
    top_row_ptr: usize,
    window_end_row_ptr: Option<usize>,
}

fn copy_next_slice(
    grid: &Grid<Cell>,
    dist_from_bottom: usize,
    remaining_rows: usize,
    buf: &mut Vec<SliceRow>,
) -> Option<SliceCopy> {
    let cols = clamped_cols(grid);
    if cols == 0 || remaining_rows == 0 {
        return None;
    }
    let hist = grid.history_size().min(MAX_SYNC_SCROLLBACK_LINES);
    let screen = grid.screen_lines().min(MAX_TERMINAL_ROWS as usize);
    let total = hist.saturating_add(screen);
    if dist_from_bottom >= total {
        return None;
    }

    let window_end = total - dist_from_bottom;
    // Include up to `MAX_WRAPPED_PATH_ROWS - 1` newer rows below `window_end` so a hard-wrapped
    // path starting near the bottom of this slice can still match its continuation rows.
    let copy_end = window_end
        .saturating_add(MAX_WRAPPED_PATH_ROWS.saturating_sub(1))
        .min(total);
    let base_slice = OUTPUT_SEARCH_SLICE_ROWS.min(remaining_rows);
    let base_start = window_end.saturating_sub(base_slice);
    let max_extend = MAX_SOFT_WRAP_EXTEND_ROWS.min(remaining_rows.saturating_sub(window_end - base_start));
    let mut copy_start = base_start;
    while copy_start > 0
        && base_start - copy_start < max_extend
        && row_is_soft_wrapped(grid, hist, cols, copy_start - 1)
    {
        copy_start -= 1;
    }

    let count = copy_end.saturating_sub(copy_start);
    let window_len = window_end.saturating_sub(copy_start);
    if window_len == 0 {
        return None;
    }
    if buf.len() < count {
        buf.resize_with(count, SliceRow::default);
    }
    for (idx, offset) in (copy_start..copy_end).enumerate() {
        let row = &grid[grid_line(hist, offset)];
        fill_slice_row(row, cols, &mut buf[idx]);
    }

    let above = if copy_start > 0 && row_is_soft_wrapped(grid, hist, cols, copy_start - 1) {
        let prev_row = &grid[grid_line(hist, copy_start - 1)];
        AboveSliceContext {
            soft_wrapped: true,
            last_char: last_visible_char_of_row(prev_row, cols, true),
            trimmed_last_char: last_visible_char_of_row(prev_row, cols, false),
        }
    } else {
        AboveSliceContext::default()
    };

    let top_row_ptr = row_ptr_token(&grid[grid_line(hist, copy_start)], cols);
    let window_end_row_ptr = (window_end < total).then(|| row_ptr_token(&grid[grid_line(hist, window_end)], cols));

    Some(SliceCopy {
        count,
        window_len,
        at_grid_bottom: window_end == total,
        reached_top: copy_start == 0,
        above,
        top_row_ptr,
        window_end_row_ptr,
    })
}

fn grid_line(hist: usize, offset: usize) -> Line {
    if offset < hist {
        let dist = hist - offset;
        Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))
    } else {
        Line(i32::try_from(offset - hist).unwrap_or(i32::MAX))
    }
}

fn row_is_soft_wrapped(grid: &Grid<Cell>, hist: usize, cols: usize, offset: usize) -> bool {
    grid[grid_line(hist, offset)][Column(cols - 1)]
        .flags
        .contains(F::WRAPLINE)
}

fn used_columns(row: &Row<Cell>, cols: usize) -> usize {
    let mut used = cols;
    while used > 0 {
        let cell = &row[Column(used - 1)];
        if cell.c != ' ' || cell.zerowidth().is_some() {
            break;
        }
        used -= 1;
    }
    used
}

fn last_visible_char_of_row(row: &Row<Cell>, cols: usize, keep_trailing_blanks: bool) -> Option<char> {
    let end = if keep_trailing_blanks {
        cols
    } else {
        used_columns(row, cols)
    };
    for col in (0..end).rev() {
        let cell = &row[Column(col)];
        if cell.flags.intersects(F::WIDE_CHAR_SPACER | F::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        if let Some(extra) = cell.zerowidth()
            && let Some(&ch) = extra
                .iter()
                .take(MAX_COMBINING_CHARS_PER_CELL)
                .rfind(|ch| !ch.is_control())
        {
            return Some(ch);
        }
        let hidden = cell.flags.contains(F::HIDDEN) || cell.c < ' ' || cell.c.is_control();
        return Some(if hidden { ' ' } else { cell.c });
    }
    None
}

fn fill_slice_row(row: &Row<Cell>, cols: usize, out: &mut SliceRow) {
    out.text.clear();
    out.soft_wrapped = row[Column(cols - 1)].flags.contains(F::WRAPLINE);
    let used = used_columns(row, cols);
    out.free_columns = cols - used;
    let end = if out.soft_wrapped { cols } else { used };
    let mut trimmed_len = 0usize;
    for col in 0..end {
        if col == used {
            trimmed_len = out.text.len();
        }
        let cell = &row[Column(col)];
        if cell.flags.intersects(F::WIDE_CHAR_SPACER | F::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let hidden = cell.flags.contains(F::HIDDEN) || cell.c < ' ' || cell.c.is_control();
        out.text.push(if hidden { ' ' } else { cell.c });
        if let Some(extra) = cell.zerowidth() {
            for &ch in extra.iter().take(MAX_COMBINING_CHARS_PER_CELL) {
                if !ch.is_control() {
                    out.text.push(ch);
                }
            }
        }
    }
    if end <= used {
        trimmed_len = out.text.len();
    }
    out.trimmed_len = trimmed_len;
}

/// Single-pass newest-to-oldest match over a copied slice for both plain (including soft-wrapped)
/// and program hard-wrapped paths.
fn slice_contains_path(
    rows: &[SliceRow],
    copy: &SliceCopy,
    needle: &str,
    first_char: char,
    carry_in: Option<&SoftWrapCarry>,
    logical: &mut String,
) -> (bool, Option<SoftWrapCarry>) {
    let mut end_idx = copy.window_len;
    let mut next_carry: Option<SoftWrapCarry> = None;

    while end_idx > 0 {
        let last_idx = end_idx - 1;
        let mut start_idx = last_idx;
        while start_idx > 0 && rows[start_idx - 1].soft_wrapped {
            start_idx -= 1;
        }

        let is_top_run = start_idx == 0;
        let is_bottom_run = last_idx + 1 == copy.window_len;
        let before_run = if is_top_run && copy.above.soft_wrapped {
            copy.above.last_char
        } else {
            None
        };
        let (tail_str, line_complete, inherited_bytes) =
            if !rows[last_idx].soft_wrapped || (is_bottom_run && copy.at_grid_bottom) {
                (None, true, 0)
            } else if is_bottom_run {
                match (carry_in, copy.window_end_row_ptr) {
                    (Some(carry), Some(ptr)) if carry.anchor_row_ptr == ptr => {
                        (Some(carry.tail.as_str()), carry.line_complete, carry.bytes_consumed)
                    }
                    _ => (None, false, 0),
                }
            } else {
                (None, false, 0)
            };

        if plain_logical_line_contains(
            &rows[start_idx..=last_idx],
            needle,
            before_run,
            tail_str,
            line_complete,
            logical,
        ) {
            return (true, None);
        }

        if !rows[last_idx].soft_wrapped
            && last_idx + 1 < rows.len()
            && wrapped_path_candidate_follows(&rows[last_idx], &rows[last_idx + 1])
        {
            let (above_wrapped, above_trimmed) = if last_idx == 0 {
                (copy.above.soft_wrapped, copy.above.trimmed_last_char)
            } else {
                (false, None)
            };
            if wrapped_path_starts_at(rows, last_idx, needle, first_char, above_wrapped, above_trimmed) {
                return (true, None);
            }
        }

        if is_top_run && copy.above.soft_wrapped {
            next_carry = Some(build_carry_tail(
                &rows[..=last_idx],
                tail_str,
                line_complete,
                inherited_bytes,
                copy.top_row_ptr,
                needle.len(),
            ));
        }

        end_idx = start_idx;
    }

    (false, next_carry)
}

fn build_carry_tail(
    run: &[SliceRow],
    older_tail: Option<&str>,
    run_line_complete: bool,
    inherited_bytes: usize,
    anchor_row_ptr: usize,
    needle_len: usize,
) -> SoftWrapCarry {
    let need = needle_len.saturating_add(PATH_TOKEN_CONTEXT_BYTES);
    let mut tail = String::with_capacity(need.min(MAX_PLAIN_LOGICAL_LINE_BYTES));
    let mut truncated = false;
    let mut run_bytes = 0usize;

    for row in run {
        run_bytes = run_bytes.saturating_add(row.text.len());
        if !truncated {
            append_bounded_prefix(&mut tail, &row.text, need, &mut truncated);
        }
    }
    if let Some(prev) = older_tail
        && !truncated
    {
        append_bounded_prefix(&mut tail, prev, need, &mut truncated);
    }

    SoftWrapCarry {
        tail,
        line_complete: !truncated && run_line_complete,
        bytes_consumed: inherited_bytes.saturating_add(run_bytes),
        anchor_row_ptr,
    }
}

fn append_bounded_prefix(out: &mut String, src: &str, need: usize, truncated: &mut bool) {
    let remaining = need.saturating_sub(out.len());
    if src.len() <= remaining {
        out.push_str(src);
        return;
    }
    let take = ceil_char_boundary(src, remaining);
    out.push_str(&src[..take]);
    if take < src.len() {
        *truncated = true;
    }
}

fn ceil_char_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

fn plain_logical_line_contains(
    run: &[SliceRow],
    needle: &str,
    before_logical: Option<char>,
    tail: Option<&str>,
    line_complete: bool,
    logical: &mut String,
) -> bool {
    if let [single] = run
        && tail.is_none()
    {
        return contains_path_token(&single.text, needle, before_logical, line_complete);
    }
    logical.clear();
    let mut before = before_logical;
    for (pos, row) in run.iter().enumerate() {
        logical.push_str(&row.text);
        let is_last = pos + 1 == run.len();
        if is_last {
            if let Some(tail_text) = tail {
                logical.push_str(tail_text);
            }
            return contains_path_token(logical, needle, before, line_complete);
        }
        if logical.len() >= MAX_PLAIN_LOGICAL_LINE_BYTES {
            if contains_path_token(logical, needle, before, false) {
                return true;
            }
            let keep = needle.len().saturating_add(PATH_TOKEN_CONTEXT_BYTES);
            let drain_to = floor_char_boundary(logical, logical.len().saturating_sub(keep));
            if drain_to > 0 {
                before = logical[..drain_to].chars().next_back();
                logical.drain(..drain_to);
            }
        }
    }
    false
}

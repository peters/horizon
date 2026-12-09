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
use super::{MAX_COMBINING_CHARS_PER_CELL, TerminalEventProxy, clamped_cols, contains_path_token, floor_char_boundary};

/// Maximum grid rows copied under a single terminal lock acquisition (excluding bounded soft-wrap
/// extension so a soft-wrapped logical line is not split across slices).
pub(crate) const OUTPUT_SEARCH_SLICE_ROWS: usize = 256;

/// Maximum extra rows extended upward under one lock acquisition to keep a soft-wrapped logical
/// line intact across slice boundaries.
const MAX_SOFT_WRAP_EXTEND_ROWS: usize = 512;

/// Hard upper bound on grid rows visited per `contains_output_text` request.
pub(crate) const MAX_OUTPUT_SEARCH_ROWS: usize = MAX_SYNC_SCROLLBACK_LINES + MAX_TERMINAL_ROWS as usize;

const MAX_PLAIN_LOGICAL_LINE_BYTES: usize = 64 * 1024;
const PATH_TOKEN_CONTEXT_BYTES: usize = 8;

/// Work counters recorded for one terminal output search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OutputSearchStats {
    pub(crate) rows_visited: usize,
    pub(crate) lock_acquisitions: usize,
}

#[derive(Default)]
pub(super) struct SliceRow {
    /// Row text: trailing blanks stripped unless `soft_wrapped` is true.
    pub(super) text: String,
    /// Number of trailing blank columns on this row.
    pub(super) free_columns: usize,
    /// Whether the terminal soft-wrapped this row onto the next row (`WRAPLINE`).
    pub(super) soft_wrapped: bool,
}

/// Search `term` newest-first in bounded slices, releasing the lock between slices.
///
/// Handles both terminal soft wraps (`WRAPLINE`) and program hard wraps (`2..=MAX_WRAPPED_PATH_ROWS`
/// indented rows) in a single pass per slice.
pub(super) fn search_term_for_path(
    term: &FairMutex<Term<TerminalEventProxy>>,
    needle: &str,
) -> (bool, OutputSearchStats) {
    let Some(first_char) = needle.chars().next() else {
        return (false, OutputSearchStats::default());
    };
    let mut stats = OutputSearchStats::default();
    let mut slice_rows: Vec<SliceRow> = Vec::new();
    let mut logical_scratch = String::new();
    let mut dist_from_bottom = 0usize;
    let mut covered_rows = 0usize;

    while covered_rows < MAX_OUTPUT_SEARCH_ROWS {
        let copy = {
            let guard = term.lock();
            stats.lock_acquisitions = stats.lock_acquisitions.saturating_add(1);
            copy_next_slice(guard.grid(), dist_from_bottom, &mut slice_rows)
        };
        let Some(SliceCopy {
            count,
            advanced,
            reached_top,
        }) = copy
        else {
            break;
        };
        stats.rows_visited = stats.rows_visited.saturating_add(count);
        if slice_contains_path(&slice_rows[..count], needle, first_char, &mut logical_scratch) {
            return (true, stats);
        }
        if reached_top || advanced == 0 {
            break;
        }
        dist_from_bottom = dist_from_bottom.saturating_add(advanced);
        covered_rows = covered_rows.saturating_add(advanced);
    }

    (false, stats)
}

struct SliceCopy {
    count: usize,
    advanced: usize,
    reached_top: bool,
}

fn copy_next_slice(grid: &Grid<Cell>, dist_from_bottom: usize, buf: &mut Vec<SliceRow>) -> Option<SliceCopy> {
    let cols = clamped_cols(grid);
    if cols == 0 {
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
    let base_start = window_end.saturating_sub(OUTPUT_SEARCH_SLICE_ROWS);
    let mut copy_start = base_start;
    while copy_start > 0
        && base_start - copy_start < MAX_SOFT_WRAP_EXTEND_ROWS
        && row_is_soft_wrapped(grid, hist, cols, copy_start - 1)
    {
        copy_start -= 1;
    }

    let count = copy_end.saturating_sub(copy_start);
    if buf.len() < count {
        buf.resize_with(count, SliceRow::default);
    }
    for (idx, offset) in (copy_start..copy_end).enumerate() {
        let row = &grid[grid_line(hist, offset)];
        fill_slice_row(row, cols, &mut buf[idx]);
    }

    Some(SliceCopy {
        count,
        advanced: window_end.saturating_sub(copy_start),
        reached_top: copy_start == 0,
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

fn fill_slice_row(row: &Row<Cell>, cols: usize, out: &mut SliceRow) {
    out.text.clear();
    out.soft_wrapped = row[Column(cols - 1)].flags.contains(F::WRAPLINE);
    let mut used = cols;
    while used > 0 {
        let cell = &row[Column(used - 1)];
        if cell.c != ' ' || cell.zerowidth().is_some() {
            break;
        }
        used -= 1;
    }
    out.free_columns = cols - used;
    let end = if out.soft_wrapped { cols } else { used };
    for col in 0..end {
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
}

/// Single-pass newest-to-oldest match over a copied slice for both plain (including soft-wrapped)
/// and program hard-wrapped paths.
fn slice_contains_path(rows: &[SliceRow], needle: &str, first_char: char, logical: &mut String) -> bool {
    let mut end_idx = rows.len();
    while end_idx > 0 {
        let last_idx = end_idx - 1;
        let mut start_idx = last_idx;
        while start_idx > 0 && rows[start_idx - 1].soft_wrapped {
            start_idx -= 1;
        }

        if plain_logical_line_contains(&rows[start_idx..=last_idx], needle, logical) {
            return true;
        }

        if !rows[last_idx].soft_wrapped
            && last_idx + 1 < rows.len()
            && wrapped_path_candidate_follows(&rows[last_idx], &rows[last_idx + 1])
            && wrapped_path_starts_at(rows, last_idx, needle, first_char)
        {
            return true;
        }

        end_idx = start_idx;
    }
    false
}

fn plain_logical_line_contains(run: &[SliceRow], needle: &str, logical: &mut String) -> bool {
    if let [single] = run {
        return contains_path_token(&single.text, needle, None, !single.soft_wrapped);
    }
    logical.clear();
    let mut before_logical: Option<char> = None;
    for (pos, row) in run.iter().enumerate() {
        logical.push_str(&row.text);
        let is_last = pos + 1 == run.len();
        if is_last || !row.soft_wrapped {
            if contains_path_token(logical, needle, before_logical, !row.soft_wrapped) {
                return true;
            }
            logical.clear();
            before_logical = None;
        } else if logical.len() >= MAX_PLAIN_LOGICAL_LINE_BYTES {
            if contains_path_token(logical, needle, before_logical, false) {
                return true;
            }
            let keep = needle.len().saturating_add(PATH_TOKEN_CONTEXT_BYTES);
            let drain_to = floor_char_boundary(logical, logical.len().saturating_sub(keep));
            if drain_to > 0 {
                before_logical = logical[..drain_to].chars().next_back();
                logical.drain(..drain_to);
            }
        }
    }
    false
}

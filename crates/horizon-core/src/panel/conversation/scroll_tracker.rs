//! Stable absolute logical-line tracking and incremental scrollback row caching
//! for conversation extraction.

use std::collections::VecDeque;
use std::sync::Arc;

use alacritty_terminal::grid::{Dimensions as _, Grid, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags as CellFlags, Hyperlink};

use super::extract::{
    CONVERSATION_MAX_CELLS_PER_LINE, CONVERSATION_MAX_COMBINING_SCALARS, CONVERSATION_MAX_LINKS_PER_SNAPSHOT,
    CONVERSATION_PARSE_WINDOW, SnapshotRun, copy_row_runs, row_is_wrapped, trimmed_row_end,
};
use crate::terminal::row_ptr_token;

/// Upper bound on cached history grid rows so a narrow terminal with deeply
/// wrapped lines cannot grow the cache without bound.
const CONVERSATION_MAX_CACHED_HISTORY_ROWS: usize = CONVERSATION_PARSE_WINDOW * 16;

/// Number of consecutive logical lines folded into each reflow anchor hash.
const ANCHOR_WINDOW_LINES: usize = 4;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

/// Immutable cached representation of one scrollback row so steady-state
/// snapshots only copy newly scrolled rows and the live screen under the lock.
#[derive(Clone, Debug)]
pub(super) struct CachedRow {
    pub(super) text: String,
    pub(super) runs: Vec<SnapshotRun>,
    pub(super) links: Vec<Hyperlink>,
    pub(super) wrapped: bool,
}

impl CachedRow {
    fn from_grid_row(row: &Row<Cell>, cols: usize, grid_cols: usize) -> Self {
        let wrapped = row_is_wrapped(row, grid_cols);
        let end = if wrapped { cols } else { trimmed_row_end(row, cols) };
        if end == 0 {
            return Self {
                text: String::new(),
                runs: Vec::new(),
                links: Vec::new(),
                wrapped,
            };
        }
        let mut text = String::with_capacity(end);
        let mut runs = Vec::with_capacity(4);
        let mut links = Vec::new();
        copy_row_runs(
            row,
            end,
            &mut text,
            &mut runs,
            &mut links,
            CONVERSATION_MAX_LINKS_PER_SNAPSHOT,
        );
        Self {
            text,
            runs,
            links,
            wrapped,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct LogicalAnchor {
    line_no: u64,
    hash: u64,
    len: usize,
}

/// Tracks stable absolute **logical** line numbers across scrollback growth,
/// history eviction (including partial eviction of a wrapped line), clear
/// screen, reset, alternate screen transitions, and row or column resizes.
///
/// A logical line is a maximal sequence of grid rows connected by
/// `CellFlags::WRAPLINE` on the last cell of each continuing row.
///
/// ## Absolute logical `base_line` rules
///
/// 1. **Initial state:** `base_logical_line_no = 0`, `dropped_prefix_rows = 0`.
///    The grid's oldest row starts logical line `0`.
/// 2. **Alternate screen (`TermMode::ALT_SCREEN`):** primary-screen tracking is
///    paused untouched. Leaving alternate screen resumes the primary grid with
///    its original logical line numbers, wrap map, and anchors intact.
/// 3. **Normal scrollback growth and ring-buffer eviction:** the newest
///    previous scrollback row (`Line(-1)`) is located by `(row_ptr_token, hash)`
///    at `Line(-dist)` (`1..=hist`), giving exact `scrolled = dist - 1`.
///    Newly scrolled rows' `WRAPLINE` flags are appended to `history_wrapped`.
///    When `evicted = prev_hist + scrolled - hist > 0` rows drop from the top
///    of history:
///    - Evicting a row already inside `dropped_prefix_rows` decrements
///      `dropped_prefix_rows` without changing `base_logical_line_no`.
///    - Evicting the first row of a complete logical line increments
///      `base_logical_line_no` by `1`. If that evicted row carried `WRAPLINE`,
///      the remaining continuation rows of that partly evicted logical line at
///      the top of history are added to `dropped_prefix_rows` and skipped, so
///      a logical line always starts at the first row that is not a
///      continuation.
/// 4. **Column resize (`grid_cols != prev_cols`):** `alacritty_terminal`
///    reflows wrapped rows, changing grid row counts while preserving each
///    complete logical line's text. Saved multi-line logical-content anchors
///    (`oldest_anchor`, `first_nonempty_anchor`, `newest_hist_anchor`) are
///    matched against the reflowed logical lines to keep `base_logical_line_no`
///    stable in both widening and narrowing directions, including when a
///    narrowing resize evicts old history or cuts the oldest wrapped line in
///    half. If no anchor matches (for example a simultaneous reset or burst
///    larger than scrollback), `base_logical_line_no` advances monotonically
///    past `max_logical_line_no`.
/// 5. **Row-only resize (`grid_cols == prev_cols && rows != prev_rows`):**
///    growing the viewport pulls lines from the bottom of scrollback back onto
///    the screen (`hist + rows == prev_hist + prev_rows`), keeping
///    `base_logical_line_no` unchanged. Shrinking rows pushes top screen lines
///    into scrollback, tracked normally via the row anchor.
/// 6. **Clear screen (`CSI 2 J` without `CSI 3 J`):** viewport clears while
///    scrollback and its anchor remain intact; `base_logical_line_no` stays
///    valid.
/// 7. **Clear scrollback (`CSI 3 J`) or terminal reset (`RIS` / `ESC c`):**
///    `hist < prev_history_size` without a matching row growth.
///    `base_logical_line_no` advances monotonically past `max_logical_line_no`
///    and re-anchors.
/// 8. **Extracted window `base_line`:** after trimming trailing blank screen
///    rows, for `total_logical` complete logical lines in the grid, extracting
///    the last `CONVERSATION_PARSE_WINDOW` logical lines skips
///    `skip = total_logical.saturating_sub(CONVERSATION_PARSE_WINDOW)` logical
///    lines, so `base_line = base_logical_line_no + skip`.
#[derive(Clone, Debug, Default)]
pub struct ConversationScrollTracker {
    initialized: bool,
    base_logical_line_no: u64,
    max_logical_line_no: u64,
    prev_rows: usize,
    prev_cols: usize,
    prev_history_size: usize,
    row_anchor: Option<(usize, u64)>,
    history_wrapped: VecDeque<bool>,
    dropped_prefix_rows: usize,
    dropping_partial_into_screen: bool,
    oldest_anchor: Option<LogicalAnchor>,
    first_nonempty_anchor: Option<LogicalAnchor>,
    newest_hist_anchor: Option<LogicalAnchor>,
    /// Cached trailing scrollback rows (newest at back). Cleared on column
    /// resize, reset, or anchor eviction.
    cached_history: VecDeque<Arc<CachedRow>>,
}

#[derive(Clone, Copy)]
pub(super) enum ScrollUpdate {
    Reset,
    PulledToScreen(usize),
    Scrolled(usize),
}

impl ConversationScrollTracker {
    /// Reset tracker state (for example when a panel restarts with a fresh terminal).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) const fn base_logical_line_no(&self) -> u64 {
        self.base_logical_line_no
    }

    pub(super) const fn dropped_prefix_rows(&self) -> usize {
        self.dropped_prefix_rows
    }

    pub(super) const fn dropping_partial_into_screen(&self) -> bool {
        self.dropping_partial_into_screen
    }

    pub(super) fn history_wrapped(&self) -> &VecDeque<bool> {
        &self.history_wrapped
    }

    pub(super) fn observe_max_logical_line(&mut self, end_exclusive: u64) {
        if end_exclusive > self.max_logical_line_no {
            self.max_logical_line_no = end_exclusive;
        }
    }

    /// Update tracked logical-line coordinates from `grid` and return the
    /// scroll cache update action.
    pub(super) fn update(&mut self, grid: &Grid<Cell>, alt_screen: bool) -> ScrollUpdate {
        if alt_screen {
            return ScrollUpdate::Scrolled(0);
        }
        let rows = grid.screen_lines();
        let grid_cols = grid.columns();
        let cols = grid_cols.min(CONVERSATION_MAX_CELLS_PER_LINE);
        let hist = grid.history_size();

        if !self.initialized {
            self.initialized = true;
            self.base_logical_line_no = 0;
            self.max_logical_line_no = 0;
            self.prev_rows = rows;
            self.prev_cols = grid_cols;
            self.prev_history_size = hist;
            self.dropped_prefix_rows = 0;
            self.dropping_partial_into_screen = false;
            self.rebuild_history_wrapped(grid, hist, grid_cols);
            self.row_anchor = newest_history_anchor(grid, cols, grid_cols);
            self.cached_history.clear();
            self.refresh_logical_anchors(grid, cols, grid_cols, hist, rows);
            return ScrollUpdate::Reset;
        }

        if grid_cols != self.prev_cols {
            self.reanchor_after_column_resize(grid, rows, cols, grid_cols, hist);
            return ScrollUpdate::Reset;
        }

        if hist < self.prev_history_size {
            let pulled = self.prev_history_size - hist;
            let pulled_to_screen = rows > self.prev_rows
                && hist.saturating_add(rows) == self.prev_history_size.saturating_add(self.prev_rows);
            if pulled_to_screen {
                for _ in 0..pulled {
                    let _ = self.history_wrapped.pop_back();
                }
                if self.dropped_prefix_rows > self.history_wrapped.len() {
                    self.dropped_prefix_rows = self.history_wrapped.len();
                    self.dropping_partial_into_screen = true;
                }
                self.prev_rows = rows;
                self.prev_history_size = hist;
                self.row_anchor = newest_history_anchor(grid, cols, grid_cols);
                self.refresh_logical_anchors(grid, cols, grid_cols, hist, rows);
                return ScrollUpdate::PulledToScreen(pulled);
            }
            // Scrollback cleared (CSI 3 J) or terminal reset (ESC c).
            self.advance_monotonic(rows, cols, grid_cols, hist, grid);
            return ScrollUpdate::Reset;
        }

        let mut scrolled_rows = 0usize;
        let mut evicted_rows = 0usize;
        if hist > 0 {
            let scrolled = match self.row_anchor {
                None => Some(hist),
                Some((ptr_tok, hash)) => find_anchor_distance(grid, hist, cols, grid_cols, ptr_tok, hash),
            };
            if let Some(delta) = scrolled {
                let step = delta.max(hist.saturating_sub(self.prev_history_size));
                scrolled_rows = step;
                if step > 0 {
                    // Append the newly scrolled history rows first so any partial
                    // prefix extending into screen resolves before eviction.
                    for dist in (1..=step).rev() {
                        let row = &grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))];
                        let wrapped = row_is_wrapped(row, grid_cols);
                        self.history_wrapped.push_back(wrapped);
                        if self.dropping_partial_into_screen {
                            self.dropped_prefix_rows += 1;
                            if !wrapped {
                                self.dropping_partial_into_screen = false;
                            }
                        }
                    }
                    evicted_rows = self.history_wrapped.len().saturating_sub(hist);
                    if evicted_rows > 0 {
                        self.evict_oldest_history_rows(evicted_rows);
                    }
                }
                if delta != 0 || self.row_anchor.is_none() {
                    self.row_anchor = newest_history_anchor(grid, cols, grid_cols);
                }
            } else {
                // Anchor was evicted by a burst exceeding scrollback capacity.
                self.advance_monotonic(rows, cols, grid_cols, hist, grid);
                return ScrollUpdate::Reset;
            }
        }

        self.prev_rows = rows;
        self.prev_history_size = hist;
        if evicted_rows > 0 || scrolled_rows > 0 || self.oldest_anchor.is_none() {
            self.refresh_logical_anchors(grid, cols, grid_cols, hist, rows);
        }
        ScrollUpdate::Scrolled(scrolled_rows)
    }

    fn evict_oldest_history_rows(&mut self, evicted: usize) {
        for _ in 0..evicted {
            let Some(wrapped) = self.history_wrapped.pop_front() else {
                break;
            };
            if self.dropped_prefix_rows > 0 {
                self.dropped_prefix_rows -= 1;
                continue;
            }
            self.base_logical_line_no = self.base_logical_line_no.saturating_add(1);
            if wrapped {
                let mut prefix = 0usize;
                let mut found_end = false;
                while prefix < self.history_wrapped.len() {
                    let row_wraps = self.history_wrapped[prefix];
                    prefix += 1;
                    if !row_wraps {
                        found_end = true;
                        break;
                    }
                }
                self.dropped_prefix_rows = prefix;
                self.dropping_partial_into_screen = !found_end;
            }
        }
    }

    fn reanchor_after_column_resize(
        &mut self,
        grid: &Grid<Cell>,
        rows: usize,
        cols: usize,
        grid_cols: usize,
        hist: usize,
    ) {
        let total_rows = effective_total_rows(grid, cols, hist, rows);
        let reflowed = scan_logical_line_hashes(grid, cols, grid_cols, hist, total_rows);
        let prev_base = self.base_logical_line_no;
        let had_dropped_prefix = self.dropped_prefix_rows > 0;

        let matched = self.match_reflowed_anchors(&reflowed, prev_base, had_dropped_prefix, hist);
        if let Some((new_base, new_dropped, new_dropping_screen)) = matched {
            self.base_logical_line_no = new_base;
            self.dropped_prefix_rows = new_dropped;
            self.dropping_partial_into_screen = new_dropping_screen;
            self.prev_rows = rows;
            self.prev_cols = grid_cols;
            self.prev_history_size = hist;
            self.rebuild_history_wrapped(grid, hist, grid_cols);
            self.row_anchor = newest_history_anchor(grid, cols, grid_cols);
            self.cached_history.clear();
            self.refresh_logical_anchors(grid, cols, grid_cols, hist, rows);
        } else {
            self.advance_monotonic(rows, cols, grid_cols, hist, grid);
        }
    }

    fn match_reflowed_anchors(
        &self,
        reflowed: &[ReflowedLine],
        prev_base: u64,
        had_dropped_prefix: bool,
        hist: usize,
    ) -> Option<(u64, usize, bool)> {
        // Empty / all-blank grid before and after resize keeps base unchanged.
        if self.oldest_anchor.is_none() && self.first_nonempty_anchor.is_none() {
            return Some((prev_base, 0, false));
        }

        // Fast path: no eviction at top of history (with or without prior partial prefix).
        let expected_start = usize::from(had_dropped_prefix);
        if let Some(oldest) = self.oldest_anchor
            && window_matches(reflowed, expected_start, oldest)
        {
            let nonempty_ok = self.first_nonempty_anchor.is_none_or(|anc| {
                usize::try_from(anc.line_no.saturating_sub(prev_base))
                    .ok()
                    .and_then(|off| expected_start.checked_add(off))
                    .is_some_and(|idx| window_matches(reflowed, idx, anc))
            });
            if nonempty_ok {
                let (dropped, into_screen) = if had_dropped_prefix {
                    partial_prefix_counts(reflowed.first(), hist)
                } else {
                    (0, false)
                };
                return Some((prev_base, dropped, into_screen));
            }
        }

        // Eviction during shrink resize: locate a surviving anchor in the reflowed grid.
        for anchor in [self.newest_hist_anchor, self.first_nonempty_anchor, self.oldest_anchor]
            .into_iter()
            .flatten()
        {
            if let Some(found_idx) = find_window_match(reflowed, anchor, prev_base)
                && let Some(cand_base) = anchor.line_no.checked_sub(found_idx as u64)
                && cand_base >= prev_base
            {
                // If cand_base == prev_base but oldest_anchor did not match at row 0,
                // row 0..end is a partially evicted tail of prev_base: drop it.
                if cand_base == prev_base && found_idx > 0 && !had_dropped_prefix {
                    let (dropped, into_screen) = partial_prefix_counts(reflowed.first(), hist);
                    return Some((prev_base.saturating_add(1), dropped, into_screen));
                }
                return Some((cand_base, 0, false));
            }
        }

        None
    }

    fn advance_monotonic(&mut self, rows: usize, cols: usize, grid_cols: usize, hist: usize, grid: &Grid<Cell>) {
        let next_base = self
            .max_logical_line_no
            .max(self.base_logical_line_no.saturating_add(1));
        self.base_logical_line_no = next_base;
        self.max_logical_line_no = next_base;
        self.prev_rows = rows;
        self.prev_cols = grid_cols;
        self.prev_history_size = hist;
        self.dropped_prefix_rows = 0;
        self.dropping_partial_into_screen = false;
        self.rebuild_history_wrapped(grid, hist, grid_cols);
        self.row_anchor = newest_history_anchor(grid, cols, grid_cols);
        self.cached_history.clear();
        self.refresh_logical_anchors(grid, cols, grid_cols, hist, rows);
    }

    fn rebuild_history_wrapped(&mut self, grid: &Grid<Cell>, hist: usize, grid_cols: usize) {
        self.history_wrapped.clear();
        self.history_wrapped.reserve(hist);
        for dist in (1..=hist).rev() {
            let row = &grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))];
            self.history_wrapped.push_back(row_is_wrapped(row, grid_cols));
        }
    }

    fn refresh_logical_anchors(&mut self, grid: &Grid<Cell>, cols: usize, grid_cols: usize, hist: usize, rows: usize) {
        let total_rows = effective_total_rows(grid, cols, hist, rows);
        if cols == 0 || total_rows == 0 {
            self.oldest_anchor = None;
            self.first_nonempty_anchor = None;
            self.newest_hist_anchor = None;
            return;
        }
        let start_row = if self.dropping_partial_into_screen {
            first_row_after_partial(grid, grid_cols, hist, total_rows)
        } else {
            self.dropped_prefix_rows.min(total_rows)
        };
        if start_row >= total_rows {
            self.oldest_anchor = None;
            self.first_nonempty_anchor = None;
            self.newest_hist_anchor = None;
            return;
        }

        // Capture oldest_anchor starting at start_row (up to ANCHOR_WINDOW_LINES).
        let (oldest_lines, _) = scan_first_n_logical_lines(grid, cols, grid_cols, hist, start_row, total_rows, 64);
        self.oldest_anchor = build_window_anchor(&oldest_lines, 0, self.base_logical_line_no);

        // Capture first_nonempty_anchor within the leading scan.
        self.first_nonempty_anchor = oldest_lines
            .iter()
            .position(|l| l.non_empty)
            .and_then(|idx| build_window_anchor(&oldest_lines, idx, self.base_logical_line_no + idx as u64));

        // Capture newest_hist_anchor near the end of history when history is present.
        self.newest_hist_anchor = self.build_newest_history_anchor(grid, cols, grid_cols, hist, total_rows);
    }

    fn build_newest_history_anchor(
        &self,
        grid: &Grid<Cell>,
        cols: usize,
        grid_cols: usize,
        hist: usize,
        total_rows: usize,
    ) -> Option<LogicalAnchor> {
        if hist == 0 || self.dropping_partial_into_screen || self.dropped_prefix_rows >= hist {
            return None;
        }
        // Count logical lines starting in [dropped_prefix_rows..hist] and find the
        // start of the last ANCHOR_WINDOW_LINES logical lines in history.
        let valid_start = self.dropped_prefix_rows;
        let mut ring = [0usize; ANCHOR_WINDOW_LINES];
        let mut total_hist_lines = 0usize;
        for r in valid_start..hist {
            if r == valid_start || !self.history_wrapped[r - 1] {
                ring[total_hist_lines % ANCHOR_WINDOW_LINES] = r;
                total_hist_lines += 1;
            }
        }
        if total_hist_lines == 0 {
            return None;
        }
        let anchor_idx = total_hist_lines.saturating_sub(ANCHOR_WINDOW_LINES);
        let anchor_row = ring[anchor_idx % ANCHOR_WINDOW_LINES];
        let (tail_lines, _) =
            scan_first_n_logical_lines(grid, cols, grid_cols, hist, anchor_row, total_rows, ANCHOR_WINDOW_LINES);
        build_window_anchor(&tail_lines, 0, self.base_logical_line_no + anchor_idx as u64)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn sync_history_cache(
        &mut self,
        grid: &Grid<Cell>,
        cols: usize,
        grid_cols: usize,
        hist: usize,
        needed_from_bottom: usize,
        update: ScrollUpdate,
    ) {
        let max_cache = hist.min(CONVERSATION_MAX_CACHED_HISTORY_ROWS);
        let cap = needed_from_bottom.min(max_cache);
        if cap == 0 || cols == 0 {
            self.cached_history.clear();
            return;
        }
        match update {
            ScrollUpdate::Reset => {
                self.cached_history.clear();
            }
            ScrollUpdate::PulledToScreen(pulled) => {
                for _ in 0..pulled {
                    if self.cached_history.pop_back().is_none() {
                        break;
                    }
                }
            }
            ScrollUpdate::Scrolled(step) => {
                if step >= cap {
                    self.cached_history.clear();
                } else if step > 0 {
                    for dist in (1..=step).rev() {
                        let row = &grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))];
                        self.cached_history
                            .push_back(Arc::new(CachedRow::from_grid_row(row, cols, grid_cols)));
                    }
                    while self.cached_history.len() > max_cache {
                        self.cached_history.pop_front();
                    }
                }
            }
        }

        let have = self.cached_history.len();
        if have < cap {
            let missing = cap - have;
            for offset in 0..missing {
                let dist = have + offset + 1;
                if dist > hist {
                    break;
                }
                let row = &grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))];
                self.cached_history
                    .push_front(Arc::new(CachedRow::from_grid_row(row, cols, grid_cols)));
            }
        }
        while self.cached_history.len() > max_cache {
            self.cached_history.pop_front();
        }
    }

    /// Return cached history rows covering `[start_idx..end_idx]` in `0..hist`,
    /// copying directly from `grid` if `start_idx` lies beyond the cache bound.
    pub(super) fn history_rows_range(
        &self,
        grid: &Grid<Cell>,
        cols: usize,
        grid_cols: usize,
        hist: usize,
        start_idx: usize,
        end_idx: usize,
    ) -> Vec<Arc<CachedRow>> {
        if start_idx >= end_idx || end_idx > hist {
            return Vec::new();
        }
        let cache_len = self.cached_history.len();
        let cache_start_idx = hist.saturating_sub(cache_len);
        let mut out = Vec::with_capacity(end_idx - start_idx);
        for idx in start_idx..end_idx {
            if idx >= cache_start_idx {
                let offset = idx - cache_start_idx;
                if let Some(cached) = self.cached_history.get(offset) {
                    out.push(Arc::clone(cached));
                    continue;
                }
            }
            let dist = hist - idx;
            let row = &grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))];
            out.push(Arc::new(CachedRow::from_grid_row(row, cols, grid_cols)));
        }
        out
    }
}

#[derive(Clone, Copy, Debug)]
struct ReflowedLine {
    end_row: usize,
    hash: u64,
    non_empty: bool,
}

fn effective_total_rows(grid: &Grid<Cell>, cols: usize, hist: usize, rows: usize) -> usize {
    let mut eff_screen = rows;
    while eff_screen > 0 {
        let row = &grid[Line(i32::try_from(eff_screen - 1).unwrap_or(i32::MAX))];
        if trimmed_row_end(row, cols) > 0 {
            break;
        }
        eff_screen -= 1;
    }
    hist.saturating_add(eff_screen)
}

fn grid_row_at(grid: &Grid<Cell>, hist: usize, row_idx: usize) -> &Row<Cell> {
    if row_idx < hist {
        let dist = hist - row_idx;
        &grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))]
    } else {
        let screen_row = row_idx - hist;
        &grid[Line(i32::try_from(screen_row).unwrap_or(i32::MAX))]
    }
}

fn first_row_after_partial(grid: &Grid<Cell>, grid_cols: usize, hist: usize, total_rows: usize) -> usize {
    let mut r = hist;
    while r < total_rows {
        let wrapped = row_is_wrapped(grid_row_at(grid, hist, r), grid_cols);
        r += 1;
        if !wrapped {
            break;
        }
    }
    r
}

fn partial_prefix_counts(first_line: Option<&ReflowedLine>, hist: usize) -> (usize, bool) {
    let Some(first) = first_line else {
        return (0, false);
    };
    if first.end_row <= hist {
        (first.end_row, false)
    } else {
        (hist, true)
    }
}

fn scan_logical_line_hashes(
    grid: &Grid<Cell>,
    cols: usize,
    grid_cols: usize,
    hist: usize,
    total_rows: usize,
) -> Vec<ReflowedLine> {
    let (lines, _) = scan_first_n_logical_lines(grid, cols, grid_cols, hist, 0, total_rows, usize::MAX);
    lines
}

fn scan_first_n_logical_lines(
    grid: &Grid<Cell>,
    cols: usize,
    grid_cols: usize,
    hist: usize,
    start_row: usize,
    total_rows: usize,
    limit: usize,
) -> (Vec<ReflowedLine>, usize) {
    let mut out = Vec::new();
    let mut r = start_row;
    while r < total_rows && out.len() < limit {
        let mut hash = FNV_OFFSET;
        let mut cells = 0usize;
        let mut non_empty = false;
        while r < total_rows {
            let row = grid_row_at(grid, hist, r);
            let wrapped = row_is_wrapped(row, grid_cols);
            let end = if wrapped && r + 1 < total_rows {
                cols
            } else {
                trimmed_row_end(row, cols)
            };
            if cells < CONVERSATION_MAX_CELLS_PER_LINE {
                for col in 0..end {
                    let cell = &row[Column(col)];
                    let flags = cell.flags;
                    if flags.intersects(CellFlags::WIDE_CHAR_SPACER | CellFlags::LEADING_WIDE_CHAR_SPACER) {
                        continue;
                    }
                    if cells >= CONVERSATION_MAX_CELLS_PER_LINE {
                        break;
                    }
                    cells += 1;
                    let code = u32::from(cell.c);
                    let is_printable_ascii = (0x20..0x7f).contains(&code);
                    let hidden = flags.contains(CellFlags::HIDDEN)
                        || (!is_printable_ascii && (code < 0x20 || cell.c.is_control()));
                    let ch = if hidden { ' ' } else { cell.c };
                    if ch != ' ' {
                        non_empty = true;
                    }
                    hash ^= u64::from(u32::from(ch));
                    hash = hash.wrapping_mul(FNV_PRIME);
                    if let Some(extra) = cell.zerowidth() {
                        for &comb in extra.iter().take(CONVERSATION_MAX_COMBINING_SCALARS) {
                            if !comb.is_control() {
                                non_empty = true;
                                hash ^= u64::from(u32::from(comb));
                                hash = hash.wrapping_mul(FNV_PRIME);
                            }
                        }
                    }
                }
            }
            r += 1;
            if !wrapped {
                break;
            }
        }
        hash ^= cells as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
        out.push(ReflowedLine {
            end_row: r,
            hash,
            non_empty,
        });
    }
    (out, r)
}

fn combine_window_hash(lines: &[ReflowedLine], start: usize, len: usize) -> Option<u64> {
    let slice = lines.get(start..start.checked_add(len)?)?;
    let mut hash = FNV_OFFSET ^ (len as u64);
    for line in slice {
        hash ^= line.hash;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    Some(hash)
}

fn build_window_anchor(lines: &[ReflowedLine], start: usize, line_no: u64) -> Option<LogicalAnchor> {
    let avail = lines.len().saturating_sub(start);
    let len = avail.min(ANCHOR_WINDOW_LINES);
    if len == 0 {
        return None;
    }
    let hash = combine_window_hash(lines, start, len)?;
    Some(LogicalAnchor { line_no, hash, len })
}

fn window_matches(lines: &[ReflowedLine], start: usize, anchor: LogicalAnchor) -> bool {
    combine_window_hash(lines, start, anchor.len) == Some(anchor.hash)
}

fn find_window_match(lines: &[ReflowedLine], anchor: LogicalAnchor, prev_base: u64) -> Option<usize> {
    if lines.len() < anchor.len {
        return None;
    }
    let expected = usize::try_from(anchor.line_no.saturating_sub(prev_base)).ok();
    if let Some(exp) = expected
        && exp + anchor.len <= lines.len()
        && window_matches(lines, exp, anchor)
    {
        return Some(exp);
    }
    // Search for the match closest to `expected` (or first match).
    let max_start = lines.len() - anchor.len;
    let mut best: Option<(usize, usize)> = None;
    for idx in 0..=max_start {
        if window_matches(lines, idx, anchor) {
            let dist = expected.map_or(idx, |exp| idx.abs_diff(exp));
            if best.is_none_or(|(_, best_dist)| dist < best_dist) {
                best = Some((idx, dist));
            }
        }
    }
    best.map(|(idx, _)| idx)
}

fn newest_history_anchor(grid: &Grid<Cell>, cols: usize, grid_cols: usize) -> Option<(usize, u64)> {
    (grid.history_size() > 0 && cols > 0).then(|| {
        let row = &grid[Line(-1)];
        (row_ptr_token(row, cols), row_content_hash(row, cols, grid_cols))
    })
}

fn find_anchor_distance(
    grid: &Grid<Cell>,
    hist: usize,
    cols: usize,
    grid_cols: usize,
    ptr_tok: usize,
    prev_hash: u64,
) -> Option<usize> {
    if cols == 0 {
        return None;
    }
    for dist in 1..=hist {
        let row = &grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))];
        if row_ptr_token(row, cols) == ptr_tok && row_content_hash(row, cols, grid_cols) == prev_hash {
            return Some(dist - 1);
        }
    }
    None
}

/// Fast non-allocating FNV-1a 64-bit fingerprint of a terminal row's characters
/// and flags for scrollback anchor verification.
fn row_content_hash(row: &Row<Cell>, cols: usize, grid_cols: usize) -> u64 {
    let wrapped = row_is_wrapped(row, grid_cols);
    let end = if wrapped { cols } else { trimmed_row_end(row, cols) };
    let mut hash = FNV_OFFSET ^ (end as u64) ^ (u64::from(wrapped) << 63);
    for col in 0..end {
        let cell = &row[Column(col)];
        hash ^= u64::from(u32::from(cell.c));
        hash = hash.wrapping_mul(FNV_PRIME);
        hash ^= u64::from(cell.flags.bits());
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

//! Bounded absolute logical-line tracking, incremental scrollback row caching,
//! and off-lock column-resize anchor matching for conversation extraction.

mod held;
mod retained;

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use alacritty_terminal::grid::Row;
use alacritty_terminal::index::Column;
use alacritty_terminal::term::cell::{Cell, Hyperlink};
use horizon_conversation::reader::TerminalLine;

use super::anchors::{
    ANCHOR_NONEMPTY_SCAN_LIMIT, FNV_OFFSET, FNV_PRIME, LazyLineHashes, LogicalAnchor, LogicalRange,
    build_logical_ranges, build_newest_anchor, build_newest_hist_anchor, build_window_anchor,
    find_anchor_fast_from_end, find_anchor_in_window_newest_first,
};
use super::extract::{CONVERSATION_MAX_SNAPSHOT_ROWS, CONVERSATION_PARSE_WINDOW, GridSnapshot, SnapshotRun};
use super::grid_copy::{CopyMode, FullWindowReason, RawGridCopy, row_is_wrapped, trimmed_row_end};
use super::sent_cards::TrackedPictures;

/// Immutable cached representation of one scrollback or screen row so
/// steady-state snapshots only copy newly scrolled rows and the live screen
/// under the lock.
#[derive(Clone, Debug)]
pub(super) struct CachedRow {
    pub(super) text: String,
    pub(super) runs: Vec<SnapshotRun>,
    pub(super) links: Vec<Hyperlink>,
    pub(super) wrapped: bool,
    /// Lazily converted [`TerminalLine`] populated on the background worker
    /// thread for standalone (non-wrapped, link-free) history rows so steady-state
    /// snapshots avoid re-encoding unchanged scrollback rows on every tick.
    pub(super) cached_line: OnceLock<TerminalLine>,
}

impl CachedRow {
    fn is_blank(&self) -> bool {
        self.text.is_empty() || self.text.bytes().all(|b| b == b' ')
    }
}

/// Transition classification of the most recent [`ConversationScrollTracker`]
/// snapshot update.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrackerTransition {
    /// Alternate screen buffer is active; loaded older pages stay untouched
    /// and no new paging runs.
    AlternateScreen,
    /// Initial snapshot, steady-state streaming, scrollback cap eviction at
    /// constant column width, or row-only resize. Loaded older pages remain
    /// valid.
    #[default]
    Continuous,
    /// Column width changed (reflow) or bounded reanchor ran. Loaded older
    /// pages must be dropped and `history_generation` bumped.
    /// `coordinates_preserved` is `true` when anchor matching kept `BlockId`s
    /// in the same coordinate space, or `false` when anchors missed and
    /// `BlockId`s restarted monotonically.
    Reflow { coordinates_preserved: bool },
    /// Scrollback was cleared (`CSI 3 J`), reset (`ESC c`), or burst-evicted
    /// past the lock budget. Loaded older pages must be dropped and
    /// `BlockId`s restarted monotonically (`coordinates_preserved == false`).
    MonotonicRestart,
}

/// Tracks stable absolute **logical** line numbers across scrollback growth,
/// history eviction (including partial eviction of a wrapped line), clear
/// screen, reset, alternate screen transitions, and row or column resizes.
///
/// Every operation under the terminal lock is bounded by
/// [`super::extract::conversation_lock_row_budget`] rows; anchor hashing,
/// reflow matching, and cache maintenance all run after the lock is released
/// and are bounded by [`CONVERSATION_PARSE_WINDOW`] logical lines.
///
/// # Transition table
///
/// Every resize and history event handled by `copy_bounded_grid_from_term` and
/// `finish_snapshot` obeys the table below. "Stable" means `base_line`, every
/// unchanged logical line's absolute ID, and every unchanged block ID stay
/// identical. "Restart" means `base_line` advances monotonically past
/// `max_logical_line_no` so old and new block IDs never collide.
///
/// | Event | Terminal grid (`alacritty_terminal`) behavior | Tracker path and conclusion |
/// |---|---|---|
/// | Rows grow, more history than growth (`prev_hist > rows_added`, same cols) | `grow_lines` pulls `rows_added` newest rows from history onto the top of the screen (`hist = prev_hist - rows_added > 0`). | `PulledToScreen { pulled = rows_added }` (or `Reanchor` if `pulled > cached_history.len()`). Stable. |
/// | Rows grow, equal history to growth (`prev_hist == rows_added`, same cols) | `grow_lines` pulls all `prev_hist` rows onto the top of the screen (`hist = 0`). | `PulledToScreen { pulled = prev_hist }` (or `Reanchor` if `pulled > cached_history.len()`). Stable. |
/// | Rows grow, less history than growth (`0 < prev_hist < rows_added`, same cols) | `grow_lines` pulls all `prev_hist` rows onto the top of the screen (`hist = 0`) and adds `rows_added - prev_hist` blank rows at the bottom. | `PulledToScreen { pulled = prev_hist }` (`pulled <= rows_added`). Stable. |
/// | Rows grow, empty history (`prev_hist == 0`, same cols) | `grow_lines` adds `rows_added` blank rows at the bottom (`hist = 0`). | `Scrolled { step: 0 }`. Trailing blanks trimmed. Stable. |
/// | Rows shrink, cursor at top (`cursor_row + 1 <= new_rows`, same cols) | `shrink_lines` trims bottom blank rows without scrolling into history (`hist == prev_hist`). | `Scrolled { step: 0 }` (or `Reanchor` when `hist == 0`). Stable. |
/// | Rows shrink, cursor in middle (`new_rows < cursor_row + 1 < prev_rows`, same cols) | `shrink_lines` scrolls `(cursor_row + 1) - new_rows` top screen rows into history and trims remaining bottom blanks. | `Scrolled { step }` via `row_anchor` (or `Reanchor` if small scrollback limit evicted `row_anchor`). Stable for all surviving lines. |
/// | Rows shrink, cursor at bottom (`cursor_row + 1 == prev_rows`, same cols) | `shrink_lines` scrolls `prev_rows - new_rows` top screen rows into history. | `Scrolled { step }` via `row_anchor` (or `Reanchor` if small scrollback limit evicted `row_anchor`). Stable for all surviving lines. |
/// | Columns change (`cols != prev_cols`, same rows) | `grow_columns` or `shrink_columns` reflows wrapped lines across the primary grid; narrowing at history limit may evict oldest rows. | `FullWindow(Reanchor)`: bounded newest-first anchor match inside `CONVERSATION_PARSE_WINDOW`. Stable when any anchor remains in window; Restart only if all anchors moved outside the bounded window. |
/// | Rows and columns change together (`rows != prev_rows && cols != prev_cols`) | `grow_lines`/`shrink_lines` runs first, then `grow_columns`/`shrink_columns` reflows the primary grid. | `FullWindow(Reanchor)`: bounded newest-first anchor match. Stable when any anchor remains in window; Restart only if outside the bounded window. |
/// | History at its limit while resizing | Row grow pulls `min(limit, rows_added)` rows; row shrink pushes top screen rows and evicts oldest history rows (possibly mid-wrapped-line); column shrink reflows and evicts oldest rows. | Row grow: `PulledToScreen` (Stable). Row shrink: `Scrolled` evicts oldest rows and drops any partial wrapped prefix, or `Reanchor` if `row_anchor` was evicted (Stable for surviving lines). Column resize: `Reanchor` (Stable for surviving lines). |
/// | Clear screen (`CSI 2 J`) | `clear_viewport` scrolls non-blank screen rows into history and clears the screen (`hist >= prev_hist`). | `Scrolled { step }`. Prior lines stay in history with unchanged IDs. Stable. |
/// | Clear of Claude Code (`terminal::clear_keep`) | Horizon scrolls the filled screen rows and one mark row into history and puts a copy of the rows on the screen (`hist > prev_hist`). The rows keep their storage. | `Scrolled { step }`. Prior lines stay in history with unchanged IDs, and the copy gets new IDs. Stable. |
/// | New size after a clear of Claude Code (`terminal::clear_keep`) | The engine changes the size. Then Horizon scrolls the newest mark row and the rows above it back into history under the same lock, so only rows below the mark come onto the screen. In alt screen this occurs in the primary grid. | As the size alone: `Scrolled`, `PulledToScreen` or `Reanchor`. The rows keep their storage and their IDs. Stable. |
/// | Clear scrollback (`CSI 3 J`) | `clear_history` drops all history (`hist = 0`) while keeping the screen. No-op when `prev_hist == 0`. | When `prev_hist > 0`: `FullWindow(HistoryClearedOrReset)` -> Restart. When `prev_hist == 0`: `Scrolled { step: 0 }` -> Stable. |
/// | Terminal reset (`ESC c`) | `reset_state` clears history (`hist = 0`) and clears the screen. | When `prev_hist > 0`: `FullWindow(HistoryClearedOrReset)` -> Restart. When `prev_hist == 0`: live screen only, `Scrolled { step: 0 }` (indistinguishable from an in-place screen redraw without a reset hook). |
/// | Alternate screen enter (`CSI ?1049h`), resize while in it, leave (`CSI ?1049l`) | Primary grid is swapped to `inactive_grid`; resizes in alt screen resize `inactive_grid` with reflow; leaving restores the primary grid. | Enter: `AlternateScreen` (0 rows read, tracker state preserved, `in_alt_screen = true`). Leave: compared against pre-alt state via `PulledToScreen`, `Scrolled`, or `Reanchor` (including round-trip column resizes that reallocate row pointers). Stable. |
/// | Empty terminal (initial or after resize) | `hist == 0`, all screen rows blank. | `Empty` / `Scrolled { step: 0 }` / `Reanchor` with no anchors. `base_line` stays unchanged (0 on a fresh terminal). Stable. |
/// | Wrapped lines at any boundary (history/screen split, evicted top of history, reflow across wrap) | `WRAPLINE` links continuation rows across history and screen; eviction can drop the head of a wrapped line. | `into_terminal_lines` joins `WRAPLINE` rows across the history/screen boundary; `dropped_prefix_rows` and `dropping_partial_into_screen` drop partially evicted wrapped tails across scrolls and `PulledToScreen` transitions. Stable. |
#[derive(Clone, Debug, Default)]
pub struct ConversationScrollTracker {
    initialized: bool,
    in_alt_screen: bool,
    base_logical_line_no: u64,
    min_valid_base: u64,
    max_logical_line_no: u64,
    prev_rows: usize,
    prev_cols: usize,
    prev_history_size: usize,
    row_anchor: Option<(usize, u64)>,
    dropped_prefix_rows: usize,
    dropping_partial_into_screen: bool,
    oldest_anchor: Option<LogicalAnchor>,
    first_nonempty_anchor: Option<LogicalAnchor>,
    newest_hist_anchor: Option<LogicalAnchor>,
    newest_window_anchor: Option<LogicalAnchor>,
    /// Bounded trailing scrollback rows (newest at back), capped at
    /// [`CONVERSATION_MAX_SNAPSHOT_ROWS`].
    cached_history: VecDeque<Arc<CachedRow>>,
    /// Exact count of terminal grid rows read under the lock on the most
    /// recent snapshot update.
    last_lock_rows_read: usize,
    /// Exclusive physical scrollback row index at the bottom of scrollback
    /// (`Line(-1)` has index `total_hist_rows_pushed - 1`). Reset to
    /// `raw.hist` on any `FullWindow` transition.
    total_hist_rows_pushed: u64,
    /// Transition classification of the most recent snapshot update.
    last_transition: TrackerTransition,
    pub(super) pictures: TrackedPictures,
    #[cfg(test)]
    parse_window_override: Option<usize>,
}

impl ConversationScrollTracker {
    /// Reset tracker state (for example when a panel restarts with a fresh terminal).
    pub fn reset(&mut self) {
        #[cfg(test)]
        let parse_window_override = self.parse_window_override;
        let pictures = std::mem::take(&mut self.pictures);
        *self = Self::default();
        self.pictures = pictures;
        #[cfg(test)]
        {
            self.parse_window_override = parse_window_override;
        }
    }

    /// Exact number of terminal grid rows read under the terminal lock during
    /// the most recent snapshot update.
    #[must_use]
    pub const fn last_lock_rows_read(&self) -> usize {
        self.last_lock_rows_read
    }

    /// Transition classification of the most recent snapshot update.
    #[must_use]
    pub const fn last_transition(&self) -> TrackerTransition {
        self.last_transition
    }

    #[cfg_attr(not(test), allow(clippy::unused_self))]
    pub(super) const fn parse_window(&self) -> usize {
        #[cfg(test)]
        if let Some(override_lines) = self.parse_window_override {
            return override_lines;
        }
        CONVERSATION_PARSE_WINDOW
    }

    #[cfg(test)]
    pub(super) fn set_parse_window_override(&mut self, lines: usize) {
        self.parse_window_override = Some(lines.clamp(1, CONVERSATION_PARSE_WINDOW));
    }

    pub(super) const fn total_hist_rows_pushed(&self) -> u64 {
        self.total_hist_rows_pushed
    }

    pub(super) const fn min_surviving_hrow(&self) -> u64 {
        self.total_hist_rows_pushed
            .saturating_sub(self.prev_history_size as u64)
    }

    pub(super) const fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub(super) const fn prev_rows(&self) -> usize {
        self.prev_rows
    }

    pub(super) const fn prev_cols(&self) -> usize {
        self.prev_cols
    }

    pub(super) const fn prev_history_size(&self) -> usize {
        self.prev_history_size
    }

    pub(super) const fn row_anchor(&self) -> Option<(usize, u64)> {
        self.row_anchor
    }

    pub(super) const fn was_in_alt_screen(&self) -> bool {
        self.in_alt_screen
    }

    pub(super) fn cached_history_len(&self) -> usize {
        self.cached_history.len()
    }

    /// Apply a [`RawGridCopy`] captured under the terminal lock and build the
    /// final [`GridSnapshot`] completely outside the lock.
    pub(super) fn finish_snapshot(&mut self, raw: RawGridCopy) -> GridSnapshot {
        let mut snapshot = self.read_copy(raw);
        snapshot.sent_pictures = self.pictures.take_for_snapshot();
        snapshot
    }

    fn read_copy(&mut self, raw: RawGridCopy) -> GridSnapshot {
        self.last_lock_rows_read = raw.rows_read;

        match raw.mode {
            CopyMode::AlternateScreen => {
                self.in_alt_screen = true;
                self.last_transition = TrackerTransition::AlternateScreen;
                GridSnapshot::alternate_screen()
            }
            CopyMode::Empty => {
                self.in_alt_screen = false;
                self.last_transition = TrackerTransition::Continuous;
                if !self.initialized {
                    self.initialized = true;
                    self.prev_rows = raw.rows;
                    self.prev_cols = raw.grid_cols;
                    self.prev_history_size = raw.hist;
                    self.total_hist_rows_pushed = raw.hist as u64;
                }
                GridSnapshot::empty(
                    self.base_logical_line_no,
                    self.last_transition,
                    self.total_hist_rows_pushed,
                    self.min_surviving_hrow(),
                )
            }
            CopyMode::PulledToScreen { pulled } => {
                self.in_alt_screen = false;
                self.last_transition = TrackerTransition::Continuous;
                for _ in 0..pulled {
                    if self.cached_history.pop_back().is_none() {
                        break;
                    }
                }
                if self.dropped_prefix_rows > self.cached_history.len() {
                    self.dropped_prefix_rows = self.cached_history.len();
                    self.dropping_partial_into_screen = true;
                }
                self.total_hist_rows_pushed = self.total_hist_rows_pushed.saturating_sub(pulled as u64);
                self.prev_rows = raw.rows;
                self.prev_history_size = raw.hist;
                self.row_anchor = raw.new_row_anchor;
                let screen_rows = raw.screen_rows_rev.into_rows_chronological();
                self.build_snapshot_and_refresh_anchors(screen_rows, true)
            }
            CopyMode::Scrolled => {
                self.in_alt_screen = false;
                self.last_transition = TrackerTransition::Continuous;
                let new_hist = raw.hist_rows_rev.into_arc_rows_chronological();
                let pushed = new_hist.len() as u64;
                if self.row_anchor.is_none() && self.prev_history_size > 0 {
                    self.total_hist_rows_pushed = raw.hist as u64;
                } else {
                    self.total_hist_rows_pushed = self.total_hist_rows_pushed.saturating_add(pushed);
                }
                for row in new_hist {
                    let wrapped = row.wrapped;
                    self.cached_history.push_back(row);
                    if self.dropping_partial_into_screen {
                        self.dropped_prefix_rows += 1;
                        if !wrapped {
                            self.dropping_partial_into_screen = false;
                        }
                    }
                }
                let max_keep = raw.hist.min(CONVERSATION_MAX_SNAPSHOT_ROWS);
                let excess = self.cached_history.len().saturating_sub(max_keep);
                if excess > 0 {
                    self.evict_oldest_history_rows(excess);
                }
                self.prev_rows = raw.rows;
                self.prev_history_size = raw.hist;
                self.row_anchor = raw.new_row_anchor;
                let screen_rows = raw.screen_rows_rev.into_rows_chronological();
                self.build_snapshot_and_refresh_anchors(screen_rows, true)
            }
            CopyMode::FullWindow {
                reason,
                reached_grid_top,
                leading_partial,
            } => self.finish_full_window_snapshot(raw, reason, reached_grid_top, leading_partial),
        }
    }

    fn finish_full_window_snapshot(
        &mut self,
        raw: RawGridCopy,
        reason: FullWindowReason,
        reached_grid_top: bool,
        leading_partial: bool,
    ) -> GridSnapshot {
        self.in_alt_screen = false;
        let cols_changed = self.initialized && raw.grid_cols != self.prev_cols;
        let prev_hist = self.prev_history_size;
        let new_hist = raw.hist_rows_rev.into_arc_rows_chronological();
        let screen_rows = raw.screen_rows_rev.into_rows_chronological();
        let (dropped, into_screen) = if leading_partial {
            count_partial_prefix_in_history(&new_hist)
        } else {
            (0, false)
        };

        let unloaded_above = if reached_grid_top {
            0
        } else {
            raw.hist.saturating_sub(new_hist.len()) as u64
        };

        match reason {
            FullWindowReason::Initial => {
                self.initialized = true;
                self.base_logical_line_no = unloaded_above;
                self.min_valid_base = 0;
                self.max_logical_line_no = unloaded_above;
                self.dropped_prefix_rows = dropped;
                self.dropping_partial_into_screen = into_screen;
                self.cached_history = VecDeque::from(new_hist);
                self.last_transition = TrackerTransition::Continuous;
            }
            FullWindowReason::HistoryClearedOrReset | FullWindowReason::BurstEvicted => {
                self.advance_monotonic_state(dropped, into_screen, new_hist, unloaded_above);
                self.last_transition = TrackerTransition::MonotonicRestart;
            }
            FullWindowReason::Reanchor => {
                let matched = self.reanchor_from_anchors(
                    new_hist,
                    &screen_rows,
                    reached_grid_top,
                    dropped,
                    into_screen,
                    unloaded_above,
                );
                if cols_changed {
                    self.last_transition = TrackerTransition::Reflow {
                        coordinates_preserved: matched,
                    };
                } else if matched || (raw.hist == 0 && prev_hist == 0) {
                    self.last_transition = TrackerTransition::Continuous;
                } else {
                    self.last_transition = TrackerTransition::MonotonicRestart;
                }
            }
        }

        if !cols_changed && matches!(reason, FullWindowReason::Reanchor) && raw.hist <= prev_hist {
            self.total_hist_rows_pushed = self
                .total_hist_rows_pushed
                .saturating_sub((prev_hist - raw.hist) as u64);
        } else {
            self.total_hist_rows_pushed = raw.hist as u64;
        }
        self.prev_rows = raw.rows;
        self.prev_cols = raw.grid_cols;
        self.prev_history_size = raw.hist;
        self.row_anchor = raw.new_row_anchor;
        self.build_snapshot_and_refresh_anchors(screen_rows, true)
    }

    fn advance_monotonic_state(
        &mut self,
        dropped: usize,
        into_screen: bool,
        new_hist: Vec<Arc<CachedRow>>,
        unloaded_above: u64,
    ) {
        let restart_floor = self
            .max_logical_line_no
            .max(self.base_logical_line_no.saturating_add(1));
        let next_base = restart_floor.saturating_add(unloaded_above);
        self.base_logical_line_no = next_base;
        self.min_valid_base = restart_floor;
        self.max_logical_line_no = next_base;
        self.dropped_prefix_rows = dropped;
        self.dropping_partial_into_screen = into_screen;
        self.cached_history = VecDeque::from(new_hist);
    }

    fn evict_oldest_history_rows(&mut self, evicted: usize) {
        for _ in 0..evicted {
            let Some(row) = self.cached_history.pop_front() else {
                break;
            };
            if self.dropped_prefix_rows > 0 {
                self.dropped_prefix_rows -= 1;
                continue;
            }
            self.base_logical_line_no = self.base_logical_line_no.saturating_add(1);
            if row.wrapped {
                let mut prefix = 0usize;
                let mut found_end = false;
                while prefix < self.cached_history.len() {
                    let row_wraps = self.cached_history[prefix].wrapped;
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

    fn reanchor_from_anchors(
        &mut self,
        new_hist: Vec<Arc<CachedRow>>,
        screen_rows: &[CachedRow],
        reached_grid_top: bool,
        leading_dropped: usize,
        leading_into_screen: bool,
        unloaded_above: u64,
    ) -> bool {
        let prev_base = self.base_logical_line_no;
        if self.newest_hist_anchor.is_none()
            && self.newest_window_anchor.is_none()
            && self.oldest_anchor.is_none()
            && self.first_nonempty_anchor.is_none()
        {
            let next_base = prev_base.saturating_add(unloaded_above);
            self.base_logical_line_no = next_base;
            self.max_logical_line_no = self.max_logical_line_no.max(next_base);
            self.dropped_prefix_rows = leading_dropped;
            self.dropping_partial_into_screen = leading_into_screen;
            self.cached_history = VecDeque::from(new_hist);
            return true;
        }
        let had_dropped_prefix = self.dropped_prefix_rows > 0;
        let screen_start = find_screen_start(screen_rows, leading_into_screen);
        let eff_hist = trim_trailing_blank_history(&new_hist, leading_dropped, screen_rows.len() == screen_start);
        let valid_hist = &new_hist[leading_dropped.min(eff_hist)..eff_hist];
        let valid_screen = &screen_rows[screen_start..];
        let ranges = build_logical_ranges(valid_hist, valid_screen);

        let matched = self.match_reflowed_anchors(
            valid_hist,
            valid_screen,
            &ranges,
            prev_base,
            had_dropped_prefix,
            reached_grid_top,
            leading_dropped,
            leading_into_screen,
        );

        if let Some((new_base, new_dropped, new_into_screen)) = matched {
            self.base_logical_line_no = new_base;
            self.dropped_prefix_rows = new_dropped;
            self.dropping_partial_into_screen = new_into_screen;
            self.cached_history = VecDeque::from(new_hist);
            true
        } else {
            self.advance_monotonic_state(leading_dropped, leading_into_screen, new_hist, unloaded_above);
            false
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn match_reflowed_anchors(
        &self,
        valid_hist: &[Arc<CachedRow>],
        valid_screen: &[CachedRow],
        ranges: &[LogicalRange],
        prev_base: u64,
        had_dropped_prefix: bool,
        reached_grid_top: bool,
        leading_dropped: usize,
        leading_into_screen: bool,
    ) -> Option<(u64, usize, bool)> {
        if self.newest_hist_anchor.is_none()
            && self.newest_window_anchor.is_none()
            && self.oldest_anchor.is_none()
            && self.first_nonempty_anchor.is_none()
        {
            return Some((prev_base, leading_dropped, leading_into_screen));
        }

        if ranges.is_empty() {
            return None;
        }

        let mut cache = LazyLineHashes::new(valid_hist, valid_screen, ranges);
        let total = ranges.len();

        // Stage 1: bounded fast path near each anchor's expected position, newest first.
        // Prefer `newest_hist_anchor` when it keeps or advances `max_logical_line_no`
        // (so a static screen footer cannot mask scrolled output). If it would shrink
        // `live_end` below `max_logical_line_no` (for example after matching a repeated
        // banner), let a non-shrinking `newest_window_anchor` win before falling back.
        let mut shrinking_hist: Option<(u64, usize, bool)> = None;
        if let Some(anchor) = self.newest_hist_anchor
            && let Some(found_idx) = find_anchor_fast_from_end(&mut cache, total, anchor)
            && let Some(res) = self.resolve_matched_anchor(
                &mut cache,
                ranges,
                anchor,
                found_idx,
                prev_base,
                had_dropped_prefix,
                reached_grid_top,
                leading_dropped,
                leading_into_screen,
                valid_hist.len(),
            )
        {
            if res.0.saturating_add(total as u64) >= self.max_logical_line_no {
                return Some(res);
            }
            shrinking_hist = Some(res);
        }
        if let Some(anchor) = self.newest_window_anchor
            && let Some(found_idx) = find_anchor_fast_from_end(&mut cache, total, anchor)
            && let Some(res) = self.resolve_matched_anchor(
                &mut cache,
                ranges,
                anchor,
                found_idx,
                prev_base,
                had_dropped_prefix,
                reached_grid_top,
                leading_dropped,
                leading_into_screen,
                valid_hist.len(),
            )
            && (shrinking_hist.is_none() || res.0.saturating_add(total as u64) >= self.max_logical_line_no)
        {
            return Some(res);
        }
        if let Some(res) = shrinking_hist {
            return Some(res);
        }

        if reached_grid_top && let Some(oldest) = self.oldest_anchor {
            let expected_start = usize::from(had_dropped_prefix && leading_dropped == 0);
            if cache.window_matches(expected_start, oldest) {
                let nonempty_ok = self.first_nonempty_anchor.is_none_or(|anc| {
                    usize::try_from(anc.line_no.saturating_sub(prev_base))
                        .ok()
                        .and_then(|off| expected_start.checked_add(off))
                        .is_some_and(|idx| cache.window_matches(idx, anc))
                });
                if nonempty_ok {
                    if had_dropped_prefix && leading_dropped == 0 {
                        let (dropped, into_screen) = partial_prefix_counts(ranges.first(), valid_hist.len());
                        return Some((prev_base, dropped, into_screen));
                    }
                    return Some((prev_base, leading_dropped, leading_into_screen));
                }
            }
        }

        // Stage 2: bounded fallback search ONLY inside the copied parse window, newest first.
        for anchor in [
            self.newest_hist_anchor,
            self.newest_window_anchor,
            self.first_nonempty_anchor,
            self.oldest_anchor,
        ]
        .into_iter()
        .flatten()
        {
            if let Some(found_idx) = find_anchor_in_window_newest_first(&mut cache, total, anchor)
                && let Some(res) = self.resolve_matched_anchor(
                    &mut cache,
                    ranges,
                    anchor,
                    found_idx,
                    prev_base,
                    had_dropped_prefix,
                    reached_grid_top,
                    leading_dropped,
                    leading_into_screen,
                    valid_hist.len(),
                )
            {
                return Some(res);
            }
        }

        // Stage 3: no anchor matched within the bounded parse window -> caller restarts monotonically.
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_matched_anchor(
        &self,
        cache: &mut LazyLineHashes<'_>,
        ranges: &[LogicalRange],
        anchor: LogicalAnchor,
        found_idx: usize,
        prev_base: u64,
        had_dropped_prefix: bool,
        reached_grid_top: bool,
        leading_dropped: usize,
        leading_into_screen: bool,
        valid_hist_len: usize,
    ) -> Option<(u64, usize, bool)> {
        let cand_base = anchor.line_no.checked_sub(found_idx as u64)?;
        if cand_base < self.min_valid_base {
            return None;
        }
        if reached_grid_top
            && leading_dropped == 0
            && !had_dropped_prefix
            && cand_base == prev_base
            && found_idx > 0
            && self
                .oldest_anchor
                .is_some_and(|oldest| !cache.window_matches(0, oldest))
        {
            let (dropped, into_screen) = partial_prefix_counts(ranges.first(), valid_hist_len);
            return Some((prev_base.saturating_add(1), dropped, into_screen));
        }
        Some((cand_base, leading_dropped, leading_into_screen))
    }

    fn build_snapshot_and_refresh_anchors(
        &mut self,
        screen_rows: Vec<CachedRow>,
        refresh_anchors: bool,
    ) -> GridSnapshot {
        let hist_len = self.cached_history.len();
        let dropped_hist = self.dropped_prefix_rows.min(hist_len);
        let screen_start = find_screen_start(&screen_rows, self.dropping_partial_into_screen);
        let eff_hist =
            trim_trailing_blank_history_deque(&self.cached_history, dropped_hist, screen_rows.len() == screen_start);
        let valid_hist_len = eff_hist.saturating_sub(dropped_hist);
        let valid_screen_len = screen_rows.len().saturating_sub(screen_start);

        if valid_hist_len + valid_screen_len == 0 {
            if refresh_anchors {
                self.oldest_anchor = None;
                self.first_nonempty_anchor = None;
                self.newest_hist_anchor = None;
                self.newest_window_anchor = None;
            }
            return GridSnapshot::empty(
                self.base_logical_line_no,
                self.last_transition,
                self.total_hist_rows_pushed,
                self.min_surviving_hrow(),
            );
        }

        let parse_window = self.parse_window().max(valid_screen_len);
        let (total_logical, window_start_row) = compute_logical_window(
            &self.cached_history,
            dropped_hist,
            valid_hist_len,
            &screen_rows[screen_start..],
            parse_window,
        );
        let end_exclusive = self.base_logical_line_no.saturating_add(total_logical as u64);
        if end_exclusive > self.max_logical_line_no {
            self.max_logical_line_no = end_exclusive;
        }

        let take_logical = total_logical.min(parse_window);
        let skip_logical = total_logical.saturating_sub(take_logical);
        let base_line = self.base_logical_line_no.saturating_add(skip_logical as u64);

        let (hist_copy_start, screen_copy_start) = if window_start_row < valid_hist_len {
            (dropped_hist + window_start_row, screen_start)
        } else {
            (eff_hist, screen_start + (window_start_row - valid_hist_len))
        };

        let cache_start_hrow = self.total_hist_rows_pushed.saturating_sub(hist_len as u64);
        let tail_hist_start_hrow = cache_start_hrow.saturating_add(hist_copy_start as u64);
        let min_surviving_hrow = self.min_surviving_hrow();

        let mut history_rows = Vec::with_capacity(eff_hist.saturating_sub(hist_copy_start));
        for idx in hist_copy_start..eff_hist {
            if let Some(row) = self.cached_history.get(idx) {
                history_rows.push(Arc::clone(row));
            }
        }
        let final_screen_rows = if screen_copy_start == 0 {
            screen_rows
        } else {
            screen_rows.into_iter().skip(screen_copy_start).collect()
        };

        if refresh_anchors {
            self.refresh_logical_anchors_from_window(&history_rows, &final_screen_rows, base_line);
        }

        GridSnapshot {
            replay_start: crate::terminal::ReplayStart::Ordinary,
            clear_mark: None,
            alternate_screen: false,
            base_line,
            transition: self.last_transition,
            total_hist_rows_pushed: self.total_hist_rows_pushed,
            min_surviving_hrow,
            tail_hist_start_hrow,
            history_rows,
            screen_rows: final_screen_rows,
            sent_pictures: None,
        }
    }

    fn refresh_logical_anchors_from_window(
        &mut self,
        hist_rows: &[Arc<CachedRow>],
        screen_rows: &[CachedRow],
        window_base_line: u64,
    ) {
        let ranges = build_logical_ranges(hist_rows, screen_rows);
        if ranges.is_empty() {
            self.oldest_anchor = None;
            self.first_nonempty_anchor = None;
            self.newest_hist_anchor = None;
            self.newest_window_anchor = None;
            return;
        }

        let total = ranges.len();
        let mut cache = LazyLineHashes::new(hist_rows, screen_rows, &ranges);

        self.oldest_anchor = build_window_anchor(&mut cache, 0, total, window_base_line);

        let scan_end = total.min(ANCHOR_NONEMPTY_SCAN_LIMIT);
        self.first_nonempty_anchor = (0..scan_end)
            .find(|&idx| cache.line_non_empty(idx))
            .and_then(|idx| build_window_anchor(&mut cache, idx, total, window_base_line + idx as u64));

        self.newest_window_anchor = build_newest_anchor(&mut cache, total, total, window_base_line);

        let hist_logical_end = ranges.partition_point(|r| r.end_row <= hist_rows.len());
        self.newest_hist_anchor = build_newest_hist_anchor(&mut cache, hist_logical_end, total, window_base_line);
    }
}

fn count_partial_prefix_in_history(hist: &[Arc<CachedRow>]) -> (usize, bool) {
    let mut prefix = 0usize;
    let mut found_end = false;
    while prefix < hist.len() {
        let wrapped = hist[prefix].wrapped;
        prefix += 1;
        if !wrapped {
            found_end = true;
            break;
        }
    }
    (prefix, !found_end)
}

fn partial_prefix_counts(first_line: Option<&LogicalRange>, hist_len: usize) -> (usize, bool) {
    let Some(first) = first_line else {
        return (0, false);
    };
    if first.end_row <= hist_len {
        (first.end_row, false)
    } else {
        (hist_len, true)
    }
}

fn find_screen_start(screen_rows: &[CachedRow], dropping_partial: bool) -> usize {
    if !dropping_partial {
        return 0;
    }
    let mut start = 0usize;
    while start < screen_rows.len() {
        let wrapped = screen_rows[start].wrapped;
        start += 1;
        if !wrapped {
            break;
        }
    }
    start
}

fn trim_trailing_blank_history(hist: &[Arc<CachedRow>], dropped_hist: usize, screen_empty: bool) -> usize {
    let mut eff = hist.len();
    if !screen_empty {
        return eff;
    }
    while eff > dropped_hist {
        let idx = eff - 1;
        let prev_wrapped = idx > dropped_hist && hist[idx - 1].wrapped;
        if prev_wrapped || !hist[idx].is_blank() {
            break;
        }
        eff -= 1;
    }
    eff
}

fn trim_trailing_blank_history_deque(
    hist: &VecDeque<Arc<CachedRow>>,
    dropped_hist: usize,
    screen_empty: bool,
) -> usize {
    let mut eff = hist.len();
    if !screen_empty {
        return eff;
    }
    while eff > dropped_hist {
        let idx = eff - 1;
        let prev_wrapped = idx > dropped_hist && hist.get(idx - 1).is_some_and(|r| r.wrapped);
        if prev_wrapped || hist.get(idx).is_some_and(|r| !r.is_blank()) {
            break;
        }
        eff -= 1;
    }
    eff
}

fn compute_logical_window(
    hist: &VecDeque<Arc<CachedRow>>,
    dropped_hist: usize,
    valid_hist_len: usize,
    screen_rows: &[CachedRow],
    parse_window: usize,
) -> (usize, usize) {
    let total_rows = valid_hist_len + screen_rows.len();
    if total_rows == 0 {
        return (0, 0);
    }
    let wrapped_at = |idx: usize| -> bool {
        if idx < valid_hist_len {
            hist.get(dropped_hist + idx).is_some_and(|r| r.wrapped)
        } else {
            screen_rows.get(idx - valid_hist_len).is_some_and(|r| r.wrapped)
        }
    };

    let mut total_logical = 1usize;
    for idx in 0..(total_rows - 1) {
        if !wrapped_at(idx) {
            total_logical += 1;
        }
    }
    if total_logical <= parse_window {
        return (total_logical, 0);
    }

    let skip_logical = total_logical - parse_window;
    let mut seen_starts = 1usize;
    for idx in 0..(total_rows - 1) {
        if !wrapped_at(idx) {
            if seen_starts == skip_logical {
                return (total_logical, idx + 1);
            }
            seen_starts += 1;
        }
    }
    (total_logical, 0)
}

/// Fast non-allocating FNV-1a 64-bit fingerprint of a single terminal row's
/// characters and flags for scrollback anchor verification.
pub(crate) fn row_content_hash(row: &Row<Cell>, cols: usize, grid_cols: usize) -> u64 {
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

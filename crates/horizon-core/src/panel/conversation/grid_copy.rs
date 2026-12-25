//! Bounded single-pass terminal-grid copying under the terminal lock.
//!
//! Every grid row access goes through [`GridRowReader`], enforcing both
//! [`CONVERSATION_MAX_SNAPSHOT_ROWS`] and [`CONVERSATION_MAX_LOCK_CELLS`] so
//! no update ever scans full scrollback history while holding the terminal
//! mutex.

use std::sync::{Arc, OnceLock};

use alacritty_terminal::grid::{Dimensions as _, Grid, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags as CellFlags, Hyperlink};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use horizon_conversation::reader::ReaderLimits;

use super::extract::{
    CONVERSATION_MAX_CELLS_PER_LINE, CONVERSATION_MAX_COMBINING_SCALARS, CONVERSATION_MAX_LINK_BYTES,
    CONVERSATION_MAX_LINKS_PER_SNAPSHOT, SnapshotRun, conversation_lock_row_budget,
};
use super::retention::Screen;
use super::scroll_tracker::{CachedRow, ConversationScrollTracker, row_content_hash};
use crate::terminal::{is_trailing_blank_cell, row_ptr_token};

const STYLE_MASK: CellFlags = CellFlags::from_bits_retain(
    CellFlags::BOLD.bits()
        | CellFlags::DIM.bits()
        | CellFlags::ITALIC.bits()
        | CellFlags::UNDERLINE.bits()
        | CellFlags::INVERSE.bits()
        | CellFlags::STRIKEOUT.bits(),
);

#[derive(Clone, Copy, Debug)]
struct FlatRowMeta {
    text_start: u32,
    text_end: u32,
    run_start: usize,
    run_end: usize,
    link_start: usize,
    link_end: usize,
    wrapped: bool,
}

/// Contiguous row copy buffer filled under the terminal lock with minimal heap
/// allocations, then unpacked into [`CachedRow`]s after releasing the lock.
#[derive(Default)]
pub(super) struct FlatRowBuffer {
    text: Vec<u8>,
    runs: Vec<SnapshotRun>,
    links: Vec<Hyperlink>,
    rows: Vec<FlatRowMeta>,
}

impl FlatRowBuffer {
    pub(super) fn with_capacity(rows_hint: usize, cols_hint: usize) -> Self {
        Self {
            text: Vec::with_capacity(rows_hint.saturating_mul(cols_hint)),
            runs: Vec::with_capacity(rows_hint.saturating_mul(2)),
            links: Vec::new(),
            rows: Vec::with_capacity(rows_hint),
        }
    }

    pub(super) fn push_row(&mut self, row: &Row<Cell>, end: usize, wrapped: bool) {
        let text_start = self.text.len();
        let run_start = self.runs.len();
        let link_start = self.links.len();
        copy_row_runs(
            row,
            end,
            &mut self.text,
            &mut self.runs,
            &mut self.links,
            link_start,
            CONVERSATION_MAX_LINKS_PER_SNAPSHOT,
        );
        let text_end = self.text.len();
        let run_end = self.runs.len();
        let link_end = self.links.len();
        if let (Ok(ts), Ok(te)) = (u32::try_from(text_start), u32::try_from(text_end)) {
            self.rows.push(FlatRowMeta {
                text_start: ts,
                text_end: te,
                run_start,
                run_end,
                link_start,
                link_end,
                wrapped,
            });
        }
    }

    /// Unpack reverse-chronologically copied rows into chronological order
    /// outside the terminal lock.
    pub(super) fn into_rows_chronological(self) -> Vec<CachedRow> {
        let mut out = Vec::with_capacity(self.rows.len());
        for &meta in self.rows.iter().rev() {
            out.push(self.unpack_row(meta));
        }
        out
    }

    /// Unpack reverse-chronologically copied history rows into `Arc<CachedRow>`
    /// values in chronological order outside the terminal lock.
    pub(super) fn into_arc_rows_chronological(self) -> Vec<Arc<CachedRow>> {
        let mut out = Vec::with_capacity(self.rows.len());
        for &meta in self.rows.iter().rev() {
            out.push(Arc::new(self.unpack_row(meta)));
        }
        out
    }

    fn unpack_row(&self, meta: FlatRowMeta) -> CachedRow {
        let ts = meta.text_start as usize;
        let te = meta.text_end as usize;
        let text = self
            .text
            .get(ts..te)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .unwrap_or("")
            .to_owned();
        let mut runs = Vec::with_capacity(meta.run_end.saturating_sub(meta.run_start));
        for &run in &self.runs[meta.run_start..meta.run_end] {
            runs.push(SnapshotRun {
                start: run.start.saturating_sub(meta.text_start),
                end: run.end.saturating_sub(meta.text_start),
                ..run
            });
        }
        let links = if meta.link_start < meta.link_end {
            self.links[meta.link_start..meta.link_end].to_vec()
        } else {
            Vec::new()
        };
        CachedRow {
            text,
            runs,
            links,
            wrapped: meta.wrapped,
            cached_line: OnceLock::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum FullWindowReason {
    Initial,
    Reanchor,
    HistoryClearedOrReset,
    BurstEvicted,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum CopyMode {
    AlternateScreen,
    Empty,
    Scrolled,
    PulledToScreen {
        pulled: usize,
    },
    FullWindow {
        reason: FullWindowReason,
        reached_grid_top: bool,
        leading_partial: bool,
    },
}

/// Bounded raw grid data copied under the terminal lock and handed to
/// [`ConversationScrollTracker::finish_snapshot`] after the lock is released.
pub(super) struct RawGridCopy {
    pub(super) mode: CopyMode,
    pub(super) rows: usize,
    pub(super) grid_cols: usize,
    pub(super) hist: usize,
    pub(super) rows_read: usize,
    pub(super) new_row_anchor: Option<(usize, u64)>,
    pub(super) hist_rows_rev: FlatRowBuffer,
    pub(super) screen_rows_rev: FlatRowBuffer,
}

impl RawGridCopy {
    pub(super) fn alternate_screen() -> Self {
        Self {
            mode: CopyMode::AlternateScreen,
            rows: 0,
            grid_cols: 0,
            hist: 0,
            rows_read: 0,
            new_row_anchor: None,
            hist_rows_rev: FlatRowBuffer::default(),
            screen_rows_rev: FlatRowBuffer::default(),
        }
    }

    fn empty(rows: usize, grid_cols: usize, hist: usize, rows_read: usize) -> Self {
        Self {
            mode: CopyMode::Empty,
            rows,
            grid_cols,
            hist,
            rows_read,
            new_row_anchor: None,
            hist_rows_rev: FlatRowBuffer::default(),
            screen_rows_rev: FlatRowBuffer::default(),
        }
    }
}

/// Single-pass bounded grid row reader enforcing [`conversation_lock_row_budget`]
/// as a hard cap on every lock hold.
pub(super) struct GridRowReader<'a> {
    grid: &'a Grid<Cell>,
    hist: usize,
    rows_read: usize,
    budget: usize,
    screen: Option<&'a mut Screen>,
}

impl<'a> GridRowReader<'a> {
    pub(super) const fn new(grid: &'a Grid<Cell>, hist: usize, budget: usize) -> Self {
        Self {
            grid,
            hist,
            rows_read: 0,
            budget,
            screen: None,
        }
    }

    pub(super) const fn remaining(&self) -> usize {
        self.budget.saturating_sub(self.rows_read)
    }

    pub(super) const fn rows_read(&self) -> usize {
        self.rows_read
    }

    /// Retention probes share this reader with the tail. Leave the entire
    /// active screen, the newest history row and one lookbehind available.
    pub(super) fn before_tail_copy(&mut self, probe: impl FnOnce(&mut Self)) {
        let limit = self.budget;
        self.budget = limit.saturating_sub(self.grid.screen_lines().saturating_add(2));
        probe(self);
        self.budget = limit;
    }

    pub(super) fn track_screen(&mut self, screen: &'a mut Screen) {
        self.screen = Some(screen);
    }

    pub(super) fn read_screen_row(&mut self, screen_row: usize) -> Option<&'a Row<Cell>> {
        if self.rows_read >= self.budget {
            return None;
        }
        self.rows_read += 1;
        Some(&self.grid[Line(i32::try_from(screen_row).unwrap_or(i32::MAX))])
    }

    fn note_screen_row(&mut self, row: &Row<Cell>, end: usize, wrapped: bool) {
        if let Some(screen) = self.screen.as_deref_mut() {
            screen.push_reversed(row, self.grid.columns(), end, wrapped);
        }
    }

    pub(super) fn read_history_row(&mut self, dist: usize) -> Option<&'a Row<Cell>> {
        if self.rows_read >= self.budget || dist == 0 || dist > self.hist {
            return None;
        }
        self.rows_read += 1;
        Some(&self.grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))])
    }
}

pub(super) fn capture_screen_only(mut reader: GridRowReader<'_>) {
    if reader.screen.is_none() {
        return;
    }
    let cols = reader.grid.columns();
    for index in (0..reader.grid.screen_lines()).rev() {
        let Some(row) = reader.read_screen_row(index) else {
            break;
        };
        let wrapped = row_is_wrapped(row, cols);
        let end = if wrapped { cols } else { trimmed_row_end(row, cols) };
        reader.note_screen_row(row, end, wrapped);
    }
}

/// Whether the rows that passed since the last copy of `tracker` fill a third of the history rows that one tail copy
/// can read, or their number is not known. A copy that comes too late finds no row of the last one, and the line
/// numbers start again.
///
/// The check runs at intervals. With a third, steady output that is just below the limit in one check has at most two
/// thirds in the next check, so a late check still finds the last copy.
///
/// Copies nothing: looks for the newest history row of the last copy among the newest rows of `term`, by the rule of
/// [`copy_bounded_grid`]. Each answer `true` ends with the next copy, which takes the new width, length and row.
pub(super) fn passed_rows_near_budget<T>(term: &Term<T>, tracker: &ConversationScrollTracker) -> bool {
    let grid = term.grid();
    let (grid_cols, hist) = (grid.columns(), grid.history_size());
    let cols = grid_cols.min(CONVERSATION_MAX_CELLS_PER_LINE);
    // One copy also reads the screen, the oldest history row and the row above the copied ones.
    let history_rows = conversation_lock_row_budget(cols).saturating_sub(grid.screen_lines().saturating_add(2));
    let near = history_rows / 3;
    let had = tracker.prev_history_size();
    // A copy reads nothing from the alternate screen, and the rows of the main screen wait below it.
    if !tracker.is_initialized() || near == 0 || term.mode().contains(TermMode::ALT_SCREEN) || (hist == 0 && had == 0) {
        return false;
    }
    if grid_cols != tracker.prev_cols() || hist < had {
        return true;
    }
    let grown = hist - had;
    if grown >= near {
        return true;
    }
    // Without a row, the last copy saw an empty history, so `grown` is the number of rows.
    let Some((address, content)) = tracker.row_anchor() else {
        return false;
    };
    // A full history gives the storage of its oldest row to the newest one, so the address alone is no proof.
    !(grown + 1..=near.min(hist)).any(|dist| {
        let row = &grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))];
        row_ptr_token(row, cols) == address && row_content_hash(row, cols, grid_cols) == content
    })
}

/// Copy at most [`conversation_lock_row_budget`] grid rows under the terminal
/// lock without performing any logical-line hashing or reflow matching.
pub(super) fn copy_bounded_grid_from_term<T>(term: &Term<T>, tracker: &ConversationScrollTracker) -> RawGridCopy {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return RawGridCopy::alternate_screen();
    }

    let grid = term.grid();
    let cols = grid.columns().min(CONVERSATION_MAX_CELLS_PER_LINE);
    let reader = GridRowReader::new(grid, grid.history_size(), conversation_lock_row_budget(cols));
    copy_bounded_grid(reader, tracker)
}

pub(super) fn copy_bounded_grid(reader: GridRowReader<'_>, tracker: &ConversationScrollTracker) -> RawGridCopy {
    let grid = reader.grid;
    let hist = grid.history_size();
    let screen = grid.screen_lines();
    let grid_cols = grid.columns();
    let cols = grid_cols.min(CONVERSATION_MAX_CELLS_PER_LINE);

    if cols == 0 || (hist == 0 && screen == 0) {
        return RawGridCopy::empty(screen, grid_cols, hist, 0);
    }

    let parse_window = tracker.parse_window();

    if !tracker.is_initialized() {
        return copy_full_window(
            reader,
            screen,
            cols,
            grid_cols,
            hist,
            parse_window,
            FullWindowReason::Initial,
        );
    }

    if grid_cols != tracker.prev_cols() {
        return copy_full_window(
            reader,
            screen,
            cols,
            grid_cols,
            hist,
            parse_window,
            FullWindowReason::Reanchor,
        );
    }

    if hist < tracker.prev_history_size() {
        let pulled = tracker.prev_history_size() - hist;
        let rows_added = screen.saturating_sub(tracker.prev_rows());
        if rows_added > 0 && pulled <= rows_added {
            if pulled <= tracker.cached_history_len() {
                return copy_pulled_to_screen(reader, screen, cols, grid_cols, hist, pulled);
            }
            return copy_full_window(
                reader,
                screen,
                cols,
                grid_cols,
                hist,
                parse_window,
                FullWindowReason::Reanchor,
            );
        }
        return copy_full_window(
            reader,
            screen,
            cols,
            grid_cols,
            hist,
            parse_window,
            FullWindowReason::HistoryClearedOrReset,
        );
    }

    if hist == 0 && screen < tracker.prev_rows() {
        return copy_full_window(
            reader,
            screen,
            cols,
            grid_cols,
            hist,
            parse_window,
            FullWindowReason::Reanchor,
        );
    }

    copy_steady_state(reader, screen, cols, grid_cols, hist, tracker)
}

fn copy_screen_rows_rev(
    reader: &mut GridRowReader<'_>,
    screen: usize,
    cols: usize,
    grid_cols: usize,
    stop_at_parse_window: Option<usize>,
) -> (FlatRowBuffer, usize) {
    let mut buf = FlatRowBuffer::with_capacity(screen.min(reader.remaining()), cols);
    let mut logical_lines = 0usize;
    let mut have_nonblank = false;

    for screen_row in (0..screen).rev() {
        let Some(row) = reader.read_screen_row(screen_row) else {
            break;
        };
        let wrapped = row_is_wrapped(row, grid_cols);
        if have_nonblank {
            if !wrapped {
                logical_lines += 1;
                if stop_at_parse_window.is_some_and(|limit| logical_lines > limit) {
                    break;
                }
            }
            let end = if wrapped { cols } else { trimmed_row_end(row, cols) };
            reader.note_screen_row(row, end, wrapped);
            buf.push_row(row, end, wrapped);
        } else {
            let end = trimmed_row_end(row, cols);
            if end == 0 {
                continue;
            }
            have_nonblank = true;
            logical_lines = 1;
            reader.note_screen_row(row, end, wrapped);
            buf.push_row(row, end, false);
        }
    }

    (buf, logical_lines)
}

fn copy_pulled_to_screen(
    mut reader: GridRowReader<'_>,
    screen: usize,
    cols: usize,
    grid_cols: usize,
    hist: usize,
    pulled: usize,
) -> RawGridCopy {
    let (screen_rows_rev, _) = copy_screen_rows_rev(&mut reader, screen, cols, grid_cols, None);
    let new_row_anchor = if hist > 0 {
        reader
            .read_history_row(1)
            .map(|row| (row_ptr_token(row, cols), row_content_hash(row, cols, grid_cols)))
    } else {
        None
    };

    RawGridCopy {
        mode: CopyMode::PulledToScreen { pulled },
        rows: screen,
        grid_cols,
        hist,
        rows_read: reader.rows_read(),
        new_row_anchor,
        hist_rows_rev: FlatRowBuffer::default(),
        screen_rows_rev,
    }
}

fn copy_steady_state(
    mut reader: GridRowReader<'_>,
    screen: usize,
    cols: usize,
    grid_cols: usize,
    hist: usize,
    tracker: &ConversationScrollTracker,
) -> RawGridCopy {
    let (screen_rows_rev, _) = copy_screen_rows_rev(&mut reader, screen, cols, grid_cols, None);

    if hist == 0 {
        return RawGridCopy {
            mode: CopyMode::Scrolled,
            rows: screen,
            grid_cols,
            hist: 0,
            rows_read: reader.rows_read(),
            new_row_anchor: None,
            hist_rows_rev: FlatRowBuffer::default(),
            screen_rows_rev,
        };
    }

    let prev_anchor = tracker.row_anchor();
    let min_step = hist.saturating_sub(tracker.prev_history_size());
    let mut new_row_anchor = prev_anchor;
    let mut hist_rows_rev = FlatRowBuffer::with_capacity(min_step.min(reader.remaining()), cols);
    let mut matched_step: Option<usize> = None;
    let mut leading_partial = false;
    let mut dist = 1usize;

    while dist <= hist {
        if reader.remaining() == 0 {
            break;
        }
        // The first burst can cut a wrapped line before we have a row anchor.
        // Reserve the last read to check the row above the copied slice.
        if reader.remaining() == 1 && dist < hist {
            if let Some(row) = reader.read_history_row(dist) {
                if dist == 1 {
                    new_row_anchor = Some((row_ptr_token(row, cols), row_content_hash(row, cols, grid_cols)));
                }
                if dist > min_step
                    && let Some((ptr_tok, prev_hash)) = prev_anchor
                    && row_ptr_token(row, cols) == ptr_tok
                    && row_content_hash(row, cols, grid_cols) == prev_hash
                {
                    matched_step = Some(dist - 1);
                } else {
                    leading_partial = row_is_wrapped(row, grid_cols);
                }
            }
            break;
        }

        let Some(row) = reader.read_history_row(dist) else {
            break;
        };
        let is_match = dist > min_step
            && prev_anchor.is_some_and(|(ptr_tok, prev_hash)| {
                row_ptr_token(row, cols) == ptr_tok && row_content_hash(row, cols, grid_cols) == prev_hash
            });
        if is_match {
            matched_step = Some(dist - 1);
            break;
        }
        if dist == 1 {
            new_row_anchor = Some((row_ptr_token(row, cols), row_content_hash(row, cols, grid_cols)));
        }
        let wrapped = row_is_wrapped(row, grid_cols);
        let end = if wrapped { cols } else { trimmed_row_end(row, cols) };
        hist_rows_rev.push_row(row, end, wrapped);
        dist += 1;
    }

    let mode = if matched_step.is_some() || (prev_anchor.is_none() && dist > hist) {
        CopyMode::Scrolled
    } else if screen < tracker.prev_rows() || tracker.was_in_alt_screen() {
        CopyMode::FullWindow {
            reason: FullWindowReason::Reanchor,
            reached_grid_top: dist > hist,
            leading_partial,
        }
    } else {
        CopyMode::FullWindow {
            reason: FullWindowReason::BurstEvicted,
            reached_grid_top: dist > hist,
            leading_partial,
        }
    };

    RawGridCopy {
        mode,
        rows: screen,
        grid_cols,
        hist,
        rows_read: reader.rows_read(),
        new_row_anchor,
        hist_rows_rev,
        screen_rows_rev,
    }
}

fn copy_full_window(
    mut reader: GridRowReader<'_>,
    screen: usize,
    cols: usize,
    grid_cols: usize,
    hist: usize,
    parse_window: usize,
    reason: FullWindowReason,
) -> RawGridCopy {
    let (screen_rows_rev, mut logical_lines) = copy_screen_rows_rev(&mut reader, screen, cols, grid_cols, None);

    let hist_hint = hist.min(reader.remaining());
    let mut hist_rows_rev = FlatRowBuffer::with_capacity(hist_hint, cols);
    let mut new_row_anchor = None;
    let mut reached_grid_top = hist == 0;
    let mut leading_partial = false;
    let mut dist = 1usize;

    while dist <= hist {
        if reader.remaining() == 0 {
            break;
        }
        if reader.remaining() == 1 && dist < hist {
            if let Some(row) = reader.read_history_row(dist) {
                if dist == 1 {
                    new_row_anchor = Some((row_ptr_token(row, cols), row_content_hash(row, cols, grid_cols)));
                }
                leading_partial = row_is_wrapped(row, grid_cols);
            }
            break;
        }

        let Some(row) = reader.read_history_row(dist) else {
            break;
        };
        let wrapped = row_is_wrapped(row, grid_cols);
        if dist == 1 {
            new_row_anchor = Some((row_ptr_token(row, cols), row_content_hash(row, cols, grid_cols)));
        }
        if logical_lines == 0 {
            logical_lines = 1;
        } else if !wrapped {
            logical_lines += 1;
            if logical_lines > parse_window {
                break;
            }
        }
        let end = if wrapped { cols } else { trimmed_row_end(row, cols) };
        hist_rows_rev.push_row(row, end, wrapped);
        if dist == hist {
            reached_grid_top = true;
        }
        dist += 1;
    }

    RawGridCopy {
        mode: CopyMode::FullWindow {
            reason,
            reached_grid_top,
            leading_partial,
        },
        rows: screen,
        grid_cols,
        hist,
        rows_read: reader.rows_read(),
        new_row_anchor,
        hist_rows_rev,
        screen_rows_rev,
    }
}

#[inline]
pub(crate) fn row_is_wrapped(row: &Row<Cell>, grid_cols: usize) -> bool {
    grid_cols > 0 && row[Column(grid_cols - 1)].flags.contains(CellFlags::WRAPLINE)
}

#[inline]
pub(super) fn trimmed_row_end(row: &Row<Cell>, cols: usize) -> usize {
    let mut end = cols;
    while end > 0 && is_trailing_blank_cell(&row[Column(end - 1)]) {
        end -= 1;
    }
    end
}

struct RowRunBuilder {
    row_runs_start: usize,
    active: bool,
    start: u32,
    foreground: Color,
    background: Color,
    flags: CellFlags,
    link_index: u32,
    cells: u16,
}

impl RowRunBuilder {
    const fn new(row_runs_start: usize) -> Self {
        Self {
            row_runs_start,
            active: false,
            start: 0,
            foreground: Color::Named(NamedColor::Foreground),
            background: Color::Named(NamedColor::Background),
            flags: CellFlags::empty(),
            link_index: 0,
            cells: 0,
        }
    }

    #[inline]
    fn matches(&self, fg: Color, bg: Color, flags: CellFlags, link_index: u32) -> bool {
        self.active
            && self.link_index == link_index
            && self.foreground == fg
            && self.background == bg
            && self.flags == flags
            && self.cells < u16::MAX
    }

    #[inline]
    fn flush(&mut self, text_len: usize, runs: &mut Vec<SnapshotRun>) {
        if self.active
            && runs.len() - self.row_runs_start < ReaderLimits::MAX_RUNS_PER_LINE
            && let Ok(end_u32) = u32::try_from(text_len)
        {
            runs.push(SnapshotRun {
                start: self.start,
                end: end_u32,
                fg: self.foreground,
                bg: self.background,
                flags: self.flags,
                link_index: self.link_index,
                cells: self.cells,
            });
        }
        self.active = false;
    }

    #[inline]
    fn begin(&mut self, text_len: usize, fg: Color, bg: Color, flags: CellFlags, link_index: u32) {
        if let Ok(start_u32) = u32::try_from(text_len) {
            self.active = true;
            self.start = start_u32;
            self.foreground = fg;
            self.background = bg;
            self.flags = flags;
            self.link_index = link_index;
            self.cells = 0;
        } else {
            self.active = false;
        }
    }
}

fn copy_row_runs(
    row: &Row<Cell>,
    end: usize,
    text: &mut Vec<u8>,
    runs: &mut Vec<SnapshotRun>,
    links: &mut Vec<Hyperlink>,
    link_base: usize,
    max_links: usize,
) {
    if end == 0 {
        return;
    }
    let row_text_start = text.len();
    let mut builder = RowRunBuilder::new(runs.len());
    text.reserve(end);

    for cell in row.into_iter().take(end) {
        let flags = cell.flags;
        let code = u32::from(cell.c);

        if (0x20..0x7f).contains(&code)
            && !flags.intersects(CellFlags::WIDE_CHAR_SPACER | CellFlags::LEADING_WIDE_CHAR_SPACER | CellFlags::HIDDEN)
            && cell.zerowidth().is_none()
            && cell.hyperlink().is_none()
            && let Ok(ascii) = u8::try_from(code)
        {
            if text.len() - row_text_start >= ReaderLimits::MAX_LINE_BYTES {
                break;
            }
            let style_flags = flags & STYLE_MASK;
            if !builder.matches(cell.fg, cell.bg, style_flags, 0) {
                builder.flush(text.len(), runs);
                builder.begin(text.len(), cell.fg, cell.bg, style_flags, 0);
            }
            text.push(ascii);
            if builder.active {
                builder.cells += 1;
            }
            continue;
        }

        if flags.intersects(CellFlags::WIDE_CHAR_SPACER | CellFlags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let row_bytes = text.len() - row_text_start;
        if row_bytes >= ReaderLimits::MAX_LINE_BYTES {
            break;
        }

        let is_printable_ascii = (0x20..0x7f).contains(&code);
        let hidden = flags.contains(CellFlags::HIDDEN) || (!is_printable_ascii && (code < 0x20 || cell.c.is_control()));
        let ch = if hidden { ' ' } else { cell.c };
        if row_bytes + ch.len_utf8() > ReaderLimits::MAX_LINE_BYTES {
            break;
        }

        let style_flags = flags & STYLE_MASK;
        let link_index = if hidden {
            0
        } else {
            copy_link(cell, links, link_base, max_links)
        };

        if !builder.matches(cell.fg, cell.bg, style_flags, link_index) {
            builder.flush(text.len(), runs);
            builder.begin(text.len(), cell.fg, cell.bg, style_flags, link_index);
        }

        let mut utf8_buf = [0u8; 4];
        text.extend_from_slice(ch.encode_utf8(&mut utf8_buf).as_bytes());
        if let Some(extra) = cell.zerowidth() {
            for &comb in extra.iter().take(CONVERSATION_MAX_COMBINING_SCALARS) {
                if !comb.is_control() && (text.len() - row_text_start) + comb.len_utf8() <= ReaderLimits::MAX_LINE_BYTES
                {
                    text.extend_from_slice(comb.encode_utf8(&mut utf8_buf).as_bytes());
                }
            }
        }
        if builder.active {
            builder.cells += 1;
        }
    }

    builder.flush(text.len(), runs);
}

fn copy_link(cell: &Cell, links: &mut Vec<Hyperlink>, link_base: usize, max_links: usize) -> u32 {
    let Some(link) = cell.hyperlink() else {
        return 0;
    };
    if link.uri().len() > CONVERSATION_MAX_LINK_BYTES {
        return 0;
    }
    if links.len() > link_base
        && let Some(last) = links.last()
        && last.uri() == link.uri()
    {
        return u32::try_from(links.len() - link_base).unwrap_or(0);
    }
    if links.len() >= max_links {
        return 0;
    }
    links.push(link);
    u32::try_from(links.len() - link_base).unwrap_or(0)
}

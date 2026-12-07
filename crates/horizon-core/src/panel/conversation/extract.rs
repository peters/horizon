//! Fast bounded terminal-grid snapshotting and logical-line conversion into
//! [`horizon_conversation::reader::TerminalLines`].
//!
//! Locking discipline: [`extract_grid_snapshot`] acquires the terminal mutex
//! once, reuses cached immutable scrollback rows from [`ConversationScrollTracker`],
//! copies only newly scrolled history rows plus the live screen into compact
//! run-length-encoded buffers, and drops the lock before any `WRAPLINE`
//! logical-line joining or [`TerminalLine`] conversion runs on the worker thread.

use std::collections::VecDeque;
use std::sync::Arc;

use alacritty_terminal::grid::{Dimensions as _, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags as CellFlags, Hyperlink};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::Color;
use horizon_conversation::reader::{CellAttributes, ReaderLimits, TerminalCell, TerminalLine, TerminalLines};

use super::scroll_tracker::{CachedRow, ConversationScrollTracker};
use crate::terminal::{Terminal, is_trailing_blank_cell, map_cell_attributes, map_cell_color};

/// Maximum trailing logical terminal lines (scrollback plus screen) extracted
/// for one conversation reader pass. Matches [`ReaderLimits::MAX_PARSED_LINES`].
pub const CONVERSATION_PARSE_WINDOW: usize = ReaderLimits::MAX_PARSED_LINES;

/// Maximum terminal cells retained per logical line during conversation extraction.
pub const CONVERSATION_MAX_CELLS_PER_LINE: usize = ReaderLimits::MAX_CELLS_PER_LINE;

/// Maximum combining characters retained per terminal cell.
pub const CONVERSATION_MAX_COMBINING_SCALARS: usize = ReaderLimits::MAX_COMBINING_SCALARS;

/// Maximum byte length of an OSC 8 hyperlink target retained during extraction.
pub const CONVERSATION_MAX_LINK_BYTES: usize = ReaderLimits::MAX_LINK_BYTES;

/// Maximum distinct hyperlink runs stored in one [`GridSnapshot`].
pub const CONVERSATION_MAX_LINKS_PER_SNAPSHOT: usize = 4_096;

const STYLE_MASK: CellFlags = CellFlags::from_bits_retain(
    CellFlags::BOLD.bits()
        | CellFlags::DIM.bits()
        | CellFlags::ITALIC.bits()
        | CellFlags::UNDERLINE.bits()
        | CellFlags::INVERSE.bits()
        | CellFlags::STRIKEOUT.bits(),
);

/// One contiguous styled byte span inside a grid row's text.
#[derive(Clone, Copy, Debug)]
pub(super) struct SnapshotRun {
    start: u32,
    end: u32,
    fg: Color,
    bg: Color,
    flags: CellFlags,
    /// `0` means no hyperlink; `i + 1` indexes into the row's or snapshot's link table.
    link_index: u32,
    /// Number of non-spacer terminal cells represented by this run.
    cells: u16,
}

/// Owned snapshot of the trailing terminal grid copied under the terminal lock.
///
/// The background worker joins `WRAPLINE`-connected rows into logical
/// [`TerminalLines`] without ever touching the [`Terminal`] or its mutex.
#[derive(Clone, Debug)]
pub struct GridSnapshot {
    pub(crate) alternate_screen: bool,
    pub(crate) base_line: u64,
    history_rows: Vec<Arc<CachedRow>>,
    screen_text: String,
    screen_runs: Vec<SnapshotRun>,
    screen_row_run_ends: Vec<usize>,
    screen_row_wrapped: Vec<bool>,
    screen_links: Vec<Hyperlink>,
}

impl GridSnapshot {
    #[must_use]
    pub(crate) fn alternate_screen() -> Self {
        Self {
            alternate_screen: true,
            base_line: 0,
            history_rows: Vec::new(),
            screen_text: String::new(),
            screen_runs: Vec::new(),
            screen_row_run_ends: Vec::new(),
            screen_row_wrapped: Vec::new(),
            screen_links: Vec::new(),
        }
    }

    /// Whether the terminal was in alternate-screen mode when this snapshot was taken.
    #[must_use]
    pub const fn is_alternate_screen(&self) -> bool {
        self.alternate_screen
    }

    /// Convert this copied grid snapshot into logical [`TerminalLines`] outside
    /// the terminal lock, joining `WRAPLINE`-connected rows and safely cutting
    /// any logical line that exceeds [`CONVERSATION_MAX_CELLS_PER_LINE`].
    #[must_use]
    pub fn into_terminal_lines(self) -> TerminalLines {
        if self.alternate_screen || (self.history_rows.is_empty() && self.screen_row_run_ends.is_empty()) {
            return TerminalLines {
                base_line: self.base_line,
                lines: Vec::new(),
            };
        }

        let mut acc = LogicalLineAccumulator::new(self.history_rows.len() + self.screen_row_run_ends.len());

        for row in &self.history_rows {
            let shared_links = acc.convert_links(&row.links);
            acc.push_row(&row.text, &row.runs, &shared_links, row.wrapped);
        }

        let shared_screen_links = acc.convert_links(&self.screen_links);
        let mut run_start = 0usize;
        for (idx, run_end) in self.screen_row_run_ends.into_iter().enumerate() {
            let row_runs = &self.screen_runs[run_start..run_end];
            run_start = run_end;
            let wrapped = self.screen_row_wrapped.get(idx).copied().unwrap_or(false);
            acc.push_row(&self.screen_text, row_runs, &shared_screen_links, wrapped);
        }

        TerminalLines {
            base_line: self.base_line,
            lines: acc.finish(),
        }
    }
}

struct LogicalLineAccumulator {
    lines: Vec<TerminalLine>,
    cell_buf: Vec<TerminalCell>,
    line_cells: usize,
    line_bytes: usize,
    in_logical_line: bool,
    remaining_links: usize,
    last_link: Option<Arc<str>>,
}

impl LogicalLineAccumulator {
    fn new(row_count: usize) -> Self {
        Self {
            lines: Vec::with_capacity(row_count.min(CONVERSATION_PARSE_WINDOW)),
            cell_buf: Vec::new(),
            line_cells: 0,
            line_bytes: 0,
            in_logical_line: false,
            remaining_links: CONVERSATION_MAX_LINKS_PER_SNAPSHOT,
            last_link: None,
        }
    }

    fn convert_links(&mut self, links: &[Hyperlink]) -> Vec<Arc<str>> {
        if links.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(links.len());
        for link in links {
            let uri = link.uri();
            if let Some(prev) = &self.last_link
                && prev.as_ref() == uri
            {
                out.push(Arc::clone(prev));
                continue;
            }
            if self.remaining_links == 0 {
                break;
            }
            self.remaining_links -= 1;
            let arc: Arc<str> = Arc::from(uri);
            self.last_link = Some(Arc::clone(&arc));
            out.push(arc);
        }
        out
    }

    fn push_row(&mut self, text: &str, row_runs: &[SnapshotRun], shared_links: &[Arc<str>], wrapped: bool) {
        self.in_logical_line = true;
        if self.line_cells < CONVERSATION_MAX_CELLS_PER_LINE && self.line_bytes < ReaderLimits::MAX_LINE_BYTES {
            for run in row_runs {
                if self.line_cells >= CONVERSATION_MAX_CELLS_PER_LINE || self.line_bytes >= ReaderLimits::MAX_LINE_BYTES
                {
                    break;
                }
                let Some(raw_piece) = text.get(run.start as usize..run.end as usize) else {
                    continue;
                };
                let avail_cells = CONVERSATION_MAX_CELLS_PER_LINE - self.line_cells;
                let run_cells = usize::from(run.cells);
                let (cell_piece, used_cells) = if run_cells <= avail_cells {
                    (raw_piece, run_cells)
                } else {
                    (slice_run_to_cells(raw_piece, run_cells, avail_cells), avail_cells)
                };
                let avail_bytes = ReaderLimits::MAX_LINE_BYTES - self.line_bytes;
                let piece = clamp_utf8_prefix(cell_piece, avail_bytes);
                if piece.is_empty() {
                    break;
                }

                let (fg, fg_dim) = map_cell_color(run.fg, true);
                let (bg, _bg_dim) = map_cell_color(run.bg, false);
                let mut attributes = map_cell_attributes(run.flags);
                if fg_dim {
                    attributes.insert(CellAttributes::DIM);
                }
                let link_uri = if run.link_index == 0 {
                    None
                } else {
                    shared_links.get((run.link_index - 1) as usize).cloned()
                };

                self.line_cells += used_cells;
                self.line_bytes += piece.len();
                self.cell_buf.push(TerminalCell {
                    text: piece.to_owned(),
                    fg,
                    bg,
                    attributes,
                    link_uri,
                });
            }
        }

        if !wrapped {
            self.flush_logical_line();
        }
    }

    fn flush_logical_line(&mut self) {
        if self.cell_buf.is_empty() {
            self.lines.push(TerminalLine::from_cells(&[]));
        } else {
            self.lines.push(TerminalLine::from_cells(&self.cell_buf));
            self.cell_buf.clear();
        }
        self.line_cells = 0;
        self.line_bytes = 0;
        self.in_logical_line = false;
    }

    fn finish(mut self) -> Vec<TerminalLine> {
        if self.in_logical_line {
            self.flush_logical_line();
        }
        self.lines
    }
}

/// Snapshot the trailing window of `terminal` under a single short lock.
#[must_use]
pub fn extract_grid_snapshot(terminal: &Terminal, tracker: &mut ConversationScrollTracker) -> GridSnapshot {
    terminal.with_term_lock(|term| extract_grid_snapshot_from_term(term, tracker))
}

/// Snapshot the trailing window of a locked `alacritty_terminal::Term`.
#[must_use]
pub fn extract_grid_snapshot_from_term<T>(term: &Term<T>, tracker: &mut ConversationScrollTracker) -> GridSnapshot {
    let alt_screen = term.mode().contains(TermMode::ALT_SCREEN);
    let grid = term.grid();
    let update = tracker.update(grid, alt_screen);
    if alt_screen {
        return GridSnapshot::alternate_screen();
    }

    let hist = grid.history_size();
    let screen = grid.screen_lines();
    let grid_cols = grid.columns();
    let cols = grid_cols.min(CONVERSATION_MAX_CELLS_PER_LINE);
    let base_logical_line_no = tracker.base_logical_line_no();

    if cols == 0 || (hist == 0 && screen == 0) {
        return empty_snapshot(base_logical_line_no);
    }

    let dropped_hist = tracker.dropped_prefix_rows().min(hist);
    let screen_start = find_screen_start(grid, screen, grid_cols, tracker.dropping_partial_into_screen());
    let (effective_hist, effective_screen) = trim_trailing_blanks(
        grid,
        cols,
        hist,
        dropped_hist,
        screen,
        screen_start,
        tracker.history_wrapped(),
    );

    let valid_hist_len = effective_hist.saturating_sub(dropped_hist);
    let valid_screen_len = effective_screen.saturating_sub(screen_start);
    if valid_hist_len.saturating_add(valid_screen_len) == 0 {
        return empty_snapshot(base_logical_line_no);
    }

    let mut screen_wrapped = Vec::with_capacity(valid_screen_len);
    for screen_row in screen_start..effective_screen {
        let row = &grid[Line(i32::try_from(screen_row).unwrap_or(i32::MAX))];
        screen_wrapped.push(row_is_wrapped(row, grid_cols));
    }

    let (total_logical, window_start_row) = {
        let hist_wrapped = tracker.history_wrapped();
        compute_logical_window(hist_wrapped, dropped_hist, valid_hist_len, &screen_wrapped)
    };
    tracker.observe_max_logical_line(base_logical_line_no.saturating_add(total_logical as u64));

    let take_logical = total_logical.min(CONVERSATION_PARSE_WINDOW);
    let skip_logical = total_logical.saturating_sub(take_logical);
    let base_line = base_logical_line_no.saturating_add(skip_logical as u64);

    let (hist_start, screen_copy_start) = if window_start_row < valid_hist_len {
        (dropped_hist + window_start_row, screen_start)
    } else {
        (effective_hist, screen_start + (window_start_row - valid_hist_len))
    };

    let needed_from_bottom = if hist_start < effective_hist {
        hist.saturating_sub(hist_start)
    } else {
        0
    };
    tracker.sync_history_cache(grid, cols, grid_cols, hist, needed_from_bottom, update);
    let history_rows = tracker.history_rows_range(grid, cols, grid_cols, hist, hist_start, effective_hist);

    let screen_copy_len = effective_screen.saturating_sub(screen_copy_start);
    let mut screen_text = String::with_capacity(screen_copy_len.saturating_mul(cols.min(128)));
    let mut screen_runs = Vec::with_capacity(screen_copy_len.saturating_mul(2));
    let mut screen_row_run_ends = Vec::with_capacity(screen_copy_len);
    let mut screen_row_wrapped = Vec::with_capacity(screen_copy_len);
    let mut screen_links = Vec::new();

    for screen_row in screen_copy_start..effective_screen {
        let row = &grid[Line(i32::try_from(screen_row).unwrap_or(i32::MAX))];
        let wrapped = screen_wrapped[screen_row - screen_start] && screen_row + 1 < effective_screen;
        let end = if wrapped { cols } else { trimmed_row_end(row, cols) };
        copy_row_runs(
            row,
            end,
            &mut screen_text,
            &mut screen_runs,
            &mut screen_links,
            CONVERSATION_MAX_LINKS_PER_SNAPSHOT,
        );
        screen_row_run_ends.push(screen_runs.len());
        screen_row_wrapped.push(wrapped);
    }

    GridSnapshot {
        alternate_screen: false,
        base_line,
        history_rows,
        screen_text,
        screen_runs,
        screen_row_run_ends,
        screen_row_wrapped,
        screen_links,
    }
}

fn find_screen_start(
    grid: &alacritty_terminal::grid::Grid<Cell>,
    screen: usize,
    grid_cols: usize,
    dropping_partial: bool,
) -> usize {
    if !dropping_partial {
        return 0;
    }
    let mut screen_start = 0usize;
    while screen_start < screen {
        let row = &grid[Line(i32::try_from(screen_start).unwrap_or(i32::MAX))];
        let wrapped = row_is_wrapped(row, grid_cols);
        screen_start += 1;
        if !wrapped {
            break;
        }
    }
    screen_start
}

fn trim_trailing_blanks(
    grid: &alacritty_terminal::grid::Grid<Cell>,
    cols: usize,
    hist: usize,
    dropped_hist: usize,
    screen: usize,
    screen_start: usize,
    hist_wrapped: &VecDeque<bool>,
) -> (usize, usize) {
    // Trim trailing completely blank screen rows before sizing the logical parse window
    // so blank viewport rows below the cursor do not shift `base_line` on resize.
    let mut effective_screen = screen;
    while effective_screen > screen_start {
        let screen_row = effective_screen - 1;
        let row = &grid[Line(i32::try_from(screen_row).unwrap_or(i32::MAX))];
        if trimmed_row_end(row, cols) > 0 {
            break;
        }
        effective_screen -= 1;
    }

    let mut effective_hist = hist;
    if effective_screen == screen_start {
        while effective_hist > dropped_hist {
            let idx = effective_hist - 1;
            let prev_wrapped = idx > dropped_hist && hist_wrapped.get(idx - 1).copied().unwrap_or(false);
            if prev_wrapped {
                break;
            }
            let dist = hist - idx;
            let row = &grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))];
            if trimmed_row_end(row, cols) > 0 {
                break;
            }
            effective_hist -= 1;
        }
    }
    (effective_hist, effective_screen)
}

fn empty_snapshot(base_line: u64) -> GridSnapshot {
    GridSnapshot {
        alternate_screen: false,
        base_line,
        history_rows: Vec::new(),
        screen_text: String::new(),
        screen_runs: Vec::new(),
        screen_row_run_ends: Vec::new(),
        screen_row_wrapped: Vec::new(),
        screen_links: Vec::new(),
    }
}

/// Count total logical lines across `[dropped_hist..dropped_hist+valid_hist_len]`
/// followed by `screen_wrapped`, and return `(total_logical, window_start_row)`
/// where `window_start_row` is the 0-based row offset of the first logical line
/// in the trailing `CONVERSATION_PARSE_WINDOW` window.
fn compute_logical_window(
    hist_wrapped: &VecDeque<bool>,
    dropped_hist: usize,
    valid_hist_len: usize,
    screen_wrapped: &[bool],
) -> (usize, usize) {
    let total_rows = valid_hist_len + screen_wrapped.len();
    if total_rows == 0 {
        return (0, 0);
    }
    let wrapped_at = |idx: usize| -> bool {
        if idx < valid_hist_len {
            hist_wrapped.get(dropped_hist + idx).copied().unwrap_or(false)
        } else {
            screen_wrapped.get(idx - valid_hist_len).copied().unwrap_or(false)
        }
    };

    let mut total_logical = 1usize;
    for idx in 0..(total_rows - 1) {
        if !wrapped_at(idx) {
            total_logical += 1;
        }
    }

    if total_logical <= CONVERSATION_PARSE_WINDOW {
        return (total_logical, 0);
    }

    let skip_logical = total_logical - CONVERSATION_PARSE_WINDOW;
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

/// Extract `terminal` directly into [`TerminalLines`], releasing the terminal
/// lock before converting cells.
#[must_use]
pub fn extract_terminal_lines(terminal: &Terminal, tracker: &mut ConversationScrollTracker) -> TerminalLines {
    extract_grid_snapshot(terminal, tracker).into_terminal_lines()
}

#[inline]
pub(super) fn row_is_wrapped(row: &Row<Cell>, grid_cols: usize) -> bool {
    grid_cols > 0 && row[Column(grid_cols - 1)].flags.contains(CellFlags::WRAPLINE)
}

pub(super) fn copy_row_runs(
    row: &Row<Cell>,
    end: usize,
    text: &mut String,
    runs: &mut Vec<SnapshotRun>,
    links: &mut Vec<Hyperlink>,
    max_links: usize,
) {
    if end == 0 {
        return;
    }
    let row_text_start = text.len();
    let row_runs_start = runs.len();
    let mut cur_run: Option<SnapshotRun> = None;

    for col in 0..end {
        let cell = &row[Column(col)];
        let flags = cell.flags;
        if flags.intersects(CellFlags::WIDE_CHAR_SPACER | CellFlags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let row_bytes = text.len() - row_text_start;
        if row_bytes >= ReaderLimits::MAX_LINE_BYTES {
            break;
        }

        let code = u32::from(cell.c);
        let is_printable_ascii = (0x20..0x7f).contains(&code);
        let hidden = flags.contains(CellFlags::HIDDEN) || (!is_printable_ascii && (code < 0x20 || cell.c.is_control()));
        let ch = if hidden { ' ' } else { cell.c };
        if row_bytes + ch.len_utf8() > ReaderLimits::MAX_LINE_BYTES {
            break;
        }

        let span_start = text.len();
        text.push(ch);
        if let Some(extra) = cell.zerowidth() {
            for &comb in extra.iter().take(CONVERSATION_MAX_COMBINING_SCALARS) {
                if !comb.is_control() && (text.len() - row_text_start) + comb.len_utf8() <= ReaderLimits::MAX_LINE_BYTES
                {
                    text.push(comb);
                }
            }
        }
        let span_end = text.len();

        let style_flags = flags & STYLE_MASK;
        let link_index = if hidden { 0 } else { copy_link(cell, links, max_links) };

        let Ok(end_u32) = u32::try_from(span_end) else {
            break;
        };
        if let Some(ref mut run) = cur_run
            && run.end as usize == span_start
            && run.fg == cell.fg
            && run.bg == cell.bg
            && run.flags == style_flags
            && run.link_index == link_index
            && run.cells < u16::MAX
        {
            run.end = end_u32;
            run.cells += 1;
        } else {
            if let Some(prev) = cur_run.take()
                && runs.len() - row_runs_start < ReaderLimits::MAX_RUNS_PER_LINE
            {
                runs.push(prev);
            }
            if runs.len() - row_runs_start < ReaderLimits::MAX_RUNS_PER_LINE
                && let Ok(start_u32) = u32::try_from(span_start)
            {
                cur_run = Some(SnapshotRun {
                    start: start_u32,
                    end: end_u32,
                    fg: cell.fg,
                    bg: cell.bg,
                    flags: style_flags,
                    link_index,
                    cells: 1,
                });
            }
        }
    }

    if let Some(last) = cur_run
        && runs.len() - row_runs_start < ReaderLimits::MAX_RUNS_PER_LINE
    {
        runs.push(last);
    }
}

pub(super) fn trimmed_row_end(row: &Row<Cell>, cols: usize) -> usize {
    let mut end = cols;
    while end > 0 && is_trailing_blank_cell(&row[Column(end - 1)]) {
        end -= 1;
    }
    end
}

fn slice_run_to_cells(piece: &str, total_cells: usize, max_cells: usize) -> &str {
    if max_cells == 0 {
        return "";
    }
    if piece.is_ascii() {
        return &piece[..max_cells.min(piece.len())];
    }
    if piece.chars().count() == total_cells {
        return match piece.char_indices().nth(max_cells) {
            Some((byte_idx, _)) => &piece[..byte_idx],
            None => piece,
        };
    }
    let mut base_seen = 0usize;
    for (byte_idx, ch) in piece.char_indices() {
        if !is_combining_scalar(ch) {
            if base_seen == max_cells {
                return &piece[..byte_idx];
            }
            base_seen += 1;
        }
    }
    piece
}

fn is_combining_scalar(ch: char) -> bool {
    matches!(
        ch,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FE20}'..='\u{FE2F}'
            | '\u{200C}'..='\u{200D}'
    )
}

fn clamp_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn copy_link(cell: &Cell, links: &mut Vec<Hyperlink>, max_links: usize) -> u32 {
    let Some(link) = cell.hyperlink() else {
        return 0;
    };
    if link.uri().len() > CONVERSATION_MAX_LINK_BYTES {
        return 0;
    }
    if let Some(last) = links.last()
        && last.uri() == link.uri()
    {
        return u32::try_from(links.len()).unwrap_or(0);
    }
    if links.len() >= max_links {
        return 0;
    }
    links.push(link);
    u32::try_from(links.len()).unwrap_or(0)
}

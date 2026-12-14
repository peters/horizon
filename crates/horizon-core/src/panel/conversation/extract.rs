//! Public extraction limits, [`GridSnapshot`], and off-lock conversion into
//! [`horizon_conversation::reader::TerminalLines`].
//!
//! Locking discipline: [`extract_grid_snapshot`] acquires the terminal mutex
//! once, copies at most [`conversation_lock_row_budget`] grid rows in a single
//! pass via [`super::grid_copy::copy_bounded_grid_from_term`], and drops the
//! lock before any scroll-tracker anchor hashing, reflow matching, `WRAPLINE`
//! logical-line joining, or [`TerminalLine`] conversion runs.

use std::sync::Arc;

use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::{Flags as CellFlags, Hyperlink};
use alacritty_terminal::vte::ansi::Color;
use horizon_conversation::reader::{CellAttributes, ReaderLimits, TerminalCell, TerminalLine, TerminalLines};

use super::grid_copy::{RawGridCopy, copy_bounded_grid_from_term};
use super::scroll_tracker::{CachedRow, ConversationScrollTracker, TrackerTransition};
use crate::terminal::{ReplayStart, Terminal, map_cell_attributes, map_cell_color};

/// Maximum trailing logical terminal lines (scrollback plus screen) extracted
/// for one conversation reader pass. Matches [`ReaderLimits::MAX_PARSED_LINES`].
pub const CONVERSATION_PARSE_WINDOW: usize = ReaderLimits::MAX_PARSED_LINES;

/// Hard upper bound on terminal grid rows read under the terminal lock during a
/// single snapshot update, regardless of scrollback history size.
pub const CONVERSATION_MAX_SNAPSHOT_ROWS: usize = 2_048;

/// Hard upper bound on terminal grid cells read under the terminal lock during
/// a single snapshot update so wide-terminal column resizes stay under 1 ms in
/// release builds regardless of scrollback history size.
pub const CONVERSATION_MAX_LOCK_CELLS: usize = 100_000;

/// Maximum grid rows that may be read under the terminal lock for a terminal of
/// `cols` columns (bounded by both [`CONVERSATION_MAX_SNAPSHOT_ROWS`] and
/// [`CONVERSATION_MAX_LOCK_CELLS`]).
#[must_use]
pub const fn conversation_lock_row_budget(cols: usize) -> usize {
    if cols == 0 {
        return 0;
    }
    let by_cells = CONVERSATION_MAX_LOCK_CELLS / cols;
    if by_cells == 0 {
        1
    } else if by_cells < CONVERSATION_MAX_SNAPSHOT_ROWS {
        by_cells
    } else {
        CONVERSATION_MAX_SNAPSHOT_ROWS
    }
}

/// Maximum terminal cells retained per logical line during conversation extraction.
pub const CONVERSATION_MAX_CELLS_PER_LINE: usize = ReaderLimits::MAX_CELLS_PER_LINE;

/// Maximum combining characters retained per terminal cell.
pub const CONVERSATION_MAX_COMBINING_SCALARS: usize = ReaderLimits::MAX_COMBINING_SCALARS;

/// Maximum byte length of an OSC 8 hyperlink target retained during extraction.
pub const CONVERSATION_MAX_LINK_BYTES: usize = ReaderLimits::MAX_LINK_BYTES;

/// Maximum distinct hyperlink runs stored in one [`GridSnapshot`].
pub const CONVERSATION_MAX_LINKS_PER_SNAPSHOT: usize = 4_096;

/// One contiguous styled byte span inside a grid row's text.
#[derive(Clone, Copy, Debug)]
pub(super) struct SnapshotRun {
    pub(super) start: u32,
    pub(super) end: u32,
    pub(super) fg: Color,
    pub(super) bg: Color,
    pub(super) flags: CellFlags,
    /// `0` means no hyperlink; `i + 1` indexes into the row's link table.
    pub(super) link_index: u32,
    /// Number of non-spacer terminal cells represented by this run.
    pub(super) cells: u16,
}

/// Converted logical lines alongside exact per-line physical scrollback row
/// origins for worker-side paged history coordination.
pub(crate) struct ExtractedTerminalLines {
    pub(crate) lines: TerminalLines,
    pub(crate) line_start_hrows: Vec<Option<u64>>,
    pub(crate) tail_hist_start_hrow: u64,
    pub(crate) total_hist_rows_pushed: u64,
    pub(crate) min_surviving_hrow: u64,
}

/// Owned snapshot of the trailing terminal grid copied under the terminal lock.
///
/// The background worker joins `WRAPLINE`-connected rows into logical
/// [`TerminalLines`] without ever touching the [`Terminal`] or its mutex.
#[derive(Clone, Debug)]
pub struct GridSnapshot {
    pub(super) replay_start: ReplayStart,
    pub(crate) alternate_screen: bool,
    pub(crate) base_line: u64,
    pub(crate) transition: TrackerTransition,
    pub(crate) total_hist_rows_pushed: u64,
    pub(crate) min_surviving_hrow: u64,
    pub(crate) tail_hist_start_hrow: u64,
    pub(super) history_rows: Vec<Arc<CachedRow>>,
    pub(super) screen_rows: Vec<CachedRow>,
}

impl GridSnapshot {
    #[must_use]
    pub(crate) fn with_replay_start(mut self, start: ReplayStart) -> Self {
        self.replay_start = start;
        self
    }

    #[must_use]
    pub(crate) fn alternate_screen() -> Self {
        Self {
            replay_start: ReplayStart::Ordinary,
            alternate_screen: true,
            base_line: 0,
            transition: TrackerTransition::AlternateScreen,
            total_hist_rows_pushed: 0,
            min_surviving_hrow: 0,
            tail_hist_start_hrow: 0,
            history_rows: Vec::new(),
            screen_rows: Vec::new(),
        }
    }

    #[must_use]
    pub(super) fn empty(
        base_line: u64,
        transition: TrackerTransition,
        total_hist_rows_pushed: u64,
        min_surviving_hrow: u64,
    ) -> Self {
        Self {
            replay_start: ReplayStart::Ordinary,
            alternate_screen: false,
            base_line,
            transition,
            total_hist_rows_pushed,
            min_surviving_hrow,
            tail_hist_start_hrow: total_hist_rows_pushed,
            history_rows: Vec::new(),
            screen_rows: Vec::new(),
        }
    }

    /// Whether the terminal was in alternate-screen mode when this snapshot was taken.
    #[must_use]
    pub const fn is_alternate_screen(&self) -> bool {
        self.alternate_screen
    }

    /// Transition classification reported by [`ConversationScrollTracker`] for
    /// this snapshot.
    #[must_use]
    pub const fn transition(&self) -> TrackerTransition {
        self.transition
    }

    /// Physical row extent of the live tail: `(has_more_above, unloaded_older_rows, loaded_history_rows)`.
    #[must_use]
    pub(crate) fn tail_history_extent(&self) -> (bool, usize, usize) {
        let unloaded = self.tail_hist_start_hrow.saturating_sub(self.min_surviving_hrow);
        let unloaded_usize = usize::try_from(unloaded).unwrap_or(usize::MAX);
        let loaded = self.history_rows.len().saturating_add(self.screen_rows.len());
        (unloaded > 0, unloaded_usize, loaded)
    }

    /// Convert this copied grid snapshot into logical [`TerminalLines`] outside
    /// the terminal lock, joining `WRAPLINE`-connected rows and safely cutting
    /// any logical line that exceeds [`CONVERSATION_MAX_CELLS_PER_LINE`].
    #[must_use]
    pub fn into_terminal_lines(self) -> TerminalLines {
        self.into_terminal_lines_with_hrows().lines
    }

    /// Convert this copied grid snapshot into logical [`TerminalLines`] plus
    /// exact per-line starting physical scrollback row indices for worker-side
    /// paged history tracking.
    #[must_use]
    pub(crate) fn into_terminal_lines_with_hrows(self) -> ExtractedTerminalLines {
        if self.alternate_screen || (self.history_rows.is_empty() && self.screen_rows.is_empty()) {
            return ExtractedTerminalLines {
                lines: TerminalLines {
                    base_line: self.base_line,
                    lines: Vec::new(),
                },
                line_start_hrows: Vec::new(),
                tail_hist_start_hrow: self.tail_hist_start_hrow,
                total_hist_rows_pushed: self.total_hist_rows_pushed,
                min_surviving_hrow: self.min_surviving_hrow,
            };
        }

        let mut acc = LogicalLineAccumulator::new(self.history_rows.len() + self.screen_rows.len());

        let has_screen = !self.screen_rows.is_empty();
        let hist_len = self.history_rows.len();
        for (idx, row) in self.history_rows.iter().enumerate() {
            let row_hrow = self.tail_hist_start_hrow.saturating_add(idx as u64);
            let wrapped = row.wrapped && (has_screen || idx + 1 < hist_len);
            if !acc.in_logical_line && !wrapped && row.links.is_empty() {
                let line = row
                    .cached_line
                    .get_or_init(|| convert_standalone_row(&row.text, &row.runs));
                acc.lines.push(line.clone());
                acc.line_start_hrows.push(Some(row_hrow));
                continue;
            }
            if !acc.in_logical_line {
                acc.current_start_hrow = Some(row_hrow);
            }
            let shared_links = acc.convert_links(&row.links);
            acc.push_row(&row.text, &row.runs, &shared_links, wrapped);
        }

        let screen_len = self.screen_rows.len();
        for (idx, row) in self.screen_rows.into_iter().enumerate() {
            if !acc.in_logical_line {
                acc.current_start_hrow = None;
            }
            let shared_links = acc.convert_links(&row.links);
            let wrapped = row.wrapped && idx + 1 < screen_len;
            acc.push_row(&row.text, &row.runs, &shared_links, wrapped);
        }

        let (mut lines, line_start_hrows) = acc.finish(self.tail_hist_start_hrow);
        mark_replay_fragment(&mut lines, self.replay_start);
        ExtractedTerminalLines {
            lines: TerminalLines {
                base_line: self.base_line,
                lines,
            },
            line_start_hrows,
            tail_hist_start_hrow: self.tail_hist_start_hrow,
            total_hist_rows_pushed: self.total_hist_rows_pushed,
            min_surviving_hrow: self.min_surviving_hrow,
        }
    }
}

/// The first retained row of a replay can carry a control fragment even
/// when it has physical row zero. Mark only the worker's copy.
pub(super) fn mark_replay_fragment(lines: &mut [TerminalLine], start: ReplayStart) {
    if let Some(first) = lines.first_mut()
        && start.matches_fragment(&first.text)
    {
        first.mark_preceded();
    }
}

/// Convert chronological scrollback [`CachedRow`]s (starting at physical row
/// `start_hrow`) into logical [`TerminalLine`]s and their exact starting
/// physical scrollback row indices using the shared accumulator rules.
pub(super) fn convert_history_rows_to_lines(rows: &[CachedRow], start_hrow: u64) -> (Vec<TerminalLine>, Vec<u64>) {
    if rows.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut acc = LogicalLineAccumulator::new(rows.len());
    let len = rows.len();
    for (idx, row) in rows.iter().enumerate() {
        let row_hrow = start_hrow.saturating_add(idx as u64);
        let wrapped = row.wrapped && idx + 1 < len;
        if !acc.in_logical_line && !wrapped && row.links.is_empty() {
            let line = row
                .cached_line
                .get_or_init(|| convert_standalone_row(&row.text, &row.runs));
            acc.lines.push(line.clone());
            acc.line_start_hrows.push(Some(row_hrow));
            continue;
        }
        if !acc.in_logical_line {
            acc.current_start_hrow = Some(row_hrow);
        }
        let shared_links = acc.convert_links(&row.links);
        acc.push_row(&row.text, &row.runs, &shared_links, wrapped);
    }
    let (lines, hrows_opt) = acc.finish(start_hrow);
    let hrows = hrows_opt.into_iter().map(|h| h.unwrap_or(start_hrow)).collect();
    (lines, hrows)
}

struct LogicalLineAccumulator {
    lines: Vec<TerminalLine>,
    line_start_hrows: Vec<Option<u64>>,
    current_start_hrow: Option<u64>,
    cell_buf: Vec<TerminalCell>,
    line_cells: usize,
    line_bytes: usize,
    in_logical_line: bool,
    remaining_links: usize,
    last_link: Option<Arc<str>>,
}

impl LogicalLineAccumulator {
    fn new(row_count: usize) -> Self {
        let cap = row_count.min(CONVERSATION_PARSE_WINDOW);
        Self {
            lines: Vec::with_capacity(cap),
            line_start_hrows: Vec::with_capacity(cap),
            current_start_hrow: None,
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
        self.line_start_hrows.push(self.current_start_hrow.take());
        self.line_cells = 0;
        self.line_bytes = 0;
        self.in_logical_line = false;
    }

    fn finish(mut self, first_hrow: u64) -> (Vec<TerminalLine>, Vec<Option<u64>>) {
        if self.in_logical_line {
            self.flush_logical_line();
        }
        // Page joins, eviction and release can make any retained line the
        // first of a new window. Never mutate the shared row cache.
        for line in self.lines.iter_mut().skip(usize::from(first_hrow == 0)) {
            line.mark_preceded();
        }
        (self.lines, self.line_start_hrows)
    }
}

fn convert_standalone_row(text: &str, row_runs: &[SnapshotRun]) -> TerminalLine {
    if row_runs.is_empty() {
        return TerminalLine::from_cells(&[]);
    }
    let mut cell_buf = Vec::with_capacity(row_runs.len());
    let mut line_cells = 0usize;
    let mut line_bytes = 0usize;
    for run in row_runs {
        if line_cells >= CONVERSATION_MAX_CELLS_PER_LINE || line_bytes >= ReaderLimits::MAX_LINE_BYTES {
            break;
        }
        let Some(raw_piece) = text.get(run.start as usize..run.end as usize) else {
            continue;
        };
        let avail_cells = CONVERSATION_MAX_CELLS_PER_LINE - line_cells;
        let run_cells = usize::from(run.cells);
        let (cell_piece, used_cells) = if run_cells <= avail_cells {
            (raw_piece, run_cells)
        } else {
            (slice_run_to_cells(raw_piece, run_cells, avail_cells), avail_cells)
        };
        let avail_bytes = ReaderLimits::MAX_LINE_BYTES - line_bytes;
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
        line_cells += used_cells;
        line_bytes += piece.len();
        cell_buf.push(TerminalCell {
            text: piece.to_owned(),
            fg,
            bg,
            attributes,
            link_uri: None,
        });
    }
    TerminalLine::from_cells(&cell_buf)
}

/// Snapshot the trailing window of `terminal` under a single bounded lock,
/// then resolve scroll tracking and reflow anchors outside the lock.
#[must_use]
pub fn extract_grid_snapshot(terminal: &Terminal, tracker: &mut ConversationScrollTracker) -> GridSnapshot {
    if terminal.is_synced_mirror_alt_screen() {
        return tracker.finish_snapshot(RawGridCopy::alternate_screen());
    }
    let raw = terminal.with_term_lock(|term| copy_bounded_grid_from_term(term, tracker));
    tracker.finish_snapshot(raw).with_replay_start(terminal.replay_start)
}

/// Snapshot the trailing window of a locked `alacritty_terminal::Term`.
#[must_use]
pub fn extract_grid_snapshot_from_term<T>(term: &Term<T>, tracker: &mut ConversationScrollTracker) -> GridSnapshot {
    let raw = copy_bounded_grid_from_term(term, tracker);
    tracker.finish_snapshot(raw)
}

/// Extract `terminal` directly into [`TerminalLines`], releasing the terminal
/// lock before anchor resolution and cell conversion.
#[must_use]
pub fn extract_terminal_lines(terminal: &Terminal, tracker: &mut ConversationScrollTracker) -> TerminalLines {
    extract_grid_snapshot(terminal, tracker).into_terminal_lines()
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

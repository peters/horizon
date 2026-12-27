use std::collections::VecDeque;
use std::sync::PoisonError;

use alacritty_terminal::grid::{Dimensions as _, Grid};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::{Term, TermMode};

use super::clear_keep::resize_below_mark;
use super::{Terminal, row_ptr_token};
use crate::panel::conversation::{row_content_hash, row_is_wrapped};

/// Direction for stepping between submitted-input line marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineMarkStep {
    Older,
    Newer,
}

/// Target returned by [`Terminal::step_line_mark`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineMarkJump {
    Line { line_index: usize, total_lines: usize },
    Bottom,
}

/// Witness of the rows above the screen at the last sync.
///
/// History rows are immutable, so the newest one carries a content hash. With
/// no history every row can still change, and only the pointer token of the
/// top screen row is stable.
#[derive(Clone, Copy)]
pub(super) enum Probe {
    History { ptr_tok: usize, content_hash: u64 },
    ScreenTop { ptr_tok: usize },
}

pub(super) struct LineMarks {
    marks: VecDeque<u64>,
    screen_top: u64,
    history: usize,
    probe: Probe,
    active: Option<u64>,
    generation: u64,
    has_non_newline_input: bool,
}

impl LineMarks {
    const MAX_MARKS: usize = 512;
    const INITIAL_SCREEN_TOP: u64 = 1_u64 << 32;

    fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    fn clear_marks(&mut self, history_now: usize, probe: Probe) {
        let had_marks = !self.marks.is_empty();
        self.marks.clear();
        self.active = None;
        self.history = history_now;
        self.probe = probe;
        if had_marks {
            self.bump_generation();
        }
    }

    fn trim_to_bounds(&mut self, history_now: usize, screen_lines: usize) -> bool {
        let oldest_abs = self.screen_top.saturating_sub(usize_to_u64(history_now));
        let newest_abs = self.screen_top.saturating_add(usize_to_u64(screen_lines));
        let mut changed = false;
        while self.marks.front().is_some_and(|&abs| abs < oldest_abs) {
            self.marks.pop_front();
            changed = true;
        }
        while self.marks.back().is_some_and(|&abs| abs >= newest_abs) {
            self.marks.pop_back();
            changed = true;
        }
        if self.active.is_some_and(|abs| abs < oldest_abs || abs >= newest_abs) {
            self.active = None;
        }
        changed
    }

    pub(super) fn sync<T>(&mut self, term: &Term<T>, scrollback_limit: usize) {
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let grid = term.grid();
        let history_now = grid.history_size();
        if self.marks.is_empty() {
            self.history = history_now;
            self.probe = grid_probe(grid);
            return;
        }

        let scrolled = match self.probe {
            Probe::History { ptr_tok, content_hash } => find_probe_in_history(grid, history_now, ptr_tok, content_hash),
            // The old top screen row is the oldest stored row while the history
            // only grew. Another row there means that the program cleared the
            // scrollback, or that the history rotated the row out.
            Probe::ScreenTop { ptr_tok } => (history_now < scrollback_limit
                && oldest_row_ptr_token(grid, history_now) == ptr_tok)
                .then_some(history_now),
        };

        let Some(scrolled) = scrolled else {
            self.clear_marks(history_now, grid_probe(grid));
            return;
        };

        let mut changed = false;
        if scrolled > 0 {
            self.screen_top = self.screen_top.saturating_add(usize_to_u64(scrolled));
            changed = true;
        }
        let oldest_abs = self.screen_top.saturating_sub(usize_to_u64(history_now));
        while self.marks.front().is_some_and(|&abs| abs < oldest_abs) {
            self.marks.pop_front();
            changed = true;
        }
        if self.active.is_some_and(|abs| abs < oldest_abs) {
            self.active = None;
        }
        self.history = history_now;
        self.probe = grid_probe(grid);
        if changed {
            self.bump_generation();
        }
    }

    /// Returns whether this write submits a line. Needs no terminal lock, so
    /// ordinary key input does not contend with the PTY reader.
    fn note_bytes(&mut self, bytes: &[u8]) -> bool {
        if bytes.iter().any(|&b| b != b'\r' && b != b'\n') {
            self.has_non_newline_input = true;
        }
        if !matches!(bytes.last(), Some(b'\r' | b'\n')) || !self.has_non_newline_input {
            return false;
        }
        self.has_non_newline_input = false;
        true
    }

    fn mark_cursor_line<T>(&mut self, term: &Term<T>, scrollback_limit: usize) {
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        self.sync(term, scrollback_limit);
        let grid = term.grid();
        let cols = grid.columns();
        let top_line = history_top_line(grid.history_size());
        let row = walk_to_logical_line_start(grid, grid.cursor.point.line.0, top_line, cols);
        let abs = abs_row_of(self.screen_top, Line(row));
        self.insert_mark(abs);
    }

    fn insert_mark(&mut self, abs: u64) {
        if self.marks.back() == Some(&abs) {
            return;
        }
        if self.marks.back().is_none_or(|&last| abs > last) {
            self.marks.push_back(abs);
        } else if let Err(pos) = self.marks.binary_search(&abs) {
            self.marks.insert(pos, abs);
        } else {
            return;
        }
        while self.marks.len() > Self::MAX_MARKS {
            if let Some(dropped) = self.marks.pop_front()
                && self.active == Some(dropped)
            {
                self.active = None;
            }
        }
        self.bump_generation();
    }

    pub(super) fn before_resize<T>(
        &mut self,
        term: &Term<T>,
        scrollback_limit: usize,
        old_cols: u16,
        new_cols: u16,
    ) -> ResizeSnapshot {
        if term.mode().contains(TermMode::ALT_SCREEN) {
            if !self.marks.is_empty() {
                self.marks.clear();
                self.active = None;
                self.bump_generation();
                return ResizeSnapshot::Cleared;
            }
            return ResizeSnapshot::Empty;
        }

        self.sync(term, scrollback_limit);
        if self.marks.is_empty() {
            return ResizeSnapshot::Empty;
        }

        if old_cols == new_cols {
            return ResizeSnapshot::RowsOnly {
                probe: self.probe,
                probe_abs: self.screen_top.saturating_sub(1),
            };
        }

        self.capture_reflow_snapshot(term.grid())
    }

    fn capture_reflow_snapshot(&self, grid: &Grid<Cell>) -> ResizeSnapshot {
        let cols = grid.columns();
        let cursor_row = grid.cursor.point.line.0;
        let top_line = history_top_line(grid.history_size());
        let mut mark_rows = Vec::with_capacity(self.marks.len());
        let mut above_count = 0usize;
        let mut active_index = None;
        for &abs in &self.marks {
            let Some(line) = line_of_abs_row(self.screen_top, abs) else {
                continue;
            };
            if self.active == Some(abs) {
                active_index = Some(mark_rows.len());
            }
            let row = line.0.max(top_line);
            mark_rows.push(row);
            if row <= cursor_row {
                above_count = mark_rows.len();
            }
        }

        let mut entries = vec![ReflowMark::AboveCursor { logical_ends: 0 }; mark_rows.len()];
        let mut scan_row = cursor_row;
        let mut ends = 0usize;
        for idx in (0..above_count).rev() {
            let target = mark_rows[idx];
            while scan_row > target {
                scan_row -= 1;
                if !row_is_wrapped(&grid[Line(scan_row)], cols) {
                    ends += 1;
                }
            }
            entries[idx] = ReflowMark::AboveCursor { logical_ends: ends };
        }
        for idx in above_count..mark_rows.len() {
            entries[idx] = ReflowMark::AtOrBelowCursor {
                row_offset: mark_rows[idx].saturating_sub(cursor_row),
            };
        }

        ResizeSnapshot::Reflow {
            entries,
            above_count,
            active_index,
        }
    }

    pub(super) fn after_resize<T>(&mut self, term: &Term<T>, snapshot: ResizeSnapshot) {
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let grid = term.grid();
        let history_now = grid.history_size();
        let screen_lines = grid.screen_lines();

        match snapshot {
            ResizeSnapshot::Empty | ResizeSnapshot::Cleared => {
                self.history = history_now;
                self.probe = grid_probe(grid);
            }
            ResizeSnapshot::RowsOnly { probe, probe_abs } => {
                self.finish_rows_only_resize(grid, history_now, screen_lines, probe, probe_abs);
            }
            ResizeSnapshot::Reflow {
                entries,
                above_count,
                active_index,
            } => {
                self.finish_reflow_resize(grid, history_now, screen_lines, &entries, above_count, active_index);
            }
        }
    }

    fn finish_rows_only_resize(
        &mut self,
        grid: &Grid<Cell>,
        history_now: usize,
        screen_lines: usize,
        probe: Probe,
        probe_abs: u64,
    ) {
        let new_screen_top = match probe {
            Probe::History { ptr_tok, content_hash } => {
                let Some(found) = find_probe_anywhere(grid, history_now, screen_lines, ptr_tok, content_hash) else {
                    self.clear_marks(history_now, grid_probe(grid));
                    return;
                };
                if found.0 >= 0 {
                    probe_abs.saturating_sub(u64::from(found.0.unsigned_abs()))
                } else {
                    probe_abs.saturating_add(u64::from(found.0.unsigned_abs()))
                }
            }
            Probe::ScreenTop { .. } => self.screen_top.saturating_add(usize_to_u64(history_now)),
        };

        let mut changed = new_screen_top != self.screen_top;
        self.screen_top = new_screen_top;
        changed |= self.trim_to_bounds(history_now, screen_lines);
        self.history = history_now;
        self.probe = grid_probe(grid);
        if changed {
            self.bump_generation();
        }
    }

    fn finish_reflow_resize(
        &mut self,
        grid: &Grid<Cell>,
        history_now: usize,
        screen_lines: usize,
        entries: &[ReflowMark],
        above_count: usize,
        active_index: Option<usize>,
    ) {
        let cols = grid.columns();
        let top_line = history_top_line(history_now);
        let cursor_row = grid.cursor.point.line.0;
        let mut resolved = vec![None; entries.len()];

        if above_count > 0 {
            let mut line_start = walk_to_logical_line_start(grid, cursor_row, top_line, cols);
            let mut current_ends = 0usize;
            for idx in (0..above_count).rev() {
                let ReflowMark::AboveCursor {
                    logical_ends: target_ends,
                } = entries[idx]
                else {
                    continue;
                };
                while current_ends < target_ends {
                    if line_start <= top_line {
                        break;
                    }
                    line_start = walk_to_logical_line_start(grid, line_start - 1, top_line, cols);
                    current_ends += 1;
                }
                if current_ends == target_ends {
                    resolved[idx] = Some(Line(line_start));
                }
            }
        }

        for idx in above_count..entries.len() {
            let ReflowMark::AtOrBelowCursor { row_offset } = entries[idx] else {
                continue;
            };
            let candidate = cursor_row.saturating_add(row_offset);
            if candidate >= top_line && usize::try_from(candidate).is_ok_and(|r| r < screen_lines) {
                let row = walk_to_logical_line_start(grid, candidate, top_line, cols);
                resolved[idx] = Some(Line(row));
            }
        }

        self.marks.clear();
        let mut next_active = None;
        for (idx, maybe_line) in resolved.into_iter().enumerate() {
            let Some(line) = maybe_line else {
                continue;
            };
            let abs = abs_row_of(self.screen_top, line);
            if self.marks.back() != Some(&abs) {
                self.marks.push_back(abs);
            }
            if active_index == Some(idx) {
                next_active = Some(abs);
            }
        }
        self.active = next_active;
        self.history = history_now;
        self.probe = grid_probe(grid);
        self.bump_generation();
    }
}

impl Default for LineMarks {
    fn default() -> Self {
        Self {
            marks: VecDeque::new(),
            screen_top: Self::INITIAL_SCREEN_TOP,
            history: 0,
            probe: Probe::ScreenTop { ptr_tok: 0 },
            active: None,
            generation: 0,
            has_non_newline_input: false,
        }
    }
}

pub(super) enum ResizeSnapshot {
    Empty,
    Cleared,
    RowsOnly {
        probe: Probe,
        probe_abs: u64,
    },
    Reflow {
        entries: Vec<ReflowMark>,
        above_count: usize,
        active_index: Option<usize>,
    },
}

#[derive(Clone, Copy)]
pub(super) enum ReflowMark {
    AboveCursor { logical_ends: usize },
    AtOrBelowCursor { row_offset: i32 },
}

impl Terminal {
    pub(super) fn note_line_mark_input(&self, bytes: &[u8]) {
        let submits = self
            .line_marks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .note_bytes(bytes);
        if !submits {
            return;
        }
        let term = self.term.lock();
        let mut marks = self.line_marks.lock().unwrap_or_else(PoisonError::into_inner);
        marks.mark_cursor_line(&term, self.scrollback_limit);
    }

    pub(super) fn resize_grid_locked(&self, old_cols: u16, rows: u16, cols: u16) {
        let mut term = self.term.lock();
        let mut marks = self.line_marks.lock().unwrap_or_else(PoisonError::into_inner);
        let snapshot = marks.before_resize(&term, self.scrollback_limit, old_cols, cols);
        resize_below_mark(&mut *term, super::TerminalDimensions::new(rows, cols), &self.clear_mark);
        marks.after_resize(&term, snapshot);
    }

    /// Step to the previous or next submitted-input mark.
    pub fn step_line_mark(&mut self, step: LineMarkStep) -> Option<LineMarkJump> {
        let term = self.term.lock();
        let mut marks = self.line_marks.lock().unwrap_or_else(PoisonError::into_inner);
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        marks.sync(&term, self.scrollback_limit);
        if marks.marks.is_empty() {
            return None;
        }

        let grid = term.grid();
        let history = grid.history_size();
        let screen_lines = grid.screen_lines();
        let total_lines = history.saturating_add(screen_lines);
        let display_offset = grid.display_offset();
        let vp_top = marks.screen_top.saturating_sub(usize_to_u64(display_offset));
        let vp_bottom = vp_top.saturating_add(usize_to_u64(screen_lines));

        let active_in_viewport = marks
            .active
            .filter(|active| (vp_top..vp_bottom).contains(active) && marks.marks.binary_search(active).is_ok());

        match step {
            LineMarkStep::Older => {
                let reference = active_in_viewport.unwrap_or(vp_bottom);
                let chosen = marks
                    .marks
                    .iter()
                    .rev()
                    .copied()
                    .find(|&mark| mark < reference)
                    .or_else(|| marks.marks.front().copied())?;
                marks.active = Some(chosen);
                let line_index = abs_to_line_index(marks.screen_top, history, chosen)?;
                (line_index < total_lines).then_some(LineMarkJump::Line {
                    line_index,
                    total_lines,
                })
            }
            LineMarkStep::Newer => {
                let reference = active_in_viewport.unwrap_or(vp_top);
                if let Some(chosen) = marks.marks.iter().copied().find(|&mark| mark > reference) {
                    marks.active = Some(chosen);
                    let line_index = abs_to_line_index(marks.screen_top, history, chosen)?;
                    (line_index < total_lines).then_some(LineMarkJump::Line {
                        line_index,
                        total_lines,
                    })
                } else {
                    marks.active = None;
                    Some(LineMarkJump::Bottom)
                }
            }
        }
    }

    /// Active jump target as `(line_index, total_lines)` for row highlighting.
    #[must_use]
    pub fn active_line_mark(&self) -> Option<(usize, usize)> {
        let term = self.term.lock();
        let mut marks = self.line_marks.lock().unwrap_or_else(PoisonError::into_inner);
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        marks.sync(&term, self.scrollback_limit);
        let active = marks.active?;
        let grid = term.grid();
        let history = grid.history_size();
        let total_lines = history.saturating_add(grid.screen_lines());
        let line_index = abs_to_line_index(marks.screen_top, history, active)?;
        (line_index < total_lines).then_some((line_index, total_lines))
    }

    /// Monotonic generation bumped whenever the mark set or its row mapping changes.
    #[must_use]
    pub fn line_marks_generation(&self) -> u64 {
        let marks = self.line_marks.lock().unwrap_or_else(PoisonError::into_inner);
        marks.generation
    }

    /// Fill `out` with the oldest-to-newest `line_index` of every mark and return `total_lines`.
    pub fn line_mark_rows(&self, out: &mut Vec<usize>) -> usize {
        out.clear();
        let term = self.term.lock();
        let mut marks = self.line_marks.lock().unwrap_or_else(PoisonError::into_inner);
        let grid = term.grid();
        let history = grid.history_size();
        let total_lines = history.saturating_add(grid.screen_lines());
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return total_lines;
        }
        marks.sync(&term, self.scrollback_limit);
        for &abs in &marks.marks {
            if let Some(idx) = abs_to_line_index(marks.screen_top, history, abs)
                && idx < total_lines
            {
                out.push(idx);
            }
        }
        total_lines
    }

    #[cfg(test)]
    pub(crate) fn note_test_line_mark_input(&self, bytes: &[u8]) {
        self.note_line_mark_input(bytes);
    }
}

fn usize_to_u64(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

fn history_top_line(history: usize) -> i32 {
    -(i32::try_from(history).unwrap_or(i32::MAX))
}

fn abs_row_of(screen_top: u64, line: Line) -> u64 {
    if line.0 >= 0 {
        screen_top.saturating_add(u64::from(line.0.unsigned_abs()))
    } else {
        screen_top.saturating_sub(u64::from(line.0.unsigned_abs()))
    }
}

fn line_of_abs_row(screen_top: u64, abs_row: u64) -> Option<Line> {
    let diff = i128::from(abs_row) - i128::from(screen_top);
    i32::try_from(diff).ok().map(Line)
}

fn abs_to_line_index(screen_top: u64, history: usize, abs_row: u64) -> Option<usize> {
    let oldest_abs = screen_top.saturating_sub(usize_to_u64(history));
    abs_row
        .checked_sub(oldest_abs)
        .and_then(|offset| usize::try_from(offset).ok())
}

fn grid_probe(grid: &Grid<Cell>) -> Probe {
    let cols = grid.columns();
    if grid.history_size() == 0 {
        return Probe::ScreenTop {
            ptr_tok: row_ptr_token(&grid[Line(0)], cols),
        };
    }
    let row = &grid[Line(-1)];
    Probe::History {
        ptr_tok: row_ptr_token(row, cols),
        content_hash: row_content_hash(row, cols, cols),
    }
}

fn oldest_row_ptr_token(grid: &Grid<Cell>, history_now: usize) -> usize {
    row_ptr_token(&grid[Line(history_top_line(history_now))], grid.columns())
}

fn find_probe_in_history(grid: &Grid<Cell>, history_now: usize, ptr_tok: usize, content_hash: u64) -> Option<usize> {
    let cols = grid.columns();
    for dist in 0..history_now {
        let Ok(offset) = i32::try_from(dist + 1) else {
            break;
        };
        let row = &grid[Line(-offset)];
        if row_ptr_token(row, cols) == ptr_tok && row_content_hash(row, cols, cols) == content_hash {
            return Some(dist);
        }
    }
    None
}

fn find_probe_anywhere(
    grid: &Grid<Cell>,
    history_now: usize,
    screen_lines: usize,
    ptr_tok: usize,
    content_hash: u64,
) -> Option<Line> {
    let cols = grid.columns();
    let top_line = history_top_line(history_now);
    let bottom_line = i32::try_from(screen_lines.saturating_sub(1)).unwrap_or(0);
    let mut raw = bottom_line;
    loop {
        let row = &grid[Line(raw)];
        if row_ptr_token(row, cols) == ptr_tok && row_content_hash(row, cols, cols) == content_hash {
            return Some(Line(raw));
        }
        if raw <= top_line {
            break;
        }
        raw -= 1;
    }
    None
}

fn walk_to_logical_line_start(grid: &Grid<Cell>, mut row: i32, top_line: i32, cols: usize) -> i32 {
    while row > top_line && row_is_wrapped(&grid[Line(row - 1)], cols) {
        row -= 1;
    }
    row
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::grid::Dimensions as _;
    use alacritty_terminal::index::{Column, Line};

    use super::{LineMarkJump, LineMarkStep, Terminal};

    fn static_terminal(rows: u16, cols: u16, scrollback_limit: usize) -> Terminal {
        Terminal::new_static(rows, cols, scrollback_limit, false, b"", false)
    }

    fn row_text_at(terminal: &Terminal, line_index: usize) -> String {
        terminal.with_term_lock(|term| {
            let grid = term.grid();
            let history = grid.history_size();
            let cols = grid.columns();
            let line = if line_index < history {
                Line(-i32::try_from(history - line_index).expect("history offset"))
            } else {
                Line(i32::try_from(line_index - history).expect("screen offset"))
            };
            let mut text = String::with_capacity(cols);
            for col in 0..cols {
                text.push(grid[line][Column(col)].c);
            }
            text.trim_end().to_owned()
        })
    }

    fn mark_texts(terminal: &Terminal) -> Vec<String> {
        let mut rows = Vec::new();
        let _ = terminal.line_mark_rows(&mut rows);
        rows.into_iter().map(|idx| row_text_at(terminal, idx)).collect()
    }

    #[test]
    fn mark_follows_line_into_history() {
        let terminal = static_terminal(4, 40, 50);
        terminal.feed_test_bytes(b"$ first-cmd");
        terminal.note_test_line_mark_input(b"first-cmd\r");
        terminal.feed_test_bytes(b"\r\n");

        for i in 0..10 {
            terminal.feed_test_bytes(format!("out-{i}\r\n").as_bytes());
        }

        let mut rows = Vec::new();
        let total = terminal.line_mark_rows(&mut rows);
        assert_eq!(rows.len(), 1);
        assert!(rows[0] < total - usize::from(terminal.rows()));
        assert_eq!(row_text_at(&terminal, rows[0]), "$ first-cmd");
    }

    #[test]
    fn scrollback_limit_drops_oldest_mark_and_keeps_newer_marks() {
        let terminal = static_terminal(4, 40, 8);
        terminal.feed_test_bytes(b"$ cmd-old");
        terminal.note_test_line_mark_input(b"cmd-old\r");
        terminal.feed_test_bytes(b"\r\n");

        for i in 0..5 {
            terminal.feed_test_bytes(format!("a-{i}\r\n").as_bytes());
        }
        terminal.feed_test_bytes(b"$ cmd-new");
        terminal.note_test_line_mark_input(b"cmd-new\r");
        terminal.feed_test_bytes(b"\r\n");

        // Feed past the scrollback limit across several syncs.
        let mut rows = Vec::new();
        for batch in 0..3 {
            for i in 0..3 {
                terminal.feed_test_bytes(format!("b-{batch}-{i}\r\n").as_bytes());
            }
            let _ = terminal.line_mark_rows(&mut rows);
        }

        assert_eq!(mark_texts(&terminal), vec!["$ cmd-new"]);
    }

    #[test]
    fn overflow_between_two_syncs_clears_marks() {
        let terminal = static_terminal(4, 40, 6);
        terminal.feed_test_bytes(b"$ cmd-1");
        terminal.note_test_line_mark_input(b"cmd-1\r");
        terminal.feed_test_bytes(b"\r\n");

        // More rows than history + screen in one burst before the next sync.
        for i in 0..20 {
            terminal.feed_test_bytes(format!("burst-{i}\r\n").as_bytes());
        }

        let mut rows = Vec::new();
        let _ = terminal.line_mark_rows(&mut rows);
        assert!(rows.is_empty());
    }

    #[test]
    fn csi_3_j_clears_marks_in_history() {
        let terminal = static_terminal(4, 40, 50);
        terminal.feed_test_bytes(b"$ cmd-hist");
        terminal.note_test_line_mark_input(b"cmd-hist\r");
        terminal.feed_test_bytes(b"\r\n");
        for i in 0..8 {
            terminal.feed_test_bytes(format!("line-{i}\r\n").as_bytes());
        }
        assert_eq!(mark_texts(&terminal), vec!["$ cmd-hist"]);

        terminal.feed_test_bytes(b"\x1b[3J");

        let mut rows = Vec::new();
        let _ = terminal.line_mark_rows(&mut rows);
        assert!(rows.is_empty());
    }

    #[test]
    fn clear_with_empty_history_drops_marks() {
        // `clear` sends `CSI H`, `CSI 2 J` and `CSI 3 J` in one write.
        const CLEAR: &[u8] = b"\x1b[H\x1b[2J\x1b[3J";

        for output_after_clear in [0, 12] {
            let terminal = static_terminal(6, 40, 50);
            terminal.feed_test_bytes(b"$ cmd-a");
            terminal.note_test_line_mark_input(b"cmd-a\r");
            terminal.feed_test_bytes(b"\r\nout-a\r\n$ clear");
            terminal.note_test_line_mark_input(b"clear\r");
            terminal.feed_test_bytes(b"\r\n");
            assert_eq!(mark_texts(&terminal), vec!["$ cmd-a", "$ clear"]);
            assert_eq!(terminal.with_term_lock(|term| term.grid().history_size()), 0);

            terminal.feed_test_bytes(CLEAR);
            for i in 0..output_after_clear {
                terminal.feed_test_bytes(format!("new-{i}\r\n").as_bytes());
            }

            let mut rows = Vec::new();
            let _ = terminal.line_mark_rows(&mut rows);
            assert!(rows.is_empty(), "{output_after_clear} rows after clear: {rows:?}");

            terminal.feed_test_bytes(b"$ cmd-b");
            terminal.note_test_line_mark_input(b"cmd-b\r");
            terminal.feed_test_bytes(b"\r\n");
            assert_eq!(mark_texts(&terminal), vec!["$ cmd-b"]);
        }
    }

    #[test]
    fn rows_only_resize_keeps_marks_on_their_text_line() {
        let mut terminal = static_terminal(5, 40, 50);
        terminal.feed_test_bytes(b"$ alpha");
        terminal.note_test_line_mark_input(b"alpha\r");
        terminal.feed_test_bytes(b"\r\nout-1\r\nout-2\r\n");
        terminal.feed_test_bytes(b"$ beta");
        terminal.note_test_line_mark_input(b"beta\r");
        terminal.feed_test_bytes(b"\r\nout-3\r\nout-4\r\nout-5\r\n");

        // Shrink rows (pushes screen rows into history), then grow rows (pulls history onto screen).
        terminal.resize_test_grid(3, 40);
        assert_eq!(mark_texts(&terminal), vec!["$ alpha", "$ beta"]);

        terminal.resize_test_grid(8, 40);
        assert_eq!(mark_texts(&terminal), vec!["$ alpha", "$ beta"]);
    }

    #[test]
    fn column_resize_keeps_marks_on_first_row_of_logical_line() {
        let mut terminal = static_terminal(6, 20, 50);
        terminal.feed_test_bytes(b"0123456789abcdefghijEXTRA\r\n");
        terminal.feed_test_bytes(b"MARK_ONE_0123456789xyz");
        terminal.note_test_line_mark_input(b"cmd1\r");
        terminal.feed_test_bytes(b"\r\nmiddle\r\n");
        terminal.feed_test_bytes(b"MARK_TWO_0123456789xyz");
        terminal.note_test_line_mark_input(b"cmd2\r");
        terminal.feed_test_bytes(b"\r\ntail\r\n");

        // Narrower: lines wrap into more physical rows.
        terminal.resize_test_grid(6, 10);
        let narrow = mark_texts(&terminal);
        assert_eq!(narrow.len(), 2);
        assert!(narrow[0].starts_with("MARK_ONE_"), "got {:?}", narrow[0]);
        assert!(narrow[1].starts_with("MARK_TWO_"), "got {:?}", narrow[1]);

        // Wider: lines unwrap back to single rows.
        terminal.resize_test_grid(6, 40);
        assert_eq!(
            mark_texts(&terminal),
            vec!["MARK_ONE_0123456789xyz", "MARK_TWO_0123456789xyz"]
        );
    }

    #[test]
    fn alternate_screen_rules() {
        let mut terminal = static_terminal(4, 40, 50);
        terminal.feed_test_bytes(b"$ primary-cmd");
        terminal.note_test_line_mark_input(b"primary-cmd\r");
        terminal.feed_test_bytes(b"\r\n");

        // Enter alternate screen: Enter does not mark, and marks are hidden.
        terminal.feed_test_bytes(b"\x1b[?1049hfull-screen");
        terminal.note_test_line_mark_input(b"inside-alt\r");
        let mut rows = Vec::new();
        let _ = terminal.line_mark_rows(&mut rows);
        assert!(rows.is_empty());
        assert_eq!(terminal.step_line_mark(LineMarkStep::Older), None);

        // Leave alternate screen without a resize: primary mark survives.
        terminal.feed_test_bytes(b"\x1b[?1049l");
        assert_eq!(mark_texts(&terminal), vec!["$ primary-cmd"]);

        // Resize inside the alternate screen clears marks.
        terminal.feed_test_bytes(b"\x1b[?1049h");
        terminal.resize_test_grid(6, 40);
        terminal.feed_test_bytes(b"\x1b[?1049l");
        let _ = terminal.line_mark_rows(&mut rows);
        assert!(rows.is_empty());
    }

    #[test]
    fn input_filtering_for_bare_enter_text_and_bracketed_paste() {
        let terminal = static_terminal(6, 40, 50);

        // Bare Enter before any text adds nothing.
        terminal.feed_test_bytes(b"$ ");
        terminal.note_test_line_mark_input(b"\r");
        terminal.feed_test_bytes(b"\r\n$ ");
        terminal.note_test_line_mark_input(b"\r");
        assert!(mark_texts(&terminal).is_empty());

        // Text then Enter in separate writes adds one mark; bare Enter twice after adds none.
        terminal.feed_test_bytes(b"\r\n$ echo hi");
        terminal.note_test_line_mark_input(b"echo hi");
        terminal.note_test_line_mark_input(b"\r");
        terminal.feed_test_bytes(b"\r\n$ ");
        terminal.note_test_line_mark_input(b"\r");
        terminal.feed_test_bytes(b"\r\n$ ");
        terminal.note_test_line_mark_input(b"\r");
        assert_eq!(mark_texts(&terminal), vec!["$ echo hi"]);

        // A bracketed paste ends with ESC [ 201 ~ so it never marks.
        terminal.feed_test_bytes(b"\r\n$ pasted");
        terminal.note_test_line_mark_input(b"\x1b[200~pasted\r\nline2\x1b[201~");
        assert_eq!(mark_texts(&terminal), vec!["$ echo hi"]);
    }

    #[test]
    fn step_line_mark_walks_older_newer_and_bottom() {
        let mut terminal = static_terminal(4, 40, 50);
        assert_eq!(terminal.step_line_mark(LineMarkStep::Older), None);
        assert_eq!(terminal.step_line_mark(LineMarkStep::Newer), None);

        terminal.feed_test_bytes(b"$ first");
        terminal.note_test_line_mark_input(b"first\r");
        terminal.feed_test_bytes(b"\r\n1\r\n2\r\n3\r\n4\r\n");

        terminal.feed_test_bytes(b"$ second");
        terminal.note_test_line_mark_input(b"second\r");
        terminal.feed_test_bytes(b"\r\n5\r\n6\r\n7\r\n8\r\n");

        let mut rows = Vec::new();
        let total = terminal.line_mark_rows(&mut rows);
        assert_eq!(rows.len(), 2);

        // Older from the bottom picks the newest mark.
        assert_eq!(
            terminal.step_line_mark(LineMarkStep::Older),
            Some(LineMarkJump::Line {
                line_index: rows[1],
                total_lines: total,
            })
        );
        // Simulate scrolling the viewport to show rows[1].
        let scroll_to_second = total.saturating_sub(1).saturating_sub(rows[1]);
        terminal.set_scrollback(scroll_to_second);

        // Next Older walks up to the oldest mark.
        assert_eq!(
            terminal.step_line_mark(LineMarkStep::Older),
            Some(LineMarkJump::Line {
                line_index: rows[0],
                total_lines: total,
            })
        );
        let scroll_to_first = total.saturating_sub(1).saturating_sub(rows[0]);
        terminal.set_scrollback(scroll_to_first);

        // Repeated Older stops at the oldest mark.
        assert_eq!(
            terminal.step_line_mark(LineMarkStep::Older),
            Some(LineMarkJump::Line {
                line_index: rows[0],
                total_lines: total,
            })
        );

        // Newer walks down to the second mark, then ends with Bottom.
        assert_eq!(
            terminal.step_line_mark(LineMarkStep::Newer),
            Some(LineMarkJump::Line {
                line_index: rows[1],
                total_lines: total,
            })
        );
        terminal.set_scrollback(scroll_to_second);

        assert_eq!(terminal.step_line_mark(LineMarkStep::Newer), Some(LineMarkJump::Bottom));
        assert_eq!(terminal.active_line_mark(), None);
    }
}

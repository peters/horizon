use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};

use super::{
    Column, Dimensions, PathBuf, Point, RenderableContent, Scroll, Term, Terminal, TerminalEventProxy,
    current_cwd_for_pid, viewport_to_point,
};

/// A clickable terminal target and its visible cell ranges in viewport
/// coordinates (`row`, `start_col..=end_col`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClickableSpan {
    pub text: String,
    pub is_hyperlink: bool,
    pub rows: Vec<(usize, std::ops::RangeInclusive<usize>)>,
}

impl Terminal {
    #[must_use]
    pub fn scrollback(&self) -> usize {
        self.term.lock().grid().display_offset()
    }

    pub fn set_scrollback(&mut self, scrollback: usize) {
        let current = self.scrollback();
        if current == scrollback {
            return;
        }

        let current = isize::try_from(current).unwrap_or(isize::MAX);
        let target = isize::try_from(scrollback).unwrap_or(isize::MAX);
        let delta = target.saturating_sub(current);
        let delta = delta.clamp(i32::MIN as isize, i32::MAX as isize);
        #[allow(clippy::cast_possible_truncation)]
        let delta = delta as i32;

        self.term.lock().scroll_display(Scroll::Delta(delta));
    }

    pub fn scroll_scrollback_by(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }

        let current = self.scrollback();
        let target = if delta.is_positive() {
            current.saturating_add(usize::try_from(delta).unwrap_or(usize::MAX))
        } else {
            current.saturating_sub(usize::try_from(delta.unsigned_abs()).unwrap_or(usize::MAX))
        };
        self.set_scrollback(target);
    }

    /// Extract the last few non-empty lines visible on screen as a single
    /// string, for pattern matching (e.g. detecting agent prompts).
    #[must_use]
    pub fn last_lines_text(&self, max_lines: usize) -> String {
        let term = self.term.lock();
        last_lines_from(term.renderable_content(), self.cols, self.rows, max_lines)
    }

    /// As [`Self::last_lines_text`], or `None` when the grid lock is busy.
    ///
    /// The PTY reader holds the fair-mutex lease across its read. A waiter that
    /// takes that lease can stall until the read returns, so a test that only
    /// needs a snapshot uses the unfair try-lock and retries instead.
    #[must_use]
    pub fn try_last_lines_text(&self, max_lines: usize) -> Option<String> {
        let term = self.term.try_lock_unfair()?;
        Some(last_lines_from(
            term.renderable_content(),
            self.cols,
            self.rows,
            max_lines,
        ))
    }

    /// As [`Self::with_renderable_content`], or `None` when the grid lock is busy.
    pub fn try_with_renderable_content<R>(&self, render: impl FnOnce(RenderableContent<'_>) -> R) -> Option<R> {
        let term = self.term.try_lock_unfair()?;
        Some(render(term.renderable_content()))
    }

    /// The text of each row in the viewport, top to bottom, as the user sees it:
    /// scrolled back when the viewport is, with empty rows kept and trailing
    /// spaces and trailing empty rows removed.
    #[must_use]
    pub fn viewport_text(&self) -> Vec<String> {
        let term = self.term.lock();
        let content = term.renderable_content();
        let rows = usize::from(self.rows);
        let offset = i32::try_from(content.display_offset).unwrap_or(i32::MAX);
        let mut lines = vec![String::new(); rows];
        let mut columns = vec![0; rows];
        for indexed in content.display_iter {
            let Ok(row) = usize::try_from(indexed.point.line.0.saturating_add(offset)) else {
                continue;
            };
            if row < rows {
                append_cell_text(&mut lines[row], &mut columns[row], indexed.point.column.0, indexed.cell);
            }
        }
        for line in &mut lines {
            line.truncate(line.trim_end().len());
        }
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    }

    /// Extract the text of the bottom `max_rows` visible rows of the screen
    /// (empty rows omitted), for detecting status lines that agent TUIs pin
    /// near the bottom of the screen.
    #[must_use]
    pub fn bottom_lines_text(&self, max_rows: usize) -> Vec<String> {
        let term = self.term.lock();
        bottom_row_texts(&term, usize::from(self.rows), max_rows)
    }

    /// The rows of the screen, top to bottom with blank rows kept: the text of each
    /// row and the number of columns that its text occupies. Concealed text is left out.
    #[must_use]
    pub fn screen_rows(&self) -> Vec<(String, usize)> {
        let term = self.term.lock();
        screen_row_texts(&term, usize::from(self.rows), usize::from(self.rows))
    }

    /// Generation counters restart when a panel replaces its terminal.
    pub(crate) fn prompt_generation(&self) -> (u64, u64) {
        (self.output_wake.instance_id(), self.content_generation())
    }

    /// Small, live screen for checking a decision menu. Do not follow the
    /// viewport into history or wait on a busy PTY. Ambiguous text, large
    /// grids and the alternate screen leave the action to the terminal.
    pub(crate) fn try_prompt_rows(&self) -> Option<Vec<String>> {
        let term = self.term.try_lock_unfair()?;
        let grid = term.grid();
        if term.mode().contains(super::TermMode::ALT_SCREEN)
            || grid.columns().saturating_mul(grid.screen_lines()) > 32_768
        {
            return None;
        }
        let mut lines = Vec::with_capacity(grid.screen_lines());
        for row in 0..grid.screen_lines() {
            let line = &grid[alacritty_terminal::index::Line(i32::try_from(row).ok()?)];
            let (mut text, mut columns) = (String::new(), 0);
            for column in 0..grid.columns() {
                let cell = &line[Column(column)];
                if cell.flags.contains(Flags::HIDDEN)
                    || cell
                        .zerowidth()
                        .is_some_and(|chars| chars.len() > crate::CONVERSATION_MAX_COMBINING_SCALARS)
                {
                    return None;
                }
                append_cell_text(&mut text, &mut columns, column, cell);
            }
            lines.push(text);
        }
        Some(lines)
    }

    /// Extract all text from the terminal grid including scrollback history.
    ///
    /// Returns `(lines, grid_total)` where `grid_total` is the total number
    /// of grid lines (scrollback + screen, capped at `max_lines`) *before*
    /// trailing-empty-line trimming.  Callers can use `grid_total` together
    /// with a line index to compute a scrollback offset.
    ///
    /// Lines are ordered oldest (top of scrollback) to newest (bottom of
    /// screen). Each line is trimmed of trailing whitespace. The extraction
    /// locks the terminal mutex once and copies text in a single pass.
    #[must_use]
    pub fn full_text_lines(&self, max_lines: usize) -> (Vec<String>, usize) {
        let term = self.term.lock();
        let grid = term.grid();
        let cols = grid.columns();
        let total = grid.total_lines().min(max_lines);
        let screen_lines = grid.screen_lines();

        let mut lines: Vec<String> = Vec::with_capacity(total);

        for raw_line_idx in 0..total {
            // Grid line indexing: 0 is top of screen, negative indices
            // are scrollback history. We iterate from oldest to newest.
            let history_offset = total.saturating_sub(screen_lines);
            let line_idx = if raw_line_idx < history_offset {
                // Scrollback region: negative line indices.
                // Line -(history_offset - raw_line_idx) in grid coords.
                #[allow(clippy::cast_possible_wrap)]
                let idx = -(i32::try_from(history_offset - raw_line_idx).unwrap_or(i32::MAX));
                alacritty_terminal::index::Line(idx)
            } else {
                // Screen region: 0..screen_lines.
                #[allow(clippy::cast_possible_wrap)]
                let idx = i32::try_from(raw_line_idx - history_offset).unwrap_or(i32::MAX);
                alacritty_terminal::index::Line(idx)
            };

            let mut line = String::with_capacity(cols);
            let mut occupied_columns = 0;
            for col in 0..cols {
                let cell = &grid[line_idx][Column(col)];
                append_cell_text(&mut line, &mut occupied_columns, col, cell);
            }
            let trimmed_len = line.trim_end().len();
            line.truncate(trimmed_len);
            lines.push(line);
        }

        // Drop empty trailing lines.
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }

        (lines, total)
    }

    #[must_use]
    pub fn scrollback_limit(&self) -> usize {
        self.scrollback_limit
    }

    #[must_use]
    pub fn history_size(&self) -> usize {
        let term = self.term.lock();
        let grid = term.grid();
        grid.total_lines().saturating_sub(grid.screen_lines())
    }

    #[must_use]
    pub fn cols(&self) -> u16 {
        self.cols
    }

    #[must_use]
    pub fn rows(&self) -> u16 {
        self.rows
    }

    #[must_use]
    pub fn current_cwd(&self) -> Option<PathBuf> {
        current_cwd_for_pid(self.child_pid?)
    }

    /// The process the terminal started, which leads its own process group.
    #[must_use]
    pub fn child_pid(&self) -> Option<u32> {
        self.child_pid
    }

    /// Ends the program of the holder of this panel, which a panel that the
    /// person closes does before its terminal goes: a drop alone detaches, and
    /// the program would run with no panel.
    pub fn close_holder(&mut self) {
        let Some(holder) = &self.holder else {
            return;
        };
        if let Err(error) = holder.close() {
            tracing::warn!(%error, "the holder of a closed panel took no close");
        }
    }

    /// Whether the program of this terminal ran on in its holder through a
    /// restart of Horizon, so that this terminal attached to it again instead
    /// of a new start.
    #[must_use]
    pub fn kept_through_restart(&self) -> bool {
        self.kept_through_restart
    }

    pub(crate) fn mark_kept_through_restart(&mut self) {
        self.kept_through_restart = true;
    }

    #[must_use]
    pub fn child_exited(&self) -> bool {
        self.child_exited
    }

    /// Whether this terminal is a waiting placeholder created while its
    /// background start or restart is still in progress.
    #[must_use]
    pub const fn is_starting_placeholder(&self) -> bool {
        self.pending_start_input.is_some()
    }

    /// Returns the exit status of the child process if it has exited *and* a
    /// status was reported. `None` while the child is still running, or after
    /// an `Event::Exit` that didn't carry a status (e.g. internal teardown).
    #[must_use]
    pub fn child_exit_status(&self) -> Option<std::process::ExitStatus> {
        self.child_exit_status
    }

    pub fn with_renderable_content<R>(&self, render: impl FnOnce(RenderableContent<'_>) -> R) -> R {
        let term = self.term.lock();
        render(term.renderable_content())
    }

    pub fn reset_damage(&self) {
        self.term.lock().reset_damage();
    }

    /// Return a clickable target at the given viewport-relative row and
    /// column. OSC 8 hyperlinks take priority over in-band URL or path text.
    /// URL text may continue across rows a program hard-wrapped; paths follow
    /// only the terminal's own soft wraps. A mirror does not record the soft
    /// wraps of its source, so there a path also continues after a row that
    /// has text in its last column, and relative paths are filtered out so a
    /// path of the home never resolves on this computer.
    #[must_use]
    pub fn clickable_at_point(&self, row: usize, col: usize) -> Option<String> {
        self.clickable_span_at_point(row, col).map(|span| span.text)
    }

    /// Return a clickable target and its visible viewport cell ranges at the
    /// given viewport-relative row and column. Rows scrolled out of the
    /// viewport are dropped.
    #[must_use]
    pub fn clickable_span_at_point(&self, row: usize, col: usize) -> Option<ClickableSpan> {
        use horizon_terminal::Target;
        let term = self.term.lock();
        let point = grid_point(&term, usize::from(self.cols), row, col)?;
        let mut span = horizon_terminal::target_span_at(&*term, point);
        if self.is_synced_mirror() {
            if !matches!(
                span.as_ref().map(|entry| &entry.target),
                Some(Target::Hyperlink(_) | Target::Url(_))
            ) && let Some(full_row_span) = horizon_terminal::path_span_at_joining_full_rows(&*term, point)
            {
                span = Some(full_row_span);
            }
            if let Some(Target::Path(path)) = span.as_ref().map(|entry| &entry.target)
                && !path.starts_with('/')
                && !path.starts_with("~/")
            {
                return None;
            }
        }
        let span = span?;
        let is_hyperlink = matches!(span.target, Target::Hyperlink(_));
        let grid = term.grid();
        let screen_lines = grid.screen_lines();
        let offset = i32::try_from(grid.display_offset()).unwrap_or(i32::MAX);
        let rows = span
            .cells
            .into_iter()
            .filter_map(|(line, cols)| {
                let viewport_row = usize::try_from(line.0.saturating_add(offset)).ok()?;
                (viewport_row < screen_lines).then_some((viewport_row, cols))
            })
            .collect();
        Some(ClickableSpan {
            text: span.target.into_text(),
            is_hyperlink,
            rows,
        })
    }

    /// Return the OSC 8 hyperlink URI at the given viewport-relative cell.
    #[must_use]
    pub fn hyperlink_at_point(&self, row: usize, col: usize) -> Option<String> {
        self.hyperlink_at_viewport_point(row, col)
            .map(|hyperlink| hyperlink.uri().to_owned())
    }

    /// Return whether the given viewport-relative cell has an OSC 8 hyperlink.
    #[must_use]
    pub fn has_hyperlink_at_point(&self, row: usize, col: usize) -> bool {
        self.hyperlink_at_viewport_point(row, col).is_some()
    }

    fn hyperlink_at_viewport_point(&self, row: usize, col: usize) -> Option<Hyperlink> {
        let term = self.term.lock();
        horizon_terminal::hyperlink_at(&*term, grid_point(&term, usize::from(self.cols), row, col)?)
    }
}

/// The grid point of a viewport cell, in the history while the view is scrolled back.
fn grid_point<T>(term: &Term<T>, cols: usize, row: usize, col: usize) -> Option<Point> {
    let grid = term.grid();
    (col < cols && row < grid.screen_lines())
        .then(|| viewport_to_point(grid.display_offset(), Point::new(row, Column(col))))
}

fn last_lines_from(content: RenderableContent<'_>, cols: u16, rows: u16, max_lines: usize) -> String {
    let cols = usize::from(cols);
    let rows = usize::from(rows);
    let mut lines: Vec<String> = Vec::with_capacity(max_lines);
    let mut current_line = String::with_capacity(cols);
    let mut current_line_columns = 0;
    let mut current_row: Option<usize> = None;

    for indexed in content.display_iter {
        let Ok(row) = usize::try_from(indexed.point.line.0) else {
            continue;
        };
        if row >= rows {
            continue;
        }
        if current_row != Some(row) {
            if !current_line.is_empty() {
                lines.push(std::mem::take(&mut current_line));
            }
            current_row = Some(row);
            current_line.clear();
            current_line_columns = 0;
        }
        append_cell_text(
            &mut current_line,
            &mut current_line_columns,
            indexed.point.column.0,
            indexed.cell,
        );
    }
    if !current_line.is_empty() {
        lines.push(current_line);
    }
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

/// Text of the non-empty rows within the bottom `max_rows` rows of a visible
/// screen, in top-to-bottom order.
#[must_use]
fn bottom_row_texts(term: &Term<TerminalEventProxy>, rows: usize, max_rows: usize) -> Vec<String> {
    screen_row_texts(term, rows, max_rows)
        .into_iter()
        .map(|(text, _)| text)
        .filter(|text| !text.is_empty())
        .collect()
}

/// As [`Terminal::screen_rows`], for the bottom `max_rows` rows. The rows come from
/// the live screen, also while the view is scrolled into the history.
fn screen_row_texts(term: &Term<TerminalEventProxy>, rows: usize, max_rows: usize) -> Vec<(String, usize)> {
    let grid = term.grid();
    (rows.saturating_sub(max_rows)..rows.min(grid.screen_lines()))
        .map(|row| {
            let line = &grid[alacritty_terminal::index::Line(i32::try_from(row).unwrap_or(i32::MAX))];
            let (mut text, mut columns) = (String::new(), 0);
            for column in 0..grid.columns() {
                // Concealed text stays hidden: the terminal does not draw it either.
                let cell = &line[Column(column)];
                if !cell.flags.contains(Flags::HIDDEN) {
                    append_cell_text(&mut text, &mut columns, column, cell);
                }
            }
            (text, columns)
        })
        .collect()
}

fn append_cell_text(line: &mut String, occupied_columns: &mut usize, target_column: usize, cell: &Cell) {
    if cell
        .flags
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        || (cell.c == ' ' && cell.zerowidth().is_none())
    {
        return;
    }

    // Terminal columns are not the same as UTF-8 bytes, so track occupied
    // columns separately to preserve spacing after multibyte and wide glyphs.
    while *occupied_columns < target_column {
        line.push(' ');
        *occupied_columns += 1;
    }

    line.push(cell.c);
    if let Some(chars) = cell.zerowidth() {
        for ch in chars {
            line.push(*ch);
        }
    }

    *occupied_columns = target_column + if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
}

#[cfg(test)]
mod tests;

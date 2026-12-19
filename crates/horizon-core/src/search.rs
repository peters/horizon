use alacritty_terminal::grid::{Dimensions, Grid, Row};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::point_to_viewport;
use horizon_terminal::search_lines;
pub use horizon_terminal::{MAX_MATCHES, SearchMatch, SearchOptions};

use super::board::Board;
use super::panel::PanelId;

/// Terminal column span of a search match within one extracted row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MatchColumnSpan {
    start_col: usize,
    width_cols: usize,
}

/// One search match resolved to visible viewport coordinates for painting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibleSearchHighlight {
    pub viewport_row: usize,
    pub start_col: usize,
    pub width_cols: usize,
    pub is_current: bool,
}

/// All matches found in a single panel.
#[derive(Clone, Debug)]
pub struct PanelSearchResult {
    pub panel_id: PanelId,
    pub panel_title: String,
    /// The extracted lines of text from this terminal.
    pub lines: Vec<String>,
    pub matches: Vec<SearchMatch>,
    /// Total grid lines (scrollback + screen) at snapshot time, before
    /// trailing-empty-line trimming.  Used to map a `line_index` back to
    /// a scrollback offset.
    pub total_lines: usize,
}

/// Aggregated search results across all panels.
#[derive(Clone, Debug, Default)]
pub struct SearchResults {
    pub panels: Vec<PanelSearchResult>,
    pub total_matches: usize,
}

/// Maximum number of scrollback + screen lines to extract per terminal.
/// Keeps search responsive even with deep scrollback buffers.
const MAX_EXTRACT_LINES: usize = 10_000;

/// Extract all text from a terminal including scrollback history.
///
/// Delegates to `Terminal::full_text_lines` which reads the entire grid
/// (scrollback + screen) in a single mutex lock.
fn extract_terminal_lines(board: &Board, panel_id: PanelId) -> (Vec<String>, usize) {
    let Some(panel) = board.panel(panel_id) else {
        return (Vec::new(), 0);
    };
    let Some(terminal) = panel.terminal() else {
        return (Vec::new(), 0);
    };

    terminal.full_text_lines(MAX_EXTRACT_LINES)
}

/// Search across all terminal panels on the board.
///
/// Returns structured results grouped by panel, with line context for
/// each match. The search is performed on extracted text snapshots,
/// so it does not hold terminal locks during matching.
#[must_use]
pub fn search_board(board: &Board, query: &str, options: &SearchOptions) -> SearchResults {
    if query.is_empty() {
        return SearchResults::default();
    }

    let panel_ids: Vec<(PanelId, String)> = board
        .panels
        .iter()
        .filter(|p| p.terminal().is_some())
        .map(|p| (p.id, p.display_title().into_owned()))
        .collect();

    let mut results = SearchResults::default();

    for (panel_id, panel_title) in panel_ids {
        let (lines, total_lines) = extract_terminal_lines(board, panel_id);
        let matches = search_lines(&lines, query, options);
        if !matches.is_empty() {
            results.total_matches += matches.len();
            results.panels.push(PanelSearchResult {
                panel_id,
                panel_title,
                lines,
                matches,
                total_lines,
            });
        }
    }

    results
}

/// Convert a zero-based `line_index` from [`extract_grid_lines`] into an
/// `alacritty_terminal` grid line (`0..screen_lines` for the live screen,
/// negative for scrollback above the screen).
fn line_index_to_grid_line(line_index: usize, snapshot_total: usize, screen_lines: usize) -> Option<i32> {
    let history_offset = snapshot_total.saturating_sub(screen_lines);
    if line_index < history_offset {
        i32::try_from(history_offset - line_index).ok()?.checked_neg()
    } else {
        i32::try_from(line_index - history_offset).ok()
    }
}

/// Append one terminal cell's text to `line`, inserting padding spaces to keep
/// terminal columns aligned after wide glyphs and blank gaps.
pub(crate) fn append_cell_text(line: &mut String, occupied_columns: &mut usize, target_column: usize, cell: &Cell) {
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

/// Write the searchable text of one grid row into `line`, without trailing
/// blanks. Search lines and highlight checks share this one definition.
fn write_row_text(line: &mut String, row: &Row<Cell>, cols: usize) {
    line.clear();
    let mut occupied_columns = 0;
    for col in 0..cols {
        append_cell_text(line, &mut occupied_columns, col, &row[Column(col)]);
    }
    let trimmed_len = line.trim_end().len();
    line.truncate(trimmed_len);
}

/// Extract up to `max_lines` rows from `grid` (oldest scrollback to newest
/// screen row) together with the untrimmed line count.
#[must_use]
pub(crate) fn extract_grid_lines(grid: &Grid<Cell>, max_lines: usize) -> (Vec<String>, usize) {
    let cols = grid.columns();
    let total = grid.total_lines().min(max_lines);
    let screen_lines = grid.screen_lines();

    let mut lines: Vec<String> = Vec::with_capacity(total);

    for raw_line_idx in 0..total {
        let Some(idx) = line_index_to_grid_line(raw_line_idx, total, screen_lines) else {
            continue;
        };
        let mut line = String::with_capacity(cols);
        write_row_text(&mut line, &grid[Line(idx)], cols);
        lines.push(line);
    }

    // Drop empty trailing lines.
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    (lines, total)
}

/// Map a byte range `(byte_offset, byte_len)` in a line produced by
/// [`append_cell_text`] back to its terminal column span.
fn cells_byte_range_to_columns<'a>(
    cells: impl IntoIterator<Item = (usize, &'a Cell)>,
    byte_offset: usize,
    byte_len: usize,
) -> Option<MatchColumnSpan> {
    if byte_len == 0 {
        return None;
    }
    let match_start = byte_offset;
    let match_end = byte_offset.saturating_add(byte_len);
    let mut byte_pos = 0usize;
    let mut occupied_columns = 0usize;
    let mut span_start: Option<usize> = None;
    let mut span_end = 0usize;

    for (target_column, cell) in cells {
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            || (cell.c == ' ' && cell.zerowidth().is_none())
        {
            continue;
        }

        if occupied_columns < target_column {
            let pad_cols = target_column - occupied_columns;
            let pad_byte_start = byte_pos;
            let pad_byte_end = byte_pos.saturating_add(pad_cols);
            if pad_byte_start < match_end && pad_byte_end > match_start {
                let col_from = occupied_columns + match_start.saturating_sub(pad_byte_start);
                let col_to = occupied_columns + match_end.min(pad_byte_end) - pad_byte_start;
                span_start = Some(span_start.map_or(col_from, |start| start.min(col_from)));
                span_end = span_end.max(col_to);
            }
            byte_pos = pad_byte_end;
        }

        let mut cell_bytes = cell.c.len_utf8();
        if let Some(chars) = cell.zerowidth() {
            for ch in chars {
                cell_bytes += ch.len_utf8();
            }
        }
        let cell_width = if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
        let cell_byte_start = byte_pos;
        let cell_byte_end = byte_pos.saturating_add(cell_bytes);
        if cell_byte_start < match_end && cell_byte_end > match_start {
            let col_to = target_column + cell_width;
            span_start = Some(span_start.map_or(target_column, |start| start.min(target_column)));
            span_end = span_end.max(col_to);
        }
        byte_pos = cell_byte_end;
        occupied_columns = target_column + cell_width;
        if byte_pos >= match_end {
            break;
        }
    }

    let start_col = span_start?;
    let width_cols = span_end.saturating_sub(start_col);
    (width_cols > 0).then_some(MatchColumnSpan { start_col, width_cols })
}

/// Resolve the subset of line-ordered `matches` that fall on visible rows of
/// `grid` (within `first_row0..first_row0 + visible_rows`).
///
/// `lines` and `matches` come from an earlier [`search_board`] snapshot, and
/// the grid can have changed since then. The current line count of the grid
/// places each match, so a match moves with its text when new output grows
/// the history. A row gets a highlight only when its text still equals the
/// searched line. Thus a stale match never marks other text.
#[must_use]
pub(crate) fn visible_search_highlights_in_grid(
    grid: &Grid<Cell>,
    lines: &[String],
    matches: &[SearchMatch],
    current_match: usize,
    first_row0: usize,
    visible_rows: usize,
) -> Vec<VisibleSearchHighlight> {
    if matches.is_empty() || visible_rows == 0 {
        return Vec::new();
    }

    let screen_lines = grid.screen_lines();
    let display_offset = grid.display_offset();
    let cols = grid.columns();
    let total = grid.total_lines().min(MAX_EXTRACT_LINES);
    let history_offset = total.saturating_sub(screen_lines);
    let row_end = first_row0.saturating_add(visible_rows);
    let min_line = history_offset.saturating_add(first_row0).saturating_sub(display_offset);
    let end_line = history_offset.saturating_add(row_end).saturating_sub(display_offset);

    let start_idx = matches.partition_point(|m| m.line_index < min_line);
    let end_idx = matches.partition_point(|m| m.line_index < end_line);
    if start_idx >= end_idx {
        return Vec::new();
    }

    let mut highlights = Vec::with_capacity(end_idx - start_idx);
    let topmost = grid.topmost_line();
    let bottommost = grid.bottommost_line();
    let mut row_text = String::with_capacity(cols);
    let mut row_text_line = None;

    for (offset, m) in matches[start_idx..end_idx].iter().enumerate() {
        let Some(grid_line_i32) = line_index_to_grid_line(m.line_index, total, screen_lines) else {
            continue;
        };
        let grid_line = Line(grid_line_i32);
        if grid_line < topmost || grid_line > bottommost {
            continue;
        }
        let Some(vp_point) = point_to_viewport(display_offset, Point::new(grid_line, Column(0))) else {
            continue;
        };
        if vp_point.line < first_row0 || vp_point.line >= row_end {
            continue;
        }
        let row = &grid[grid_line];
        if row_text_line != Some(m.line_index) {
            write_row_text(&mut row_text, row, cols);
            row_text_line = Some(m.line_index);
        }
        if lines.get(m.line_index).map(String::as_str) != Some(row_text.as_str()) {
            continue;
        }
        let Some(span) =
            cells_byte_range_to_columns((0..cols).map(|col| (col, &row[Column(col)])), m.byte_offset, m.byte_len)
        else {
            continue;
        };
        highlights.push(VisibleSearchHighlight {
            viewport_row: vp_point.line,
            start_col: span.start_col,
            width_cols: span.width_cols,
            is_current: start_idx + offset == current_match,
        });
    }

    highlights
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::event::{Event as PtyEvent, EventListener};
    use alacritty_terminal::grid::{Dimensions, Scroll};
    use alacritty_terminal::term::{self, Term};
    use alacritty_terminal::vte::ansi;
    use horizon_terminal::search_lines;

    use super::{
        MAX_MATCHES, SearchOptions, VisibleSearchHighlight, extract_grid_lines, line_index_to_grid_line,
        visible_search_highlights_in_grid,
    };

    struct NoopListener;

    impl EventListener for NoopListener {
        fn send_event(&self, _event: PtyEvent) {}
    }

    struct GridSize {
        rows: usize,
        cols: usize,
    }

    impl Dimensions for GridSize {
        fn total_lines(&self) -> usize {
            self.rows
        }

        fn screen_lines(&self) -> usize {
            self.rows
        }

        fn columns(&self) -> usize {
            self.cols
        }
    }

    fn term_with_bytes(rows: usize, cols: usize, bytes: &[u8]) -> Term<NoopListener> {
        let size = GridSize { rows, cols };
        let config = term::Config {
            scrolling_history: 256,
            ..term::Config::default()
        };
        let mut term = Term::new(config, &size, NoopListener);
        let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();
        parser.advance(&mut term, bytes);
        term
    }

    #[test]
    fn scrollback_match_maps_to_negative_grid_line_and_highlights_when_scrolled() {
        let mut term = term_with_bytes(3, 20, b"old needle\r\nline2\r\nline3\r\nline4\r\nline5\r\nnew needle");
        let (lines, total_lines) = extract_grid_lines(term.grid(), 100);
        let matches = search_lines(&lines, "needle", &SearchOptions::default());

        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].line_index, 0);
        assert_eq!(line_index_to_grid_line(matches[0].line_index, total_lines, 3), Some(-3));
        assert_eq!(line_index_to_grid_line(matches[1].line_index, total_lines, 3), Some(2));

        // At bottom of screen only the screen match is visible.
        let at_bottom = visible_search_highlights_in_grid(term.grid(), &lines, &matches, 1, 0, 3);
        assert_eq!(
            at_bottom,
            vec![VisibleSearchHighlight {
                viewport_row: 2,
                start_col: 4,
                width_cols: 6,
                is_current: true,
            }]
        );

        // Scrolled up by 3 rows, the scrollback match sits at viewport row 0.
        term.scroll_display(Scroll::Delta(3));
        let in_history = visible_search_highlights_in_grid(term.grid(), &lines, &matches, 0, 0, 3);
        assert_eq!(
            in_history,
            vec![VisibleSearchHighlight {
                viewport_row: 0,
                start_col: 4,
                width_cols: 6,
                is_current: true,
            }]
        );
    }

    #[test]
    fn wrapped_lines_match_inside_each_row_and_not_across_soft_wrap() {
        // 10 columns: "12hit678cr" fills row 0 and soft-wraps "oss34hit" onto row 1.
        let term = term_with_bytes(4, 10, b"12hit678cross34hit");

        let (lines, _) = extract_grid_lines(term.grid(), 100);
        assert_eq!(lines[0], "12hit678cr");
        assert_eq!(lines[1], "oss34hit");

        // Matches inside each row are found and mapped to the right row and column.
        let hit_matches = search_lines(&lines, "hit", &SearchOptions::default());
        assert_eq!(hit_matches.len(), 2);
        let highlights = visible_search_highlights_in_grid(term.grid(), &lines, &hit_matches, 0, 0, 4);
        assert_eq!(
            highlights,
            vec![
                VisibleSearchHighlight {
                    viewport_row: 0,
                    start_col: 2,
                    width_cols: 3,
                    is_current: true,
                },
                VisibleSearchHighlight {
                    viewport_row: 1,
                    start_col: 5,
                    width_cols: 3,
                    is_current: false,
                },
            ]
        );

        // A match that crosses the soft wrap is not found (documented limit).
        let across = search_lines(&lines, "cross", &SearchOptions::default());
        assert!(across.is_empty());
    }

    #[test]
    fn wide_and_combining_characters_before_match_compute_exact_columns() {
        // '你' occupies cols 0..2, ' ' col 2, 'e' + '\u{0301}' col 3, ' ' col 4, "tag" cols 5..8.
        let term = term_with_bytes(2, 20, "你 e\u{0301} tag".as_bytes());
        let (lines, _) = extract_grid_lines(term.grid(), 100);
        let matches = search_lines(&lines, "tag", &SearchOptions::default());

        assert_eq!(matches.len(), 1);
        let highlights = visible_search_highlights_in_grid(term.grid(), &lines, &matches, 0, 0, 2);
        assert_eq!(
            highlights,
            vec![VisibleSearchHighlight {
                viewport_row: 0,
                start_col: 5,
                width_cols: 3,
                is_current: true,
            }]
        );
    }

    #[test]
    fn output_after_the_search_moves_highlights_with_the_text_and_drops_changed_rows() {
        let mut term = term_with_bytes(3, 20, b"old needle\r\nline2\r\nline3\r\nline4\r\nline5\r\nnew needle");
        let (lines, _) = extract_grid_lines(term.grid(), 100);
        let matches = search_lines(&lines, "needle", &SearchOptions::default());
        assert_eq!(matches.len(), 2);

        // Two more lines push "new needle" from the bottom row to the top row
        // of the screen. The earlier snapshot still places it there.
        let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();
        parser.advance(&mut term, b"\r\nline7\r\nline8");
        assert_eq!(
            visible_search_highlights_in_grid(term.grid(), &lines, &matches, 1, 0, 3),
            vec![VisibleSearchHighlight {
                viewport_row: 0,
                start_col: 4,
                width_cols: 6,
                is_current: true,
            }]
        );

        // The program writes other text on that row: the stale match gets no highlight.
        parser.advance(&mut term, b"\x1b[1;1Hxxx");
        assert!(visible_search_highlights_in_grid(term.grid(), &lines, &matches, 1, 0, 3).is_empty());
    }

    #[test]
    fn alternate_screen_searches_only_active_grid() {
        let mut term = term_with_bytes(3, 20, b"primary_only\r\nl2\r\nl3\r\nl4");
        let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();
        // Enter alternate screen and print alt-screen text.
        parser.advance(&mut term, b"\x1b[?1049halt_only");

        let (alt_lines, _) = extract_grid_lines(term.grid(), 100);
        assert_eq!(search_lines(&alt_lines, "alt_only", &SearchOptions::default()).len(), 1);
        assert!(search_lines(&alt_lines, "primary_only", &SearchOptions::default()).is_empty());

        // Leaving alternate screen restores primary search.
        parser.advance(&mut term, b"\x1b[?1049l");
        let (primary_lines, _) = extract_grid_lines(term.grid(), 100);
        assert_eq!(
            search_lines(&primary_lines, "primary_only", &SearchOptions::default()).len(),
            1
        );
        assert!(search_lines(&primary_lines, "alt_only", &SearchOptions::default()).is_empty());
        assert_eq!(MAX_MATCHES, 200);
    }
}

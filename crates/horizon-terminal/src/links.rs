//! URL, file path and OSC 8 hyperlink detection at one cell.

use std::ops::Range;

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};

use crate::CellRanges;

// Claim a malformed one-slash Horizon URL here too. Its query can contain a pairing code.
const HORIZON_PREFIX: &str = "horizon:/";
const URL_SCHEMES: [&str; 4] = ["https://", "http://", "file://", HORIZON_PREFIX];
const MAX_EXTENSION_LEN: usize = 10;

/// The OSC 8 hyperlink with a URI at `point`, also on the spacer cell of a wide glyph. It shares
/// the cell's hyperlink without a copy of the URI, so a check on every pointer move costs no
/// allocation.
#[must_use]
pub fn hyperlink_at<T>(term: &Term<T>, point: Point) -> Option<Hyperlink> {
    let grid = term.grid();
    let col = point.column.0;
    if col >= grid.columns() || point.line < grid.topmost_line() || point.line > grid.bottommost_line() {
        return None;
    }
    hyperlink_on_cell(grid, point.line, col)
}

/// The OSC 8 hyperlink URI at `point` and the cells of its contiguous run.
pub(crate) fn hyperlink_span_at<T>(term: &Term<T>, point: Point) -> Option<(String, CellRanges)> {
    let hyperlink = hyperlink_at(term, point)?;
    let grid = term.grid();
    let cols = grid.columns();
    let (row_left, row_right) = hyperlink_run_on_row(grid, cols, point.line, point.column.0, &hyperlink);

    let mut above = Vec::new();
    let mut cur_line = point.line;
    let mut left = row_left;
    while left == 0 && cur_line > grid.topmost_line() {
        let prev = cur_line - 1;
        let Some(edge_col) = right_edge_col(grid, cols, prev) else {
            break;
        };
        if !cell_has_hyperlink(grid, prev, edge_col, &hyperlink) {
            break;
        }
        let (prev_left, prev_right) = hyperlink_run_on_row(grid, cols, prev, edge_col, &hyperlink);
        above.push((prev, prev_left..=prev_right));
        cur_line = prev;
        left = prev_left;
    }
    above.reverse();

    let mut below = Vec::new();
    let mut cur_line = point.line;
    let mut right = row_right;
    while right_reaches_edge(grid, cols, cur_line, right) && cur_line < grid.bottommost_line() {
        let next = cur_line + 1;
        if !cell_has_hyperlink(grid, next, 0, &hyperlink) {
            break;
        }
        let (_, next_right) = hyperlink_run_on_row(grid, cols, next, 0, &hyperlink);
        below.push((next, 0..=next_right));
        cur_line = next;
        right = next_right;
    }

    let mut spans = Vec::with_capacity(above.len() + 1 + below.len());
    spans.extend(above);
    spans.push((point.line, row_left..=row_right));
    spans.extend(below);
    Some((hyperlink.uri().to_owned(), spans))
}

fn hyperlink_on_cell(grid: &Grid<Cell>, line: Line, col: usize) -> Option<Hyperlink> {
    let cell = &grid[line][Column(col)];
    nonempty_hyperlink(cell).or_else(|| {
        (cell.flags.contains(Flags::WIDE_CHAR_SPACER) && col > 0)
            .then(|| nonempty_hyperlink(&grid[line][Column(col - 1)]))
            .flatten()
    })
}

fn cell_has_hyperlink(grid: &Grid<Cell>, line: Line, col: usize, target: &Hyperlink) -> bool {
    hyperlink_on_cell(grid, line, col).as_ref() == Some(target)
}

fn hyperlink_run_on_row(
    grid: &Grid<Cell>,
    cols: usize,
    line: Line,
    start_col: usize,
    target: &Hyperlink,
) -> (usize, usize) {
    let mut left = start_col;
    while left > 0 && cell_has_hyperlink(grid, line, left - 1, target) {
        left -= 1;
    }
    let mut right = start_col;
    while right + 1 < cols && cell_has_hyperlink(grid, line, right + 1, target) {
        right += 1;
    }
    (left, right)
}

fn right_edge_col(grid: &Grid<Cell>, cols: usize, line: Line) -> Option<usize> {
    if cols == 0 {
        return None;
    }
    let last = cols - 1;
    if grid[line][Column(last)].flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
        last.checked_sub(1)
    } else {
        Some(last)
    }
}

fn right_reaches_edge(grid: &Grid<Cell>, cols: usize, line: Line, right: usize) -> bool {
    right_edge_col(grid, cols, line).is_some_and(|edge| right >= edge)
}

fn nonempty_hyperlink(cell: &Cell) -> Option<Hyperlink> {
    let hyperlink = cell.hyperlink()?;
    (!hyperlink.uri().is_empty()).then_some(hyperlink)
}

#[cfg(test)]
pub(crate) fn find_url_at_column(chars: &[char], col: usize) -> Option<String> {
    find_url_range_at_column(chars, col).map(|(url, _)| url)
}

pub(crate) fn find_url_range_at_column(chars: &[char], col: usize) -> Option<(String, Range<usize>)> {
    // Take the outer URL first. A scheme inside its query is not a second click target.
    for (start, ch) in chars.iter().enumerate().take(col.saturating_add(1)) {
        if !matches!(ch, 'h' | 'H' | 'f' | 'F') {
            continue;
        }
        if !URL_SCHEMES.iter().any(|scheme| {
            chars
                .get(start..start + scheme.len())
                .is_some_and(|prefix| prefix.iter().map(char::to_ascii_lowercase).eq(scheme.chars()))
        }) {
            continue;
        }
        let end = url_end_column(chars, start);
        if col < end {
            return Some((chars[start..end].iter().collect(), start..end));
        }
    }
    None
}

fn url_end_column(chars: &[char], start: usize) -> usize {
    let mut end = chars.len();
    for (index, character) in chars.iter().enumerate().skip(start) {
        if character.is_whitespace() || matches!(character, '<' | '>' | '"' | '\'' | '`') {
            end = index;
            break;
        }
    }
    strip_trailing_url_chars(chars, start, end)
}

fn strip_trailing_url_chars(chars: &[char], start: usize, mut end: usize) -> usize {
    while end > start && matches!(chars[end - 1], '.' | ',' | ';' | '!' | '?') {
        end -= 1;
    }

    for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
        while end > start && chars[end - 1] == close && unmatched_closing_delimiter(chars, start, end, open, close) {
            end -= 1;
        }
    }

    end
}

fn unmatched_closing_delimiter(chars: &[char], start: usize, end: usize, open: char, close: char) -> bool {
    let mut balance = 0usize;
    for character in &chars[start..end] {
        if *character == open {
            balance += 1;
        } else if *character == close {
            if balance == 0 {
                return true;
            }
            balance -= 1;
        }
    }
    false
}

#[cfg(test)]
pub(crate) fn find_file_path_at_column(chars: &[char], col: usize) -> Option<String> {
    find_file_path_range_at_column(chars, col).map(|(path, _)| path)
}

pub(crate) fn find_file_path_range_at_column(chars: &[char], col: usize) -> Option<(String, Range<usize>)> {
    find_absolute_or_home_path_range(chars, col).or_else(|| find_relative_path_range(chars, col))
}

fn find_absolute_or_home_path_range(chars: &[char], col: usize) -> Option<(String, Range<usize>)> {
    let mut index = 0;
    while index < chars.len() {
        let is_path_start = (chars[index] == '/'
            || (chars[index] == '~' && index + 1 < chars.len() && chars[index + 1] == '/'))
            && (index == 0 || is_path_boundary(chars[index - 1]));
        // A click on a closing quote or punctuation must not recover a URL as a file.
        let follows_horizon = || {
            let end = index + 1;
            end >= HORIZON_PREFIX.len()
                && chars[end - HORIZON_PREFIX.len()..end]
                    .iter()
                    .map(char::to_ascii_lowercase)
                    .eq(HORIZON_PREFIX.chars())
        };
        if !is_path_start || follows_horizon() {
            index += 1;
            continue;
        }
        let start = index;
        let end = path_end_column(chars, start);
        let path = strip_line_col_suffix_chars(&chars[start..end]);
        if path.len() > 1 && col >= start && col < start + path.len() {
            return Some((path.iter().collect(), start..start + path.len()));
        }
        index = end;
    }
    None
}

fn find_relative_path_range(chars: &[char], col: usize) -> Option<(String, Range<usize>)> {
    let mut index = 0;
    while index < chars.len() {
        let starts_relative = (chars[index].is_alphanumeric() || matches!(chars[index], '.' | '_'))
            && (index == 0 || is_path_boundary(chars[index - 1]));
        if !starts_relative {
            index += 1;
            continue;
        }
        let start = index;
        let raw_end = path_raw_end_column(chars, start);
        // A compiler diagnostic ends its `path:line:col` with a colon.
        let before_colons = chars[start..raw_end]
            .iter()
            .rposition(|&character| character != ':')
            .map_or(start, |last| start + last + 1);
        let end = trim_trailing_path_punctuation(chars, start, before_colons);
        let trailing_dot_stripped = raw_end > end && chars[end] == '.';
        let path = strip_line_col_suffix_chars(&chars[start..end]);
        if is_relative_path_token(path, trailing_dot_stripped) && col >= start && col < start + path.len() {
            return Some((path.iter().collect(), start..start + path.len()));
        }
        index = raw_end.max(index + 1);
    }
    None
}

fn is_relative_path_token(path: &[char], trailing_dot_stripped: bool) -> bool {
    if path.is_empty() || path.iter().any(|&c| c == ':' || c == '@') {
        return false;
    }
    has_internal_slash(path) || has_file_extension(path, trailing_dot_stripped)
}

fn has_internal_slash(path: &[char]) -> bool {
    path.iter()
        .position(|&c| c == '/')
        .is_some_and(|pos| pos > 0 && path[pos + 1..].iter().any(|&c| c != '/'))
}

fn has_file_extension(path: &[char], trailing_dot_stripped: bool) -> bool {
    let Some(dot_pos) = path.iter().rposition(|&c| c == '.') else {
        return false;
    };
    let stem = &path[..dot_pos];
    let ext = &path[dot_pos + 1..];
    if stem.is_empty() || stem.iter().all(|&c| c == '.') {
        return false;
    }
    if ext.is_empty() || ext.len() > MAX_EXTENSION_LEN {
        return false;
    }
    if trailing_dot_stripped && ext.len() == 1 {
        return false;
    }
    ext.iter().all(char::is_ascii_alphanumeric) && ext.iter().any(char::is_ascii_alphabetic)
}

fn is_path_boundary(character: char) -> bool {
    character.is_whitespace() || matches!(character, '"' | '\'' | '(' | '[' | '{' | '<' | '=' | ':')
}

fn path_end_column(chars: &[char], start: usize) -> usize {
    let raw_end = path_raw_end_column(chars, start);
    trim_trailing_path_punctuation(chars, start, raw_end)
}

fn path_raw_end_column(chars: &[char], start: usize) -> usize {
    for (index, character) in chars.iter().enumerate().skip(start) {
        if character.is_whitespace() || matches!(character, '<' | '>' | '"' | '\'' | ')' | ']' | '}') {
            return index;
        }
    }
    chars.len()
}

fn trim_trailing_path_punctuation(chars: &[char], start: usize, mut end: usize) -> usize {
    while end > start && matches!(chars[end - 1], '.' | ',' | ';' | '!' | '?') {
        end -= 1;
    }
    end
}

fn strip_line_col_suffix_chars(chars: &[char]) -> &[char] {
    let mut result = chars;
    loop {
        let Some(colon_pos) = result.iter().rposition(|character| *character == ':') else {
            return result;
        };
        let suffix = &result[colon_pos + 1..];
        if !suffix.is_empty() && suffix.iter().all(char::is_ascii_digit) {
            result = &result[..colon_pos];
        } else {
            return result;
        }
    }
}

#[cfg(test)]
mod tests;

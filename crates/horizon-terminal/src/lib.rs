//! Click targets and search on an alacritty terminal grid, for any UI or server.
//!
//! [`target_at`] finds what a click on one cell opens: an OSC 8 hyperlink first, then a URL on the
//! logical line of the cell, then a file path on its soft-wrapped line. The logical line also joins
//! rows that a program or a multiplexer hard-wrapped through the middle of a URL. A cell is a grid
//! [`Point`], so its line can be in the history as well as on the screen. [`search_lines`] finds a
//! literal or regex query in lines of text.
//!
//! The crate has no PTY and no UI toolkit, and it depends on no other Horizon crate.
#![forbid(unsafe_code)]

mod links;
mod logical_line;
mod search;
#[cfg(test)]
mod test_size;
pub mod wrapped_path;

use std::ops::RangeInclusive;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;

pub use links::hyperlink_at;
pub use search::{MAX_MATCHES, SearchMatch, SearchOptions, search_lines};

use logical_line::{RowJoin, logical_line_at};

/// What a click on a cell opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The URI of an OSC 8 hyperlink.
    Hyperlink(String),
    /// An `https://`, `http://`, `file://` or `horizon://` URL in the text.
    Url(String),
    /// An absolute, home-relative or working-directory-relative file path in the text.
    Path(String),
}

impl Target {
    /// The URI, URL or path.
    #[must_use]
    pub fn into_text(self) -> String {
        match self {
            Self::Hyperlink(text) | Self::Url(text) | Self::Path(text) => text,
        }
    }
}

/// The cells of a target: one inclusive column range per grid row, in top-to-bottom order.
pub type CellRanges = Vec<(Line, RangeInclusive<usize>)>;

/// A click target and the grid cells it occupies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetSpan {
    pub target: Target,
    pub cells: CellRanges,
}

/// The target under the cell at `point`. OSC 8 hyperlinks take priority over URL or path text. URL
/// text may continue across rows that a program hard-wrapped; paths follow only the terminal's own
/// soft wraps.
#[must_use]
pub fn target_at<T>(term: &Term<T>, point: Point) -> Option<Target> {
    target_span_at(term, point).map(|span| span.target)
}

/// The target and grid cell ranges under the cell at `point`.
#[must_use]
pub fn target_span_at<T>(term: &Term<T>, point: Point) -> Option<TargetSpan> {
    if let Some((uri, cells)) = links::hyperlink_span_at(term, point) {
        return Some(TargetSpan {
            target: Target::Hyperlink(uri),
            cells,
        });
    }
    // Hard-wrap joints only ever drop blank cells, so a click they leave without a position has no
    // path under it either.
    let line = logical_line_at(term, point, RowJoin::UrlHardWraps)?;
    if let Some((url, range)) = links::find_url_range_at_column(&line.chars, line.column) {
        return Some(TargetSpan {
            target: Target::Url(url),
            cells: spans_from_points(term, &line.points[range]),
        });
    }
    let line = if line.joins_hard_wraps {
        logical_line_at(term, point, RowJoin::SoftWraps)?
    } else {
        line
    };
    let (path, range) = links::find_file_path_range_at_column(&line.chars, line.column)?;
    Some(TargetSpan {
        target: Target::Path(path),
        cells: spans_from_points(term, &line.points[range]),
    })
}

/// The file path under the cell at `point` in a grid that does not record soft wraps, such as the
/// copy of a terminal on a different computer. A row with text in its last column continues on the
/// row below it, for at most 64 rows in each direction. A program that fills a row to its last
/// column and starts new text on the next row gives a path that is too long. A path that a program
/// wrapped itself also continues on the row below it, without the indentation of that row, see
/// [`wrapped_path`]. Text that the join makes part of a URL is not a path.
#[must_use]
pub fn path_at_joining_full_rows<T>(term: &Term<T>, point: Point) -> Option<String> {
    path_span_at_joining_full_rows(term, point).map(|span| span.target.into_text())
}

/// As [`path_at_joining_full_rows`], also returning the grid cell ranges of the path.
#[must_use]
pub fn path_span_at_joining_full_rows<T>(term: &Term<T>, point: Point) -> Option<TargetSpan> {
    let line = logical_line_at(term, point, RowJoin::FullRows)?;
    if links::find_url_range_at_column(&line.chars, line.column).is_some() {
        return None;
    }
    let (path, range) = links::find_file_path_range_at_column(&line.chars, line.column)?;
    Some(TargetSpan {
        target: Target::Path(path),
        cells: spans_from_points(term, &line.points[range]),
    })
}

fn spans_from_points<T>(term: &Term<T>, points: &[Point]) -> CellRanges {
    let grid = term.grid();
    let max_col = grid.columns().saturating_sub(1);
    let mut spans = CellRanges::new();
    for &pt in points {
        let start = pt.column.0;
        let end = if grid[pt.line][pt.column].flags.contains(Flags::WIDE_CHAR) {
            (start + 1).min(max_col)
        } else {
            start
        };
        if let Some((last_line, last_range)) = spans.last_mut()
            && *last_line == pt.line
            && start <= last_range.end().saturating_add(1)
        {
            *last_range = *last_range.start()..=end.max(*last_range.end());
        } else {
            spans.push((pt.line, start..=end));
        }
    }
    spans
}

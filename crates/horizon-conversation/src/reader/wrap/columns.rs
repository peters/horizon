//! Row flow in a reply that keeps a wrapped row of a list item in the column
//! of the marker (CONV-173, CONV-174).
//!
//! The common test expects such a row after the marker. Here the column of the
//! marker holds the rows of the item, the next item and the text of the parent
//! item. The width of the row above tells them apart.

use std::collections::HashSet;

use super::{LONE_BULLET, MIN_WRAP_COLS, RowFlow, WrapInfo, first_word_display_width, str_display_width};
use crate::reader::input::TerminalLine;
use crate::reader::layout::CODE_MARK;
use crate::reader::split_words::code_goes_on;

/// Agy wraps the text of an item up to this number of columns before the edge
/// that prose reaches.
const ITEM_MARGIN: usize = 2;

/// The marker that Agy draws before an item.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ItemMarker {
    Bullet,
    Task,
    Number(u64),
}

/// Read the marker at the start of a row without its indentation. A bullet is
/// alone on its row when the first word of the item did not fit after it.
#[must_use]
pub(crate) fn item_marker(body: &str) -> Option<ItemMarker> {
    if body.starts_with("• ") || body == LONE_BULLET {
        return Some(ItemMarker::Bullet);
    }
    if body.starts_with("[✓] ") || body.starts_with("[ ] ") {
        return Some(ItemMarker::Task);
    }
    let (number, _) = body.split_once(". ")?;
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    number.parse().ok().map(ItemMarker::Number)
}

impl WrapInfo {
    /// Correct the flow of the rows below and in list items, and find the
    /// words that the program broke.
    pub(crate) fn follow_columns(
        &mut self,
        plain: &[String],
        lines: &[TerminalLine],
        in_table: &HashSet<usize>,
        min_window_width: usize,
    ) {
        let wrap_cols = self.max_line_width.max(min_window_width).max(MIN_WRAP_COLS);
        let mut numbers: Vec<(usize, u64)> = Vec::new();
        let mut in_person = false;
        let mut item_column = None;
        for idx in 0..plain.len().min(self.flow.len()) {
            let row = &plain[idx];
            in_person = row.starts_with("> ") || (in_person && !row.is_empty());
            if row.is_empty() {
                item_column = None;
            }
            if row.is_empty() || in_person || in_table.contains(&idx) || row.contains(CODE_MARK) {
                continue;
            }
            let (column, body) = split_indent(row);
            let marker = item_marker(body);
            let starts_item = match marker {
                Some(ItemMarker::Number(number)) => number == 1 || numbers.contains(&(column, number - 1)),
                Some(ItemMarker::Bullet | ItemMarker::Task) => true,
                None => false,
            };
            let above = idx.checked_sub(1).map(|above| (above, &plain[above]));
            let above = above.filter(|(above, text)| !text.is_empty() && !in_table.contains(above));
            if let Some((above, text)) = above {
                // A row never wraps to the left of its own marker.
                let left_of_item = item_column.is_some_and(|item| column < item);
                self.flow[idx] = if starts_item || left_of_item {
                    RowFlow::Authored
                } else {
                    self.item_flow(idx, row, (above, text), wrap_cols)
                };
                if self.flow[idx].is_wrapped() {
                    let in_code = code_goes_on(&lines[idx - 1], &lines[idx]);
                    if breaks_word(text, body) || (in_code && breaks_code(text, body)) {
                        self.flow[idx] = RowFlow::SplitWord;
                    }
                }
            }
            if starts_item {
                item_column = Some(column);
            }
            if let Some(ItemMarker::Number(number)) = marker
                && (above.is_none() || starts_item)
            {
                numbers.retain(|&(other, _)| other < column);
                numbers.push((column, number));
            }
        }
    }

    /// The flow of a row that can be the second row of the item above it.
    fn item_flow(&mut self, idx: usize, row: &str, (above, text): (usize, &str), wrap_cols: usize) -> RowFlow {
        let flow = self.flow(idx);
        let (column, item) = split_indent(text);
        if flow.is_wrapped()
            || self.flow(above).is_wrapped()
            || item_marker(item).is_none()
            || split_indent(row).0 != column
        {
            return flow;
        }
        if item == LONE_BULLET {
            return RowFlow::Wrapped;
        }
        let needed = str_display_width(text) + 1 + first_word_display_width(row);
        if needed + ITEM_MARGIN < wrap_cols {
            return RowFlow::Authored;
        }
        self.min_soft_wrap_threshold = Some(self.min_soft_wrap_threshold.map_or(needed, |least| least.min(needed)));
        RowFlow::Wrapped
    }
}

fn split_indent(row: &str) -> (usize, &str) {
    let body = row.trim_start_matches(' ');
    (row.len() - body.len(), body)
}

/// Agy also ends a row after a hyphen or a period in a word. No space stood
/// there, except after the first part of `pre- and postfix`.
fn breaks_word(above: &str, body: &str) -> bool {
    const JOINING_WORDS: [&str; 10] = ["and", "or", "to", "og", "eller", "til", "und", "oder", "et", "ou"];
    let last = above.rsplit(' ').next().unwrap_or_default();
    let next = body.split(' ').next().unwrap_or_default();
    let Some(first) = next.chars().next() else {
        return false;
    };
    if let Some(stem) = last.strip_suffix('-') {
        return stem.ends_with(char::is_alphanumeric) && first.is_alphanumeric() && !JOINING_WORDS.contains(&next);
    }
    let Some(stem) = last.strip_suffix('.') else {
        return false;
    };
    (stem.ends_with(|ch: char| ch.is_ascii_digit()) && first.is_ascii_digit())
        || (first.is_lowercase() && (stem.contains('/') || next.contains('_')))
}

/// The same for two rows of one inline code. A hyphen, a period or a comma in
/// code seldom has a space after it, so these signs prove more than in prose.
/// A row that ends at `--` is almost always the start of an option such as
/// `--config`. The rare `run -- name` or `a - b` loses its space there.
fn breaks_code(above: &str, body: &str) -> bool {
    let last = above.rsplit(' ').next().unwrap_or_default();
    let Some(first) = body.chars().next() else {
        return false;
    };
    if last.ends_with('-') {
        return first.is_alphanumeric() || (first == '-' && last != "--");
    }
    if let Some(stem) = last.strip_suffix('.') {
        return first.is_alphanumeric() && stem.ends_with(|ch| ch != '.');
    }
    last.strip_suffix(',').is_some_and(|stem| stem.contains(['{', ',']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_needs_a_bullet_or_a_number_and_a_space() {
        assert_eq!(item_marker("• jord"), Some(ItemMarker::Bullet));
        assert_eq!(item_marker("•"), Some(ItemMarker::Bullet));
        assert_eq!(item_marker("[✓] jord"), Some(ItemMarker::Task));
        assert_eq!(item_marker("[ ] jord"), Some(ItemMarker::Task));
        assert_eq!(item_marker("12. vann"), Some(ItemMarker::Number(12)));
        for body in ["- jord", "12.5 grader", "a. vann", ". vann", "99999999999999999999. x"] {
            assert_eq!(item_marker(body), None, "{body}");
        }
    }

    #[test]
    fn a_word_is_broken_only_after_its_own_hyphen_or_period() {
        for (above, body) in [
            ("en ring med fixed-", "capacity"),
            ("les drivhus/sensor.", "py i dag"),
            ("målte 100.", "0 grader"),
            ("kjør SensorTest.", "test_grenser nå"),
        ] {
            assert!(breaks_word(above, body), "{above} {body}");
        }
        for (above, body) in [
            ("vann om morgen-", "og kveldstid"),
            ("verdien er -", "tom"),
            ("vann og jord --", "det holder"),
            ("Vann i dag.", "så i morgen"),
            ("Se drivhus/logg.", "Der er alt"),
            ("det er 100.", "Neste"),
        ] {
            assert!(!breaks_word(above, body), "{above} {body}");
        }
    }

    #[test]
    fn a_wrap_in_code_breaks_a_word_after_more_signs() {
        for (above, body) in [
            ("vann.py --", "liter 3"),
            ("vann.py -", "-liter 3"),
            ("vann.py --bed-", "2"),
            ("drivhus.sensor.", "enabled = true"),
            ("bed.", "2"),
            ("src/{jord.rs,vann.rs,", "lys/*}"),
            ("src/{jord.rs,", "vann.rs}"),
        ] {
            assert!(breaks_code(above, body), "{above} {body}");
        }
        for (above, body) in [
            ("vann.py --", "--liter 3"),
            ("vann.py --bed", "2"),
            ("cd ..", "drivhus"),
            ("kopier alt .", "drivhus"),
            ("vann(bed,", "liter)"),
        ] {
            assert!(!breaks_code(above, body), "{above} {body}");
        }
    }
}

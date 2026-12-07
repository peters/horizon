//! The visible-path check for a path that a program broke across rows of its own output.
//!
//! [`super::grid_contains_plain_text`] joins only the rows that the terminal soft-wrapped. The text
//! view of a coding agent wraps a long path itself, so the path is on 2 or more rows with no wrap
//! mark. This check accepts such a path when the panel shows each of its parts in order, with
//! nothing between two parts but the row end and the indentation of the next row.

use alacritty_terminal::grid::{Dimensions as _, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use horizon_sync_protocol::{MAX_SYNC_SCROLLBACK_LINES, MAX_TERMINAL_ROWS};
use horizon_terminal::wrapped_path::{MAX_WRAP_INDENT, MAX_WRAPPED_PATH_ROWS, ends_complete_path, wrap_was_forced};

use super::{append_plain_row, clamped_cols, is_path_end_boundary, is_path_start_boundary};

struct PlainRow {
    /// The text of the row without the blank columns at its end.
    text: String,
    /// The number of blank columns at the end of the row.
    free_columns: usize,
    /// The terminal soft-wrapped this row onto the next row.
    soft_wrapped: bool,
}

/// Return whether the grid shows `needle` as a whole path token on 2 to [`MAX_WRAPPED_PATH_ROWS`]
/// rows in sequence.
///
/// The first part starts at a path boundary and ends at the end of the text of its row. Each
/// subsequent part starts after 1 to [`MAX_WRAP_INDENT`] blank columns: a program indents the rows
/// that it continues, and the output of a command starts at the first column. A part between the
/// first and the last is the full text of its row. The last part ends at a path boundary. At each
/// row end the program had to wrap, see [`wrap_was_forced`]: a folder at the end of one row and a
/// file name at the start of the next row are not one path. A part before the last does not end
/// with the file name ending of a served type, see [`ends_complete_path`]: a path at the end of a
/// row and the first word of the next row are not one path. No row of the path, apart from the
/// last, is soft-wrapped.
pub(super) fn grid_contains_wrapped_path(grid: &Grid<Cell>, needle: &str) -> bool {
    let Some(first) = needle.chars().next() else {
        return false;
    };
    let rows = plain_rows(grid);
    rows.iter().enumerate().any(|(index, row)| {
        !row.soft_wrapped
            && row
                .text
                .char_indices()
                .filter(|&(_, character)| character == first)
                .any(|(start, _)| {
                    let part = &row.text[start..];
                    let before = row.text[..start].chars().next_back().or_else(|| {
                        let above = index.checked_sub(1).map(|above| &rows[above])?;
                        above.soft_wrapped.then(|| above.text.chars().next_back()).flatten()
                    });
                    part.len() < needle.len()
                        && needle.starts_with(part)
                        && !ends_complete_path(part)
                        && before.is_none_or(is_path_start_boundary)
                        && rest_follows(&rows[index..], &needle[part.len()..])
                })
    })
}

/// Whether the rows below `rows[0]` show `rest`, the path text after the part on `rows[0]`.
fn rest_follows(rows: &[PlainRow], mut rest: &str) -> bool {
    for pair in rows.windows(2).take(MAX_WRAPPED_PATH_ROWS - 1) {
        let (upper, lower) = (&pair[0], &pair[1]);
        let text = lower.text.trim_start_matches(' ');
        let indent = lower.text.len() - text.len();
        let indented = (1..=MAX_WRAP_INDENT).contains(&indent);
        if upper.soft_wrapped || !indented || !wrap_was_forced(upper.free_columns, text.chars()) {
            return false;
        }
        if let Some(after) = text.strip_prefix(rest) {
            return is_path_end_boundary(after, !lower.soft_wrapped);
        }
        if !rest.starts_with(text) || ends_complete_path(text) {
            return false;
        }
        rest = &rest[text.len()..];
    }
    false
}

fn plain_rows(grid: &Grid<Cell>) -> Vec<PlainRow> {
    let cols = clamped_cols(grid);
    if cols == 0 {
        return Vec::new();
    }
    let history = grid.history_size().min(MAX_SYNC_SCROLLBACK_LINES);
    let screen = grid.screen_lines().min(MAX_TERMINAL_ROWS as usize);
    (0..history.saturating_add(screen))
        .map(|offset| {
            let line = i32::try_from(offset).unwrap_or(i32::MAX) - i32::try_from(history).unwrap_or(i32::MAX);
            let row = &grid[Line(line)];
            let mut text = String::new();
            append_plain_row(row, cols, false, &mut text);
            let used = (0..cols)
                .rev()
                .find(|&column| {
                    let cell = &row[Column(column)];
                    cell.c != ' ' || cell.zerowidth().is_some()
                })
                .map_or(0, |column| column + 1);
            PlainRow {
                text,
                free_columns: cols - used,
                soft_wrapped: row[Column(cols - 1)].flags.contains(Flags::WRAPLINE),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::terminal::Terminal;

    const SHOT: &str = "/home/user/projects/example-project/target/screens/2026-12-07/very-long-folder-name/another-long-folder/final-screenshot-of-the-settings-window.png";
    const SECOND: &str = "/home/user/projects/example-project/target/screens/2026-12-07/very-long-folder-name/another-long-folder/second-shot.png";

    fn terminal(cols: u16, rows: &[String]) -> Terminal {
        let (term, _mirror) = Terminal::spawn_synced_mirror(24, cols, 64);
        term.sync_handle().feed_test_bytes(rows.join("\r\n").as_bytes());
        term
    }

    /// Rows of a program that breaks its text at the last column and indents each subsequent row.
    fn broken_at_the_edge(marker: &str, indent: usize, text: &str, cols: usize) -> Vec<String> {
        let mut rows = vec![marker.to_owned()];
        for character in text.chars() {
            if rows.last().is_some_and(|row| row.chars().count() == cols) {
                rows.push(" ".repeat(indent));
            }
            if let Some(row) = rows.last_mut() {
                row.push(character);
            }
        }
        rows
    }

    #[test]
    fn sync_wrapped_path_matches_a_path_broken_at_the_last_column() {
        // The measured shape of one agent at 80 columns: a break at the last column, then 2 columns
        // of indentation, or 4 columns in a list item.
        let mut rows = broken_at_the_edge("● ", 2, &format!("The picture is at {SHOT} and that is all."), 80);
        rows.extend(broken_at_the_edge("  - ", 4, &format!("In a list: {SECOND}"), 80));
        let term = terminal(80, &rows);
        let handle = term.sync_handle();

        assert_eq!(rows[0].chars().count(), 80);
        for path in [SHOT, SECOND] {
            assert!(handle.contains_output_text(path), "{path}");
        }
        // The away device asks for the same text when the person clicks a row of the path.
        for (row, col, path) in [
            (0, 40, SHOT),
            (1, 40, SHOT),
            (2, 5, SHOT),
            (3, 40, SECOND),
            (4, 40, SECOND),
        ] {
            assert_eq!(term.clickable_at_point(row, col).as_deref(), Some(path), "row {row}");
        }
        // Text that ends inside the last part or starts inside the first part is not the path.
        assert!(!handle.contains_output_text(&SHOT.replace("window.png", "window.pn")));
        assert!(!handle.contains_output_text(&SHOT[5..]));
    }

    #[test]
    fn sync_wrapped_path_matches_a_path_broken_after_a_separator() {
        // The measured shape of a second agent at 80 columns: a break after `-` or `/`, with blank
        // columns at the end of the row.
        let rows = [
            "• The picture is at /home/user/projects/example-project/target/screens/2026-12-",
            "  07/very-long-folder-name/another-long-folder/final-screenshot-of-the-settings-",
            "  window.png and that is all.",
            "",
            "  • In a list: /home/user/projects/example-project/target/screens/2026-12-07/",
            "    very-long-folder-name/another-long-folder/second-shot.png",
        ]
        .map(String::from);
        let term = terminal(80, &rows);
        let handle = term.sync_handle();

        for path in [SHOT, SECOND] {
            assert!(handle.contains_output_text(path), "{path}");
        }
        for (row, col, path) in [
            (0, 30, SHOT),
            (1, 30, SHOT),
            (2, 5, SHOT),
            (4, 30, SECOND),
            (5, 30, SECOND),
        ] {
            assert_eq!(term.clickable_at_point(row, col).as_deref(), Some(path), "row {row}");
        }
    }

    #[test]
    fn sync_wrapped_path_refuses_text_that_a_program_did_not_wrap() {
        let rows = [
            // A folder at the end of a row and a file name below it: the name fits after the folder.
            "$ ls /home/u/Pictures/",
            "id-card.png  notes.txt",
            // The same with a row that is almost full: the output of a command has no indentation.
            "$ ls /home/user/projects/example-project/target/screens/long-folder/Pictures/",
            "screenshot.png  notes.txt",
            // A complete path at the right edge, then a new sentence.
            "The first screen is the file /home/user/projects/example/screens/first-shot.png",
            "  and the next one is not there.",
            // The last part continues in a longer name.
            "At /home/user/projects/example-project/target/screens/very-long-folder/second-",
            "  shot.png.bak",
            // The path continues a longer path.
            "cp /backup/home/user/projects/example-project/target/screens/long-folder/third-",
            "  shot.png",
            // More indentation than a program uses.
            "See /home/user/projects/example-project/target/screens/very-long-folder/fourth-",
            "                 shot.png",
            // Text between two parts.
            "See /home/user/projects/example-project/target/screens/very-long-folder/fifth-",
            "  shot-of-the-settings-window-with-a-very-long-name-that-fills-the-row-and- x",
            "  more.png",
        ]
        .map(String::from);
        let term = terminal(80, &rows);
        let handle = term.sync_handle();

        for path in [
            "/home/u/Pictures/id-card.png",
            "/home/user/projects/example-project/target/screens/long-folder/Pictures/screenshot.png",
            "/home/user/projects/example/screens/first-shot.pngand",
            "/home/user/projects/example-project/target/screens/very-long-folder/second-shot.png",
            "/home/user/projects/example-project/target/screens/long-folder/third-shot.png",
            "/home/user/projects/example-project/target/screens/very-long-folder/fourth-shot.png",
            "/home/user/projects/example-project/target/screens/very-long-folder/fifth-shot-of-the-settings-window-with-a-very-long-name-that-fills-the-row-and-more.png",
        ] {
            assert!(!handle.contains_output_text(path), "{path}");
        }
        // A path that ends its row stays a path of its own for the away device.
        let first = "/home/user/projects/example/screens/first-shot.png";
        assert!(handle.contains_output_text(first));
        assert_eq!(term.clickable_at_point(4, 40).as_deref(), Some(first));
    }

    #[test]
    fn sync_wrapped_path_stops_after_the_row_limit() {
        let path_on = |rows: usize| format!("/{}.png", "a".repeat(20 * rows - 4 - 5 - 2 * (rows - 1)));
        let shows = |shown_rows: usize, asked: &str| {
            let rows = broken_at_the_edge("", 2, &format!("see {}", path_on(shown_rows)), 20);
            assert_eq!(rows.len(), shown_rows);
            terminal(20, &rows).sync_handle().contains_output_text(asked)
        };

        assert!(shows(8, &path_on(8)));
        assert!(!shows(9, &path_on(9)));
        assert!(shows(2, &path_on(2)));
    }
}

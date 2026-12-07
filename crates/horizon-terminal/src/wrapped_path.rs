//! A file path that a program broke across rows of its own output.
//!
//! The text view of a coding agent wraps a long path itself. It ends the row inside the path and
//! continues on the next row after its own indentation, so the terminal records no soft wrap. One
//! agent breaks at the last column. A different agent breaks after a `/` or a `-` and leaves blank
//! columns at the end of the row. In each case the text that starts the next row did not fit at the
//! end of the row: [`wrap_was_forced`] is that test. Without it, a folder at the end of one row and
//! a file name at the start of the next row would read as one path. A row that ends with the file
//! name ending of a served type ends its path, so the first word of the next row is not part of it.

use alacritty_terminal::grid::Grid;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Cell;

use crate::logical_line::{first_content_column, is_blank, last_content_column, row_chars};

/// The largest number of rows that one wrapped path can cover.
pub const MAX_WRAPPED_PATH_ROWS: usize = 8;
/// The largest number of blank columns before the path text on a continuation row. The smallest
/// number is 1: the output of a command starts at the first column, and it is not a continuation.
pub const MAX_WRAP_INDENT: usize = 16;
/// Blank columns that a program can keep free at the right edge of its text.
const WRAP_MARGIN: usize = 2;
/// A program that wraps by words can break a path after one of these characters.
const BREAK_AFTER: [char; 2] = ['/', '-'];
/// File name endings of the types that a home serves. A row that ends with one of them ends its path.
const COMPLETE_PATH_ENDINGS: [&str; 6] = [".png", ".jpg", ".jpeg", ".gif", ".webp", ".pdf"];
const CLOSING_PUNCTUATION: [char; 12] = ['.', ',', ';', ':', '!', '?', ')', ']', '}', '>', '"', '\''];

/// Whether a program had to continue its text on the next row: the first part of `next_row` that it
/// could not break is too long for the `free_columns` at the end of the row. `next_row` is the text
/// of the next row after its indentation.
#[must_use]
pub fn wrap_was_forced(free_columns: usize, next_row: impl Iterator<Item = char>) -> bool {
    let mut part = 0;
    for character in next_row {
        if character.is_whitespace() {
            break;
        }
        part += 1;
        if part > 1 && BREAK_AFTER.contains(&character) {
            break;
        }
    }
    part > 0 && part + WRAP_MARGIN > free_columns
}

/// Whether row `line` ends inside a path that a program continued on the row below it. The caller
/// keeps `line` above the bottommost line of the grid.
///
/// The row below starts with an indentation of `1..=MAX_WRAP_INDENT` columns. The last word of
/// `line` starts a path or is the only text of its row, and it does not end with the file name
/// ending of a served type.
pub(crate) fn path_continues_on_next_row(grid: &Grid<Cell>, cols: usize, line: Line) -> bool {
    let (upper, lower) = (&grid[line], &grid[line + 1]);
    let (Some(upper_start), Some(upper_end), Some(lower_start)) = (
        first_content_column(upper, cols),
        last_content_column(upper, cols),
        first_content_column(lower, cols),
    ) else {
        return false;
    };
    if !(1..=MAX_WRAP_INDENT).contains(&lower_start) {
        return false;
    }
    let word_start = (upper_start..=upper_end)
        .rev()
        .find(|&column| is_blank(&upper[Column(column)]))
        .map_or(upper_start, |blank| blank + 1);
    let word: String = row_chars(upper, word_start..upper_end + 1).collect();
    (word_start == upper_start || starts_path(&word))
        && !ends_complete_path(&word)
        && wrap_was_forced(cols - 1 - upper_end, row_chars(lower, lower_start..cols))
}

/// Whether `word` holds the start of an absolute path or of a path below the home folder.
fn starts_path(word: &str) -> bool {
    let mut before = None;
    let mut chars = word.chars().peekable();
    while let Some(character) = chars.next() {
        let opens =
            before.is_none_or(|previous| matches!(previous, '"' | '\'' | '`' | '(' | '[' | '{' | '<' | '=' | ':'));
        // The `//` after the scheme of a URL does not start a path.
        let in_scheme = before == Some(':') && chars.peek() == Some(&'/');
        if opens && !in_scheme && (character == '/' || (character == '~' && chars.peek() == Some(&'/'))) {
            return true;
        }
        before = Some(character);
    }
    false
}

/// Whether `text` ends with the file name ending of a type that a home serves, with or without
/// closing punctuation after it. Such text is the end of a path, not a part that continues.
#[must_use]
pub fn ends_complete_path(word: &str) -> bool {
    let name = word.trim_end_matches(CLOSING_PUNCTUATION).to_ascii_lowercase();
    COMPLETE_PATH_ENDINGS.iter().any(|ending| name.ends_with(ending))
}

#[cfg(test)]
mod tests {
    use super::{ends_complete_path, starts_path, wrap_was_forced};

    #[test]
    fn a_wrap_is_forced_when_the_next_part_does_not_fit() {
        // A break at the last column, and a break two columns before the right edge.
        assert!(wrap_was_forced(0, "th/shot.png".chars()));
        assert!(wrap_was_forced(2, "g".chars()));
        // A break after `-`: `long-` and the margin need 7 columns, and the row has 5.
        assert!(wrap_was_forced(5, "long-folder/shot.png and more".chars()));
        assert!(wrap_was_forced(8, "window.png and that is all.".chars()));
        // A file name below a folder: the name fits at the end of the row above it.
        assert!(!wrap_was_forced(58, "id-card.png  notes.txt".chars()));
        assert!(!wrap_was_forced(12, "id-card.png".chars()));
        assert!(!wrap_was_forced(0, "".chars()));
        assert!(!wrap_was_forced(0, " indented".chars()));
    }

    #[test]
    fn the_last_word_of_a_row_shows_if_a_path_continues() {
        for word in [
            "/home/user/pro",
            "~/pictures/sh",
            "(/home/user/pro",
            "--out=/home/user/pro",
            "`~/pic",
        ] {
            assert!(starts_path(word), "{word}");
        }
        for word in ["and/or", "settings", "https://example.com/a", "~user"] {
            assert!(!starts_path(word), "{word}");
        }
        for word in ["/tmp/a.png", "/tmp/a.PNG.", "(~/b.pdf),", "/tmp/c.jpeg\""] {
            assert!(ends_complete_path(word), "{word}");
        }
        for word in ["/tmp/a.pn", "/tmp/a.png.bak", "/tmp/folder/"] {
            assert!(!ends_complete_path(word), "{word}");
        }
    }
}

//! How Codex cuts a long option of its approval menu into rows, and the label that these rows prove (CONV-341).
//!
//! Codex fills each row from the left and starts the next row with the first piece that has no room. A cut at a space
//! drops the space. A cut after a hyphen, after a sign such as `/` or in a word that is wider than the row drops
//! nothing. The two look the same on the screen, so the command above the menu must tell which one it was.

use super::parse_numbered_option;
use crate::reader::input::display_width;
use crate::reader::wrap::str_display_width;

/// The width of `› 2. `. Each later row of the option starts with the same number of spaces.
const INDENT: &str = "     ";

/// The full text of one Codex option from its rows, which start at column 0 of the screen.
///
/// `None` when the rows can be something else than one option that Codex cut at `columns`: a wrong indent, a piece
/// that had room on the row above, a cut that can stand for two texts, or a row that looks like a part of the menu.
/// An option on one row needs no proof.
#[must_use]
pub fn join_codex_option_rows(rows: &[&str], columns: usize, command: &str) -> Option<String> {
    let mut text = (*rows.first()?).to_owned();
    if rows.len() > 1
        && rows
            .iter()
            .any(|row| str_display_width(row) > columns || has_footer(row))
    {
        return None;
    }
    for pair in rows.windows(2) {
        let lower = pair[1].strip_prefix(INDENT)?;
        if lower.is_empty() || lower.starts_with(' ') || parse_numbered_option(lower, &['›', '❯']).is_some() {
            return None;
        }
        let used = str_display_width(pair[0]);
        // The last column stays empty when the next character is wide.
        let is_full = used + lower.chars().next().map_or(1, |ch| display_width(ch).max(1)) > columns;
        let glue = glue(pair[0], lower, command, is_full)?;
        if used + glue.len() + first_piece_width(lower) <= columns {
            return None;
        }
        text.push_str(glue);
        text.push_str(lower);
    }
    Some(text)
}

fn has_footer(row: &str) -> bool {
    let row = row.to_lowercase();
    row.contains("press enter to confirm") || row.contains("esc to cancel")
}

/// What Codex dropped between two rows of an option: one space or nothing. `None` when nothing proves it.
///
/// `is_full` tells that the next character had no room on the upper row. Codex cuts only there in the middle of a word.
pub(super) fn glue(upper: &str, lower: &str, command: &str, is_full: bool) -> Option<&'static str> {
    let left = upper.rsplit(' ').next()?.trim_start_matches('`');
    let right = lower.split(' ').next()?.trim_end_matches('`');
    // Codex drops all the spaces at a cut.
    if command.contains("  ") {
        return None;
    }
    if !left.is_empty() && !right.is_empty() {
        let has = |between: &str| command.contains(&format!("{left}{between}{right}"));
        match (has(" "), has(""), has("\n")) {
            (true, false, false) => return Some(" "),
            (false, true, false) => return Some(""),
            _ => {}
        }
    }
    let mut above = upper.chars().rev();
    let (last, before) = (above.next()?, above.next());
    (!is_full && !can_cut(before, last, lower.chars().next()?)).then_some(" ")
}

/// The width of the text that Codex keeps together at the start of `text`. A text that this rule does not know gives
/// a smaller width, so a row can only look wrong and not right.
fn first_piece_width(text: &str) -> usize {
    let mut before = None;
    let mut chars = text.char_indices().peekable();
    while let Some((start, last)) = chars.next() {
        let end = start + last.len_utf8();
        let rest = text[end..].trim_start_matches(' ');
        let Some(next) = rest.chars().next() else {
            break;
        };
        let is_cut = if text[end..].starts_with(' ') {
            // These signs stay with the word before them, and the text after an opening bracket stays with it.
            !matches!(next, ')' | ']' | '}' | ',' | '.' | ':' | ';' | '!' | '?' | '/')
                && !matches!(last, '(' | '[' | '{')
        } else {
            can_cut(before, last, next)
        };
        if is_cut {
            return str_display_width(&text[..end]);
        }
        while chars.next_if(|(_, ch)| *ch == ' ').is_some() {}
        before = Some(last);
    }
    str_display_width(text)
}

/// Whether Codex can start a new row between `last` and `next`, which have no space between them. `before` stands
/// before `last`. These are the Unicode line break rules for the signs of a command. Any other character can be a cut.
fn can_cut(before: Option<char>, last: char, next: char) -> bool {
    let is_letter =
        |ch: char| ch.is_ascii_alphanumeric() || (('\u{c0}'..='\u{24f}').contains(&ch) && ch.is_alphabetic());
    if !(is_letter(next) || next.is_ascii_graphic()) {
        return true;
    }
    let clings = matches!(
        next,
        ')' | ']' | '}' | ',' | '.' | ':' | ';' | '!' | '?' | '/' | '|' | '-' | '"' | '\''
    );
    match last {
        '-' => before.is_some_and(char::is_alphanumeric) && next.is_alphanumeric(),
        '_' | '#' | '&' | '*' | '<' | '>' | '=' | '@' | '^' | '~' | '`' | '"' | '\'' | '(' | '[' | '{' => false,
        ',' | '.' | ':' | ';' | ')' | ']' => matches!(next, '(' | '[' | '{' | '$' | '+' | '%' | '\\'),
        '$' | '+' | '%' | '\\' => matches!(next, '$' | '+' | '%' | '\\'),
        '/' => !clings && !next.is_ascii_digit(),
        '|' | '!' | '?' | '}' => !clings,
        _ => !is_letter(last),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPPER: &str = "  2. Run `cat notes/harbour-";
    const LOWER: &str = "     list.txt now` (p)";

    fn joined(rows: &[&str], columns: usize, command: &str) -> Option<String> {
        join_codex_option_rows(rows, columns, command)
    }

    #[test]
    fn one_row_needs_no_proof() {
        assert_eq!(joined(&["  1. Yes  (y)"], 5, ""), Some("  1. Yes  (y)".to_owned()));
        assert_eq!(joined(&[], 80, ""), None);
    }

    #[test]
    fn the_command_tells_whether_a_cut_dropped_a_space() {
        let rows = [UPPER, LOWER];
        assert_eq!(
            joined(&rows, 30, "cat notes/harbour-list.txt now").as_deref(),
            Some("  2. Run `cat notes/harbour-list.txt now` (p)")
        );
        assert_eq!(
            joined(&rows, 30, "cat notes/harbour- list.txt now").as_deref(),
            Some("  2. Run `cat notes/harbour- list.txt now` (p)")
        );
        for command in [
            "",
            "cat notes/harbour-\nlist.txt now",
            "cat notes/harbour-list.txt notes/harbour- list.txt",
            "cat notes/harbour-list.txt  now",
        ] {
            assert_eq!(joined(&rows, 30, command), None, "{command:?}");
        }
    }

    #[test]
    fn a_piece_that_had_room_above_is_not_a_cut() {
        let command = "cat notes/harbour-list.txt now";
        assert!(joined(&[UPPER, LOWER], 35, command).is_some());
        assert_eq!(joined(&[UPPER, LOWER], 36, command), None);
        // A row that is wider than the screen.
        assert_eq!(joined(&[UPPER, LOWER], 27, command), None);
    }
}

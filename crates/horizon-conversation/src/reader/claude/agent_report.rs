//! Report of a finished teammate agent in a Claude Code transcript.
//!
//! The program writes one header row, `● Teammate @name finished`, and then
//! the start of the report in muted indented rows. The colors prove that the
//! program wrote the rows: the bullet has an accent color, the name is bold
//! and has its own color, and the rest of the header has the default text
//! style. A reply that repeats the words has other colors and gets no mark.
//! A failed or interrupted agent is not a report, but its rows are text too.

use std::collections::HashSet;

use super::history::{all_visible_runs_match, is_muted_fg, run_at_byte};
use crate::reader::common::ActiveBlock;
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine};
use crate::reader::program_notices::{background_notice_continuation, has_chromatic_bullet_glyph, strip_claude_bullet};

const HEADER_START: &str = "Teammate";
const HEADER_END: &str = "finished";
/// A long name can take more than one row on a narrow terminal.
const MAX_HEADER_ROWS: usize = 8;

/// Whether row `idx` starts a finished report and nothing else follows in its paragraph.
///
/// The rows stay prose. While more rows can come, the reader reads them again.
pub(super) fn starts_at(plain: &[String], rows: &[TerminalLine], idx: usize, end: usize) -> bool {
    let Some(mut next) = header_end(plain, rows, idx, end) else {
        return false;
    };
    while next < end && background_notice_continuation(&plain[next]).is_some() {
        if !is_report_row(&rows[next]) {
            return false;
        }
        next += 1;
    }
    true
}

/// The rows of each teammate agent that ended, also of a failed or interrupted one.
///
/// Muted rows below each other look like code to the layout pass, but the
/// program writes no code there (`CONV-310`).
pub(in crate::reader) fn text_rows(plain: &[String], rows: &[TerminalLine]) -> HashSet<usize> {
    let mut found = HashSet::new();
    let mut is_open = false;
    for (idx, (text, line)) in plain.iter().zip(rows).enumerate() {
        is_open = is_agent_header(text, line)
            || (is_open && background_notice_continuation(text).is_some() && has_program_styles(line));
        if is_open {
            found.insert(idx);
        }
    }
    found
}

/// Whether the row starts with an accent bullet, `Teammate` and a styled name.
fn is_agent_header(text: &str, line: &TerminalLine) -> bool {
    let Some(first) = strip_claude_bullet(text) else {
        return false;
    };
    let Some(name) = first
        .strip_prefix(HEADER_START)
        .and_then(|rest| rest.strip_prefix(" @"))
    else {
        return false;
    };
    let name_start = text.len() - name.len() - 1;
    has_chromatic_bullet_glyph(line) && run_at_byte(line, name_start).is_some_and(is_name_style)
}

fn has_program_styles(line: &TerminalLine) -> bool {
    all_visible_runs_match(line, 0, line.text.len(), |run| {
        is_name_style(run) || is_word_style(run) || is_report_style(run)
    })
}

/// Mark the prose block that the header row opened.
pub(super) fn mark(active: &mut ActiveBlock) {
    if let ActiveBlock::Prose {
        is_person: false,
        paragraphs,
        ..
    } = active
        && let [paragraph] = paragraphs.as_mut_slice()
    {
        paragraph.is_agent_report = true;
    }
}

/// Return the index after the last header row.
fn header_end(plain: &[String], rows: &[TerminalLine], idx: usize, end: usize) -> Option<usize> {
    let first = strip_claude_bullet(plain.get(idx)?)?;
    if !first.starts_with(HEADER_START) || !has_chromatic_bullet_glyph(&rows[idx]) {
        return None;
    }
    let mut name = String::new();
    let mut words = String::new();
    for row in idx..end.min(idx + MAX_HEADER_ROWS) {
        let start = if row == idx {
            plain[row].len() - first.len()
        } else {
            plain[row].len() - background_notice_continuation(&plain[row])?.len()
        };
        read_header_row(&rows[row], start, &mut name, &mut words)?;
        // The space at a wrap is not in the text of the row.
        words.push(' ');
        match words.split_whitespace().collect::<Vec<_>>().as_slice() {
            [HEADER_START] => {}
            [HEADER_START, HEADER_END] if name.trim_end().len() > 1 => return Some(row + 1),
            _ => return None,
        }
    }
    None
}

/// Add the bold colored cells of a row to `name` and the other cells to `words`.
fn read_header_row(line: &TerminalLine, start: usize, name: &mut String, words: &mut String) -> Option<()> {
    for run in line.runs.iter().filter(|run| run.end > start) {
        let text = line.text.get(run.start.max(start)..run.end)?;
        if text.trim().is_empty() {
            words.push_str(text);
        } else if is_name_style(run) {
            // The name is one word directly after the first word. The program can
            // paint the space after the name in the style of the name.
            let part = text.trim_end_matches(' ');
            let is_name = !part.contains(char::is_whitespace) && !name.ends_with(' ') && words.trim() == HEADER_START;
            if !is_name || (name.is_empty() && !text.starts_with('@')) {
                return None;
            }
            name.push_str(text);
        } else if is_word_style(run) {
            words.push_str(text);
        } else {
            return None;
        }
    }
    Some(())
}

fn is_name_style(run: &StyleRun) -> bool {
    run.attributes == CellAttributes::BOLD
        && run.bg == TerminalColor::DefaultBackground
        && run.fg != TerminalColor::DefaultForeground
        && run.link_uri.is_none()
}

fn is_word_style(run: &StyleRun) -> bool {
    run.attributes == CellAttributes::NONE
        && run.bg == TerminalColor::DefaultBackground
        && run.fg == TerminalColor::DefaultForeground
        && run.link_uri.is_none()
}

fn is_report_row(line: &TerminalLine) -> bool {
    line.has_ansi() && all_visible_runs_match(line, 0, line.text.len(), is_report_style)
}

fn is_report_style(run: &StyleRun) -> bool {
    run.bg == TerminalColor::DefaultBackground && is_muted_fg(run.fg, run.attributes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the reader decides here. The document has its own test of the same
    /// space, so each of the two places needs its own rule.
    fn is_report(rows: &[&str]) -> bool {
        let rows: Vec<TerminalLine> = rows.iter().map(|row| TerminalLine::from_raw(row)).collect();
        let plain: Vec<String> = rows.iter().map(|row| row.text.clone()).collect();
        starts_at(&plain, &rows, 0, rows.len())
    }

    #[test]
    fn the_reader_accepts_the_space_after_the_name_in_the_style_of_the_name() {
        let row =
            |name: &str| format!("\x1b[38;2;78;186;101m● \x1b[mTeammate \x1b[38;2;106;155;204;1m{name}\x1b[mfinished");
        let muted = "  \x1b[38;2;168;168;168mAll buoys answer.\x1b[m";
        for (name, expected) in [
            ("@buoy-reader ", true),
            ("@buoy-reader\x1b[m ", true),
            ("@buoy reader ", false),
            ("@buoy \x1b[38;2;22;163;74;1mreader ", false),
            (" @buoy-reader ", false),
            ("@ ", false),
        ] {
            assert_eq!(is_report(&[&row(name), muted]), expected, "{name:?}");
        }
    }
}

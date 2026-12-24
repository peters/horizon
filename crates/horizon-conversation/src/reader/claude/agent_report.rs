//! Report of a finished teammate agent in a Claude Code transcript.
//!
//! The program writes one header row, `● Teammate @name finished`, and then
//! the start of the report in muted indented rows. The colors prove that the
//! program wrote the rows: the bullet has an accent color, the name is bold
//! and has its own color, and the rest of the header has the default text
//! style. A reply that repeats the words has other colors and gets no mark.
//! A failed or interrupted agent is not a report.

use super::history::{all_visible_runs_match, is_muted_fg};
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
            [HEADER_START, HEADER_END] if name.len() > 1 => return Some(row + 1),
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
            // The name is one word directly after the first word.
            let is_name = !text.contains(char::is_whitespace) && words.trim() == HEADER_START;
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
    line.has_ansi()
        && all_visible_runs_match(line, 0, line.text.len(), |run| {
            run.bg == TerminalColor::DefaultBackground && is_muted_fg(run.fg, run.attributes)
        })
}

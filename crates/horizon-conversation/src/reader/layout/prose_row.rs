//! Proof that a colored row is part of a sentence and not code (CONV-122).
//!
//! The proof reads one paragraph: a row and the wrapped rows below it. A
//! paragraph is prose when it has a colored part, three or more plain words,
//! no plain code sign, no row that is colored as a whole, and a plain
//! sentence end. With a full stop, a question mark or an exclamation mark,
//! one color is sufficient proof; two colors need a plain first character.
//! With a colon, the first character must be plain. Directly below a code row
//! the first character must be plain in each case, because a command such as
//! `echo` can end with a full stop. All other rows keep the rules of the code
//! run.

use std::ops::Range;

use super::{LineSgrSummary, TerminalColor, TerminalLine, WrapInfo, inspect_line_runs};

const MIN_PLAIN_WORDS: usize = 3;
const MAX_COLS: usize = 260;

/// The verdict for the paragraph that was examined last. The rows of one
/// paragraph are adjacent, so one entry is sufficient.
#[derive(Default)]
pub(super) struct ProseGroups {
    last: Option<(Range<usize>, bool)>,
}

impl ProseGroups {
    pub(super) fn is_prose_row(
        &mut self,
        idx: usize,
        out: &[String],
        terminal_lines: &[TerminalLine],
        is_below_code: bool,
        wrap: &WrapInfo,
        prose_color: TerminalColor,
    ) -> bool {
        if let Some((rows, verdict)) = &self.last
            && rows.contains(&idx)
        {
            return *verdict;
        }
        let end = out.len().min(terminal_lines.len());
        let mut first = idx;
        while first > 0 && wrap.is_wrapped(first) {
            first -= 1;
        }
        let mut after = idx + 1;
        while after < end && wrap.is_wrapped(after) {
            after += 1;
        }
        let verdict = is_prose_paragraph(
            &out[first..after],
            &terminal_lines[first..after],
            is_below_code,
            prose_color,
        );
        self.last = Some((first..after, verdict));
        verdict
    }
}

fn is_prose_paragraph(
    rows: &[String],
    lines: &[TerminalLine],
    is_below_code: bool,
    prose_color: TerminalColor,
) -> bool {
    let mut colors = 0;
    let mut plain_words = 0;
    let mut starts_plain = true;
    let mut last: Option<LineSgrSummary> = None;
    for (position, (row, line)) in rows.iter().zip(lines).enumerate() {
        if !line.has_ansi() {
            if has_code_sign(row) {
                return false;
            }
            plain_words += row.split_whitespace().filter(|word| starts_with_letter(word)).count();
            last = None;
            continue;
        }
        let summary = inspect_line_runs(line, MAX_COLS, prose_color);
        let is_whole_row_colored = summary.extra_color_count > 0 && summary.uncolored_non_space == 0;
        if summary.has_uncolored_code_syntax || summary.is_full_row_band || is_whole_row_colored {
            return false;
        }
        if position == 0 {
            starts_plain = starts_uncolored(line, prose_color);
        }
        colors = colors.max(summary.extra_color_count);
        plain_words += summary.prose_words.max(summary.default_words);
        last = Some(summary);
    }
    if colors == 0 || plain_words < MIN_PLAIN_WORDS {
        return false;
    }
    let (ends_sentence, ends_colon) = if let Some(summary) = &last {
        (
            summary.ends_with_uncolored_sentence_stop,
            summary.ends_with_uncolored_colon,
        )
    } else {
        let text = rows.last().map_or("", |row| row.trim_end());
        (text.ends_with(['.', '?', '!']), text.ends_with(':'))
    };
    let is_one_color_sentence = colors == 1 && !is_below_code;
    (ends_sentence && (starts_plain || is_one_color_sentence)) || (ends_colon && starts_plain)
}

/// The first character that is not a space has the plain text color.
fn starts_uncolored(line: &TerminalLine, prose_color: TerminalColor) -> bool {
    line.runs
        .iter()
        .find(|run| {
            line.text
                .get(run.start..run.end)
                .is_some_and(|text| text.chars().any(|ch| ch != ' '))
        })
        .is_some_and(|run| run.fg == prose_color || run.fg == TerminalColor::DefaultForeground)
}

fn has_code_sign(row: &str) -> bool {
    let mut is_after_non_space = false;
    for ch in row.chars() {
        if matches!(ch, '=' | '{' | '}' | '[' | ']' | ';') || (ch == '(' && is_after_non_space) {
            return true;
        }
        is_after_non_space = ch != ' ';
    }
    false
}

fn starts_with_letter(word: &str) -> bool {
    word.chars().next().is_some_and(char::is_alphabetic)
}

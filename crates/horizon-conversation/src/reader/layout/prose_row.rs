//! Evidence that a colored row belongs to prose (CONV-122 and CONV-134).
//!
//! The proof reads one paragraph: a row and the wrapped rows below it. A
//! paragraph is prose when it has a colored part, three or more plain words,
//! no plain code sign except a semicolon between two clauses, no row
//! that is colored as a whole and a plain sentence end. A semicolon
//! requires a capital at the start and one accent color. Otherwise one
//! color is enough for a full stop, a question mark or an exclamation
//! mark. Two colors need a plain first character.
//! With a colon, the first character must be plain. Directly below a code row
//! the first character must be plain in each case, because a command such as
//! `echo` can end with a full stop. All other rows keep the rules of the code
//! run.
//!
//! Two more proofs do not depend on the signs. Links carry the only color of
//! the paragraph, or the paragraph is a long text: many plain words with one
//! accent color, few code signs, a plain start and a plain sentence end.
//!
//! A bold title with hashes can hold inline code in one accent color. It has
//! no plain words, so it has its own proof.

use std::ops::Range;

use super::{CellAttributes, LineSgrSummary, StyleRun, TerminalColor, TerminalLine, WrapInfo, inspect_line_runs};

const MIN_PLAIN_WORDS: usize = 3;
const MAX_COLS: usize = 260;
/// A long text has this many plain words. A command or a statement with one
/// accent color, a plain start and a plain sentence end is shorter.
const LONG_TEXT_WORDS: usize = 12;
/// Plain words that a long text needs for each plain code sign.
const WORDS_PER_CODE_SIGN: usize = 3;

/// What the code run above a row tells about it.
#[derive(Clone, Copy)]
pub(super) struct Context {
    /// The row continues a code run, directly or after blank rows.
    pub(super) is_below_code: bool,
    /// No blank row is between the code run and the row.
    pub(super) touches_code: bool,
    pub(super) prose_color: TerminalColor,
}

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
        wrap: &WrapInfo,
        context: Context,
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
        let verdict = is_prose_paragraph(&out[first..after], &terminal_lines[first..after], context);
        self.last = Some((first..after, verdict));
        verdict
    }
}

pub(super) fn is_prose_paragraph(rows: &[String], lines: &[TerminalLine], context: Context) -> bool {
    let Context {
        is_below_code,
        touches_code,
        prose_color,
    } = context;
    if !touches_code
        && (has_color_on_links_only(lines, prose_color)
            || is_long_text(lines, prose_color)
            || is_title_with_code(lines, prose_color))
    {
        return true;
    }
    let mut colors = 0;
    let mut plain_words = 0;
    let mut starts_plain = true;
    let mut check_clauses = false;
    let mut last: Option<LineSgrSummary> = None;
    for (position, (row, line)) in rows.iter().zip(lines).enumerate() {
        if !line.has_ansi() {
            if has_code_sign(row) {
                if !row.contains(';') {
                    return false;
                }
                check_clauses = true;
            }
            plain_words += row.split_whitespace().filter(|word| starts_with_letter(word)).count();
            last = None;
            continue;
        }
        let summary = inspect_line_runs(line, MAX_COLS, prose_color);
        let is_whole_row_colored = summary.extra_color_count > 0 && summary.uncolored_non_space == 0;
        if summary.is_full_row_band || is_whole_row_colored {
            return false;
        }
        if summary.has_uncolored_code_syntax {
            if !line.text.contains(';') {
                return false;
            }
            check_clauses = true;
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
    if check_clauses {
        // A width estimate can group complete sentences on adjacent rows.
        // Check each one so a neighboring command cannot pass as prose.
        let mut accent = None;
        return ends_sentence
            && !is_below_code
            && colors == 1
            && starts_plain
            && lines
                .split_inclusive(|line| line.text.trim_end().ends_with(['.', '?', '!']))
                .all(|sentence| has_plain_clauses(sentence, prose_color, &mut accent));
    }
    let is_one_color_sentence = colors == 1 && !is_below_code;
    (ends_sentence && (starts_plain || is_one_color_sentence)) || (ends_colon && starts_plain)
}

/// Every colored part of the paragraph is a link. Highlighted code has color on
/// its own words, so such a paragraph has no code evidence.
fn has_color_on_links_only(lines: &[TerminalLine], prose_color: TerminalColor) -> bool {
    let mut has_plain = false;
    let mut has_link = false;
    for line in lines {
        for run in &line.runs {
            if line
                .text
                .get(run.start..run.end)
                .is_none_or(|text| text.trim().is_empty())
            {
                continue;
            }
            if run.link_uri.is_some() {
                has_link = true;
            } else if is_plain_color(run.fg, prose_color) {
                has_plain = true;
            } else {
                return false;
            }
        }
    }
    has_link && has_plain
}

/// Many plain words with one accent color are a text, also when the text has
/// quotes, brackets, semicolons or an inline name that fills a row. Strong text
/// can have its own color. The end is a sentence end, or a path in brackets.
fn is_long_text(lines: &[TerminalLine], prose_color: TerminalColor) -> bool {
    let starts_as_text = lines.first().is_some_and(|line| {
        first_visible_run(line)
            .is_some_and(|run| run.attributes.contains(CellAttributes::BOLD) || is_plain_color(run.fg, prose_color))
    });
    if !starts_as_text {
        return false;
    }
    // A width estimate can group short rows. Count the words of each sentence,
    // so a sign in a command cannot use the words of the next row.
    let mut accent = None;
    let mut ends_plain = false;
    let mut ends_path = false;
    let mut opens_bracket = false;
    let mut total_words = 0;
    for sentence in lines.split_inclusive(|line| line.text.trim_end().ends_with(['.', '?', '!', ':'])) {
        let mut words = 0;
        let mut signs = 0;
        for line in sentence {
            let mut previous = ' ';
            for run in &line.runs {
                let Some(text) = line.text.get(run.start..run.end) else {
                    return false;
                };
                if text.trim().is_empty() {
                    previous = ' ';
                    continue;
                }
                let plain = is_plain_color(run.fg, prose_color);
                if !plain
                    && !run.attributes.contains(CellAttributes::BOLD)
                    && run.link_uri.is_none()
                    && *accent.get_or_insert(run.fg) != run.fg
                {
                    return false;
                }
                for ch in text.chars() {
                    if plain {
                        words += usize::from(previous == ' ' && ch.is_alphabetic());
                        signs +=
                            usize::from(ch == ';' || is_shell_sign(ch, previous) || is_statement_sign(ch, previous));
                    }
                    previous = if ch.is_whitespace() { ' ' } else { ch };
                }
                ends_plain =
                    plain && (text.trim_end().ends_with(['.', '?', '!', ':']) || (ends_path && text.trim_end() == ")"));
                ends_path = !plain && (ends_path || opens_bracket && text.contains('/'));
                opens_bracket = plain && (text.trim_end().ends_with(" (") || text.trim() == "(");
            }
        }
        if signs > 0 && words < LONG_TEXT_WORDS.max(signs * WORDS_PER_CODE_SIGN) {
            return false;
        }
        total_words += words;
    }
    accent.is_some() && ends_plain && total_words >= LONG_TEXT_WORDS
}

/// A bold title that starts with hashes, with inline code in one accent color.
fn is_title_with_code(lines: &[TerminalLine], prose_color: TerminalColor) -> bool {
    let mut title = None;
    let mut accent = None;
    for line in lines {
        for run in &line.runs {
            let Some(text) = line.text.get(run.start..run.end) else {
                return false;
            };
            if text.trim().is_empty() {
                continue;
            }
            let is_bold = run.attributes.contains(CellAttributes::BOLD);
            if title.is_none() && !(is_bold && starts_with_hashes(text.trim_start())) {
                return false;
            }
            if !is_bold && is_plain_color(run.fg, prose_color) {
                return false;
            }
            let color = if is_bold { &mut title } else { &mut accent };
            if *color.get_or_insert(run.fg) != run.fg {
                return false;
            }
        }
    }
    accent.is_some()
}

fn starts_with_hashes(text: &str) -> bool {
    let title = text.trim_start_matches('#');
    title.len() < text.len() && title.starts_with(' ')
}

pub(super) fn is_plain_color(color: TerminalColor, prose_color: TerminalColor) -> bool {
    color == prose_color || color == TerminalColor::DefaultForeground
}

/// The first character that is not a space has the plain text color.
pub(super) fn starts_uncolored(line: &TerminalLine, prose_color: TerminalColor) -> bool {
    first_visible_run(line).is_some_and(|run| is_plain_color(run.fg, prose_color))
}

pub(super) fn first_visible_run(line: &TerminalLine) -> Option<&StyleRun> {
    line.runs.iter().find(|run| {
        line.text
            .get(run.start..run.end)
            .is_some_and(|text| text.chars().any(|ch| ch != ' '))
    })
}

/// A plain semicolon can be prose punctuation. Check both clauses before
/// relaxing the code-syntax veto. Keep colored command names, shell operators
/// and statement syntax out of this exception.
fn has_plain_clauses(lines: &[TerminalLine], prose_color: TerminalColor, accent: &mut Option<TerminalColor>) -> bool {
    // A shell can color only the arguments of a command such as echo.
    if !lines
        .first()
        .is_some_and(|line| line.text.trim_start().starts_with(char::is_uppercase))
    {
        return false;
    }
    let mut plain_words = [0, 0];
    let mut part = 0;
    for line in lines {
        let mut previous = ' ';
        for run in &line.runs {
            let Some(text) = line.text.get(run.start..run.end) else {
                return false;
            };
            let plain = is_plain_color(run.fg, prose_color);
            let inline_name = !plain && starts_with_letter(text.trim()) && !text.trim().contains(char::is_whitespace);
            for ch in text.chars() {
                if ch.is_whitespace() {
                    previous = ' ';
                    continue;
                }
                if previous == ';' || is_shell_sign(ch, previous) || (!inline_name && is_statement_sign(ch, previous)) {
                    return false;
                }
                if !plain {
                    if plain_words[part] == 0 || *accent.get_or_insert(run.fg) != run.fg {
                        return false;
                    }
                } else if ch == ';' {
                    if part != 0 || !previous.is_alphanumeric() {
                        return false;
                    }
                    part = 1;
                } else if previous == ' ' && ch.is_alphabetic() {
                    plain_words[part] += 1;
                } else if plain_words[part] == 0 {
                    return false;
                }
                previous = ch;
            }
        }
    }
    if part == 0 {
        plain_words[0] >= MIN_PLAIN_WORDS
    } else {
        plain_words.iter().all(|&n| n >= 2)
    }
}

fn is_shell_sign(ch: char, previous: char) -> bool {
    matches!(ch, '|' | '&' | '$' | '#' | '>' | '<' | '\\' | '"') || (ch == '-' && previous == ' ')
}

fn is_statement_sign(ch: char, previous: char) -> bool {
    matches!(ch, '=' | '{' | '}' | '[' | ']') || (ch == '(' && previous != ' ')
}

pub(super) fn has_code_sign(row: &str) -> bool {
    let mut previous = ' ';
    for ch in row.chars() {
        if ch == ';' || is_statement_sign(ch, previous) {
            return true;
        }
        previous = ch;
    }
    false
}

fn starts_with_letter(word: &str) -> bool {
    word.chars().next().is_some_and(char::is_alphabetic)
}

/// A result sentence can end with two short action links. The last visible
/// character then has the link color, so the usual sentence test misses it.
pub(super) fn has_action_links(line: &TerminalLine, offset: usize) -> bool {
    if !line.has_ansi() || !line.text.contains(" · ") {
        return false;
    }
    let Some(row) = line.text.get(offset..).map(str::trim) else {
        return false;
    };
    let Some((sentence, actions)) = row.split_once(". ") else {
        return false;
    };
    if !sentence.starts_with(char::is_uppercase)
        || sentence.split_whitespace().count() < 2
        || !sentence.chars().all(|c| c.is_alphabetic() || matches!(c, ' ' | '-'))
    {
        return false;
    }
    let Some((first, second)) = actions.split_once(" · ") else {
        return false;
    };
    if ![first, second].iter().all(|label| {
        label.starts_with(char::is_alphabetic)
            && label
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '…'))
    }) {
        return false;
    }

    let end = line.text.trim_end().len();
    let start = end - actions.len();
    let second_start = end - second.len();
    let action_style = |range: Range<usize>| line.runs.iter().find(|r| r.start <= range.start && r.end >= range.end);
    let (Some(left), Some(right)) = (
        action_style(start..start + first.len()),
        action_style(second_start..end),
    ) else {
        return false;
    };
    (left.link_uri.is_some() && right.link_uri.is_some())
        || (left.end <= second_start
            && left.fg == right.fg
            && left.fg != TerminalColor::DefaultForeground
            && line
                .runs
                .iter()
                .any(|r| r.start <= start + first.len() + 1 && r.end > start + first.len() + 1 && r.fg != left.fg))
}

/// A minus or a decimal can start the next line of a colored expression.
/// A list marker has a space after the dash or the period.
pub(super) fn continues_expression(body: &str, line: &TerminalLine, prose_color: TerminalColor) -> bool {
    let minus = body
        .strip_prefix('-')
        .is_some_and(|tail| tail.starts_with(char::is_alphanumeric));
    let decimal = body.split_once('.').is_some_and(|(integer, fraction)| {
        !integer.is_empty()
            && integer.bytes().all(|byte| byte.is_ascii_digit())
            && fraction.as_bytes().first().is_some_and(u8::is_ascii_digit)
    });
    if !(minus || decimal) || line.has_links() || !line.has_ansi() {
        return false;
    }
    let summary = inspect_line_runs(line, MAX_COLS, prose_color);
    !summary.is_full_row_band && summary.extra_color_count >= 2 && super::is_whole_row_code_colored(&summary)
}

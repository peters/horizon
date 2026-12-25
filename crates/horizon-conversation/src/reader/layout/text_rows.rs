//! Rows that a program cannot have drawn as a code block (CONV-152).
//!
//! Inline code has a color, so a row that holds only inline code looks like a
//! code row. The programs give different proof that such a row is text:
//!
//! - Codex draws a blank row before each code block. It colors each character
//!   of highlighted code. A row that touches text above it is thus text, and
//!   text after a fully colored block does not continue the block. Strong
//!   text is bold with a color, and code has no such run beside plain text.
//! - Claude Code colors the code of a known language with the basic palette. A
//!   row of plain text with one accent color of the theme is thus text.

use std::collections::HashSet;
use std::ops::Range;

use super::{
    CellAttributes, CodeContext, CodeStyle, TerminalColor, TerminalLine, agent_marker_prefix_len,
    classify_marker_code_line, prose_row,
};
use crate::reader::claude::agent_report;

/// An uncolored first row with this many words is text.
const MIN_TEXT_WORDS: usize = 3;

#[derive(Default)]
pub(super) struct TextRows {
    /// These rows are text.
    pub(super) rows: HashSet<usize>,
    /// The code block above ends before these rows.
    pub(super) breaks: HashSet<usize>,
    /// These rows are code, also when they start with a list sign.
    pub(super) code: HashSet<usize>,
}

/// Add the rows that the program itself wrote as text to the rows of the tables.
pub(super) fn never_code(
    mut rows: HashSet<usize>,
    out: &[String],
    lines: &[TerminalLine],
    style: CodeStyle,
) -> HashSet<usize> {
    if style == CodeStyle::PartlyColored {
        rows.extend(agent_report::text_rows(out, lines));
    }
    rows
}

pub(super) fn find(out: &[String], lines: &[TerminalLine], context: &CodeContext<'_>) -> TextRows {
    match context.code_style {
        CodeStyle::Colored | CodeStyle::Columns => TextRows::default(),
        CodeStyle::PartlyColored => TextRows {
            rows: context
                .answers
                .iter()
                .copied()
                .filter(|&idx| lines.get(idx).is_some_and(|line| has_accent_only(line, context)))
                .collect(),
            ..TextRows::default()
        },
        CodeStyle::SetApart => find_set_apart(out, lines, context),
    }
}

/// Plain text with one accent color of the theme. A block without a language
/// has the accent color on all of its characters, so such a row proves nothing.
fn has_accent_only(line: &TerminalLine, context: &CodeContext<'_>) -> bool {
    let mut accent = None;
    let mut has_plain = false;
    for (_, run) in visible_runs(line) {
        if prose_row::is_plain_color(run.fg, context.prose_color) {
            has_plain = true;
        } else if !matches!(run.fg, TerminalColor::Rgb(..)) || *accent.get_or_insert(run.fg) != run.fg {
            return false;
        }
    }
    has_plain && accent.is_some()
}

fn find_set_apart(out: &[String], lines: &[TerminalLine], context: &CodeContext<'_>) -> TextRows {
    let mut found = TextRows::default();
    let mut is_below_full_color = false;
    let mut idx = 0;
    while idx < out.len() {
        if !is_reply_row(out, context, idx) {
            is_below_full_color &= out[idx].trim().is_empty();
            idx += 1;
            continue;
        }
        let first = idx;
        idx += 1;
        while idx < out.len() && is_reply_row(out, context, idx) && !starts_item(&out[idx], &lines[idx], context) {
            idx += 1;
        }
        let part = first..idx;
        if is_text(out, lines, part.clone(), context) {
            found
                .rows
                .extend(part.filter(|&row| row > first || !is_marker_row(out, row)));
            is_below_full_color = false;
            continue;
        }
        if is_below_full_color && !is_fully_colored(&lines[first], context) {
            found.breaks.insert(first);
        }
        let is_painted = has_full_color(&lines[part.clone()], context);
        is_below_full_color = is_painted && part.len() >= 2;
        if is_painted {
            found.code.extend(part.filter(|&row| {
                let is_item = out[row].trim_start_matches(' ').starts_with("- ");
                !context.skip.contains(&row) && (!is_item || has_code_dash(&lines[row]))
            }));
        }
    }
    found
}

fn is_reply_row(out: &[String], context: &CodeContext<'_>, idx: usize) -> bool {
    context.answers.contains(&idx) && !out[idx].trim().is_empty()
}

fn is_marker_row(out: &[String], idx: usize) -> bool {
    agent_marker_prefix_len(&out[idx]).is_some()
}

/// The reply marker, a bullet, a list number or a painted task box starts a
/// new part.
fn starts_item(row: &str, line: &TerminalLine, context: &CodeContext<'_>) -> bool {
    let body = row.trim_start_matches(' ');
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    body.starts_with("• ")
        || body.starts_with("◦ ")
        || (digits > 0 && body[digits..].starts_with(". "))
        || visible_runs(line).next().is_some_and(|(text, run)| {
            matches!(text.trim(), "☑" | "☐") && !prose_row::is_plain_color(run.fg, context.prose_color)
        })
}

/// The rows of `part` touch each other. Their first row tells what they are.
fn is_text(out: &[String], lines: &[TerminalLine], part: Range<usize>, context: &CodeContext<'_>) -> bool {
    let first = part.start;
    if let Some(marker_len) = agent_marker_prefix_len(&out[first]) {
        let code = classify_marker_code_line(
            first,
            &out[first],
            marker_len,
            &lines[first],
            context.skip,
            context.prose_color,
        );
        // The reader has old evidence for a row that a short row touches.
        return code.is_none() && context.wrap.is_wrapped(first + 1);
    }
    starts_item(&out[first], &lines[first], context)
        || is_uncolored_text(&out[first], &lines[first], context)
        || is_linked_title(&lines[first], context)
        || lines[part.clone()].iter().any(|line| has_strong_text(line, context))
        || is_wrapped_sentence(part.clone(), lines, context)
        || prose_row::starts_uncolored(&lines[first], context.prose_color)
            && prose_row::is_prose_paragraph(
                &out[part.clone()],
                &lines[part],
                prose_row::Context {
                    is_below_code: false,
                    touches_code: false,
                    prose_color: context.prose_color,
                },
            )
}

fn is_uncolored_text(row: &str, line: &TerminalLine, context: &CodeContext<'_>) -> bool {
    let body = row.trim();
    visible_runs(line).all(|(_, run)| prose_row::is_plain_color(run.fg, context.prose_color))
        && body.starts_with(char::is_alphabetic)
        && (body.ends_with([':', '.', '?', '!']) || body.split_whitespace().count() >= MIN_TEXT_WORDS)
}

/// The terminal wraps a sentence in the middle of an inline name. The next row
/// can then have only the color of the name. A command starts with a small
/// letter, and the text of a known language has more colors.
fn is_wrapped_sentence(part: Range<usize>, lines: &[TerminalLine], context: &CodeContext<'_>) -> bool {
    let is_plain = |run: &super::StyleRun| prose_row::is_plain_color(run.fg, context.prose_color);
    let rows = &lines[part.clone()];
    let [first, second, ..] = rows else {
        return false;
    };
    let starts_as_sentence = visible_runs(first)
        .next()
        .is_some_and(|(text, run)| is_plain(run) && text.trim_start().starts_with(char::is_uppercase));
    let is_name_on_both = visible_runs(first).last().is_some_and(|(_, run)| !is_plain(run))
        && visible_runs(second).next().is_some_and(|(_, run)| !is_plain(run));
    let mut accent = None;
    starts_as_sentence
        && is_name_on_both
        && part.skip(1).all(|row| context.wrap.is_wrapped(row))
        && rows.iter().flat_map(visible_runs).all(|(text, run)| {
            if is_plain(run) {
                let clauses = text.trim_end();
                let clauses = clauses.strip_suffix(';').unwrap_or(clauses);
                clauses.split("; ").all(|clause| !prose_row::has_code_sign(clause))
            } else {
                *accent.get_or_insert(run.fg) == run.fg
            }
        })
}

/// Strong text has a color and bold cells. Highlighted code has no plain
/// character beside a colored one.
fn has_strong_text(line: &TerminalLine, context: &CodeContext<'_>) -> bool {
    let is_plain = |run: &super::StyleRun| prose_row::is_plain_color(run.fg, context.prose_color);
    visible_runs(line).any(|(_, run)| is_plain(run))
        && visible_runs(line).any(|(_, run)| !is_plain(run) && run.attributes.contains(CellAttributes::BOLD))
}

/// A bold title can hold a link. A code block has no link.
fn is_linked_title(line: &TerminalLine, context: &CodeContext<'_>) -> bool {
    let mut has_link = false;
    let mut title = None;
    for (_, run) in visible_runs(line) {
        if run.link_uri.is_some() {
            has_link = true;
        } else if !run.attributes.contains(CellAttributes::BOLD)
            || prose_row::is_plain_color(run.fg, context.prose_color)
            || *title.get_or_insert(run.fg) != run.fg
        {
            return false;
        }
    }
    has_link && title.is_some()
}

fn is_fully_colored(line: &TerminalLine, context: &CodeContext<'_>) -> bool {
    visible_runs(line).all(|(_, run)| !prose_row::is_plain_color(run.fg, context.prose_color))
}

/// Two or more colors and no plain character.
fn has_full_color(lines: &[TerminalLine], context: &CodeContext<'_>) -> bool {
    let colors: HashSet<TerminalColor> = lines
        .iter()
        .flat_map(|line| visible_runs(line).map(|(_, run)| run.fg))
        .collect();
    colors.len() >= 2 && lines.iter().all(|line| is_fully_colored(line, context))
}

/// The programs paint a list marker and its space together. Highlighted code
/// has the color on the dash alone, or one color on the full row of a diff.
pub(super) fn has_code_dash(line: &TerminalLine) -> bool {
    let mut runs = visible_runs(line);
    let Some((text, first)) = runs.next() else {
        return false;
    };
    let is_colored = first.fg != TerminalColor::DefaultForeground;
    let text = text.trim_start();
    is_colored && text.starts_with('-') && (text == "-" || runs.all(|(_, run)| run.fg == first.fg))
}

fn visible_runs(line: &TerminalLine) -> impl Iterator<Item = (&str, &super::StyleRun)> {
    line.runs.iter().filter_map(|run| {
        let text = line.text.get(run.start..run.end)?;
        (!text.trim().is_empty()).then_some((text, run))
    })
}

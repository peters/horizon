//! Code blocks of a program that colors only a part of its code (CONV-151).
//!
//! Claude Code paints keywords, names, strings and comments with the basic
//! palette. The other characters keep the text color, so a row such as `{` or
//! `npm install` has no evidence of its own. The rule here reads the group of
//! rows that touch each other. One proven row makes the group a code block.
//! A row of plain sentences or a list item ends the group.

use std::collections::HashSet;
use std::ops::Range;

use super::prose_row::{Context, ProseGroups, first_visible_run, has_code_sign, is_plain_color};
use super::{
    CODE_MARK, CellAttributes, CodeContext, CodeStyle, TerminalColor, TerminalLine, agent_marker_prefix_len,
    inspect_line_runs_from, is_code_candidate, is_code_colored, text_rows, trim_spaces,
};

const MAX_COLS: usize = 260;
/// A marker and its space, as wide as the indentation of the other rows.
const MARKER_COLS: usize = 2;
/// Blank rows that can stand inside one code block.
const MAX_INNER_BLANKS: usize = 2;
/// Plain words without a sentence end or a code sign that are still a command.
const MAX_COMMAND_WORDS: usize = 7;
/// Words from which a sentence is recognized without a capital letter.
const MIN_SENTENCE_WORDS: usize = 3;

/// Adjacent rows of one code block, with the blank rows inside it.
struct CodeGroup {
    rows: Range<usize>,
    /// Bytes of the reply marker when the block starts on the marker row.
    marker: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowPaint {
    /// The row is not text of the reply, or it has the style of prose.
    Other,
    /// All characters have the text color and no style.
    Plain,
    /// The row has a color but not enough evidence of its own.
    Tinted(TerminalColor),
    /// The row has a color that inline code does not have, and few plain words.
    Syntax,
}

struct Rows<'a> {
    out: &'a [String],
    lines: &'a [TerminalLine],
    end: usize,
    context: &'a CodeContext<'a>,
}

struct Candidate {
    group: CodeGroup,
    is_proven: bool,
}

/// Mark the code blocks of a program that colors only a part of its code, and
/// give their rows.
pub(super) fn mark_all(out: &mut [String], lines: &[TerminalLine], context: &CodeContext<'_>) -> HashSet<usize> {
    let mut marked = HashSet::new();
    if context.code_style == CodeStyle::PartlyColored {
        for group in find(out, lines, context) {
            group.mark(out);
            marked.extend(group.rows);
        }
    }
    marked
}

fn find(out: &[String], lines: &[TerminalLine], context: &CodeContext<'_>) -> Vec<CodeGroup> {
    let rows = Rows {
        out,
        lines,
        end: out.len().min(lines.len()),
        context,
    };
    join_over_blanks(&rows, rows.candidates())
}

impl CodeGroup {
    /// Mark the rows and keep the indentation relative to the block.
    fn mark(&self, out: &mut [String]) {
        let base = if self.marker.is_some() {
            MARKER_COLS
        } else {
            self.rows
                .clone()
                .filter(|&idx| !out[idx].trim().is_empty())
                .map(|idx| leading_spaces(&out[idx]))
                .min()
                .unwrap_or(0)
        };
        for idx in self.rows.clone() {
            let row = &mut out[idx];
            if row.trim().is_empty() {
                *row = " ".repeat(base);
            }
            let at = match self.marker {
                Some(len) if idx == self.rows.start => len,
                _ => base.min(leading_spaces(row)),
            };
            row.insert(at, CODE_MARK);
        }
    }
}

fn leading_spaces(row: &str) -> usize {
    row.bytes().take_while(|&byte| byte == b' ').count()
}

impl Rows<'_> {
    fn candidates(&self) -> Vec<Candidate> {
        let mut found = Vec::new();
        let mut open: Option<(CodeGroup, Vec<RowPaint>)> = None;
        let mut sentences = ProseGroups::default();
        let mut at = 0;
        while at < self.end {
            let marker = self.marker(at);
            let mut paint = self.paint(at, marker.unwrap_or(0));
            let is_code_item = paint == RowPaint::Syntax && self.is_code_item(at);
            if matches!(paint, RowPaint::Tinted(_) | RowPaint::Syntax)
                && !is_code_item
                && self.is_colored_prose(at, &mut sentences, open.is_some())
            {
                paint = RowPaint::Other;
            }
            let mut after = at + 1;
            let mut is_code = paint != RowPaint::Other;
            if paint == RowPaint::Plain {
                while after < self.end && self.context.wrap.is_wrapped(after) && self.paint(after, 0) == RowPaint::Plain
                {
                    after += 1;
                }
                // A styled row below belongs to the same sentence.
                let runs_on =
                    after < self.end && self.context.wrap.is_wrapped(after) && self.paint(after, 0) == RowPaint::Other;
                is_code = !runs_on && !self.is_prose(at..after, marker.unwrap_or(0));
            }
            if paint == RowPaint::Other {
                // The wrapped rows of a styled sentence are prose too.
                while after < self.end && self.context.wrap.is_wrapped(after) && self.paint(after, 0) == RowPaint::Plain
                {
                    after += 1;
                }
            }
            if (marker.is_some() || !is_code)
                && let Some((group, paints)) = open.take()
            {
                found.push(self.candidate(group, &paints));
            }
            if is_code {
                let (group, paints) = open.get_or_insert_with(|| (CodeGroup { rows: at..at, marker }, Vec::new()));
                group.rows.end = after;
                paints.extend(std::iter::repeat_n(paint, after - at));
            }
            at = after;
        }
        if let Some((group, paints)) = open {
            found.push(self.candidate(group, &paints));
        }
        found
    }

    fn marker(&self, idx: usize) -> Option<usize> {
        self.context
            .answers
            .contains(&idx)
            .then(|| agent_marker_prefix_len(&self.out[idx]))
            .flatten()
    }

    fn paint(&self, idx: usize, offset: usize) -> RowPaint {
        let row = &self.out[idx];
        let line = &self.lines[idx];
        let body = row.get(offset..).map_or("", trim_spaces);
        if !self.context.answers.contains(&idx)
            || self.context.skip.contains(&idx)
            || body.is_empty()
            || (offset == 0 && !row.starts_with("  "))
            || body.ends_with("(ctrl+o to expand)")
            || line.text.get(offset..).map_or("", trim_spaces) != body
        {
            return RowPaint::Other;
        }
        if !line.has_ansi() {
            return RowPaint::Plain;
        }
        let mut tint = None;
        let mut is_syntax = false;
        let mut is_styled = false;
        let mut starts_plain = false;
        let mut plain_text = String::new();
        for run in line.runs.iter().filter(|run| run.end > offset) {
            let text = line.text.get(run.start.max(offset)..run.end).unwrap_or("");
            if text.trim().is_empty() {
                continue;
            }
            if run.bg != TerminalColor::DefaultBackground {
                return RowPaint::Other;
            }
            is_styled |=
                run.link_uri.is_some() || !matches!(run.attributes, CellAttributes::NONE | CellAttributes::DIM);
            if is_plain_color(run.fg, self.context.prose_color) {
                starts_plain |= tint.is_none();
                plain_text.push_str(text);
                continue;
            }
            match run.fg {
                TerminalColor::Ansi(1..=3 | 5 | 6 | 9..=11 | 13 | 14) => {
                    is_syntax = true;
                    tint = tint.or(Some(run.fg));
                }
                TerminalColor::Ansi(0..=15) => tint = tint.or(Some(run.fg)),
                _ => return RowPaint::Other,
            }
        }
        let Some(color) = tint else {
            return if is_styled { RowPaint::Other } else { RowPaint::Plain };
        };
        let summary = inspect_line_runs_from(line, offset, MAX_COLS, self.context.prose_color);
        // Strong text and links are prose, but a code row can quote them.
        if summary.is_full_row_band || (is_styled && !(is_syntax && summary.extra_color_count >= 2)) {
            return RowPaint::Other;
        }
        // A notice can have one color from end to end. A changed row of a diff
        // starts with its sign.
        let is_solid = summary.extra_color_count == 1 && summary.uncolored_non_space == 0;
        let is_notice = is_solid
            && body.split_whitespace().count() >= MIN_SENTENCE_WORDS
            && !body.starts_with(['+', '-', '"', '\'', '`', '#', '/', '<']);
        let has_evidence = is_code_candidate(&summary) || is_code_colored(&summary);
        // The dash of a YAML row is plain, and a code color follows it.
        let plain_text = trim_spaces(&plain_text);
        let plain_text = plain_text.strip_prefix('-').filter(|_| is_syntax).unwrap_or(plain_text);
        if starts_plain && is_prose_text(trim_spaces(plain_text)) {
            RowPaint::Other
        } else if is_syntax && has_evidence && !is_notice {
            RowPaint::Syntax
        } else {
            RowPaint::Tinted(color)
        }
    }

    fn is_colored_prose(&self, idx: usize, sentences: &mut ProseGroups, touches_code: bool) -> bool {
        let start = Context {
            is_below_code: touches_code,
            touches_code,
            prose_color: self.context.prose_color,
        };
        is_list_item(trim_spaces(&self.out[idx]))
            || sentences.is_prose_row(idx, self.out, self.lines, self.context.wrap, start)
    }

    /// A row of YAML or of a diff that starts as a list item does.
    fn is_code_item(&self, idx: usize) -> bool {
        text_rows::has_code_dash(&self.lines[idx])
            || first_visible_run(&self.lines[idx]).is_some_and(|run| {
                is_plain_color(run.fg, self.context.prose_color)
                    && self.lines[idx].text[run.start..].trim_start().starts_with("- ")
            })
    }

    fn is_prose(&self, rows: Range<usize>, offset: usize) -> bool {
        let first = &self.out[rows.start][offset..];
        let mut text = trim_spaces(first).to_owned();
        for row in &self.out[rows.start + 1..rows.end] {
            text.push(' ');
            text.push_str(trim_spaces(row));
        }
        is_prose_text(&text)
    }

    fn indent(&self, idx: usize) -> usize {
        match self.marker(idx) {
            Some(_) => MARKER_COLS,
            None => leading_spaces(&self.out[idx]),
        }
    }

    fn candidate(&self, group: CodeGroup, paints: &[RowPaint]) -> Candidate {
        let is_proven = paints.contains(&RowPaint::Syntax) || self.has_code_shape(&group, paints);
        Candidate { group, is_proven }
    }

    /// Proof without a color of its own. Prose never starts a row deeper than
    /// the first row of its paragraph, and a bracket pair closes a block.
    fn has_code_shape(&self, group: &CodeGroup, paints: &[RowPaint]) -> bool {
        let first = self.indent(group.rows.start);
        if group
            .rows
            .clone()
            .any(|idx| self.indent(idx) > first && !self.context.wrap.is_wrapped(idx))
        {
            return true;
        }
        let mut tints = paints.iter().filter_map(|paint| match paint {
            RowPaint::Tinted(color) => Some(*color),
            _ => None,
        });
        let Some(tint) = tints.next() else {
            return false;
        };
        tints.any(|color| color != tint) || group.rows.clone().any(|idx| self.has_plain_code_sign(idx))
    }

    fn has_plain_code_sign(&self, idx: usize) -> bool {
        let line = &self.lines[idx];
        if !line.has_ansi() {
            return has_code_sign(&self.out[idx]);
        }
        line.runs
            .iter()
            .filter(|run| is_plain_color(run.fg, self.context.prose_color))
            .filter_map(|run| line.text.get(run.start..run.end))
            .any(has_code_sign)
    }

    /// A group without proof belongs to the block across blank rows when one
    /// of its rows has a code sign.
    fn has_sign(&self, group: &CodeGroup) -> bool {
        group.rows.clone().any(|idx| self.has_plain_code_sign(idx))
    }

    /// Each row starts with a colored word, as a row of imports does.
    fn starts_colored(&self, group: &CodeGroup) -> bool {
        group.rows.clone().all(|idx| {
            let line = &self.lines[idx];
            let offset = self.marker(idx).unwrap_or(0);
            let first = line.runs.iter().filter(|run| run.end > offset).find(|run| {
                let text = line.text.get(run.start.max(offset)..run.end);
                text.is_some_and(|text| !text.trim().is_empty())
            });
            first.is_some_and(|run| !is_plain_color(run.fg, self.context.prose_color))
        })
    }

    /// All rows of `next` are deeper than the first level of the block.
    fn is_deeper(&self, block: &CodeGroup, next: &CodeGroup) -> bool {
        let filled = block.rows.clone().filter(|&idx| !self.out[idx].trim().is_empty());
        filled
            .map(|idx| self.indent(idx))
            .min()
            .is_some_and(|base| next.rows.clone().all(|idx| self.indent(idx) > base))
    }
}

fn join_over_blanks(rows: &Rows<'_>, candidates: Vec<Candidate>) -> Vec<CodeGroup> {
    let mut blocks: Vec<Candidate> = Vec::new();
    for next in candidates {
        let Some(last) = blocks.last_mut() else {
            blocks.push(next);
            continue;
        };
        let gap = last.group.rows.end..next.group.rows.start;
        let is_near = next.group.marker.is_none()
            && (1..=MAX_INNER_BLANKS).contains(&gap.len())
            && gap.clone().all(|idx| rows.out[idx].trim().is_empty());
        let joins = is_near
            && match (last.is_proven, next.is_proven) {
                (true, true) => true,
                (true, false) => rows.has_sign(&next.group) || rows.is_deeper(&last.group, &next.group),
                (false, true) => rows.has_sign(&last.group) || rows.starts_colored(&last.group),
                (false, false) => false,
            };
        if joins {
            last.group.rows.end = next.group.rows.end;
            last.is_proven = true;
        } else {
            blocks.push(next);
        }
    }
    blocks
        .into_iter()
        .filter(|block| block.is_proven)
        .map(|block| block.group)
        .collect()
}

/// A list item, a sentence or a lead-in to the code.
fn is_prose_text(text: &str) -> bool {
    if is_list_item(text) {
        return true;
    }
    let words = text.split_whitespace().count();
    let has_sign = has_code_sign(text);
    let starts_upper = text.starts_with(char::is_uppercase);
    let ends_sentence = text.strip_suffix(['.', '?', '!', ':', '…']).is_some_and(|head| {
        head.ends_with(|ch: char| ch.is_alphanumeric() || matches!(ch, ')' | '"' | '\'' | '”' | '»'))
    });
    if ends_sentence {
        return if words >= MIN_SENTENCE_WORDS {
            starts_upper || !has_sign
        } else {
            starts_upper && !has_sign
        };
    }
    !has_sign && ((starts_upper && words >= MIN_SENTENCE_WORDS) || words > MAX_COMMAND_WORDS)
}

/// The list markers that the program writes: a dash, a number or letters.
fn is_list_item(text: &str) -> bool {
    let Some((marker, _)) = text.split_once(' ') else {
        return text == "-";
    };
    matches!(marker, "-" | "•" | "◦" | "*")
        || marker.strip_suffix('.').is_some_and(|label| {
            !label.is_empty()
                && (label.bytes().all(|byte| byte.is_ascii_digit())
                    || (label.len() <= 4 && label.bytes().all(|byte| byte.is_ascii_lowercase())))
        })
}

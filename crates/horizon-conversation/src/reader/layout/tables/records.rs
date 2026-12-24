//! Codex turns a table that does not fit the screen into records.
//!
//! Each record repeats the headings as bold labels, one field below the other.
//! The value is beside its label, or in the rows below it when the labels are
//! too wide. One light rule is between two records.

use std::ops::Range;

use super::ReaderLimits;
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine, find_line_runs, is_chromatic_color};
use crate::reader::raw::RawParagraph;
use crate::reader::split_words::append_cell_row;
use crate::reader::wrap::str_display_width;

/// The space between the longest label and the values.
const GAP: usize = 2;

/// The rows of a table that Codex drew as records.
pub(super) struct Records {
    pub(super) rows: Range<usize>,
    /// The heading, the heading rule and one row for each record. The other
    /// rows are empty.
    pub(super) cells: Vec<Option<Vec<RawParagraph>>>,
}

struct Field {
    label: String,
    value: RawParagraph,
}

#[derive(Clone, Copy)]
enum Form {
    /// The values start in this column, beside the labels.
    Beside(usize),
    /// The values start one column after the label, in the rows below it.
    Below,
}

struct Rows<'a> {
    lines: &'a [String],
    terminal_lines: &'a [TerminalLine],
    /// The column of the labels.
    column: usize,
    /// The color of the labels. All of them have the same style.
    color: TerminalColor,
}

struct Label<'a> {
    text: &'a str,
    /// The byte where a value beside the label starts, and the space before it.
    value: Option<(usize, usize)>,
}

/// Find the records with their first label in row `first`.
pub(super) fn find(lines: &[String], terminal_lines: &[TerminalLine], first: usize) -> Option<Records> {
    let column = indent(&lines[first]);
    if column == 0 || column == lines[first].len() {
        return None;
    }
    let rows = Rows {
        lines,
        terminal_lines,
        column,
        color: label_run(&lines[first][column..], &terminal_lines[first])?.1.fg,
    };
    rows.label(first)?;
    let form = rows.form(first)?;

    let mut records: Vec<Vec<Field>> = Vec::new();
    let mut end = first;
    let mut next = first;
    while let Some((fields, after)) = rows.record(next, form) {
        if !records.last().is_none_or(|above| has_labels_of(above, &fields)) {
            break;
        }
        records.push(fields);
        end = after;
        if !lines.get(after).is_some_and(|line| rows.is_divider(line)) {
            break;
        }
        next = after + 1;
    }
    rows.table(first..end, records, form)
}

/// The labels of a table are the same in each record. The top of the screen
/// can cut the first record, and the end of the input can cut the last one.
fn has_labels_of(above: &[Field], fields: &[Field]) -> bool {
    let labels = |fields: &[Field]| fields.iter().map(|field| field.label.clone()).collect::<Vec<_>>();
    let (above, below) = (labels(above), labels(fields));
    above.starts_with(&below) || below.ends_with(&above)
}

impl Rows<'_> {
    fn label(&self, idx: usize) -> Option<Label<'_>> {
        let line = self.lines.get(idx)?;
        if indent(line) != self.column {
            return None;
        }
        let body = &line[self.column..];
        let (start, run) = label_run(body, self.terminal_lines.get(idx)?).filter(|(_, run)| run.fg == self.color)?;
        let len = (run.end - start).min(body.len());
        let text = body.get(..len)?;
        let rest = body.get(len..)?;
        let is_apart = rest.trim().is_empty() || rest.starts_with("  ");
        let text = text.trim_end();
        let label_end = self.column + text.len();
        let value = (!rest.trim().is_empty()).then(|| {
            let start = self.column + len + indent(rest);
            (start, start - label_end)
        });
        (!text.is_empty() && is_apart).then_some(Label { text, value })
    }

    /// The first field shows where the values are.
    fn form(&self, first: usize) -> Option<Form> {
        let mut idx = first;
        while let Some(label) = self.label(idx) {
            if let Some((_, gap)) = label.value {
                return Some(Form::Beside(self.column + str_display_width(label.text) + gap));
            }
            idx += 1;
        }
        let below = self.lines.get(idx)?;
        (indent(below) == self.column + 1 || below.trim().is_empty()).then_some(Form::Below)
    }

    fn record(&self, first: usize, form: Form) -> Option<(Vec<Field>, usize)> {
        let mut fields = Vec::new();
        let mut idx = first;
        while let Some((field, after)) = self.field(idx, form) {
            fields.push(field);
            idx = after;
        }
        (!fields.is_empty()).then_some((fields, idx))
    }

    fn field(&self, first: usize, form: Form) -> Option<(Field, usize)> {
        let label = self.label(first)?;
        let mut text = label.text.to_owned();
        let mut value = RawParagraph::plain("");
        let mut idx = first + 1;
        let value_column = match form {
            Form::Beside(column) => {
                let gap = column.checked_sub(self.column + str_display_width(label.text))?;
                if gap < GAP || label.value.is_some_and(|(_, space)| space != gap) {
                    return None;
                }
                if let Some((start, _)) = label.value {
                    value = self.cell(first, start);
                }
                column
            }
            Form::Below => {
                if label.value.is_some() {
                    return None;
                }
                while let Some(more) = self.label(idx).filter(|more| more.value.is_none()) {
                    text.push(' ');
                    text.push_str(more.text);
                    idx += 1;
                }
                if self.is_empty_value(idx) {
                    idx += 1;
                }
                self.column + 1
            }
        };
        while self.lines.get(idx).is_some_and(|line| is_value_row(line, value_column)) {
            append_cell_row(&mut value, self.cell(idx, value_column), true);
            idx += 1;
        }
        Some((Field { label: text, value }, idx))
    }

    /// Below its label an empty value is one blank row. A blank row that is
    /// not above more of the same table is the end of the table. Two headings
    /// also have a blank row between them, but only a label has a color.
    fn is_empty_value(&self, idx: usize) -> bool {
        is_chromatic_color(self.color)
            && self.lines.get(idx).is_some_and(|line| line.trim().is_empty())
            && self
                .lines
                .get(idx + 1)
                .is_some_and(|line| self.is_divider(line) || self.label(idx + 1).is_some())
    }

    fn is_divider(&self, line: &str) -> bool {
        indent(line) + 1 == self.column && {
            let rule = line.trim();
            rule.chars().count() > GAP && rule.chars().all(|ch| ch == '─')
        }
    }

    fn cell(&self, idx: usize, start: usize) -> RawParagraph {
        let line = &self.lines[idx];
        let (offset, mut runs) = find_line_runs(line, &self.terminal_lines[idx], None).unwrap_or((0, &[]));
        // Codex draws the plain text of a record in the default color.
        let base = Some(TerminalColor::DefaultForeground);
        RawParagraph::from_table_cell(&line[start..], start, offset, &mut runs, base)
    }

    fn table(&self, rows: Range<usize>, records: Vec<Vec<Field>>, form: Form) -> Option<Records> {
        let labels: Vec<String> = records
            .iter()
            .max_by_key(|record| record.len())?
            .iter()
            .take(ReaderLimits::MAX_TABLE_COLUMNS)
            .map(|field| field.label.clone())
            .collect();
        let widest = labels.iter().map(|label| str_display_width(label)).max()?;
        let is_exact = match form {
            Form::Beside(column) => column == self.column + widest + GAP,
            Form::Below => true,
        };
        // The heading, its rule and each record need a row of their own.
        let has_values = records.iter().flatten().any(|field| !field.value.text.is_empty());
        if labels.len() < 2 || !has_values || !is_exact || rows.len() < records.len() + 2 {
            return None;
        }
        let mut cells = Vec::with_capacity(rows.len());
        cells.push(Some(labels.iter().map(RawParagraph::plain).collect()));
        cells.push(None);
        for (position, record) in records.into_iter().enumerate() {
            let missing = labels.len().saturating_sub(record.len());
            let mut row: Vec<_> = record.into_iter().map(|field| field.value).collect();
            // The first record can miss its first fields, the last its last ones.
            let at = if position == 0 && missing > 0 { 0 } else { row.len() };
            row.splice(at..at, (0..missing).map(|_| RawParagraph::plain("")));
            row.truncate(labels.len());
            cells.push(Some(row));
        }
        cells.resize_with(rows.len(), || None);
        Some(Records { rows, cells })
    }
}

/// Codex can draw the first label beside the marker of the reply.
pub(super) fn starts_beside_marker(rest: &str, line: &TerminalLine) -> bool {
    indent(rest) == 1 && label_run(&rest[1..], line).is_some()
}

/// Find where `body` starts in the row, and the bold characters at its start.
fn label_run<'a>(body: &str, line: &'a TerminalLine) -> Option<(usize, &'a StyleRun)> {
    let (start, runs) = find_line_runs(body, line, None)?;
    let run = runs.first()?;
    run.attributes.contains(CellAttributes::BOLD).then_some((start, run))
}

fn indent(line: &str) -> usize {
    line.bytes().take_while(|&byte| byte == b' ').count()
}

fn is_value_row(line: &str, column: usize) -> bool {
    indent(line) >= column && !line.trim().is_empty()
}

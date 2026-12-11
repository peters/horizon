//! Conversion of pipe-delimited table [`RawParagraph`]s into Horizon Markdown
//! tables via [`crate::markdown::write::table`].

use crate::markdown::parse::{allowed_https_link, truncate_utf8};
use crate::markdown::write;
use crate::model::{DocumentLimits, Inline};
use crate::reader::RawParagraph;
use crate::reader::layout::TABLE_RULE;
use crate::reader::wrap::is_pipe_table_row;

/// Format a pipe-delimited [`RawParagraph`] as a GFM Markdown table.
///
/// Returns `None` when the paragraph contains no valid data rows or zero
/// columns so the caller can fall back to plain escaped text.
#[must_use]
pub(crate) fn format_table_paragraph(para: &RawParagraph) -> Option<String> {
    if !para
        .text
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .all(|line| is_pipe_table_row(line.trim()))
    {
        return None;
    }

    let mut parsed_rows: Vec<Vec<Vec<Inline>>> = Vec::new();
    // 1 header row + at most MAX_TABLE_ROWS body rows.
    let max_rows = DocumentLimits::MAX_TABLE_ROWS + 1;

    let mut line_start = 0usize;
    for raw_line in para.text.split('\n') {
        let line_len = raw_line.len();
        let trimmed = raw_line.trim();
        if !trimmed.is_empty() && trimmed != TABLE_RULE && !is_pipe_separator(trimmed) {
            if parsed_rows.len() >= max_rows {
                break;
            }
            let cells = parse_pipe_row(para, line_start, raw_line);
            if !cells.is_empty() {
                parsed_rows.push(cells);
            }
        }
        line_start += line_len + 1;
    }

    let mut iter = parsed_rows.into_iter();
    let head = iter.next()?;
    if head.is_empty() {
        return None;
    }
    let col_count = head.len();
    let rows: Vec<Vec<Vec<Inline>>> = iter
        .map(|mut row| {
            row.truncate(col_count);
            while row.len() < col_count {
                row.push(Vec::new());
            }
            row
        })
        .collect();

    let md = write::table(&head, &rows);
    if md.is_empty() { None } else { Some(md) }
}

fn is_pipe_separator(trimmed: &str) -> bool {
    if !trimmed.starts_with('|') {
        return false;
    }
    let mut saw_dash = false;
    for ch in trimmed.chars() {
        if ch == '-' {
            saw_dash = true;
        } else if !matches!(ch, '|' | ':' | ' ' | '\t') {
            return false;
        }
    }
    saw_dash
}

fn parse_pipe_row(para: &RawParagraph, line_start: usize, raw_line: &str) -> Vec<Vec<Inline>> {
    let bytes = raw_line.as_bytes();
    let mut start = 0usize;
    while start < bytes.len() && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    if bytes.get(start) == Some(&b'|') {
        start += 1;
    }
    let mut end = bytes.len();
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if end > start && bytes[end - 1] == b'|' {
        end -= 1;
    }
    if start >= end {
        return Vec::new();
    }

    let mut cells = Vec::new();
    let mut cell_start = start;
    for (rel_idx, byte) in raw_line[start..end].bytes().enumerate() {
        if byte == b'|' {
            if cells.len() >= DocumentLimits::MAX_TABLE_COLUMNS {
                return cells;
            }
            cells.push(extract_cell_inlines(
                para,
                line_start + cell_start,
                line_start + start + rel_idx,
            ));
            cell_start = start + rel_idx + 1;
        }
    }
    if cells.len() < DocumentLimits::MAX_TABLE_COLUMNS {
        cells.push(extract_cell_inlines(para, line_start + cell_start, line_start + end));
    }
    cells
}

fn extract_cell_inlines(para: &RawParagraph, start: usize, end: usize) -> Vec<Inline> {
    let Some(slice) = para.text.get(start..end) else {
        return Vec::new();
    };
    let trimmed_start = slice.trim_start();
    let lead = slice.len() - trimmed_start.len();
    let trimmed = trimmed_start.trim_end();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let cell_start = start + lead;
    let cell_end = cell_start + trimmed.len();
    para.runs_in(cell_start, cell_end, true)
        .into_iter()
        .take(DocumentLimits::MAX_INLINES_PER_SPAN)
        .map(|run| Inline {
            text: truncate_utf8(&run.text, DocumentLimits::MAX_TEXT_BYTES).to_owned(),
            style: run.style,
            link: run.link_uri.as_deref().and_then(allowed_https_link).map(str::to_owned),
        })
        .collect()
}

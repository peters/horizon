//! Table and single-column frame normalization shared across agent formats.

mod aligned;
mod boxed;
mod open;
mod records;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use super::{TABLE_RULE, preferred_prose_color, prose_word_starts_runs};
use crate::reader::common::trim_spaces;
use crate::reader::input::{ReaderLimits, StyleRun, TerminalColor, TerminalLine, display_width, find_line_runs};
use crate::reader::raw::RawParagraph;
use crate::reader::split_words::append_cell_row;

/// The cells of a row, or `None` for a rule and for a row that joined another.
type TableRow = Option<Vec<RawParagraph>>;

fn is_rule_glyph(ch: char) -> bool {
    matches!(ch, '─' | '━' | '═')
}

fn is_junction_glyph(ch: char) -> bool {
    matches!(ch, '┬' | '┴' | '┼' | '╪')
}

fn is_table_glyph(ch: char) -> bool {
    is_rule_glyph(ch) || is_junction_glyph(ch) || matches!(ch, '┌' | '┐' | '└' | '┘' | '├' | '┤' | '╞' | '╡' | ' ')
}

/// Result of normalizing single-column frames and tables across `0..end`.
pub(crate) struct NormalizedTables {
    pub lines: Vec<String>,
    pub linked: HashMap<usize, RawParagraph>,
    pub in_table: HashSet<usize>,
    /// Earliest index of an unclosed frame or trailing table reaching `end`.
    pub unstable_from_idx: Option<usize>,
    /// Whether any detected table reached index `0` of this slice.
    pub has_table_at_start: bool,
}

/// Return `true` when `line` is a horizontal table rule (boxed or space-aligned).
#[must_use]
pub(crate) fn is_table_rule(line: &str) -> bool {
    let t = trim_spaces(line);
    if t.len() < 3 {
        return false;
    }
    let mut char_count = 0usize;
    let mut has_rule = false;
    let mut has_junction = false;
    let mut groups = 0usize;
    let mut in_group = false;
    for ch in t.chars() {
        if !is_table_glyph(ch) {
            return false;
        }
        char_count += 1;
        if is_rule_glyph(ch) {
            has_rule = true;
        } else if is_junction_glyph(ch) {
            has_junction = true;
        }
        if ch == ' ' {
            in_group = false;
        } else if !in_group {
            groups += 1;
            in_group = true;
        }
    }
    char_count >= 3 && has_rule && (has_junction || groups >= 2)
}

/// Two nearby rules can belong to a table rather than to an input box.
/// Only a complete record below a matching divider proves the difference.
pub(crate) fn has_aligned_record(lines: &[String], divider: usize) -> bool {
    if !is_table_rule(&lines[divider]) {
        return false;
    }
    let Some(header) = lines[..divider]
        .iter()
        .rposition(|line| line.contains('━') && is_table_rule(line))
    else {
        return false;
    };
    aligned::extent(lines, header, &rule_group_starts(&lines[header])).is_some_and(|(_, end)| end > divider)
}

fn is_table_top_border(line: &str) -> bool {
    is_table_rule(line)
        && line.chars().any(is_junction_glyph)
        && trim_spaces(line)
            .chars()
            .next()
            .is_some_and(|ch| matches!(ch, '┌' | '╭'))
}

fn is_table_bottom_border(line: &str) -> bool {
    is_table_rule(line)
        && line.chars().any(is_junction_glyph)
        && trim_spaces(line)
            .chars()
            .next()
            .is_some_and(|ch| matches!(ch, '└' | '╰'))
}

struct PendingTable {
    lo: usize,
    hi: usize,
    /// The rows of the terminal have different indents, but the table has one.
    has_one_indent: bool,
    outer_bordered: bool,
    has_top: bool,
    has_bottom: bool,
    rows: Vec<TableRow>,
}

fn data_rows_texts(rows: &[Option<Vec<RawParagraph>>]) -> Vec<Vec<&str>> {
    rows.iter()
        .filter_map(|row| {
            row.as_ref()
                .map(|cells| cells.iter().map(|c| trim_spaces(&c.text)).collect::<Vec<_>>())
        })
        .collect()
}

fn is_superseded_redraw_table(prev: &PendingTable, next: &PendingTable, lines: &[String]) -> bool {
    // Only collapse an unclosed outer-bordered box immediately abutted (zero blank
    // lines) by a second box with the identical top border whose rows start with
    // the exact prefix rows of the first (terminal scrollback redraw collision).
    if !prev.outer_bordered || !prev.has_top || prev.has_bottom || !next.outer_bordered || !next.has_top {
        return false;
    }
    if next.lo != prev.hi + 1 {
        return false;
    }
    if lines[prev.lo] != lines[next.lo] {
        return false;
    }
    let prev_rows = data_rows_texts(&prev.rows);
    let next_rows = data_rows_texts(&next.rows);
    !prev_rows.is_empty() && prev_rows.len() <= next_rows.len() && next_rows.starts_with(&prev_rows)
}

/// Normalize single-column frames and tables in `lines[..end]`.
///
/// Table rows become `| cell | cell |` and rule rows become [`TABLE_RULE`].
/// With `has_records` the program can draw a wide table as records. It can
/// also end a row of a cell inside a word.
#[must_use]
pub(crate) fn mark_tables_and_frames(
    mut lines: Vec<String>,
    terminal_lines: &[TerminalLine],
    end: usize,
    has_records: bool,
) -> NormalizedTables {
    let marked: Vec<(usize, String)> = (0..end)
        .filter_map(|i| {
            let rest = after_reply_marker(&lines[i])?;
            if is_table_rule(rest) || (has_records && records::starts_beside_marker(rest, &terminal_lines[i])) {
                let prefix: String = lines[i].chars().take(2).collect();
                Some((i, prefix))
            } else {
                None
            }
        })
        .collect();

    for (i, _) in &marked {
        if let Some(rest) = after_reply_marker(&lines[*i]) {
            lines[*i] = format!("  {rest}");
        }
    }

    let mut out: Option<Vec<String>> = None;
    let mut open_frame_start: Option<usize> = None;
    let first_text = lines.iter().position(|s| !s.is_empty()).unwrap_or(end);
    let mut top = first_text.saturating_add(1);
    while top < end {
        let Some(close) = frame_close(&lines, top, end) else {
            if open_frame_start.is_none() && is_unclosed_frame_at_end(&lines, top, end) {
                open_frame_start = Some(top);
            }
            top += 1;
            continue;
        };
        let target = out.get_or_insert_with(|| lines.clone());
        target[top].clear();
        target[close].clear();
        for row in (top + 1)..close {
            let lead_len = lines[row].bytes().take_while(|&b| b == b' ').count();
            let lead = &lines[row][..lead_len];
            let trimmed = trim_spaces(&lines[row]);
            let after_left = trimmed.strip_prefix('│').map_or(trimmed, trim_spaces);
            let inner = after_left.strip_suffix('│').map_or(after_left, trim_spaces);
            target[row] = format!("{lead}{inner}");
        }
        top = close + 1;
    }

    let (mut in_table, mut pending_tables) = collect_pending_tables(&lines, terminal_lines, end, has_records);
    if has_records {
        collect_records(&lines[..end], terminal_lines, &mut in_table, &mut pending_tables);
    }
    let has_table_at_start = pending_tables.iter().any(|t| t.lo == 0);
    let trailing_table_start = pending_tables.iter().filter(|t| t.hi + 1 >= end).map(|t| t.lo).min();
    let unstable_from_idx = match (open_frame_start, trailing_table_start) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    };
    let mut linked = HashMap::new();
    for idx in 0..pending_tables.len() {
        let superseded = idx + 1 < pending_tables.len()
            && is_superseded_redraw_table(&pending_tables[idx], &pending_tables[idx + 1], &lines);
        let table = &pending_tables[idx];
        let target = out.get_or_insert_with(|| lines.clone());
        if superseded {
            for line in &mut target[table.lo..=table.hi] {
                line.clear();
            }
        } else {
            emit_table_rows(&lines, table, target, &mut linked);
        }
    }

    let mut final_lines = out.unwrap_or(lines);
    for (i, prefix) in marked {
        let rest: String = final_lines[i].chars().skip(2).collect();
        final_lines[i] = format!("{prefix}{rest}");
    }

    NormalizedTables {
        lines: final_lines,
        linked,
        in_table,
        unstable_from_idx,
        has_table_at_start,
    }
}

fn after_reply_marker(line: &str) -> Option<&str> {
    ["● ", "⏺ ", "• "].iter().find_map(|marker| line.strip_prefix(marker))
}

fn collect_records(
    lines: &[String],
    terminal_lines: &[TerminalLine],
    in_table: &mut HashSet<usize>,
    pending_tables: &mut Vec<PendingTable>,
) {
    let mut idx = 0;
    while idx < lines.len() {
        let found = records::find(lines, terminal_lines, idx).filter(|found| !in_table.contains(&found.rows.start));
        let Some(found) = found else {
            idx += 1;
            continue;
        };
        idx = found.rows.end;
        in_table.extend(found.rows.clone());
        pending_tables.push(PendingTable {
            lo: found.rows.start,
            hi: found.rows.end - 1,
            has_one_indent: true,
            outer_bordered: false,
            has_top: false,
            has_bottom: false,
            rows: found.cells,
        });
    }
}

fn collect_pending_tables(
    lines: &[String],
    terminal_lines: &[TerminalLine],
    end: usize,
    has_records: bool,
) -> (HashSet<usize>, Vec<PendingTable>) {
    let mut in_table = HashSet::new();
    let mut pending_tables: Vec<PendingTable> = Vec::new();
    for rule in 0..end {
        if in_table.contains(&rule) || !is_table_rule(&lines[rule]) {
            continue;
        }
        let boxed = lines[rule].chars().any(is_junction_glyph);
        let outer_bordered = boxed
            && trim_spaces(&lines[rule])
                .chars()
                .next()
                .is_some_and(|ch| matches!(ch, '┌' | '├' | '└' | '╞' | '╭' | '╰'));
        let starts = if boxed {
            Vec::new()
        } else {
            rule_group_starts(&lines[rule])
        };

        let belongs = |row: &str| {
            is_table_row(row, boxed, outer_bordered, &starts)
                || (boxed && !outer_bordered && open::has_blank_first_cell(row, &lines[rule]))
        };

        let ruled = has_records.then(|| aligned::ruled_extent(&lines[..end], rule, &starts));
        let wrapped = ruled
            .flatten()
            .or_else(|| aligned::extent(&lines[..end], rule, &starts))
            .filter(|&(lo, _)| !in_table.contains(&lo));
        let (mut lo, mut hi) = wrapped.unwrap_or((rule, rule));
        while wrapped.is_none()
            && lo > 0
            && !in_table.contains(&(lo - 1))
            && (!outer_bordered || !is_table_top_border(&lines[lo]))
            && belongs(&lines[lo - 1])
            && (!outer_bordered || !is_table_bottom_border(&lines[lo - 1]))
        {
            lo -= 1;
        }
        while wrapped.is_none()
            && hi + 1 < end
            && (!outer_bordered || !is_table_bottom_border(&lines[hi]))
            && belongs(&lines[hi + 1])
            && (!outer_bordered || !is_table_top_border(&lines[hi + 1]))
        {
            hi += 1;
        }

        for idx in lo..=hi {
            in_table.insert(idx);
        }
        let widths = if boxed && !outer_bordered {
            open::column_widths(&lines[rule])
        } else {
            Vec::new()
        };
        let columns = widths.len();
        let base = text_color(&terminal_lines[lo..=hi]);
        let mut rows: Vec<TableRow> = (lo..=hi)
            .map(|i| {
                table_cells(
                    &lines[i],
                    &terminal_lines[i],
                    if boxed { None } else { Some(&starts) },
                    columns,
                    base,
                )
            })
            .collect();
        if columns > 0 && rows.iter().filter(|row| row.is_none()).count() == 1 {
            open::merge_continued_rows(&mut rows, &widths);
        } else if wrapped.is_some() || (boxed && (has_inner_rules(&rows) || boxed::is_one_record(&lines[lo..=hi]))) {
            merge_wrapped_rows(&mut rows, has_records);
        }
        pending_tables.push(PendingTable {
            lo,
            hi,
            has_one_indent: false,
            outer_bordered,
            has_top: outer_bordered && is_table_top_border(&lines[lo]),
            has_bottom: outer_bordered && is_table_bottom_border(&lines[hi]),
            rows,
        });
    }
    (in_table, pending_tables)
}

fn emit_table_rows(
    plain: &[String],
    table: &PendingTable,
    out: &mut [String],
    linked: &mut HashMap<usize, RawParagraph>,
) {
    let mut emitted_data_rows = 0usize;
    for (i, cells) in (table.lo..=table.hi).zip(table.rows.iter().cloned()) {
        let indented = if table.has_one_indent {
            &plain[table.lo]
        } else {
            &plain[i]
        };
        let lead_len = indented.bytes().take_while(|&b| b == b' ').count();
        let lead = &indented[..lead_len];
        let Some(cells) = cells else {
            if emitted_data_rows < ReaderLimits::MAX_TABLE_ROWS {
                out[i] = format!("{lead}{TABLE_RULE}");
            } else {
                out[i].clear();
            }
            continue;
        };
        if emitted_data_rows >= ReaderLimits::MAX_TABLE_ROWS {
            out[i].clear();
            continue;
        }
        emitted_data_rows += 1;
        let mut row = RawParagraph::plain("| ");
        for (column, cell) in cells.into_iter().enumerate() {
            row.append(cell, if column == 0 { "" } else { " | " });
        }
        row.append(RawParagraph::plain(" |"), "");
        if emitted_data_rows == 1 {
            // A program can paint the labels of the heading. The view has its
            // own style for this row.
            row.clear_styles();
        }
        out[i] = format!("{lead}{}", row.text);
        if row.has_spans() {
            linked.insert(i, row);
        }
    }
}

fn is_table_row(line: &str, boxed: bool, outer_bordered: bool, starts: &[usize]) -> bool {
    let trimmed_left = line.trim_start_matches(' ');
    if trimmed_left.is_empty() {
        return false;
    }
    if is_table_rule(line) {
        return true;
    }
    if boxed {
        if outer_bordered {
            let trimmed = trim_spaces(trimmed_left);
            return trimmed.starts_with(['│', '┃'])
                && trimmed.ends_with(['│', '┃'])
                && trimmed.chars().skip(1).any(|c| c == '│' || c == '┃');
        }
        return trimmed_left.chars().skip(1).any(|c| c == '│' || c == '┃');
    }
    let chars: Vec<char> = line.chars().collect();
    starts
        .iter()
        .skip(1)
        .all(|&s| s >= 2 && s < chars.len() && chars[s - 1] == ' ' && chars[s - 2] == ' ')
}

fn is_frame_edge(line: &str, left: &[char], right: &[char]) -> bool {
    let t = trim_spaces(line);
    let mut chars = t.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let Some(last) = chars.next_back() else {
        return false;
    };
    if !left.contains(&first) || !right.contains(&last) {
        return false;
    }
    let mut middle_count = 0usize;
    for ch in chars {
        if ch != '─' {
            return false;
        }
        middle_count += 1;
    }
    middle_count >= 3
}

fn is_unclosed_frame_at_end(lines: &[String], top: usize, end: usize) -> bool {
    if !is_frame_edge(&lines[top], &['╭', '┌'], &['╮', '┐']) {
        return false;
    }
    if end.saturating_sub(top) >= 80 {
        return false;
    }
    lines[(top + 1)..end]
        .iter()
        .all(|line| trim_spaces(line).starts_with('│'))
}

fn frame_close(lines: &[String], top: usize, end: usize) -> Option<usize> {
    if !is_frame_edge(&lines[top], &['╭', '┌'], &['╮', '┐']) {
        return None;
    }
    let limit = end.min(top + 80);
    for (row, line) in lines.iter().enumerate().take(limit).skip(top + 1) {
        if is_frame_edge(line, &['╰', '└'], &['╯', '┘']) {
            return Some(row);
        }
        if !trim_spaces(line).starts_with('│') {
            return None;
        }
    }
    None
}

/// Two or more rules inside the table are rules between records.
fn has_inner_rules(rows: &[TableRow]) -> bool {
    let inner = rows.get(1..rows.len().saturating_sub(1)).unwrap_or_default();
    inner.iter().filter(|row| row.is_none()).count() >= 2
}

/// Join the rows between two rules.
fn merge_wrapped_rows(rows: &mut [TableRow], splits_words: bool) {
    let mut start = 0;
    while start < rows.len() {
        let stop = rows[start..]
            .iter()
            .position(Option::is_none)
            .map_or(rows.len(), |rel| start + rel);
        if stop - start > 1 {
            let width = rows[start..stop]
                .iter()
                .filter_map(|r| r.as_ref().map(Vec::len))
                .max()
                .unwrap_or(0);
            let mut merged: Vec<RawParagraph> = (0..width).map(|_| RawParagraph::plain("")).collect();
            for row in &mut rows[start..stop] {
                if let Some(line) = row.take() {
                    for (index, cell) in line.into_iter().enumerate() {
                        if !cell.text.is_empty()
                            && let Some(target) = merged.get_mut(index)
                        {
                            append_cell_row(target, cell, splits_words);
                        }
                    }
                }
            }
            rows[start] = Some(merged);
            for slot in &mut rows[start + 1..stop] {
                *slot = None;
            }
        }
        start = stop + 1;
    }
}

fn rule_group_starts(line: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut previous = ' ';
    for (i, ch) in line.chars().enumerate() {
        if is_rule_glyph(ch) && previous == ' ' {
            starts.push(i);
        }
        previous = ch;
    }
    starts
}

/// The color of plain text in a table. One row can be only code, thus all
/// rows count.
fn text_color(rows: &[TerminalLine]) -> Option<TerminalColor> {
    if rows.iter().any(|row| !row.has_ansi() && !is_table_rule(&row.text)) {
        return Some(TerminalColor::DefaultForeground);
    }
    let mut words = HashMap::new();
    for row in rows {
        for (color, count) in prose_word_starts_runs(&row.text, &row.runs, 0, row.text.len(), false) {
            *words.entry(color).or_insert(0) += count;
        }
    }
    preferred_prose_color(&words)
}

/// Cut a row into its cells. A blank cell at an edge is a cell only in a table
/// without an outer border, where `columns` gives the number of its columns.
fn table_cells(
    line: &str,
    terminal_line: &TerminalLine,
    starts: Option<&[usize]>,
    columns: usize,
    base: Option<TerminalColor>,
) -> TableRow {
    if is_table_rule(line) {
        return None;
    }
    let mut cell_slices: Vec<(usize, &str)> = Vec::new();
    if let Some(starts) = starts {
        // A wide character has two columns.
        let mut offsets: Vec<usize> = line
            .char_indices()
            .flat_map(|(at, ch)| std::iter::repeat_n(at, display_width(ch)))
            .collect();
        offsets.push(line.len());
        let last = offsets.len() - 1;
        for (k, &start) in starts.iter().take(ReaderLimits::MAX_TABLE_COLUMNS).enumerate() {
            let next = starts.get(k + 1).copied().unwrap_or(last).min(last);
            let (from, to) = (offsets[start.min(next)], offsets[next]);
            cell_slices.push((from, &line[from..to]));
        }
    } else {
        // Keep at most MAX_TABLE_COLUMNS + 2 raw segments (leading/trailing border margin + columns).
        let max_segments = ReaderLimits::MAX_TABLE_COLUMNS + 2;
        let mut start = 0;
        let mut truncated = false;
        for (idx, ch) in line.char_indices() {
            if ch == '│' || ch == '┃' {
                cell_slices.push((start, &line[start..idx]));
                start = idx + ch.len_utf8();
                if cell_slices.len() >= max_segments {
                    truncated = true;
                    break;
                }
            }
        }
        if !truncated {
            cell_slices.push((start, &line[start..]));
        }
        if cell_slices.len() > columns && cell_slices.first().is_some_and(|(_, s)| s.bytes().all(|b| b == b' ')) {
            cell_slices.remove(0);
        }
        if !truncated
            && cell_slices.len() > columns
            && cell_slices.last().is_some_and(|(_, s)| s.bytes().all(|b| b == b' '))
        {
            cell_slices.pop();
        }
        if cell_slices.len() > ReaderLimits::MAX_TABLE_COLUMNS {
            cell_slices.truncate(ReaderLimits::MAX_TABLE_COLUMNS);
        }
    }

    let (match_start, mut run_slice): (usize, &[StyleRun]) = if terminal_line.has_ansi() {
        find_line_runs(line, terminal_line, None).unwrap_or((0, &[]))
    } else {
        (0, &[])
    };
    Some(
        cell_slices
            .into_iter()
            .map(|(offset, slice)| RawParagraph::from_table_cell(slice, offset, match_start, &mut run_slice, base))
            .collect(),
    )
}

/// Clamp a raw pipe-delimited table row (`| c1 | c2 | ...`) to at most
/// [`ReaderLimits::MAX_TABLE_COLUMNS`] columns.
#[must_use]
pub(crate) fn clamp_pipe_table_columns(line: &str) -> Cow<'_, str> {
    if line == TABLE_RULE || !line.starts_with('|') {
        return Cow::Borrowed(line);
    }
    let mut pipes = 0usize;
    let max_pipes = ReaderLimits::MAX_TABLE_COLUMNS + 1;
    for (idx, b) in line.bytes().enumerate() {
        if b == b'|' {
            pipes += 1;
            if pipes == max_pipes {
                if idx + 1 == line.len() {
                    return Cow::Borrowed(line);
                }
                return Cow::Owned(line[..=idx].to_owned());
            }
        }
    }
    Cow::Borrowed(line)
}

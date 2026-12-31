//! Codex tool calls whose name is not in the text of the header row: a call
//! to an MCP tool that does not fit on that row (CONV-350), and a picture
//! that the agent viewed (CONV-351).

use std::sync::Arc;

use super::LineFormatState;
use super::codex_tool_rows::is_program_bold;
use crate::links::local_file_url_path;
use crate::model::{AgentKind, VIEWED_IMAGE_TOOL_NAME};
use crate::reader::common::{PrefixKind, cut_line_prefix, parse_tool_call, trim_spaces};
use crate::reader::input::{CellAttributes, ReaderLimits, StyleRun, TerminalLine, clamp_utf8};
use crate::reader::split_words::is_split;

const BULLET: &str = "• ";
const CALL_HOOK: &str = "  └ ";
/// The indent of the rows that continue a call. Its result has `RESULT_INDENT`.
const CALL_INDENT: &str = "        ";
const RESULT_INDENT: &str = "    ";
const VIEWED_ROW_INDENT: &str = "  ";

/// A tool call and the number of terminal rows that it takes.
struct CallCell {
    name: String,
    argument: String,
    rows: usize,
}

impl LineFormatState<'_, '_> {
    /// Start the tool call that has its text below the header row or in a
    /// link. Return `true` when the row at `idx` was such a header.
    pub(super) fn take_codex_call_cell(
        &mut self,
        lines: &[TerminalLine],
        plain_slice: &[String],
        idx: usize,
        line_no: u64,
    ) -> bool {
        if self.kind != AgentKind::Codex {
            return false;
        }
        let rows = &lines[idx..plain_slice.len()];
        let Some(cell) = wrapped_call(rows).or_else(|| viewed_image(rows)) else {
            return false;
        };
        self.person_band_bg = None;
        self.tool_has_rail = false;
        self.builder.start_tool(cell.name, cell.argument, true, line_no);
        let result = idx + cell.rows;
        self.boundary_rows_end = result;
        // The hook is above the call, so the first row of the result has none.
        // The result can start with empty rows.
        let empty = plain_slice[result..].iter().take_while(|row| row.is_empty()).count();
        let first = result + empty;
        if !plain_slice.get(first).is_some_and(|row| row.starts_with(RESULT_INDENT)) {
            return true;
        }
        let indent = PrefixKind::Padding {
            max_spaces: RESULT_INDENT.len(),
        };
        for row in result..=first {
            if let Some(cut) = cut_line_prefix(&plain_slice[row], indent) {
                self.append_result_row(&cut, &plain_slice[row], &lines[row], line_no + (row - idx) as u64);
            }
        }
        self.boundary_rows_end = first + 1;
        true
    }
}

/// Read `• Called` with the call on the rows below it. The arguments are dim
/// and the `)` that closes the call is not. A call that has no end yet goes
/// to the next empty row.
fn wrapped_call(rows: &[TerminalLine]) -> Option<CallCell> {
    let (header, below) = rows.split_first()?;
    let verb = trim_spaces(header.text.strip_prefix(BULLET)?);
    if !matches!(verb, "Called" | "Calling") || !is_program_bold(header, BULLET.len(), BULLET.len() + verb.len()) {
        return None;
    }
    let mut call = String::new();
    let mut taken = 0;
    for row in below.iter().take_while(|row| !row.text.trim().is_empty()) {
        let prefix = if taken == 0 { CALL_HOOK } else { CALL_INDENT };
        let part = trim_spaces(row.text.strip_prefix(prefix)?);
        // A name has no spaces. In the arguments, only a break inside a word
        // has no space (CONV-155).
        if call.contains('(') && !is_split(&call, part) {
            call.push(' ');
        }
        call.push_str(clamp_utf8(
            part,
            ReaderLimits::MAX_TEXT_BYTES.saturating_sub(call.len()),
        ));
        taken += 1;
        if closes_call(row) {
            break;
        }
    }
    let (name, argument, _) = parse_tool_call(&call)?;
    Some(CallCell {
        name,
        argument,
        rows: 1 + taken,
    })
}

fn closes_call(row: &TerminalLine) -> bool {
    row.text.trim_end().ends_with(')')
        && visible_runs(row, 0)
            .last()
            .is_some_and(|run| !run.attributes.contains(CellAttributes::DIM))
}

/// Read `• Viewed image <name>`. The label is bold and the name is dim, and a
/// reply never has dim text. The name is a link to the file, so the argument
/// is the full path. A long name continues on the rows below with its link, or
/// starts there when no part of it fits on the row of the label.
fn viewed_image(rows: &[TerminalLine]) -> Option<CallCell> {
    let (header, below) = rows.split_first()?;
    let label_end = BULLET.len() + VIEWED_IMAGE_TOOL_NAME.len();
    let beside = header.text.strip_prefix(BULLET)?.strip_prefix(VIEWED_IMAGE_TOOL_NAME)?;
    if !is_program_bold(header, BULLET.len(), label_end) {
        return None;
    }
    let is_below = beside.trim().is_empty();
    let (name_row, name_start) = if is_below {
        let row = below.first().filter(|row| row.text.starts_with(VIEWED_ROW_INDENT))?;
        (row, VIEWED_ROW_INDENT.len())
    } else {
        (header, label_end)
    };
    let is_dim =
        |run: &StyleRun| run.attributes.contains(CellAttributes::DIM) && !run.attributes.contains(CellAttributes::BOLD);
    if !visible_runs(name_row, name_start).all(is_dim) {
        return None;
    }
    let link = visible_runs(name_row, name_start).next()?.link_uri.clone();
    if is_below && link.is_none() {
        return None;
    }
    let path = link.as_deref().and_then(local_file_url_path);
    let is_same_link = |row: &&TerminalLine| {
        link.is_some()
            && row.text.starts_with(VIEWED_ROW_INDENT)
            && !row.text.trim().is_empty()
            && visible_runs(row, 0).all(|run| run.link_uri.as_ref().map(Arc::as_ref) == link.as_deref())
    };
    Some(CallCell {
        name: VIEWED_IMAGE_TOOL_NAME.to_owned(),
        argument: path.unwrap_or_else(|| trim_spaces(&name_row.text[name_start..]).to_owned()),
        rows: 1 + below.iter().take_while(is_same_link).count(),
    })
}

fn visible_runs(line: &TerminalLine, start: usize) -> impl Iterator<Item = &StyleRun> {
    line.runs.iter().filter(move |run| {
        line.text
            .get(run.start.max(start)..run.end)
            .is_some_and(|text| !text.trim().is_empty())
    })
}

//! The Claude Code forms that ask `Do you want to proceed?`.
//!
//! Claude Code asks this below a command, a tool of an MCP server and a file that it wants to read. The heading
//! below the opening rule tells which. The heading `Tool use` also stands above text of the server and of the
//! model, so the reader accepts only the complete recorded form:
//!
//! ```text
//! ────────────────────────────────────────────
//!  Tool use
//!
//!  demo — List Trails Tool: (MCP)
//! ╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
//!  region: "north"
//! ╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
//!
//!  About the demo — List Trails Tool:
//!  │ List the trails of a region
//!
//!  Do you want to proceed?
//! ```
//!
//! Claude Code indents each argument and puts ` │` before each row of the server, so neither can draw a row of
//! the form. Any other row gives the card without answers. So does a form without its opening rule: a long
//! command can hold the text of a heading.
//!
//! Below a command, Claude Code can draw a note about its danger, also with ` │` before each row.

use super::body::{build_bounded_code, clean_rows, is_dashed_rule};
use super::frame::is_opening_rule;
use super::rows::has_question_frame;
use super::{NumberedOption, clamp_text, classify_claude_prompt, find_prompt_block_start, is_command_heading};
use crate::model::{PermissionPrompt, PermissionPromptKind};
use crate::reader::common::trim_spaces;
use crate::reader::input::TerminalLine;

const QUESTION: &str = "do you want to proceed?";
const TOOL_HEADING: &str = "Tool use";
const CUT_TEXT_HINT: &str = " (ctrl+o to expand description)";

/// Reads the form that asks the question at `question`, without its answers, and gives its first row.
///
/// `above` holds the rows above the first option, and `is_open_above` tells that the opening rule of a form
/// stands directly above these rows. `None` means that the rows do not prove which form this is.
pub(super) fn claude_form(
    above: &[String],
    terms: &[TerminalLine],
    question: usize,
    is_open_above: bool,
    options: &[NumberedOption],
) -> Option<(usize, PermissionPrompt)> {
    let title = trim_spaces(&above[question]);
    let mut start = find_prompt_block_start(above, question);
    let mut can_hold_note = false;
    if title.eq_ignore_ascii_case(QUESTION) {
        if above[question + 1..].iter().any(|row| !is_blank(row)) {
            return None;
        }
        start = first_row(&above[..question], is_open_above)?;
        if trim_spaces(&above[start]) == TOOL_HEADING {
            return Some((start, tool_use(title, &above[start + 1..question])?));
        }
        can_hold_note = is_command_heading(&above[start]);
    }
    if has_question_frame(&above[start..], can_hold_note) {
        return None;
    }
    let (kind, target, description, fields, code) =
        classify_claude_prompt(title, &above[start..question], &terms[start..question], options)?;
    Some((
        start,
        PermissionPrompt {
            kind,
            title: clamp_text(title),
            target: target.map(|text| clamp_text(&text)),
            environment: None,
            description: description.map(|text| clamp_text(&text)),
            fields,
            code,
            options: Vec::new(),
            default_option: None,
        },
    ))
}

/// The heading below the opening rule. Claude Code indents each row of the form except its rules.
fn first_row(rows: &[String], is_open_above: bool) -> Option<usize> {
    let first = match rows.iter().rposition(|row| is_opening_rule(row)) {
        Some(rule) => rule + 1,
        None if is_open_above => 0,
        None => return None,
    };
    let is_form_row = |row: &String| is_blank(row) || row.starts_with(' ') || is_dashed_rule(row);
    if !rows[first..].iter().all(is_form_row) {
        return None;
    }
    Some(first + rows[first..].iter().position(|row| !is_blank(row))?)
}

/// Reads the rows between the heading `Tool use` and the question.
fn tool_use(title: &str, rows: &[String]) -> Option<PermissionPrompt> {
    let rules: Vec<usize> = (0..rows.len()).filter(|&idx| is_dashed_rule(&rows[idx])).collect();
    let (head, arguments, below) = match rules[..] {
        [] => {
            let name = rows.iter().position(|row| !is_blank(row))?;
            (&rows[..=name], &rows[..0], &rows[name + 1..])
        }
        [open, close] => (&rows[..open], &rows[open + 1..close], &rows[close + 1..]),
        _ => return None,
    };
    let [head] = parts(head)[..] else {
        return None;
    };
    let below = parts(below);
    let (name, description) = if let [row] = head
        && let Some(name) = mcp_name(row)
    {
        (name, server_text(&below, name)?)
    } else {
        let is_search = arguments
            .first()
            .is_some_and(|row| trim_spaces(row).starts_with("Web Search("));
        let has_no_text =
            below.is_empty() || matches!(below[..], [row] if is_name_row(row, PermissionPrompt::WEB_SEARCH));
        if !is_search || !has_no_text {
            return None;
        }
        (PermissionPrompt::WEB_SEARCH, quoted_text(head)?)
    };
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    Some(PermissionPrompt {
        kind: PermissionPromptKind::Tool,
        title: clamp_text(title),
        target: Some(clamp_text(name)),
        environment: None,
        description: (!description.is_empty()).then(|| clamp_text(&description)),
        fields: Vec::new(),
        code: build_bounded_code(None, &clean_rows(&arguments)),
        options: Vec::new(),
        default_option: None,
    })
}

/// The name of an MCP tool as Claude Code draws it: server, dash, tool and `(MCP)`.
fn mcp_name(row: &str) -> Option<&str> {
    let name = row.strip_prefix(' ')?.trim_end();
    (!name.starts_with([' ', '│']) && name.ends_with(PermissionPrompt::MCP_MARK) && has_server(name)).then_some(name)
}

fn has_server(name: &str) -> bool {
    name.split_once('—').is_some_and(|(server, _)| !is_blank(server))
}

/// Whether `other` names the tool of the name row. Claude Code cuts both names at the right edge.
fn is_same_tool(name: &str, other: &str) -> bool {
    let start = other
        .strip_suffix(" Tool:")
        .or_else(|| other.strip_suffix('…'))
        .unwrap_or(other);
    has_server(start) && name.starts_with(start)
}

/// The text of the server below the arguments, empty when there is none. `None` means an unknown row.
fn server_text(below: &[&[String]], name: &str) -> Option<String> {
    let text = match below {
        [text @ .., last] if is_name_row(last, name) => text,
        _ => below,
    };
    match text {
        [] => Some(String::new()),
        [[about, rows @ ..]] if is_same_tool(name, about.trim_end().strip_prefix(" About the ")?) => quoted_text(rows),
        _ => None,
    }
}

/// ` │ This tool: <name>`, which Claude Code draws below an empty row when no answer holds the name.
fn is_name_row(rows: &[String], name: &str) -> bool {
    quoted_text(rows).is_some_and(|text| {
        text.strip_prefix("This tool: ")
            .is_some_and(|other| other == name || is_same_tool(name, other))
    })
}

/// Joins the rows behind the ` │` that Claude Code draws. The hint that a part is hidden stays.
fn quoted_text(rows: &[String]) -> Option<String> {
    let (rows, hint) = match rows {
        [rows @ .., last] if last.trim_end() == CUT_TEXT_HINT => (rows, trim_spaces(last)),
        _ => (rows, ""),
    };
    let text: Option<Vec<&str>> = rows.iter().map(|row| row.strip_prefix(" │").map(trim_spaces)).collect();
    let mut text = text.filter(|text| !text.is_empty())?;
    text.push(hint);
    text.retain(|part| !part.is_empty());
    Some(text.join(" "))
}

/// The rows between empty rows. An empty row in the text of the server has a ` │`.
fn parts(rows: &[String]) -> Vec<&[String]> {
    rows.split(|row| is_blank(row))
        .filter(|part| !part.is_empty())
        .collect()
}

fn is_blank(row: &str) -> bool {
    row.trim().is_empty()
}

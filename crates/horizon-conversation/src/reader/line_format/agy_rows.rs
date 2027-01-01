//! Row marks that only Agy draws.

use super::LineBullet;
use crate::model::{AgentKind, PERSON_SHELL_TOOL_NAME};
use crate::reader::agent_common::{AGENT_TOOL_VERBS, has_bold_text, is_heavy_rail, split_verb_arg};
use crate::reader::common::{ActiveBlock, parse_tool_call, pending_preview, trim_spaces};
use crate::reader::input::{CellAttributes, TerminalLine};
use crate::reader::permission::is_prompt_option_line_in_list;
use crate::reader::timing::is_duration_token;

/// Agy draws a running tool with a dot that blinks between `●` and `○`.
const BLINK_FRAME: &str = "○ ";
/// The key hint at the end of a tool row. It is not a part of the tool.
const EXPAND_HINT: &str = " (ctrl+o to expand)";

/// Strip the dot of an Agy tool or reply row, also in its blink frame.
pub(super) fn strip_agy_dot(lead: &str) -> Option<&str> {
    ["● ", "⏺ ", BLINK_FRAME].iter().find_map(|dot| lead.strip_prefix(dot))
}

/// Read a row with the dot of a tool or a reply. `lead` is the row with its
/// dot and `rest` the text after it.
pub(super) fn agy_bullet(lead: &str, rest: &str) -> Option<LineBullet> {
    let row = rest.strip_suffix(EXPAND_HINT).unwrap_or(rest);
    if let Some(command) = agy_command(row) {
        return Some(command);
    }
    let own_tool = agy_tool(row);
    if own_tool.is_none()
        && let Some((name, arg, closed)) = parse_tool_call(row)
    {
        return Some(LineBullet {
            closed,
            ..LineBullet::tool(name, arg)
        });
    }
    if let Some((verb, arg)) = own_tool.or_else(|| split_verb_arg(row, AGENT_TOOL_VERBS, true)) {
        return Some(LineBullet::tool(verb, arg));
    }
    // Only a tool row takes the blink frame: `○ Thought for …` and other
    // rows with that mark are not replies (CONV-143).
    (!lead.starts_with(BLINK_FRAME)).then(|| LineBullet::text(rest.to_owned()))
}

/// Keep the visible work label before a tool and the count between two tools.
/// Neither row is a call, a result or a message from the agent (CONV-172).
pub(super) fn activity_label(
    rows: &[String],
    idx: usize,
    line: &TerminalLine,
    active: Option<&ActiveBlock>,
) -> Option<String> {
    let row = &rows[idx];
    if !row.starts_with(['…', '○']) || line.has_links() {
        return None;
    }
    let next = rows.get(idx + 1)?;
    if let Some(rest) = row.strip_prefix("○ Thought for ") {
        if row.ends_with(EXPAND_HINT) {
            return None;
        }
        let (duration, detail) = rest.strip_suffix(')')?.split_once(" (")?;
        let detail = trim_spaces(detail);
        return (is_duration_token(duration) && !detail.is_empty() && is_tool_row(next))
            .then(|| pending_preview(&format!("{detail} · {duration}"), false));
    }
    // A result hook and its continuation rows still belong to the previous tool.
    if !active.is_some_and(ActiveBlock::is_tool_or_result) || rows[idx.checked_sub(1)?].is_empty() {
        return None;
    }
    let label = row.strip_prefix("… ")?.strip_suffix(" …")?;
    let (count, rest) = label.split_once(" more ")?;
    let number = parse_count(count)?;
    if count.starts_with('0') {
        return None;
    }
    let suffix = rest.strip_prefix(if number == 1 { "action" } else { "actions" })?;
    if !suffix.is_empty() {
        let detail = suffix.strip_prefix(" (")?.strip_suffix(')')?;
        if trim_spaces(detail).is_empty() {
            return None;
        }
    }
    is_tool_row(next).then(|| pending_preview(label, false))
}

fn is_tool_row(row: &str) -> bool {
    strip_agy_dot(row)
        .and_then(|rest| agy_bullet(row, trim_spaces(rest)))
        .is_some_and(|bullet| bullet.tool_name.is_some())
}

/// One command stands in parentheses, and a failed one has a word after it:
/// `Ran (ls beds) failed`. The parentheses are not a part of the command.
fn agy_command(rest: &str) -> Option<LineBullet> {
    let (verb, shown) = rest.split_once(' ')?;
    let done = shown.strip_suffix(" failed");
    let command = done.unwrap_or(shown).strip_prefix('(')?.strip_suffix(')')?;
    (matches!(verb, "Ran" | "Running") && !command.is_empty()).then(|| LineBullet {
        has_failed: done.is_some(),
        ..LineBullet::tool(verb.to_owned(), command.to_owned())
    })
}

/// The tool rows of Agy 1.6 that the shared verbs do not include, with the
/// shell command of the person. A reply can start with these words, thus the
/// full form counts (CONV-143).
fn agy_tool(rest: &str) -> Option<(String, String)> {
    let (verb, arg) = rest.split_once(' ')?;
    let counts_files = || {
        arg.split_once(' ')
            .is_some_and(|(count, files)| is_number(count) && files.starts_with("file"))
    };
    match verb {
        "!" => Some((PERSON_SHELL_TOOL_NAME.to_owned(), arg.to_owned())),
        "Editing" | "Exploring" if counts_files() => Some((verb.to_owned(), arg.to_owned())),
        "Spawning" | "Spawned" | "Messaging" | "Messaged" if is_count_of(arg, &["subagent"]) => {
            Some((verb.to_owned(), arg.to_owned()))
        }
        "Checking" | "Killing" | "Killed" if is_count_of(arg, &["task"]) => Some((verb.to_owned(), arg.to_owned())),
        "Listing" if arg == "tasks" => Some((verb.to_owned(), arg.to_owned())),
        "Scheduling" | "Scheduled" if is_count_of(arg, &["timer", "cron"]) => Some((verb.to_owned(), arg.to_owned())),
        "Used" if !arg.is_empty() && arg.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') => {
            Some((arg.to_owned(), String::new()))
        }
        _ => None,
    }
}

/// `2 subagents` alone or with a detail in parentheses. A sentence goes on.
fn is_count_of(arg: &str, nouns: &[&str]) -> bool {
    arg.split_once(' ').is_some_and(|(count, rest)| {
        let detail = nouns.iter().find_map(|noun| rest.strip_prefix(noun));
        is_number(count)
            && detail
                .map(|rest| rest.strip_prefix('s').unwrap_or(rest))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(" ("))
    })
}

pub(super) fn parse_count(text: &str) -> Option<u32> {
    if !is_number(text) {
        return None;
    }
    text.parse().ok()
}

pub(super) fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// The question that Agy repeats above the answer of the person. The program
/// draws its mark in bold, so `? ` in a message or a reply does not count.
pub(super) fn agy_question_text<'a>(kind: AgentKind, plain: &'a str, line: &TerminalLine) -> Option<&'a str> {
    let text = plain.strip_prefix("? ").filter(|_| kind == AgentKind::Agy)?;
    let has_bold_mark = line
        .runs
        .first()
        .is_some_and(|run| run.start == 0 && run.attributes.contains(CellAttributes::BOLD));
    let text = trim_spaces(text);
    (line.has_ansi() && has_bold_mark && !text.is_empty()).then_some(text)
}

fn agy_person_text(plain: &str) -> Option<&str> {
    let rest = plain.strip_prefix("> ").or_else(|| plain.strip_prefix(">\u{00A0}"))?;
    Some(trim_spaces(rest)).filter(|text| !text.is_empty())
}

pub(super) fn is_agy_person_start(plain: &str) -> bool {
    agy_person_text(plain).is_some()
}

/// Agy draws a sent prompt in bold. The cursor of its menus has the same mark
/// and is not bold, so the style tells `> 1. …` of a prompt from an option.
pub(in crate::reader) fn is_proved_agy_person_line(plain: &str, line: &TerminalLine) -> bool {
    is_agy_person_start(plain) && has_bold_text(line)
}

/// The text of a sent prompt on row `idx`. Without the style of a prompt, a
/// row in a list of options is not one.
pub(super) fn agy_person<'a>(
    plain: &'a str,
    line: &TerminalLine,
    plain_slice: &[String],
    idx: usize,
    body_end: usize,
) -> Option<&'a str> {
    let text = agy_person_text(plain)?;
    (has_bold_text(line) || !is_prompt_option_line_in_list(plain_slice, idx, body_end, &['>', '❯', '›']))
        .then_some(text)
}

pub(super) fn strip_agy_dismiss_tips(plain_slice: &mut [String], body_end: usize) -> Option<usize> {
    let mut trailing_rail_start = None;
    let mut row = 0;
    while row < body_end {
        let run = plain_slice[row..body_end]
            .iter()
            .take_while(|line| is_heavy_rail(line))
            .count();
        if run > 0 {
            if plain_slice[row..row + run]
                .iter()
                .any(|line| line.ends_with("esc to dismiss"))
            {
                for line in &mut plain_slice[row..row + run] {
                    line.clear();
                }
            } else if row + run >= body_end {
                trailing_rail_start = Some(row);
            }
        }
        row += run.max(1);
    }
    trailing_rail_start
}

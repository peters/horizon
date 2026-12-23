//! Row marks that only Agy draws.

use crate::model::{AgentKind, PERSON_SHELL_TOOL_NAME};
use crate::reader::agent_common::is_heavy_rail;
use crate::reader::common::trim_spaces;
use crate::reader::input::{CellAttributes, TerminalLine};

/// Agy draws a running tool with a dot that blinks between `●` and `○`.
const BLINK_FRAME: &str = "○ ";

/// Strip the dot of an Agy tool or reply row, also in its blink frame.
pub(super) fn strip_agy_dot(lead: &str) -> Option<&str> {
    ["● ", "⏺ ", BLINK_FRAME].iter().find_map(|dot| lead.strip_prefix(dot))
}

/// Only a tool row takes the blink frame: `○ Thought for …` and other
/// rows with that mark are not replies (CONV-143).
pub(super) fn is_agy_blink_frame(kind: AgentKind, lead: &str) -> bool {
    kind == AgentKind::Agy && lead.starts_with(BLINK_FRAME)
}

/// The tool rows of Agy 1.6 that the shared verbs do not include, with the
/// shell command of the person. A reply can start with these words, thus the
/// full form counts (CONV-143).
pub(super) fn agy_tool(rest: &str) -> Option<(String, String)> {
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

pub(super) fn is_agy_person_start(plain: &str) -> bool {
    plain
        .strip_prefix("> ")
        .or_else(|| plain.strip_prefix(">\u{00A0}"))
        .is_some_and(|rest| !trim_spaces(rest).is_empty())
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

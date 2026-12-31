//! The rows of one Codex tool call: the later lines of a command, the diff of
//! a file change and the web actions.
//!
//! Codex shows one tool call as one cell. A command of two or more lines has
//! a `  │ ` row for each later line. A file change has a header with the
//! change count `(+A -R)` and its diff rows below, and a change of two or
//! more files has a `  └ path (+a -r)` row for each file. A web action is
//! one row with a bold label from a fixed set.

use crate::model::PERSON_SHELL_TOOL_NAME;
use std::borrow::Cow;

use super::LineFormatState;
use super::codex_tool_header::{is_codex_command_header, is_codex_styled_tool_header};
use crate::model::AgentKind;
use crate::reader::agent_common::{AGENT_TOOL_VERBS, MAX_RESULT_HOOK_INDENT, parse_result_hook, split_verb_arg};
use crate::reader::common::{ActiveBlock, PrefixCut, PrefixKind, cut_line_prefix, trim_spaces};
use crate::reader::input::{
    CellAttributes, ReaderLimits, TerminalColor, TerminalLine, clamp_utf8, is_neutral_foreground,
};
use crate::reader::layout::CODE_MARK;
use crate::reader::program_notices::strip_program_key_hint_plain_and_raw;

const BULLET: &str = "• ";
const COMMAND_RAIL: &str = "  │";
const COMMAND_VERBS: [&str; 4] = ["Ran", "Running", "Started", PERSON_SHELL_TOOL_NAME];
/// The label of a command that the person ran with `!` in the input box.
const PERSON_COMMAND_LABEL: &str = "You ran";
/// The verb of a command that Codex left running in a background terminal.
/// The shared verb list does not have it, because a reply of another agent
/// can start with the same word. Only the styled tool header proves it.
const BACKGROUND_COMMAND_VERB: &str = "Started";
/// The label of a row that sends input to a background terminal or to a
/// subagent.
const INTERACTION_LABEL: &str = "Interacted with";
/// The labels of a row that tells what happened to a subagent. The path of
/// the subagent in backticks is the only text after the label.
const SUBAGENT_LABELS: [&str; 3] = ["Started", "Interrupted", "Completed"];
/// The label of the row above the questions that the person answered.
const QUESTIONS_LABEL: &str = "Questions";
const QUESTION_ROW: &str = "  • ";
const FILE_CHANGE_VERBS: [&str; 3] = ["Added", "Deleted", "Edited"];
const DIFF_ROW_PREFIX: PrefixKind<'static> = PrefixKind::Padding { max_spaces: 4 };
const CODEX_RESULT_HOOK: PrefixKind<'static> = PrefixKind::Marker {
    max_indent: MAX_RESULT_HOOK_INDENT,
    glyphs: &['└'],
    require_space_after_glyph: true,
    max_padding: 1,
};
const DIFF_ROW_INDENT: &str = "    ";
/// The header search reads at most this number of command rows.
const MAX_COMMAND_ROWS: usize = 64;
/// The labels of the Codex web cell. A label that starts with another label
/// comes first.
const WEB_ACTIONS: [&str; 11] = [
    "Browsing the web",
    "Searched the web",
    "Searching the web",
    "Opened page",
    "Opening page",
    "Searched for",
    "Searched page",
    "Searching for",
    "Searching page",
    "Opened",
    "Opening",
];

/// Read the text after a Codex bullet as a tool header and return the name
/// and the argument of the tool call.
pub(super) fn codex_tool_header(
    rest: &str,
    terminal_line: &TerminalLine,
    plain_slice: &[String],
    idx: usize,
    body_end: usize,
) -> Option<(String, String)> {
    if let Some(action) = web_action(rest, terminal_line)
        .or_else(|| interaction(rest, terminal_line))
        .or_else(|| subagent_activity(rest, terminal_line))
        .or_else(|| answered_questions(rest, terminal_line))
    {
        return Some(action);
    }
    let (verb, arg) = person_command(rest)
        .or_else(|| split_verb_arg(rest, AGENT_TOOL_VERBS, false))
        .or_else(|| split_verb_arg(rest, &[BACKGROUND_COMMAND_VERB], true))?;
    if verb.eq_ignore_ascii_case(BACKGROUND_COMMAND_VERB) && !is_codex_command_header(terminal_line, &verb, &arg) {
        return None;
    }
    if verb == PERSON_SHELL_TOOL_NAME {
        return is_codex_command_header(terminal_line, PERSON_COMMAND_LABEL, &arg).then_some((verb, arg));
    }
    let is_command = is_verb(&verb, &COMMAND_VERBS);
    let mut next = idx + 1;
    if is_command {
        let limit = body_end.min(next + MAX_COMMAND_ROWS);
        while next < limit && command_row(&plain_slice[next]).is_some() {
            next += 1;
        }
    }
    let has_result_hook = (next..body_end.min(next + 2))
        .find(|&j| !plain_slice[j].is_empty())
        .is_some_and(|row| parse_result_hook(&plain_slice[row]).is_some());
    let has_diff = is_file_change(&verb, &arg)
        && (is_styled_file_change(terminal_line, &verb)
            || (next < body_end && is_diff_row(&unmarked(&plain_slice[next]))));
    let has_program_style = if is_command {
        is_codex_command_header(terminal_line, &verb, &arg)
    } else {
        is_codex_styled_tool_header(terminal_line, &verb, &arg)
    };
    (has_result_hook || has_diff || has_program_style).then_some((verb, arg))
}

impl LineFormatState<'_, '_> {
    /// Put the result row that `cut` gives in the active result.
    pub(super) fn append_result_row(
        &mut self,
        cut: &PrefixCut<'_>,
        plain: &str,
        terminal_line: &TerminalLine,
        line_no: u64,
    ) {
        let (plain_part, raw_line) = cut.split_plain_and_raw(plain, terminal_line, self.builder.is_dry_run());
        let (clean_plain, clean_raw) = strip_program_key_hint_plain_and_raw(plain_part, &raw_line, Some(terminal_line));
        self.builder.append_result(clean_plain, &clean_raw, line_no);
    }

    /// Cut the result hook. Codex writes one space after `└`, and the spaces
    /// after that one are output (CONV-353).
    pub(super) fn result_hook<'p>(&self, plain: &'p str) -> Option<PrefixCut<'p>> {
        if self.kind == AgentKind::Codex {
            cut_line_prefix(plain, CODEX_RESULT_HOOK).or_else(|| parse_result_hook(plain))
        } else {
            parse_result_hook(plain)
        }
    }

    /// Take a row that continues the active Codex tool call: a later line of
    /// its command, a row of its diff or the row of its next file.
    pub(super) fn try_codex_tool_row(&mut self, plain: &str, terminal_line: &TerminalLine, line_no: u64) -> bool {
        if self.kind != AgentKind::Codex {
            return false;
        }
        let plain = unmarked(plain);
        match self.builder.active.as_mut() {
            Some(ActiveBlock::Tool { name, arg, .. }) if is_verb(name, &COMMAND_VERBS) => {
                let Some(line) = command_row(&plain) else {
                    return false;
                };
                if arg.len() < ReaderLimits::MAX_TEXT_BYTES {
                    arg.push('\n');
                    let remaining = ReaderLimits::MAX_TEXT_BYTES.saturating_sub(arg.len());
                    arg.push_str(clamp_utf8(line, remaining));
                }
                true
            }
            Some(ActiveBlock::Tool { name, arg, .. }) if is_file_change(name, arg) && is_diff_row(&plain) => {
                self.append_result_cut(cut_line_prefix(&plain, DIFF_ROW_PREFIX), &plain, terminal_line, line_no)
            }
            Some(ActiveBlock::Tool { name, .. }) if name == QUESTIONS_LABEL && plain.starts_with(QUESTION_ROW) => {
                self.append_result_cut(cut_line_prefix(&plain, DIFF_ROW_PREFIX), &plain, terminal_line, line_no)
            }
            Some(ActiveBlock::Result { .. }) => {
                let cut = if is_diff_row(&plain) {
                    cut_line_prefix(&plain, DIFF_ROW_PREFIX)
                } else {
                    parse_result_hook(&plain).filter(|cut| ends_with_change_count(cut.body))
                };
                self.append_result_cut(cut, &plain, terminal_line, line_no)
            }
            _ => false,
        }
    }

    fn append_result_cut(
        &mut self,
        cut: Option<PrefixCut<'_>>,
        plain: &str,
        terminal_line: &TerminalLine,
        line_no: u64,
    ) -> bool {
        let Some(cut) = cut else {
            return false;
        };
        self.append_result_row(&cut, plain, terminal_line, line_no);
        true
    }
}

fn unmarked(plain: &str) -> Cow<'_, str> {
    if plain.contains(CODE_MARK) {
        Cow::Owned(plain.replace(CODE_MARK, ""))
    } else {
        Cow::Borrowed(plain)
    }
}

fn is_verb(name: &str, verbs: &[&str]) -> bool {
    verbs.iter().any(|verb| name.eq_ignore_ascii_case(verb))
}

/// Return the command text of a `  │ ` row.
fn command_row(plain: &str) -> Option<&str> {
    let line = plain.strip_prefix(COMMAND_RAIL)?;
    if line.is_empty() {
        Some(line)
    } else {
        line.strip_prefix(' ')
    }
}

fn is_file_change(verb: &str, arg: &str) -> bool {
    is_verb(verb, &FILE_CHANGE_VERBS) && ends_with_change_count(arg)
}

/// Return `true` when `text` ends with the change count `(+A -R)`.
fn ends_with_change_count(text: &str) -> bool {
    let is_number = |digits: &str| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    text.strip_suffix(')')
        .and_then(|head| head.rsplit_once(" (+"))
        .and_then(|(_, counts)| counts.split_once(" -"))
        .is_some_and(|(added, removed)| is_number(added) && is_number(removed))
}

/// Return `true` for a diff row: the indent, a line number, then the sign or
/// a space and the line text.
fn is_diff_row(plain: &str) -> bool {
    let Some(row) = plain.strip_prefix(DIFF_ROW_INDENT) else {
        return false;
    };
    let number = row.trim_start_matches(' ');
    let digits = number.bytes().take_while(u8::is_ascii_digit).count();
    let after = &number[digits..];
    digits > 0
        && (after.is_empty()
            || after
                .strip_prefix(' ')
                .is_some_and(|line| line.is_empty() || line.starts_with(['+', '-', ' '])))
}

/// Return `true` when the header of a file change has the style of the
/// program: the verb is bold in the default color and the count of added
/// lines has a color. A change without lines has no diff row below it.
fn is_styled_file_change(line: &TerminalLine, verb: &str) -> bool {
    let verb_start = BULLET.len();
    let verb_end = verb_start + verb.len();
    let Some(added) = line.text.rfind(" (+").map(|at| at + " (".len()) else {
        return false;
    };
    line.text.starts_with(BULLET)
        && line.text.get(verb_start..verb_end) == Some(verb)
        && is_program_bold(line, verb_start, verb_end)
        && line
            .runs
            .iter()
            .any(|run| run.start <= added && added < run.end && run.fg != TerminalColor::DefaultForeground)
}

/// Return `true` when each run in the byte range is bold in the default
/// color or the theme's neutral text color, the form of a label that the
/// program writes.
pub(super) fn is_program_bold(line: &TerminalLine, start: usize, end: usize) -> bool {
    let mut runs = line.runs.iter().filter(|run| run.end > start && run.start < end);
    let is_label = |attributes: CellAttributes, fg: TerminalColor| {
        attributes.contains(CellAttributes::BOLD)
            && !attributes.intersects(CellAttributes::DIM | CellAttributes::ITALIC)
            && is_neutral_foreground(fg)
    };
    line.has_ansi() && runs.clone().next().is_some() && runs.all(|run| is_label(run.attributes, run.fg))
}

/// Read a row of the Codex web cell. The label is bold in the default color
/// and the detail is not bold. The space after the bullet is not dim: the
/// bullet of a reply is dim together with its space, and a bold word of a
/// reply can have the default color.
fn web_action(rest: &str, line: &TerminalLine) -> Option<(String, String)> {
    let label = WEB_ACTIONS.iter().find(|label| {
        rest.strip_prefix(**label)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with(' '))
    })?;
    let label_start = BULLET.len();
    let label_end = label_start + label.len();
    let space = label_start - 1;
    let is_reply_or_bold_detail = line.runs.iter().any(|run| {
        let has_space = run.start <= space && space < run.end;
        let has_detail = line
            .text
            .get(run.start.max(label_end)..run.end)
            .is_some_and(|text| !trim_spaces(text).is_empty());
        (has_space && run.attributes.contains(CellAttributes::DIM))
            || (has_detail && run.attributes.contains(CellAttributes::BOLD))
    });
    if !line.text.starts_with(BULLET)
        || line.text.get(label_start..label_end) != Some(*label)
        || !is_program_bold(line, label_start, label_end)
        || is_reply_or_bold_detail
    {
        return None;
    }
    let detail = trim_spaces(&rest[label.len()..]);
    let detail = if label.ends_with("the web") {
        detail.strip_prefix("for ").unwrap_or(detail)
    } else {
        detail
    };
    Some(((*label).to_owned(), detail.to_owned()))
}

/// Read `• You ran <command>`, the row of a command that the person ran.
/// The caller proves the style, because a reply can start with these words.
fn person_command(rest: &str) -> Option<(String, String)> {
    let command = trim_spaces(rest.strip_prefix(PERSON_COMMAND_LABEL)?.strip_prefix(' ')?);
    (!command.is_empty()).then(|| (PERSON_SHELL_TOOL_NAME.to_owned(), command.to_owned()))
}

/// Read the row that sends input to a background terminal:
/// ``• Interacted with `<terminal>` ``, with an optional `` , sent `<input>` ``.
fn interaction(rest: &str, line: &TerminalLine) -> Option<(String, String)> {
    quoted_activity(rest, line, INTERACTION_LABEL)
}

/// Read a row that tells what happened to a subagent, for example
/// ``• Completed `/root/tide` ``.
fn subagent_activity(rest: &str, line: &TerminalLine) -> Option<(String, String)> {
    SUBAGENT_LABELS
        .iter()
        .find_map(|label| quoted_activity(rest, line, label))
        .filter(|(_, detail)| detail.matches('`').count() == 2)
}

/// Read a label and the text in backticks after it. The label is bold in the
/// default color. The program writes the backticks in a colored run that is
/// not bold; a reply shows code without its backticks.
fn quoted_activity(rest: &str, line: &TerminalLine, label: &str) -> Option<(String, String)> {
    let detail = rest.strip_prefix(label)?.strip_prefix(' ')?;
    let label_start = BULLET.len();
    let label_end = label_start + label.len();
    let detail_start = label_end + 1;
    let detail = trim_spaces(detail);
    let is_quoted = detail.len() > 2 && detail.starts_with('`') && detail.ends_with('`');
    let detail_has_bold = line.runs.iter().any(|run| {
        run.end > detail_start
            && run.attributes.contains(CellAttributes::BOLD)
            && line
                .text
                .get(run.start.max(detail_start)..run.end)
                .is_some_and(|text| !trim_spaces(text).is_empty())
    });
    let opening_tick = detail_start + line.text.get(detail_start..)?.find('`')?;
    let tick_is_colored = line
        .runs
        .iter()
        .any(|run| run.start <= opening_tick && opening_tick < run.end && run.fg != TerminalColor::DefaultForeground);
    (line.text.starts_with(BULLET)
        && line.text.get(label_start..label_end) == Some(label)
        && is_program_bold(line, label_start, label_end)
        && is_quoted
        && !detail_has_bold
        && tick_is_colored)
        .then(|| (label.to_owned(), detail.to_owned()))
}

/// Read `• Questions <n>/<m> answered`. Codex prints it with the questions
/// and the answers of the person when a question form closes. The label is
/// bold and the count is dim, and the space after the bullet is not dim.
fn answered_questions(rest: &str, line: &TerminalLine) -> Option<(String, String)> {
    let detail = rest.strip_prefix(QUESTIONS_LABEL)?.strip_prefix(' ')?;
    let (count, tail) = detail.split_once(" answered")?;
    let is_number = |digits: &str| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    let label_start = BULLET.len();
    let label_end = label_start + QUESTIONS_LABEL.len();
    let count_end = line.text.len().checked_sub(tail.len())?;
    let has_dim = |start: usize, end: usize| {
        line.runs
            .iter()
            .filter(|run| run.end > start && run.start < end)
            .all(|run| run.attributes.contains(CellAttributes::DIM))
    };
    (line.text.starts_with(BULLET)
        && count
            .split_once('/')
            .is_some_and(|(answered, total)| is_number(answered) && is_number(total))
        && (tail.is_empty() || tail.starts_with(" ("))
        && is_program_bold(line, label_start, label_end)
        && !has_dim(label_start - 1, label_start)
        && has_dim(label_end + 1, count_end))
    .then(|| (QUESTIONS_LABEL.to_owned(), detail.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::{command_row, ends_with_change_count, is_diff_row, web_action};
    use crate::reader::input::TerminalLine;

    #[test]
    fn change_count_needs_both_numbers_at_the_end() {
        assert!(ends_with_change_count("demo.txt (+1 -0)"));
        assert!(ends_with_change_count("2 files (+12 -340)"));
        assert!(ends_with_change_count("old.txt → new.txt (+0 -0)"));
        for text in [
            "demo.txt",
            "demo.txt (+1)",
            "demo.txt (+ -1)",
            "demo.txt (+a -1)",
            "demo.txt (+1 -0) now",
        ] {
            assert!(!ends_with_change_count(text), "{text}");
        }
    }

    #[test]
    fn diff_row_has_the_indent_a_line_number_and_a_sign() {
        for row in ["    1 +Pear", "    12 -Plum", "     7  same", "    3", "    3 "] {
            assert!(is_diff_row(row), "{row}");
        }
        for row in [
            "  1 +Pear",
            "    Pear",
            "    1.5 +Pear",
            "    1) first",
            "    +Pear",
            "1 +Pear",
        ] {
            assert!(!is_diff_row(row), "{row}");
        }
    }

    #[test]
    fn command_row_gives_the_text_after_the_rail() {
        assert_eq!(command_row("  │ printf b"), Some("printf b"));
        assert_eq!(command_row("  │   --flag"), Some("  --flag"));
        assert_eq!(command_row("  │"), Some(""));
        assert_eq!(command_row("  │printf"), None);
        assert_eq!(command_row("│ printf b"), None);
        assert_eq!(command_row("  └ printf b"), None);
    }

    #[test]
    fn web_action_needs_the_style_of_the_program() {
        let read = |raw: &str| {
            let line = TerminalLine::from_raw(raw);
            web_action(line.text.strip_prefix("• ").unwrap_or(&line.text), &line)
        };
        assert_eq!(
            read("\x1b[2m•\x1b[0m \x1b[1mSearched the web\x1b[0m for pears"),
            Some(("Searched the web".to_owned(), "pears".to_owned()))
        );
        assert_eq!(
            read("\x1b[2m•\x1b[0m \x1b[1mOpened page\x1b[0m https://example.org"),
            Some(("Opened page".to_owned(), "https://example.org".to_owned()))
        );
        for raw in [
            "• Searched the web for pears",
            "\x1b[2m• \x1b[0;1mSearched the web\x1b[0m for pears",
            "\x1b[2m•\x1b[0m \x1b[1;38;5;1mSearched the web\x1b[0m for pears",
            "\x1b[2m•\x1b[0m \x1b[1mSearched the web for pears\x1b[0m",
            "\x1b[2m•\x1b[0m \x1b[1mSearched the website\x1b[0m",
            "\x1b[2m•\x1b[0m \x1b[1mOpened\x1b[0mness",
        ] {
            assert_eq!(read(raw), None, "{raw}");
        }
    }
}

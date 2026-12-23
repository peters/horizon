//! The forms that Agy 1.6.2 opens in place of its composer: permissions,
//! questions, menus and the trust prompt.
//!
//! A form is a bold heading above a full-width rule, its content and one block
//! of key hints directly above the footer. The program alone writes bold text
//! from the first column, so a command or an option label cannot act as a
//! heading or as the title above the options.

mod menu;
mod options;
mod question;

use crate::model::{DocumentLimits, PermissionPrompt, PermissionPromptField, PermissionPromptKind};
use crate::reader::input::{CellAttributes, TerminalLine};
use crate::reader::raw::RawQuestionState;
use crate::reader::wrap::str_display_width;

use super::body::{build_bounded_code, trim_outer_blank_lines};
use super::{build_numbered_prompt_options, clamp_text};
use options::{join_wrapped, option_block, push_wrapped};

const HEADING_SCAN_ROWS: usize = 400;

pub(crate) struct AgyForm {
    /// First row that belongs to the form and not to the conversation.
    pub start: usize,
    pub content: AgyFormContent,
}

pub(crate) enum AgyFormContent {
    Prompt(PermissionPrompt),
    Question(RawQuestionState),
}

/// Rows of an open panel form, from its heading to its key hints.
struct Panel<'a> {
    terminal: &'a [TerminalLine],
    plain: &'a [String],
    heading: usize,
    /// First row below the rule of the heading.
    body: usize,
    /// First row of the key hints.
    hint: usize,
    /// Columns of the terminal, from the rule.
    width: usize,
}

/// The form that has the keyboard at the end of an Agy terminal.
pub(crate) fn open_agy_form(terminal: &[TerminalLine], plain: &[String]) -> Option<AgyForm> {
    let last = plain.iter().rposition(|line| !line.trim().is_empty())?;
    // A narrow terminal cuts `esc to cancel`.
    if !plain[last].starts_with("esc to ") {
        return menu::open_menu(plain, last).or_else(|| menu::open_trust_prompt(plain, last));
    }
    let panel = Panel::above(terminal, plain, last)?;
    let title = plain[panel.heading].trim();
    if title == question::HEADING {
        return Some(AgyForm {
            start: question::form_start(&panel),
            content: AgyFormContent::Question(question::read(&panel)),
        });
    }
    let prompt = panel.permission(title).unwrap_or_else(|| panel.not_understood(title));
    Some(AgyForm {
        start: panel.heading,
        content: AgyFormContent::Prompt(prompt),
    })
}

fn is_bold_row(line: &TerminalLine) -> bool {
    let end = line.text.trim_end().len();
    let mut runs = line.runs.iter().filter(|run| run.start < end).peekable();
    line.has_ansi() && runs.peek().is_some() && runs.all(|run| run.attributes.contains(CellAttributes::BOLD))
}

pub(crate) fn is_full_rule(row: &str) -> bool {
    row.chars().count() >= 8 && row.chars().all(|ch| ch == '─')
}

fn is_form_hint(row: &str) -> bool {
    let row = row.trim_start();
    row.starts_with("↑/↓ Navigate")
        || row.starts_with("enter Submit")
        || row.starts_with("enter confirm")
        || row.contains("esc back")
}

impl<'a> Panel<'a> {
    fn above(terminal: &'a [TerminalLine], plain: &'a [String], footer: usize) -> Option<Self> {
        let hint = plain[..footer]
            .iter()
            .rposition(|line| line.trim().is_empty())
            .map_or(0, |blank| blank + 1);
        if !plain[hint..footer].iter().any(|row| is_form_hint(row)) {
            return None;
        }
        let heading = (hint.saturating_sub(HEADING_SCAN_ROWS)..hint.saturating_sub(1))
            .rev()
            .find(|&row| {
                !plain[row].is_empty()
                    && !plain[row].starts_with(' ')
                    && is_full_rule(&plain[row + 1])
                    && terminal.get(row).is_some_and(is_bold_row)
            })?;
        Some(Self {
            terminal,
            plain,
            heading,
            body: heading + 2,
            hint,
            width: str_display_width(&plain[heading + 1]),
        })
    }

    /// First row of the bold block that ends directly above `row`, without a
    /// blank row between them.
    fn bold_block_above(&self, row: usize) -> usize {
        (self.body..row)
            .rev()
            .take_while(|&above| !self.plain[above].starts_with(' ') && is_bold_row(&self.terminal[above]))
            .last()
            .unwrap_or(row)
    }

    fn permission(&self, heading: &str) -> Option<PermissionPrompt> {
        // Another hint shows an open text field, where a digit is text.
        if !self.plain[self.hint].trim_start().starts_with("↑/↓ Navigate") {
            return None;
        }
        let (first, options) = option_block(self, self.body)?;
        let title_row = self.bold_block_above(first);
        let title = join_wrapped(&self.plain[title_row..first], self.width);
        if !title.ends_with('?')
            || options.len() > DocumentLimits::MAX_PERMISSION_OPTIONS
            || !options
                .iter()
                .all(|option| option.label.starts_with("Yes") || option.label.starts_with("No"))
        {
            return None;
        }
        let rows = &self.plain[self.body..title_row];
        let (kind, details) = if let Some(at) = rows.iter().position(|row| row == "Requesting permission for:") {
            let kind = if heading == "Command" {
                PermissionPromptKind::Command
            } else {
                PermissionPromptKind::Tool
            };
            let language = (kind == PermissionPromptKind::Command).then_some("bash");
            let code = build_bounded_code(language, &command_lines(&rows[at + 1..], self.width));
            (
                kind,
                Details {
                    code,
                    ..Details::default()
                },
            )
        } else if let Some(details) = edit_details(rows, self.width) {
            (PermissionPromptKind::Edit, details)
        } else if let Some(fields) = field_rows(rows, self.width) {
            let details = Details {
                fields,
                ..Details::default()
            };
            (PermissionPromptKind::Tool, details)
        } else {
            let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
            let code = build_bounded_code(None, &trim_outer_blank_lines(&rows));
            (
                PermissionPromptKind::Tool,
                Details {
                    code,
                    ..Details::default()
                },
            )
        };
        let (options, default_option) = build_numbered_prompt_options(&options);
        Some(PermissionPrompt {
            kind,
            title: clamp_text(&title),
            target: details.target,
            environment: None,
            description: (kind == PermissionPromptKind::Tool).then(|| clamp_text(heading)),
            fields: details.fields,
            code: details.code,
            options,
            default_option,
        })
    }

    /// The form owns the keyboard, but its options are not proved. The card
    /// shows its text and opens the terminal.
    fn not_understood(&self, heading: &str) -> PermissionPrompt {
        let rows: Vec<&str> = self.plain[self.body..self.hint].iter().map(String::as_str).collect();
        let is_view = self.plain[self.hint..].iter().any(|row| row.contains("esc back"));
        PermissionPrompt {
            kind: if is_view {
                PermissionPromptKind::AgentOverlay
            } else {
                PermissionPromptKind::Unknown
            },
            title: clamp_text(heading),
            target: None,
            environment: None,
            description: None,
            fields: Vec::new(),
            code: build_bounded_code(None, &trim_outer_blank_lines(&rows)),
            options: Vec::new(),
            default_option: None,
        }
    }
}

#[derive(Default)]
struct Details {
    target: Option<String>,
    fields: Vec<PermissionPromptField>,
    code: Option<crate::model::PermissionPromptCode>,
}

/// Agy indents each line of a command by three columns. A line that is too
/// long continues in the first column.
fn command_lines(rows: &[String], width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut previous = "";
    for row in rows {
        match (row.strip_prefix("   "), lines.last_mut()) {
            (None, Some(line)) if !row.is_empty() && !previous.is_empty() => push_wrapped(line, previous, row, width),
            (line, _) => lines.push(line.unwrap_or(row).to_owned()),
        }
        previous = row;
    }
    let rows: Vec<&str> = lines.iter().map(String::as_str).collect();
    trim_outer_blank_lines(&rows)
}

/// `/path/file  +2 -1` above numbered rows with a change mark.
fn edit_details(rows: &[String], width: usize) -> Option<Details> {
    let first = rows.iter().position(|row| !row.is_empty())?;
    let diff = first + rows[first..].iter().position(|row| row.starts_with("  "))?;
    let path = rows[first..diff].concat();
    let mut target = path.trim_end();
    let mut has_count = false;
    while let Some((head, count)) = target.rsplit_once(' ') {
        let is_count = count
            .strip_prefix(['+', '-'])
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()));
        if !is_count {
            break;
        }
        has_count = true;
        target = head.trim_end();
    }
    if !has_count || target.is_empty() {
        return None;
    }
    let lines = diff_lines(&rows[diff..], width);
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    Some(Details {
        target: Some(clamp_text(target)),
        fields: Vec::new(),
        code: build_bounded_code(Some("diff"), &trim_outer_blank_lines(&lines)),
    })
}

/// The rows of the diff, each source line in one row. Agy continues a long line below its
/// text, five columns after the end of the row number.
fn diff_lines(rows: &[String], width: usize) -> Vec<String> {
    let text_column = rows.iter().find_map(|row| number_end(row)).map_or(0, |end| end + 5);
    let mut lines: Vec<String> = Vec::new();
    let mut previous = "";
    for row in rows {
        if row.trim_start().starts_with("shift+tab to auto-approve") {
            continue;
        }
        let (margin, text) = row.split_at_checked(text_column).unwrap_or((row, ""));
        match lines.last_mut() {
            Some(line) if !previous.is_empty() && !text.is_empty() && margin.trim().is_empty() => {
                push_wrapped(line, previous, text, width.saturating_sub(text_column));
            }
            _ => lines.push(diff_line(row)),
        }
        previous = text;
    }
    lines
}

/// The end of the number that starts the row.
fn number_end(row: &str) -> Option<usize> {
    let text = row.trim_start();
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0).then(|| row.len() - text.len() + digits)
}

/// `  1  +  text` in the form that the diff view of the card colors: `1 +text`. A row
/// without a sign keeps a space in the place of the sign: `  2     text` gives `2  text`.
fn diff_line(row: &str) -> String {
    let row = row.strip_prefix("  ").unwrap_or(row);
    let Some((number, rest)) = number_end(row).map(|end| row.split_at(end)) else {
        return row.to_owned();
    };
    let signed = rest.strip_prefix("  ").and_then(|rest| {
        let sign = rest.chars().next().filter(|sign| matches!(sign, '+' | '-' | ' '))?;
        let text = &rest[1..];
        Some((sign, text.strip_prefix("  ").unwrap_or(text)))
    });
    signed.map_or_else(|| row.to_owned(), |(sign, text)| format!("{number} {sign}{text}"))
}

/// `Read: /path` and `Reason: outside workspace`.
fn field_rows(rows: &[String], width: usize) -> Option<Vec<PermissionPromptField>> {
    let mut fields: Vec<PermissionPromptField> = Vec::new();
    let mut previous = "";
    for row in rows.iter().filter(|row| !row.is_empty()) {
        let field = row.split_once(": ").filter(|(label, _)| {
            label.starts_with(|ch: char| ch.is_ascii_uppercase())
                && label.len() <= 24
                && label.chars().all(|ch| ch.is_ascii_alphabetic() || ch == ' ')
        });
        match (field, fields.last_mut()) {
            (Some((label, value)), _) => fields.push(PermissionPromptField {
                label: label.to_owned(),
                value: value.to_owned(),
            }),
            (None, Some(field)) => push_wrapped(&mut field.value, previous, row, width),
            (None, None) => return None,
        }
        previous = row;
    }
    for field in &mut fields {
        field.value = clamp_text(&field.value);
    }
    (!fields.is_empty() && fields.len() <= 8).then_some(fields)
}

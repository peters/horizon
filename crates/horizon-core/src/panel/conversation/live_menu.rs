//! Whether the menu of a document is on the live screen of the agent.
//!
//! A document covers the scrollback too, because a tall menu starts there. An agent can clear its screen and paint the
//! next rows later. Until then the last rows of the text are the old menu. Its end tells the two cases apart: an open
//! menu ends on the live screen.
//!
//! The rule and its limits are in `docs/architecture/permission-prompt-close.md`.

use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{ConversationDocument, PermissionPrompt, PermissionPromptKind, Question, QuestionCardForm};

use super::{PanelAgentState, active_permission, active_question};

/// A label has at most this many rows in a narrow panel.
const MAX_LABEL_ROWS: usize = 12;

/// The row below a Claude Code menu while the message field holds text.
const DRAFT_HINT: &str = "Send or clear your message to answer";

/// The key rows at the end of a menu, in lower case. `esc to interrupt` is a row of work.
const KEY_ROWS: [&str; 8] = [
    "esc to cancel",
    "enter to confirm",
    "enter to select",
    "enter confirm",
    "[y/n]",
    "(y/n)",
    "[yes/no]",
    "(yes/no)",
];

/// Whether `document` has an open menu whose end is only in the scrollback. The menu is then no sign: the agent can
/// have closed it, or it paints it again. `screen_start` is the first live row of `lines`.
pub(super) fn menu_is_above_screen(
    document: &ConversationDocument,
    lines: &TerminalLines,
    screen_start: usize,
) -> bool {
    let rows = Rows { lines, screen_start };
    if let Some(prompt) = active_permission(Some(document)) {
        return !rows.show_the_end_of_prompt(prompt);
    }
    active_question(Some(document)).is_some_and(|question| !rows.show_the_end_of_question(question))
}

/// The state for a writer of keys. A menu above the screen counts as another view, so it gets no key.
#[must_use]
pub const fn state_on_live_screen(state: PanelAgentState, menu_is_above_screen: bool) -> PanelAgentState {
    match state {
        PanelAgentState::PermissionOpen(_) | PanelAgentState::QuestionOpen(_) if menu_is_above_screen => {
            PanelAgentState::OverlayOpen
        }
        _ => state,
    }
}

struct Rows<'a> {
    lines: &'a TerminalLines,
    screen_start: usize,
}

impl Rows<'_> {
    fn show_the_end_of_prompt(&self, prompt: &PermissionPrompt) -> bool {
        // The view of the agent itself is no request, and it gets no key.
        if prompt.kind == PermissionPromptKind::AgentOverlay {
            return true;
        }
        if let Some((last, before)) = prompt.options.split_last() {
            let Ok(number) = last.key.parse::<usize>() else {
                return self.show_key_row();
            };
            // The last row of a plan can be a text field with the text of the person in it.
            if prompt.choice_needs_terminal(before.len()) {
                return before
                    .last()
                    .is_some_and(|option| self.show_the_option_after(number, &option.label));
            }
            return self.show_option(number, &last.label, |row, label| row == label);
        }
        let text = prompt.code.as_ref().map(|code| code.text.as_str());
        let numbered = text
            .filter(|_| prompt.kind == PermissionPromptKind::Unknown)
            .and_then(|text| text.lines().filter_map(numbered_row).next_back());
        match numbered {
            Some((number, label)) => self.show_option(number, label, |row, label| row == label),
            None => self.show_draft_hint() || self.show_key_row(),
        }
    }

    fn show_the_end_of_question(&self, question: &Question) -> bool {
        match QuestionCardForm::from_question(question) {
            // These cards take no answer from Horizon.
            QuestionCardForm::Queued | QuestionCardForm::Fallback => true,
            // A description can follow the label in the same row.
            _ => question.options.last().is_none_or(|option| {
                self.show_option(question.options.len(), &option.label, |row, label| {
                    row.starts_with(label)
                })
            }),
        }
    }

    /// Whether the last row of this option is live. A narrow panel breaks a label into more rows.
    fn show_option(&self, number: usize, label: &str, complete: impl Fn(&str, &str) -> bool) -> bool {
        let first = self.screen_start.saturating_sub(MAX_LABEL_ROWS);
        (first..self.lines.lines.len()).any(|start| {
            self.end_of_option(start, number, label, &complete)
                .is_some_and(|end| end >= self.screen_start)
        })
    }

    /// Whether the row of option `number` is live, directly below the option with the text `before`.
    fn show_the_option_after(&self, number: usize, before: &str) -> bool {
        let first = self.screen_start.saturating_sub(MAX_LABEL_ROWS);
        (first..self.lines.lines.len()).any(|start| {
            self.end_of_option(start, number.saturating_sub(1), before, &|row, label| row == label)
                .and_then(|end| (end + 1..self.lines.lines.len()).find(|row| !self.text(*row).is_empty()))
                .is_some_and(|row| {
                    row >= self.screen_start && numbered_row(self.text(row)).is_some_and(|(found, _)| found == number)
                })
        })
    }

    fn end_of_option(
        &self,
        start: usize,
        number: usize,
        label: &str,
        complete: &impl Fn(&str, &str) -> bool,
    ) -> Option<usize> {
        let (_, first) = numbered_row(self.text(start)).filter(|(found, _)| *found == number)?;
        let label = letters(without_checkbox(label));
        let mut shown = letters(without_checkbox(first));
        for end in start..start + MAX_LABEL_ROWS {
            if complete(&shown, &label) {
                return Some(end);
            }
            let next = self.text(end + 1);
            if next.is_empty() || !label.starts_with(&shown) {
                return None;
            }
            shown.push_str(&letters(next));
        }
        None
    }

    /// Whether the row that names the keys is live, and the row of the menu above it. The key row alone can be text.
    fn show_key_row(&self) -> bool {
        let Some(keys) = (self.screen_start..self.lines.lines.len())
            .rev()
            .find(|row| is_key_row(self.text(*row)))
        else {
            return false;
        };
        (self.screen_start..keys).any(|row| self.text(row).chars().any(char::is_alphanumeric))
    }

    fn show_draft_hint(&self) -> bool {
        (self.screen_start..self.lines.lines.len()).any(|row| self.text(row).starts_with(DRAFT_HINT))
    }

    fn text(&self, row: usize) -> &str {
        self.lines.lines.get(row).map_or("", |line| line.text.trim())
    }
}

fn is_key_row(row: &str) -> bool {
    let row = row.to_lowercase();
    KEY_ROWS.iter().any(|keys| row.contains(keys))
}

/// The number and the label of a row such as `❯ 2. No`. In a shortened list, an arrow has the place of the cursor when
/// more choices follow there.
fn numbered_row(row: &str) -> Option<(usize, &str)> {
    let row = row.trim();
    let (number, label) = row
        .strip_prefix(['❯', '›', '>', '↑', '↓'])
        .unwrap_or(row)
        .trim_start()
        .split_once(". ")?;
    let is_number = matches!(number.len(), 1 | 2) && number.bytes().all(|digit| digit.is_ascii_digit());
    let label = label.trim();
    (is_number && !label.is_empty()).then(|| number.parse().ok().map(|number| (number, label)))?
}

fn without_checkbox(label: &str) -> &str {
    let inside = label.strip_prefix('[').and_then(|rest| rest.split_once(']'));
    inside
        .filter(|(mark, _)| mark.chars().count() <= 1)
        .map(|(_, label)| label)
        .or_else(|| label.strip_prefix(['☐', '☑']))
        .map_or(label, str::trim_start)
}

/// A row that the panel breaks can lose the space at the break.
fn letters(text: &str) -> String {
    text.chars().filter(|letter| !letter.is_whitespace()).collect()
}

#[cfg(test)]
mod tests;

//! The menu that an agent opens when a command stands in its input field (CONV-335).
//!
//! An Enter runs the selected row of the menu, not the text of the field. So the writer of a command compares the
//! selected row by its marker and its name. A color or a fixed time proves nothing.

use horizon_conversation::AgentKind;
use horizon_conversation::reader::TerminalLines;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CommandMenu {
    Closed,
    Selected(String),
    /// A menu without exactly one selected row, or an agent whose menu Horizon does not know.
    Unknown,
}

impl CommandMenu {
    pub(super) fn read(kind: AgentKind, lines: &TerminalLines, screen_start: usize) -> Self {
        match kind {
            AgentKind::Claude => Self::below_field(
                lines
                    .lines
                    .get(screen_start..)
                    .unwrap_or_default()
                    .iter()
                    .map(|line| line.text.as_str()),
            ),
            _ => Self::Unknown,
        }
    }

    /// An Enter runs `command`, which stands alone in the field.
    pub(crate) fn runs(&self, command: &str) -> bool {
        match self {
            Self::Closed => true,
            Self::Selected(selected) => selected == command,
            Self::Unknown => false,
        }
    }

    /// Claude Code draws the menu below the lower border of its field.
    fn below_field<'a>(rows: impl DoubleEndedIterator<Item = &'a str>) -> Self {
        let mut selected = None;
        let mut has_rows = false;
        for row in rows.rev().map(str::trim).take_while(|row| !row.starts_with("───")) {
            // A marked row counts with any name, so an unexpected menu holds the Enter back.
            if let Some(marked) = row.strip_prefix('❯') {
                if selected.replace(first_word(marked)).is_some() {
                    return Self::Unknown;
                }
            } else {
                has_rows |= is_command_row(row);
            }
        }
        match selected {
            Some(name) => Self::Selected(name.to_owned()),
            None if has_rows => Self::Unknown,
            None => Self::Closed,
        }
    }
}

fn first_word(row: &str) -> &str {
    row.split_whitespace().next().unwrap_or_default()
}

/// A status row can start with a path, so a row without the marker needs the wide gap before its description.
fn is_command_row(row: &str) -> bool {
    let name = first_word(row);
    let has_gap = row.get(name.len()..).is_some_and(|rest| rest.starts_with("  "));
    name.len() > 1 && name.starts_with('/') && has_gap
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(rows: &[&str]) -> CommandMenu {
        CommandMenu::below_field(["❯ /older", "─────", "❯ /clear", "─────"].iter().chain(rows).copied())
    }

    #[test]
    fn command_menu_runs_only_its_selected_row() {
        let selected = |name: &str| CommandMenu::Selected(name.into());
        for (rows, expected, runs) in [
            (&[][..], CommandMenu::Closed, true),
            (&["  plan mode on (shift+tab to cycle)"], CommandMenu::Closed, true),
            (&["  /srv/tide-pool main"], CommandMenu::Closed, true),
            (
                &["  ❯ /clear    Start a new session", "              /resume it later"],
                selected("/clear"),
                true,
            ),
            (
                &["  ❯ /clear    Start", "    /clear-notes    sample"],
                selected("/clear"),
                true,
            ),
            (
                &["    /clear    Start", "  ❯ /clear-notes    sample"],
                selected("/clear-notes"),
                false,
            ),
            (&["  ❯ /cle…    Start"], selected("/cle…"), false),
            (&["  ❯ Another kind of row"], selected("Another"), false),
            (
                &["    /clear    Start", "    /clear-notes    sample"],
                CommandMenu::Unknown,
                false,
            ),
            (
                &["  ❯ /clear    Start", "  ❯ /clear-notes    sample"],
                CommandMenu::Unknown,
                false,
            ),
        ] {
            let menu = menu(rows);
            assert_eq!(menu, expected, "{rows:?}");
            assert_eq!(menu.runs("/clear"), runs, "{rows:?}");
        }
    }
}

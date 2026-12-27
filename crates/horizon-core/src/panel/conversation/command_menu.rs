//! The menu that an agent opens when a command stands in its input field (CONV-335).
//!
//! An Enter runs the selected row of the menu, not the text of the field. So the writer of a command compares the
//! selected row by its marker and its name. A color or a fixed time proves nothing, and neither does a screen without a
//! menu: the agent can still draw it.

use horizon_conversation::AgentKind;
use horizon_conversation::reader::TerminalLines;

/// The name in the one selected row. `None`: no open menu, not exactly one selected row, or an agent whose menu Horizon
/// does not know.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CommandMenu {
    selected: Option<String>,
}

impl CommandMenu {
    pub(super) fn read(kind: AgentKind, lines: &TerminalLines, screen_start: usize) -> Self {
        let screen = lines.lines.get(screen_start..).unwrap_or_default();
        let rows = screen.iter().map(|line| line.text.as_str());
        let selected = match kind {
            AgentKind::Claude => below_field(rows),
            AgentKind::Codex => above_field(rows),
            _ => None,
        };
        Self {
            selected: selected.map(str::to_owned),
        }
    }

    /// An Enter runs `command`, which stands alone in the field.
    pub(crate) fn runs(&self, command: &str) -> bool {
        self.selected.as_deref() == Some(command)
    }
}

/// Claude Code draws the menu below the lower border of its field.
fn below_field<'a>(rows: impl DoubleEndedIterator<Item = &'a str>) -> Option<&'a str> {
    let below = rows.rev().map(str::trim).take_while(|row| !row.starts_with("───"));
    only_selected(below, '❯')
}

/// Codex draws the menu above its field, with one empty row between them.
fn above_field<'a>(rows: impl DoubleEndedIterator<Item = &'a str>) -> Option<&'a str> {
    let mut rows = rows.rev().map(str::trim_end).skip_while(|row| !row.starts_with('›'));
    // A row with more than one word is no field with a command alone. It can be the row of a menu below the field.
    let field = rows.next()?.trim_start_matches('›');
    if field.split_whitespace().count() != 1 || !rows.next()?.is_empty() {
        return None;
    }
    only_selected(rows.take_while(|row| !row.is_empty()), '›')
}

/// The first word of the one row with `marker`. A marked row counts with any name, so an unexpected menu gives `None`.
fn only_selected<'a>(rows: impl Iterator<Item = &'a str>, marker: char) -> Option<&'a str> {
    let mut selected = rows.filter_map(|row| row.strip_prefix(marker));
    let name = selected.next()?.split_whitespace().next();
    if selected.next().is_some() { None } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_menu_of_claude_has_its_selected_row_below_the_field() {
        for (rows, expected) in [
            (&[][..], None),
            (&["  plan mode on (shift+tab to cycle)"], None),
            (
                &["  ❯ /clear    Start a new session", "              /resume it later"],
                Some("/clear"),
            ),
            (&["  ❯ /clear    Start", "    /clear-notes    sample"], Some("/clear")),
            (
                &["    /clear    Start", "  ❯ /clear-notes    sample"],
                Some("/clear-notes"),
            ),
            (&["  ❯ /cle…    Start"], Some("/cle…")),
            (&["  ❯ Another kind of row"], Some("Another")),
            (&["    /clear    Start", "    /clear-notes    sample"], None),
            (&["  ❯ /clear    Start", "  ❯ /clear-notes    sample"], None),
        ] {
            let screen = ["❯ /older", "─────", "❯ /clear", "─────"].iter().chain(rows).copied();
            assert_eq!(below_field(screen), expected, "{rows:?}");
        }
    }

    #[test]
    fn command_menu_of_codex_has_its_selected_row_above_the_field() {
        const FIELD: [&str; 4] = ["   ", "› /clear   ", "   ", "  sample model · ~/tide-pool"];
        for (rows, expected) in [
            (&["› an older message", "", "• Done.", ""][..], None),
            (&["› /clear", ""], None),
            (&["", "› /clear  clear the terminal"], Some("/clear")),
            (&["", "› /clear  clear", "  /clear-notes  sample"], Some("/clear")),
            (&["", "  /clear  clear", "› /clear-notes  sample"], Some("/clear-notes")),
            (&["", "  /clear  clear", "  /clear-notes  sample"], None),
            (&["", "› /clear  clear", "› /clear-notes  sample"], None),
        ] {
            assert_eq!(above_field(rows.iter().chain(&FIELD).copied()), expected, "{rows:?}");
        }
        for (name, rows) in [
            ("a menu below", ["", "› /clear", "", "› /clear  clear the terminal", ""]),
            ("a joined text", ["", "› /clear  clear", "", "› half a text /clear", ""]),
            ("no empty row", ["", "› /clear  clear", "  text", "› /clear", ""]),
        ] {
            assert_eq!(above_field(rows.into_iter()), None, "{name}");
        }
    }

    #[test]
    fn command_menu_runs_only_its_selected_row() {
        let menu = |selected: Option<&str>| CommandMenu {
            selected: selected.map(str::to_owned),
        };
        assert!(menu(Some("/clear")).runs("/clear"));
        assert!(!menu(Some("/clear-notes")).runs("/clear"));
        assert!(!menu(None).runs("/clear"));
    }
}

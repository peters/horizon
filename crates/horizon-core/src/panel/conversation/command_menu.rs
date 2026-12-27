//! The menu that an agent opens when a command stands in its input field (CONV-335).
//!
//! An Enter runs the selected row of the menu, not the text of the field. So the writer of a command compares the
//! selected row by its marker and its name. A color or a fixed time proves nothing, and neither does a screen without a
//! menu: the agent can still draw it.

use horizon_conversation::AgentKind;
use horizon_conversation::reader::TerminalLines;

use super::free_field::is_rule;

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
    let below = rows.rev().map(str::trim).take_while(|row| !is_rule(row));
    only_selected(below, '❯')
}

/// Codex draws the menu above its field, with exactly one row between them. The row is empty when the field has a
/// background. It is a line when the terminal answered the question for its colors late.
fn above_field<'a>(rows: impl DoubleEndedIterator<Item = &'a str>) -> Option<&'a str> {
    let mut rows = rows.rev().map(str::trim_end).skip_while(|row| !row.starts_with('›'));
    // A row with more than one word is no field with a command alone. It can be the row of a menu below the field.
    let field = rows.next()?.trim_start_matches('›');
    let is_edge = |row: &str| row.is_empty() || is_rule(row);
    if field.split_whitespace().count() != 1 || !is_edge(rows.next()?) {
        return None;
    }
    only_selected(rows.take_while(|row| !is_edge(row)), '›')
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
        const RULE: &str = "────────────────";
        const STATUS: &str = "  sample model · ~/tide-pool";
        // On a background, or between two lines.
        let fields = ["   ", RULE].map(|edge| [edge, "› /clear   ", edge, STATUS]);
        for (rows, expected) in [
            (&["› an older message", "", "• Done.", ""][..], None),
            (&["› /clear", ""], None),
            (&["", "› /clear  clear the terminal"], Some("/clear")),
            (&["", "› /clear  clear", "  /clear-notes  sample"], Some("/clear")),
            (&["", "  /clear  clear", "› /clear-notes  sample"], Some("/clear-notes")),
            (&["", "  /clear  clear", "  /clear-notes  sample"], None),
            (&["", "› /clear  clear", "› /clear-notes  sample"], None),
            (&["", "› /cle…  clear"], Some("/cle…")),
        ] {
            for field in &fields {
                let screen = rows.iter().chain(field).copied();
                assert_eq!(above_field(screen), expected, "{rows:?} {field:?}");
            }
        }
        for (name, rows) in [
            ("a menu below", ["", "› /clear", "", "› /clear  clear the terminal", ""]),
            ("a joined text", ["", "› /clear  clear", "", "› half a text /clear", ""]),
            ("a text between", ["", "› /clear  clear", "  text", "› /clear", ""]),
            (
                "a text with a line",
                ["", "› /clear  clear", "─ Worked for 1m ───", "› /clear", ""],
            ),
            ("no row between", ["", "", "› /clear  clear", "› /clear", RULE]),
            (
                "an empty row and a line",
                ["› /clear  clear", "", RULE, "› /clear", RULE],
            ),
            ("a line and an empty row", ["› /clear  clear", RULE, "", "› /clear", ""]),
            ("two lines", ["› /clear  clear", RULE, RULE, "› /clear", RULE]),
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

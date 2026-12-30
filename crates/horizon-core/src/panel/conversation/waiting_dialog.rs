//! Whether a view of the agent program covers a dialog that waits for the person.

use horizon_conversation::AgentKind;
use horizon_conversation::reader::TerminalLines;

use super::free_field::is_rule;

/// Claude Code starts the row below its transcript view with these words while a dialog waits.
pub(super) const DIALOG_WAITS: &str = "  dialog waiting · ";

/// A narrow panel cuts that row and can put the end of this word on the next row.
const LAST_WORD: &str = "verbose";

/// Whether the program says that a dialog waits below the view on the screen. A view without these words does not
/// say if a dialog is open. Other text below the row means that the row can be old.
pub(super) fn dialog_waits_below_view(kind: AgentKind, lines: &TerminalLines, screen_start: usize) -> bool {
    let screen = lines.lines.get(screen_start..).unwrap_or_default();
    kind == AgentKind::Claude
        && row_below_view(screen.iter().map(|line| line.text.as_str())).is_some_and(|row| row.starts_with(DIALOG_WAITS))
}

/// The row below the last horizontal line of `screen`, where Claude Code names its transcript view. `None`: other
/// text is below that row.
pub(super) fn row_below_view<'a>(
    screen: impl DoubleEndedIterator<Item = &'a str> + ExactSizeIterator + Clone,
) -> Option<&'a str> {
    let rule = screen.clone().rposition(is_rule)?;
    let mut below = screen.skip(rule + 1);
    let row = below.next()?;
    below.all(|row| LAST_WORD.ends_with(row.trim())).then_some(row)
}

#[cfg(test)]
mod tests {
    use horizon_conversation::AgentKind;
    use horizon_conversation::reader::TerminalLines;

    use super::dialog_waits_below_view;

    const RULE: &str = "────────────────────────────────────────";
    const FOOTER: &str = "  dialog waiting · Showing detailed transcript · ctrl+o to toggle · ctrl+e to show all";

    fn waits(kind: AgentKind, scrollback: &str, screen: &str) -> bool {
        let screen_start = scrollback.lines().count();
        let lines = TerminalLines::from_raw_lines(0, scrollback.lines().chain(screen.lines()));
        dialog_waits_below_view(kind, &lines, screen_start)
    }

    fn view(footer: &str) -> String {
        format!("● Which colour?\n  ⎿  Waiting…\n\n{RULE}\n{footer}\n")
    }

    #[test]
    fn the_last_row_of_the_view_says_that_a_dialog_waits() {
        let padding = " ".repeat(24);
        for footer in [
            FOOTER.to_owned(),
            format!("{FOOTER}\n\n"),
            format!("  dialog waiting · Showing detailed tran…verbos\n{padding}e"),
            "  dialog waiting · Sho…verbose".into(),
        ] {
            assert!(waits(AgentKind::Claude, "", &view(&footer)), "{footer:?}");
        }
        // The transcript can have a rule of its own.
        assert!(waits(AgentKind::Claude, "", &format!("{RULE}\n{}", view(FOOTER))));
    }

    #[test]
    fn a_view_without_the_words_does_not_say_that_a_dialog_waits() {
        for footer in [
            "  Showing detailed transcript · ctrl+o to toggle",
            "  working · Showing detailed transcript · ctrl+o to toggle",
            "  dialog wai…verbose",
            "",
        ] {
            assert!(!waits(AgentKind::Claude, "", &view(footer)), "{footer:?}");
        }
        assert!(!waits(AgentKind::Codex, "", &view(FOOTER)));
        assert!(!waits(AgentKind::Claude, "", "\n\n"));
    }

    /// The transcript can hold the words as text, and a program that ended can leave them on the screen.
    #[test]
    fn the_words_in_another_place_say_nothing() {
        let field = format!("{RULE}\n❯\u{a0}\n{RULE}\n  ? for shortcuts\n");
        let draft = format!("{RULE}\n❯\u{a0}one\n{FOOTER}\n{RULE}\n  ? for shortcuts\n");
        for screen in [
            view(&format!("{FOOTER}\n\nuser@host:~$ ")),
            format!("{}{field}", view(FOOTER)),
            draft,
            FOOTER.into(),
            view(&format!("\n{FOOTER}")),
        ] {
            assert!(!waits(AgentKind::Claude, "", &screen), "{screen}");
        }
        assert!(!waits(AgentKind::Claude, &view(FOOTER), "\n\n"));
        assert!(!waits(AgentKind::Claude, &format!("{RULE}\n"), FOOTER));
    }
}

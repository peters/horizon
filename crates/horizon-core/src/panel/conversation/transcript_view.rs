//! Whether the live screen is the detailed transcript view of the agent program (SYNC-220).
//!
//! Codex opens the view with Ctrl+T and Claude Code with Ctrl+O. It covers the input field and reads only its own
//! keys, so a message that goes there is lost. A screen counts only when it shows the rows that the program draws for
//! this view. Any other screen without an input field is not the view.

use horizon_conversation::AgentKind;
use horizon_conversation::reader::TerminalLines;

use super::waiting_dialog::{DIALOG_WAITS, row_below_view};
use crate::terminal::ScreenRows;

/// Codex writes this title over the start of a row of slashes.
const CODEX_TITLE: &str = "/ T R A N S C R I P T";

/// The rows that Codex keeps below the transcript.
const CODEX_FOOTER_ROWS: usize = 4;

/// What Claude Code writes below the view, before the keys that close it.
const CLAUDE_LABEL: &str = "Showing detailed";

/// Whether the ordinary screen of the terminal shows the view of Claude Code.
pub(super) fn is_on_screen(kind: AgentKind, lines: &TerminalLines, screen_start: usize) -> bool {
    let screen = lines.lines.get(screen_start..).unwrap_or_default();
    kind == AgentKind::Claude && is_claude_view(screen.iter().map(|line| line.text.as_str()))
}

/// Whether the rows of the open screen are the view.
///
/// Codex has the view on the alternate screen, and with `--no-alt-screen` on the ordinary one. The ordinary screen can
/// keep the title after the view closed, and only the cursor then tells it. The words of the footer do not count:
/// Codex has many footers, and in a view with an unknown one the Enter of a message can take back a part of the
/// conversation.
pub(super) fn is_on_live_rows(kind: AgentKind, screen: &ScreenRows) -> bool {
    match kind {
        AgentKind::Codex => {
            screen
                .rows
                .first()
                .is_some_and(|row| is_codex_title_row(row, screen.columns))
                && (screen.is_alternate || !has_cursor_outside_codex_view(screen))
        }
        AgentKind::Claude => is_claude_view(screen.rows.iter().map(String::as_str)),
        _ => false,
    }
}

/// The slashes go to the end of the row. A panel that cuts the title is not sure enough.
fn is_codex_title_row(row: &str, columns: usize) -> bool {
    let slashes = "/ ".repeat(columns / 2);
    slashes.get(CODEX_TITLE.len()..).is_some_and(|rest| {
        row.strip_prefix(CODEX_TITLE)
            .is_some_and(|shown| shown.trim_end() == rest.trim_end())
    })
}

/// The view hides the cursor. It shows it only behind the text that a person searches for, in the first of the four
/// rows below the transcript. That row starts at the edge of the screen, and each row of the input field has a mark or
/// spaces there.
fn has_cursor_outside_codex_view(screen: &ScreenRows) -> bool {
    screen.cursor_row.is_some_and(|cursor| {
        let is_search_row = cursor + CODEX_FOOTER_ROWS == screen.rows.len()
            && screen
                .rows
                .get(cursor)
                .is_some_and(|row| !row.starts_with([' ', '›', '!']));
        !is_search_row
    })
}

fn is_claude_view<'a>(screen: impl DoubleEndedIterator<Item = &'a str> + ExactSizeIterator + Clone) -> bool {
    row_below_view(screen).is_some_and(|row| {
        row.starts_with(DIALOG_WAITS)
            || row
                .strip_prefix("  ")
                .map(|text| text.strip_prefix("working · ").unwrap_or(text))
                .is_some_and(|text| text.starts_with(CLAUDE_LABEL))
    })
}

#[cfg(test)]
mod tests {
    use horizon_conversation::AgentKind;
    use horizon_conversation::reader::TerminalLines;

    use super::{is_on_live_rows, is_on_screen};
    use crate::terminal::ScreenRows;

    const RULE: &str = "────────────────────────────────────────";
    const FOOTER: &str = "Showing detailed transcript · ctrl+o to toggle · ctrl+e to show all";
    const CLAUDE_FIELD: &str = concat!(
        "────────────────────────────────────────\n",
        "❯\u{a0}\n",
        "────────────────────────────────────────\n",
        "  ? for shortcuts"
    );

    fn on_screen(kind: AgentKind, scrollback: &str, screen: &str) -> bool {
        let screen_start = scrollback.lines().count();
        let lines = TerminalLines::from_raw_lines(0, scrollback.lines().chain(screen.lines()));
        is_on_screen(kind, &lines, screen_start)
    }

    fn on_alternate_screen(kind: AgentKind, columns: usize, screen: &str) -> bool {
        let rows = screen.lines().map(str::to_owned).collect();
        let is_alternate = true;
        is_on_live_rows(
            kind,
            &ScreenRows {
                rows,
                columns,
                is_alternate,
                cursor_row: Some(0),
            },
        )
    }

    /// The view of Codex on an ordinary screen of 24 rows. `footer` holds its last four rows.
    fn codex_rows(columns: usize, footer: [&str; 4]) -> ScreenRows {
        let mut rows: Vec<_> = codex_view(columns).lines().map(str::to_owned).collect();
        rows.push("› Run the tide".into());
        rows.resize(20, " ".repeat(columns));
        rows.extend(footer.map(|row| row.chars().take(columns).collect()));
        ScreenRows {
            rows,
            columns,
            is_alternate: false,
            cursor_row: None,
        }
    }

    fn is_codex_view(screen: &ScreenRows) -> bool {
        is_on_live_rows(AgentKind::Codex, screen)
    }

    fn codex_view(columns: usize) -> String {
        let slashes = "/ ".repeat(columns / 2);
        let title = "/ T R A N S C R I P T";
        format!("{title}{}\n\n• Running make tide\n", &slashes[title.len()..])
    }

    fn claude_view(footer: &str) -> String {
        format!("● Bash(make tide)\n  ⎿  Running…\n\n{RULE}\n{footer}\n")
    }

    #[test]
    fn the_title_row_of_codex_goes_to_the_end_of_the_screen() {
        for columns in [22, 23, 45, 80, 200, 201] {
            let view = codex_view(columns);
            assert!(on_alternate_screen(AgentKind::Codex, columns, &view), "{columns}");
            assert!(!on_alternate_screen(AgentKind::Codex, columns + 2, &view), "{columns}");
            assert!(!on_alternate_screen(AgentKind::Claude, columns, &view));
            assert!(!on_alternate_screen(AgentKind::OpenCode, columns, &view));
        }
    }

    const KEYS: [&str; 4] = [
        "⌃space select",
        " ↑/↓ to scroll · pgup/pgdn to page · home/end to jump",
        " q close · f3 find · esc browse prompts",
        "",
    ];

    #[test]
    fn the_title_without_a_cursor_is_the_view_of_codex_on_the_ordinary_screen() {
        for columns in [22, 23, 32, 45, 60, 80, 120, 200] {
            for footer in [
                KEYS,
                ["end latest", "", "", ""],
                ["Find: tide", "Type to find · esc cancel", "", ""],
                [
                    "• Running make tide",
                    "",
                    "",
                    "Browsing transcript · ↵ rewind · esc back",
                ],
                ["› Run the tide", "", "", "Browsing · ↵ rewind · esc"],
                ["", "", "", "A footer of a later version"],
                ["", "", "", ""],
            ] {
                let mut screen = codex_rows(columns, footer);
                assert!(is_codex_view(&screen), "{columns}: {footer:?}");
                assert!(!is_on_live_rows(AgentKind::Claude, &screen));
                assert!(!is_on_live_rows(AgentKind::OpenCode, &screen));

                // The panel has another width, and Codex did not draw again.
                screen.columns += 2;
                assert!(!is_codex_view(&screen), "{columns}: {footer:?}");
                screen.columns -= 2;
                // The title is one row lower.
                screen.rows.insert(0, String::new());
                assert!(!is_codex_view(&screen), "{columns}: {footer:?}");
            }
        }
    }

    /// Codex shows the cursor behind the search text. The first row of the input field can stand in the same place.
    #[test]
    fn only_the_cursor_of_the_search_belongs_to_the_view_of_codex() {
        for status in ["Find: ", "Find: tide", "Search · tide", ""] {
            let mut screen = codex_rows(80, [status, "Type to find · esc cancel", "", ""]);
            for row in 0..24 {
                screen.cursor_row = Some(row);
                assert_eq!(is_codex_view(&screen), row == 20, "{status:?} {row}");
            }
        }
        for field in ["› ", "› Run the tide", "  and the ebb", "! make tide"] {
            let mut screen = codex_rows(80, [field, "", "  gpt-5.5 low · /work", ""]);
            screen.cursor_row = Some(20);
            assert!(!is_codex_view(&screen), "{field:?}");
        }
        let mut low = codex_rows(80, KEYS);
        low.rows.truncate(3);
        low.cursor_row = Some(1);
        assert!(!is_codex_view(&low), "no place for the rows below the transcript");
        low.cursor_row = None;
        assert!(is_codex_view(&low));
    }

    #[test]
    fn the_title_of_codex_in_another_place_is_not_the_view() {
        let view = codex_view(80);
        for screen in [
            format!("\n{view}"),
            format!("• Notes\n{view}"),
            format!("  {view}"),
            view.replace("T R A N S C R I P T", "D I F F / / / / / /"),
            "/ T R A N S C R I P T\n".into(),
            "/ T R A N S C R I P T / as the first row\n".into(),
            "\n".into(),
            String::new(),
        ] {
            assert!(!on_alternate_screen(AgentKind::Codex, 80, &screen), "{screen}");
        }
        for columns in [0, 1, 20, 21] {
            let cut = "/ T R A N S C R I P T".get(..columns).unwrap_or_default();
            assert!(!on_alternate_screen(AgentKind::Codex, columns, cut), "{columns}");
        }
    }

    #[test]
    fn the_last_rows_of_claude_code_show_the_view() {
        let padding = " ".repeat(24);
        for footer in [
            format!("  {FOOTER}"),
            format!("  {FOOTER}\n\n"),
            format!("  working · {FOOTER}"),
            format!("  dialog waiting · {FOOTER}"),
            format!("  Showing detailed transcript · ctrl+o…verbos\n{padding}e"),
            "  dialog waiting · Sho…verbose".into(),
        ] {
            let view = claude_view(&footer);
            assert!(on_screen(AgentKind::Claude, "", &view), "{footer:?}");
            assert!(on_alternate_screen(AgentKind::Claude, 80, &view), "{footer:?}");
            assert!(!on_screen(AgentKind::Codex, "", &view));
            assert!(!on_alternate_screen(AgentKind::Codex, 80, &view));
        }
    }

    /// The transcript can hold the words as text, and a program that ended can leave them on the screen.
    #[test]
    fn the_words_of_claude_code_in_another_place_are_not_the_view() {
        let view = claude_view(&format!("  {FOOTER}"));
        for screen in [
            format!("{view}\nuser@host:~$ "),
            format!("{view}{CLAUDE_FIELD}\n"),
            format!("● The row says:\n  {FOOTER}\n\n{CLAUDE_FIELD}\n"),
            format!("{RULE}\n❯\u{a0}one\n  {FOOTER}\n{RULE}\n  ? for shortcuts\n"),
            format!("  {FOOTER}\n"),
            claude_view(&format!("\n  {FOOTER}")),
            claude_view(FOOTER),
            // Too little of the label is left.
            claude_view("  Sho…verbose"),
            claude_view("  ? for shortcuts"),
            claude_view(""),
            "\n\n".into(),
        ] {
            assert!(!on_screen(AgentKind::Claude, "", &screen), "{screen}");
            assert!(!on_alternate_screen(AgentKind::Claude, 80, &screen), "{screen}");
        }
        assert!(!on_screen(AgentKind::Claude, &view, "\n\n"), "only in the scrollback");
    }
}

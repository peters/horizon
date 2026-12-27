//! Whether a screen shows that the agent waits for a message, and not for an answer to a menu.

use horizon_conversation::AgentKind;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::reader::input_field::AgentInputField;

/// Whether the input field of the agent is on the screen with no open menu above it. A screen without a menu is not
/// enough: another view can cover the menu, a small panel can cut it, and the program can paint it in part.
///
/// The reader knows no input field of `OpenCode`, `KiloCode` and `Pi`. Their screens always count.
pub(super) fn shows_free_field(
    kind: AgentKind,
    lines: &TerminalLines,
    screen_start: usize,
    field: &AgentInputField,
) -> bool {
    match kind {
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi => true,
        AgentKind::Codex | AgentKind::Agy | AgentKind::Grok => *field != AgentInputField::Unavailable,
        AgentKind::Claude => *field != AgentInputField::Unavailable && claude_field_is_free(lines, screen_start),
    }
}

/// Claude Code keeps a draft on the screen below an open menu.
fn claude_field_is_free(lines: &TerminalLines, screen_start: usize) -> bool {
    let screen = lines.lines.get(screen_start..).unwrap_or_default();
    let mut above = screen.iter().rev().map(|line| line.text.trim());
    let borders = above.by_ref().filter(|row| is_rule(row)).take(2).count();
    borders == 2 && !above.take_while(|row| !starts_transcript_row(row)).any(is_menu_row)
}

/// A row that starts with a horizontal line, as the border of a field.
pub(super) fn is_rule(row: &str) -> bool {
    row.starts_with("───")
}

fn starts_transcript_row(row: &str) -> bool {
    row.starts_with(['●', '⏺', '⎿'])
}

fn is_menu_row(row: &str) -> bool {
    let option = row.strip_prefix('❯').unwrap_or(row).trim_start();
    let text = option.trim_start_matches(|letter: char| letter.is_ascii_digit());
    (text.len() < option.len() && text.starts_with(". ")) || row.starts_with("Send or clear your message to answer")
}

#[cfg(test)]
mod tests {
    use horizon_conversation::AgentKind;
    use horizon_conversation::reader::TerminalLines;
    use horizon_conversation::reader::input_field::extract_agent_controls;

    use super::shows_free_field;

    const RULE: &str = "────────────────────────────────────────";

    fn free(kind: AgentKind, scrollback: &str, screen: &str) -> bool {
        let screen_start = scrollback.lines().count();
        let lines = TerminalLines::from_raw_lines(0, scrollback.lines().chain(screen.lines()));
        let field = extract_agent_controls(kind, &lines, screen_start).input_field;
        shows_free_field(kind, &lines, screen_start, &field)
    }

    fn field(draft: &str) -> String {
        format!("{RULE}\n❯\u{a0}{draft}\n{RULE}\n  ⏸ manual mode on · ? for shortcuts\n")
    }

    #[test]
    fn a_field_below_the_transcript_is_free() {
        let stopped = "● Bash(make tide)\n  ⎿  Interrupted · What should Claude do instead?\n\n";
        for draft in ["", "half a sentence", "1. Yes"] {
            assert!(
                free(AgentKind::Claude, "", &format!("{stopped}{}", field(draft))),
                "{draft:?}"
            );
        }
        let list = "● Do this:\n  1. Yes\n  2. No\n\n● Bash(make tide)\n  ⎿  Interrupted\n\n";
        assert!(free(AgentKind::Claude, "", &format!("{list}{}", field(""))));
    }

    #[test]
    fn a_draft_below_an_open_menu_is_not_a_free_field() {
        let options = "● Bash(make tide)\n  ⎿  Waiting…\n\n Do you want to proceed?\n   1. Yes\n   2. No\n\n";
        let hint = " Send or clear your message to answer · ctrl+s to stash\n";
        for menu in [format!("{options}{hint}"), options.into(), hint.into()] {
            let screen = format!("{menu}{}", field("half a sentence"));
            assert!(!free(AgentKind::Claude, "", &screen), "{menu}");
        }
    }

    #[test]
    fn a_field_in_the_scrollback_is_not_on_the_screen() {
        let menu = " Do you want to proceed?\n ❯ 1. Yes\n ↑ 12 more lines\n tab to amend · esc to cancel\n";
        assert!(!free(AgentKind::Claude, &field(""), menu));
        assert!(!free(AgentKind::Claude, &field(""), "\n"));
        let cut = field("").split_once('\n').map(|(_, rest)| rest.to_owned());
        assert!(!free(AgentKind::Claude, &format!("{RULE}\n"), &cut.unwrap_or_default()));
    }

    #[test]
    fn a_screen_without_a_field_is_not_free() {
        let transcript =
            format!("● Bash(make tide)\n  ⎿  Waiting…\n\n{RULE}\n  dialog waiting · Showing detailed transcript\n");
        assert!(!free(AgentKind::Claude, "", &transcript));
        let with_rules = format!("● Notes\n\n{RULE}\n  Tide\n{RULE}\n  Wave\n\n  Showing detailed transcript\n");
        assert!(!free(AgentKind::Claude, "", &with_rules));
        assert!(!free(AgentKind::Codex, "", "• Ran make tide\n"));
        assert!(free(AgentKind::OpenCode, "", "make tide\n"));
    }
}

use std::path::Path;

use horizon_conversation::AgentKind;

use super::super::permission_decision::LiveAgentScreen;
use super::*;
use crate::{AgentProcessLife, PermissionDecision, Terminal, derive_agent_state};

/// What an agent can show directly after it cleared its screen.
const FIRST_ROWS: [&str; 10] = [
    "",
    "7",
    "◐",
    "⣾ Generating...",
    "• Working (4s • esc to interrupt)",
    "The harbor has four boats.",
    "● Bash(ls harbor)\r\n  ⎿  Running…",
    "  esc to cancel",
    "> ",
    "› ",
];

/// The menu of Claude Code while its message field holds text.
const DRAFT_LAYOUT: &str = concat!(
    "────────────────────────────────────────\r\n",
    " Bash command\r\n\r\n   ls harbor\r\n   List the harbor files\r\n\r\n",
    " Do you want to proceed?\r\n   1. Yes\r\n   2. No\r\n\r\n",
    "  Send or clear your message to answer · ctrl+s to stash\r\n\r\n",
    "────────────────────────────────────────\r\n❯\u{a0}tell me more\r\n",
    "────────────────────────────────────────\r\n  ⏸ manual mode on"
);

/// A menu whose last option needs two rows.
const BROKEN_LABEL: &str = concat!(
    "────────────────────────────────────────\r\n",
    " Bash command\r\n\r\n   ls harbor\r\n   List the harbor files\r\n\r\n",
    " Do you want to proceed?\r\n ❯ 1. Yes\r\n   2. No, and tell Claude what to do\r\n      differently\r\n\r\n",
    " Esc to cancel"
);

/// Each recorded screen, with the program that painted it.
fn recorded_screens() -> Vec<(String, AgentKind, String)> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../horizon-conversation/tests/fixtures");
    let mut screens = Vec::new();
    for directory in [fixtures.join("terminal"), fixtures] {
        for entry in std::fs::read_dir(directory).expect("fixtures") {
            let path = entry.expect("entry").path();
            if path.extension().is_none_or(|extension| extension != "txt") {
                continue;
            }
            let name = path.file_stem().expect("name").to_string_lossy().into_owned();
            let kind = if name.starts_with("agy") {
                AgentKind::Agy
            } else if name.contains("codex") {
                AgentKind::Codex
            } else {
                AgentKind::Claude
            };
            let rows = std::fs::read_to_string(&path).expect("screen").replace("\\x1b", "\x1b");
            screens.push((name, kind, rows.trim_end().replace("\r\n", "\n").replace('\n', "\r\n")));
        }
    }
    screens
}

fn read(kind: AgentKind, (rows, cols): (u16, u16), output: &[&str]) -> LiveAgentScreen {
    let (terminal, _mirror) = Terminal::spawn_synced_mirror(rows, cols, 3_000);
    for part in output {
        terminal.feed_static_bytes(part.as_bytes());
    }
    LiveAgentScreen::of_program(kind, &terminal.sync_handle(), AgentProcessLife::Alive)
}

/// Moves all rows into the scrollback, and puts the cursor on the first live row.
fn clear(rows: u16) -> String {
    format!("\x1b[0m{}\x1b[H", "\r\n".repeat(usize::from(rows) * 2))
}

fn is_open(state: PanelAgentState) -> bool {
    matches!(
        state,
        PanelAgentState::PermissionOpen(_) | PanelAgentState::QuestionOpen(_)
    )
}

/// A low panel shows only the end of a tall menu.
#[test]
fn each_recorded_menu_on_the_live_screen_stays_open() {
    let mut menus = 0;
    for (name, kind, screen) in recorded_screens() {
        for size in [(200, 200), (30, 120), (12, 200), (200, 44)] {
            let live = read(kind, size, &[&screen]);
            let without_the_rule = derive_agent_state(live.document.as_ref(), AgentProcessLife::Alive, false);
            assert_eq!(live.state, without_the_rule, "{name} {size:?}");
            menus += usize::from(is_open(live.state));
        }
    }
    assert!(menus > 200, "{menus}");
}

#[test]
fn no_recorded_menu_in_the_scrollback_gets_a_key() {
    let size = (60, 200);
    let mut menus = 0;
    for (name, kind, screen) in recorded_screens() {
        if !is_open(read(kind, size, &[&screen]).state) {
            continue;
        }
        menus += 1;
        for first_rows in FIRST_ROWS {
            let live = read(kind, size, &[&screen, &clear(size.0), first_rows]);
            for decision in [PermissionDecision::Allow, PermissionDecision::Deny] {
                assert!(live.permission_key(None, decision).is_err(), "{name} {first_rows:?}");
            }
            // A question that the reader cannot name takes no answer from Horizon.
            assert!(
                !is_open(live.state)
                    || matches!(
                        live.state,
                        PanelAgentState::QuestionOpen(QuestionCardForm::Fallback | QuestionCardForm::Queued)
                    ),
                "{name} {first_rows:?}: {:?}",
                live.state
            );
        }
    }
    assert!(menus > 40, "{menus}");
}

/// A list with more choices than rows has an arrow in the place of the cursor. A list for more answers has boxes.
#[test]
fn each_mark_before_a_choice_is_part_of_its_row() {
    let form = |first: &str, second: &str, end: &str| {
        let line = "─".repeat(60);
        format!(
            "● I need one choice.\r\n\r\n{line}\r\n  Ask · Badge color\r\n\r\n  Which color should it have?\r\n\
             ❯ 1. {first}\r\n       Use a green badge.\r\n  {second}\r\n       Use a blue badge.\r\n{end}"
        )
    };
    let keys = "  ↑/↓ to navigate · enter to select · esc to cancel";
    let shortened = format!("  +2 more options\r\n{keys}");
    let boxes = format!(
        "    3. ☐ Type something\r\n       Submit\r\n{line}\r\n{keys}",
        line = "─".repeat(60)
    );
    let size = (30, 120);
    for screen in [
        form("Green", "↓ 2. Blue", &shortened),
        form("☐ Green", "  2. ☐ Blue", &boxes),
        form("☐ Green", "  2. ☑ Blue", &boxes),
        form("[ ] Green", "  2. [✔] Blue", &boxes),
    ] {
        let open = read(AgentKind::Claude, size, &[&screen]);
        let without_the_rule = derive_agent_state(open.document.as_ref(), AgentProcessLife::Alive, false);
        let question = active_question(open.document.as_ref()).expect("question");
        assert_eq!(question.options.len(), 2, "{screen}");
        assert_eq!(open.state, without_the_rule, "{screen}");
        let cleared = read(AgentKind::Claude, size, &[&screen, &clear(size.0)]);
        assert!(!is_open(cleared.state), "{screen}");
    }
}

#[test]
fn a_view_of_the_agent_itself_is_never_an_old_menu() {
    let (_, kind, screen) = recorded_screens()
        .into_iter()
        .find(|(name, ..)| name == "agy-1-6-2-model-menu")
        .expect("the model menu");
    let live = read(kind, (60, 200), &[&screen]);
    assert_eq!(live.state, PanelAgentState::OverlayOpen);
    let document = live.document.expect("document");
    let nothing_live = TerminalLines::default();
    assert!(!menu_is_above_screen(&document, &nothing_live, 0));
}

#[test]
fn the_menu_below_a_draft_follows_the_same_rule() {
    let size = (30, 120);
    let open = read(AgentKind::Claude, size, &[DRAFT_LAYOUT]).state;
    assert!(matches!(open, PanelAgentState::PermissionOpen(_)), "{open:?}");
    for first_rows in FIRST_ROWS {
        let state = read(AgentKind::Claude, size, &[DRAFT_LAYOUT, &clear(size.0), first_rows]).state;
        assert!(!is_open(state), "{first_rows:?}: {state:?}");
    }
}

/// The program can clear its screen in part, so the edge of the live screen can be anywhere in the menu.
#[test]
fn the_last_row_of_the_last_option_decides() {
    let rows = 14_u16;
    // The key row and an empty row are below the last option.
    let last_row_of_label = usize::from(rows) - 3;
    for (screen, last) in [
        (BROKEN_LABEL.to_owned(), last_row_of_label),
        (
            BROKEN_LABEL.replace("\r\n\r\n Esc to cancel", ""),
            last_row_of_label + 2,
        ),
    ] {
        for moved in 0..usize::from(rows) + 4 {
            let screen = format!("{}{screen}", "\r\n".repeat(usize::from(rows)));
            let state = read(AgentKind::Claude, (rows, 120), &[&screen, &"\r\n".repeat(moved)]).state;
            assert_eq!(is_open(state), moved <= last, "{moved}: {state:?}");
        }
    }
}

//! The styles that prove the rest of an answered Claude Code form come through the real terminal.

use horizon_conversation::AgentKind;
use horizon_conversation::document;

use super::{ConversationScrollTracker, extract_terminal_lines, feed_lines, make_mirror_terminal};

macro_rules! recording {
    ($name:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../horizon-conversation/tests/fixtures/claude-2-1-358-remnant-",
            $name,
            ".txt"
        ))
    };
}

#[test]
fn an_answered_form_in_the_scrollback_is_not_conversation_text() {
    for (name, screen) in [
        ("command", recording!("command")),
        ("command of an agent", recording!("command-of-agent")),
        ("new file", recording!("create-wrapped")),
        ("edit", recording!("edit")),
    ] {
        let lines: Vec<&str> = screen.trim_end().lines().collect();
        let terminal = make_mirror_terminal(30, 120, 4_096);
        feed_lines(&terminal, &lines);
        let extracted = extract_terminal_lines(&terminal, &mut ConversationScrollTracker::default());
        assert!(extracted.lines.iter().any(|row| row.text.starts_with('╌')), "{name}");

        let text = format!("{:?}", document::build(AgentKind::Claude, &extracted, None).blocks);
        for part in [
            "print lines and run it",
            "Create file",
            "Edit file",
            "╌╌╌",
            "│",
            "Waiting…",
        ] {
            assert!(!text.contains(part), "{name}: {part}: {text}");
        }
    }
}

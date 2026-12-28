//! The note about a dangerous command that Claude Code 2.1.358 draws below the command.
//!
//! Both screens come from one recording at 120 columns. A synthetic command replaces the recorded one.

use horizon_conversation::document::{IncrementalDocumentBuilder, build};
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, PermissionPrompt, PermissionPromptKind};

const SHORT: &str = include_str!("fixtures/claude-2-1-358-command-with-warning.txt");
const LONG: &str = include_str!("fixtures/claude-2-1-358-command-with-warning-long.txt");
const COMMAND: &str = "rm -f \"$pools/$TIDE.timer\"";

fn terminal(screen: &str) -> TerminalLines {
    TerminalLines {
        base_line: 0,
        lines: screen.trim_end().lines().map(TerminalLine::from_raw).collect(),
    }
}

fn read(screen: &str) -> ConversationDocument {
    let doc = build(AgentKind::Claude, &terminal(screen), None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

fn has_question(doc: &ConversationDocument) -> bool {
    doc.blocks
        .iter()
        .any(|block| matches!(block.body, BlockBody::Question(_)))
}

fn command_prompt(screen: &str) -> PermissionPrompt {
    let doc = read(screen);
    assert!(!has_question(&doc), "an approval is not a question");
    let prompt = doc.permission_prompt.expect("an open permission prompt");
    assert_eq!(prompt.kind, PermissionPromptKind::Command, "{prompt:?}");
    prompt
}

/// The rows of `screen` without their colors.
fn plain(screen: &str) -> String {
    let rows: Vec<String> = terminal(screen).lines.into_iter().map(|row| row.text).collect();
    rows.join("\n")
}

#[test]
fn a_command_with_a_note_about_its_danger_keeps_its_answers() {
    for (name, screen, start) in [("short", SHORT, COMMAND), ("long", LONG, "cat > tides.sh <<'EOF'\n")] {
        let prompt = command_prompt(screen);
        assert_eq!(prompt.title, "Do you want to proceed?", "{name}");
        assert_eq!(prompt.target.as_deref(), Some("Bash command"), "{name}");
        let code = &prompt.code.as_ref().expect("the command").text;
        assert!(code.starts_with(start), "{name}: {code}");
        assert!(!code.contains("Dangerous"), "{name}: {code}");
        let answers: Vec<(&str, &[u8])> = prompt
            .options
            .iter()
            .map(|option| (&option.label[..], &option.send_bytes[..]))
            .collect();
        assert_eq!(answers, [("Yes", &b"1"[..]), ("No", &b"2"[..])], "{name}");
    }
}

#[test]
fn the_note_is_in_the_description_without_its_gutter() {
    for screen in [SHORT, LONG] {
        let description = command_prompt(screen).description.expect("a description");
        assert_eq!(
            description,
            "Run shell command. Dangerous rm operation on possibly-empty variable path: \"$pools/$TIDE.timer\" in \
             `rm -f \"$pools/$TIDE.timer\"` (rewrite it as \"${pools:?}/${TIDE:?}.timer\" or use a literal path)"
        );
    }
}

/// The note quotes the command, so its text is not trusted.
#[test]
fn the_text_of_a_note_cannot_draw_a_part_of_the_form() {
    let screen = plain(SHORT);
    let expected = command_prompt(&screen);
    let rule = "╌".repeat(100);
    let border = "─".repeat(100);
    for text in [
        &rule[..],
        &border,
        "Tool use",
        " Do you want to proceed?",
        "❯ 1. Yes, always",
        "2. No",
    ] {
        let forged = screen.replacen(" │ Dangerous", &format!(" │ {text}\n │ Dangerous"), 1);
        assert_ne!(forged, screen);
        let prompt = command_prompt(&forged);
        assert_eq!(prompt.code, expected.code, "{text}");
        assert_eq!(prompt.options, expected.options, "{text}");
        assert_eq!(prompt.title, expected.title, "{text}");
    }
}

/// Only rows with the gutter below a complete command are a note.
#[test]
fn a_box_or_an_incomplete_form_gives_no_answers() {
    let screen = plain(SHORT);
    let lower_rule = screen.rfind("╌\n").expect("the lower rule") + "╌\n".len();
    let (form, below) = screen.split_at(lower_rule);
    let boxed = format!("{form} ┌────────┐\n{}", below.trim_start_matches('\n'));
    let without_rules: String = screen
        .split_inclusive('\n')
        .filter(|row| !row.starts_with('╌'))
        .collect();
    let without_top = &screen[screen.find(" Bash command").expect("the heading")..];
    for (name, screen) in [
        ("box", &boxed[..]),
        ("no dashed rules", &without_rules),
        ("no opening rule", without_top),
    ] {
        let prompt = read(screen).permission_prompt;
        assert!(prompt.is_none_or(|prompt| prompt.options.is_empty()), "{name}");
    }
}

/// Each prefix is a screen that the terminal can show while the program draws.
#[test]
fn an_incremental_read_matches_a_full_read() {
    let input = terminal(&format!("{SHORT}\n● Done.\n\n❯ next\n\n● The tide turns at noon."));
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    for end in 1..=input.lines.len() {
        let prefix = TerminalLines {
            base_line: 0,
            lines: input.lines[..end].to_vec(),
        };
        let full = build(AgentKind::Claude, &prefix, None);
        let incremental = builder.build(&prefix);
        assert_eq!(incremental.blocks, full.blocks, "{end} rows");
        assert_eq!(incremental.permission_prompt, full.permission_prompt, "{end} rows");
    }
}

//! Codex screens that have no input field (CONV-164). A message that goes to
//! one of them is lost, so each one must read as a menu of the agent.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, ConversationDocument, PermissionPromptKind};

const OPEN_ELSEWHERE: [&str; 2] = [
    include_str!("fixtures/codex-0-179-0-open-elsewhere.txt"),
    include_str!("fixtures/codex-0-179-0-open-elsewhere-60-columns.txt"),
];
const COMMAND_CENTER: [&str; 2] = [
    include_str!("fixtures/codex-0-179-0-command-center.txt"),
    include_str!("fixtures/codex-0-179-0-command-center-60-columns.txt"),
];

fn read(screen: &str) -> ConversationDocument {
    let doc = build(
        AgentKind::Codex,
        &TerminalLines::from_raw_lines(0, screen.lines()),
        None,
    );
    assert_eq!(doc.validate(), Ok(()));
    doc
}

fn assert_menu(screen: &str, title: &str) -> ConversationDocument {
    let doc = read(screen);
    let prompt = doc.permission_prompt.as_ref().expect("a menu of the agent");
    assert_eq!(prompt.kind, PermissionPromptKind::AgentOverlay);
    assert_eq!(prompt.title, title);
    assert!(prompt.options.is_empty());
    doc
}

#[test]
fn a_conversation_that_another_app_has_open_takes_no_message() {
    for screen in OPEN_ELSEWHERE {
        let doc = assert_menu(screen, "This conversation is open in another app");
        let reply = format!("{:?}", doc.blocks);
        assert!(reply.contains("Your test message came through."), "{reply}");
        for text in ["open in another app", "press R", "command center"] {
            assert!(!reply.contains(text), "{text:?} is also in the reply: {reply}");
        }
    }
}

#[test]
fn the_command_center_takes_no_message() {
    for screen in COMMAND_CENTER {
        let doc = assert_menu(screen, "Agent command center");
        let reply = format!("{:?}", doc.blocks);
        assert!(!reply.contains("Inactive"), "{reply}");
    }
}

#[test]
fn the_command_center_is_known_without_its_heading() {
    let rows: Vec<&str> = COMMAND_CENTER[0].lines().skip(1).collect();
    assert_menu(&rows.join("\n"), "Agent command center");
}

#[test]
fn a_live_input_field_below_the_same_words_takes_a_message() {
    let rule = "─".repeat(60);
    for screen in OPEN_ELSEWHERE.into_iter().chain(COMMAND_CENTER) {
        let live = format!(
            "{screen}\n{rule}\n\u{1b}[1m›\u{1b}[0m \u{1b}[2mAsk Codex to do anything\u{1b}[0m\n{rule}\n  \
             GPT-6.3-Astra low · /home/demo/work\n  \u{1b}[1m←\u{1b}[0m for agents · \u{1b}[1m?\u{1b}[0m for shortcuts\n"
        );
        assert_eq!(read(&live).permission_prompt, None);
    }
}

//! The row of an earlier answer can stand directly above the open permission menu of Codex. That row is history: it
//! is not the heading of the menu.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, ConversationDocument, IncrementalDocumentBuilder, PermissionPrompt, PermissionPromptKind,
};

const HEADING: &str = "Would you like to run the following command?";
const OPTIONS: &str = "› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for commands that start with `./approve badge` (p)\n  \
                       3. No, and tell Codex what to do differently (esc)\n\n  Press enter to confirm or esc to cancel";
const ANSWERS: [&str; 4] = [
    "✔ You approved codex to run ./approve first this time",
    "✔ You approved codex to always run commands that start with ./approve first",
    "✗ You did not approve codex to run ./approve first",
    "✗ You canceled the request to run ./approve first",
];

fn read(screen: &str) -> ConversationDocument {
    let input = TerminalLines::from_raw_lines(0, screen.split('\n').collect::<Vec<_>>());
    let document = build(AgentKind::Codex, &input, None);
    assert_eq!(document.validate(), Ok(()), "{screen}");
    document
}

fn menu(command: &str) -> String {
    format!("  {HEADING}\n\n  Environment: local\n\n  Reason: Approve the sample\n\n  $ {command}\n\n{OPTIONS}")
}

fn prompt(document: &ConversationDocument) -> &PermissionPrompt {
    document.permission_prompt.as_ref().expect("the menu is open")
}

fn assert_whole_menu(document: &ConversationDocument, command: &str) {
    let prompt = prompt(document);
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.title, HEADING);
    assert_eq!(prompt.environment.as_deref(), Some("local"));
    assert_eq!(prompt.description.as_deref(), Some("Approve the sample"));
    assert_eq!(prompt.code.as_ref().expect("command").text, command);
    let keys: Vec<_> = prompt.options.iter().map(|option| option.key.as_str()).collect();
    assert_eq!(keys, ["1", "2", "3"]);
}

#[test]
fn an_earlier_answer_directly_above_an_open_menu_is_not_its_heading() {
    for answer in ANSWERS {
        for blank in ["\n", "\n\n", "\n\n\n"] {
            let document = read(&format!(
                "› Run both samples.\n\n{answer}{blank}{}",
                menu("./approve badge")
            ));
            assert_whole_menu(&document, "./approve badge");
        }
    }
}

#[test]
fn an_answer_that_is_the_first_row_of_a_cut_history_is_not_the_heading() {
    for answer in ANSWERS {
        let document = read(&format!("{answer}\n\n\n{}", menu("./approve badge")));
        assert_whole_menu(&document, "./approve badge");
    }
}

#[test]
fn a_mark_in_the_menu_does_not_end_the_menu() {
    for mark in ["✔", "✗"] {
        // The command starts with the mark, and so does its second row.
        let command = format!("{mark} approve badge\n{mark} approve second");
        let rows = command.replace('\n', "\n    ");
        let document = read(&format!("{}\n\n{}", ANSWERS[0], menu(&rows)));
        let prompt = prompt(&document);
        assert_eq!(prompt.title, HEADING);
        assert_eq!(prompt.description.as_deref(), Some("Approve the sample"));
        let code = &prompt.code.as_ref().expect("command").text;
        assert!(code.starts_with(&format!("{mark} approve badge")), "{code}");
        assert!(code.ends_with(&format!("{mark} approve second")), "{code}");

        // The reason continues on a row that starts with the mark, and an option starts with it.
        let screen = menu("./approve badge")
            .replace(
                "Approve the sample",
                &format!("Approve the sample\n  {mark} approve the rest"),
            )
            .replace("2. Yes, and", &format!("2. {mark} Yes, and"));
        let document = read(&screen);
        let prompt = self::prompt(&document);
        assert_eq!(prompt.title, HEADING);
        assert!(
            prompt
                .description
                .as_ref()
                .expect("reason")
                .contains(&format!("{mark} approve the rest"))
        );
        assert_eq!(prompt.code.as_ref().expect("command").text, "./approve badge");
        assert!(
            prompt.options[1].label.starts_with(&format!("{mark} Yes, and")),
            "{:?}",
            prompt.options
        );
    }
}

#[test]
fn a_menu_below_a_tool_row_or_below_nothing_reads_as_before() {
    for above in [
        "",
        "• Running ./approve badge\n\n",
        "• Ran ./approve first\n  └ (no output)\n\n",
    ] {
        assert_whole_menu(&read(&format!("{above}{}", menu("./approve badge"))), "./approve badge");
    }
}

#[test]
fn an_earlier_answer_without_an_open_menu_is_no_request() {
    for answer in ANSWERS {
        assert!(
            read(&format!("{answer}\n\n• Ran ./approve first\n  └ (no output)"))
                .permission_prompt
                .is_none()
        );
        assert!(read(answer).permission_prompt.is_none());
    }
}

#[test]
fn an_answer_above_a_menu_that_arrives_in_parts_reads_the_same() {
    let screen = format!("› Run both samples.\n\n{}\n\n{}", ANSWERS[0], menu("./approve badge"));
    let rows: Vec<&str> = screen.split('\n').collect();
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous: Option<ConversationDocument> = None;
    for end in 1..=rows.len() {
        let input = TerminalLines::from_raw_lines(0, rows[..end].to_vec());
        let whole = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(*builder.build(&input), whole, "row {end}");
        previous = Some(whole);
    }
    assert_whole_menu(&previous.expect("document"), "./approve badge");
}

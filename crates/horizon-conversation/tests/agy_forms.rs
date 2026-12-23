//! Forms that Agy 1.6.2 opens in place of its composer. Each one must give one
//! complete card, or a card that shows its text and opens the terminal.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, PermissionPrompt, PermissionPromptKind, Question, QuestionFocus,
};

macro_rules! screen {
    ($name:literal) => {
        include_str!(concat!("fixtures/agy-1-6-2-", $name, ".txt"))
    };
}

fn read(screen: &str) -> ConversationDocument {
    let doc = build(AgentKind::Agy, &TerminalLines::from_raw_lines(0, screen.lines()), None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

/// The prompt, after a check that no row of it is also in the conversation.
fn prompt(screen: &str) -> PermissionPrompt {
    let doc = read(screen);
    let prompt = doc.permission_prompt.expect("a prompt");
    let body = format!("{:?}", doc.blocks);
    for text in [prompt.title.as_str(), "Navigate", "esc to cancel", "No, "] {
        assert!(!body.contains(text), "{text:?} is also in the conversation: {body}");
    }
    prompt
}

fn question(screen: &str) -> Question {
    let doc = read(screen);
    assert!(doc.permission_prompt.is_none(), "{:?}", doc.permission_prompt);
    match doc.blocks.into_iter().last().map(|block| block.body) {
        Some(BlockBody::Question(question)) => question,
        other => panic!("expected a question, got {other:?}"),
    }
}

fn labels(prompt: &PermissionPrompt) -> Vec<&str> {
    prompt.options.iter().map(|option| option.label.as_str()).collect()
}

fn code(prompt: &PermissionPrompt) -> &str {
    prompt.code.as_ref().map_or("", |code| code.text.as_str())
}

#[test]
fn a_command_prompt_has_its_command_and_each_answer() {
    let prompt = prompt(screen!("command"));
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.title, "Run this command?");
    assert_eq!(code(&prompt), "touch p0-probe.txt && ls p0-probe.txt");
    assert_eq!(
        labels(&prompt),
        [
            "Yes, run command",
            "Yes, and always allow in this conversation for commands that start with 'touch'",
            "Yes, and always allow for commands that start with 'touch' (Persist to settings.json)",
            "No, cancel",
        ]
    );
    let keys: Vec<&[u8]> = prompt
        .options
        .iter()
        .map(|option| option.send_bytes.as_slice())
        .collect();
    assert_eq!(keys, [b"1", b"2", b"3", b"4"]);
}

#[test]
fn a_wrapped_command_and_its_wrapped_answers_are_one_line_each() {
    let prompt = prompt(screen!("command-60-columns"));
    assert_eq!(
        code(&prompt),
        "seq 1 3 > p1-probe.txt && cat p1-probe.txt && echo 'alpha beta gamma delta epsilon zeta eta theta iota \
         kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega' && rm p1-probe.txt"
    );
    assert_eq!(prompt.options.len(), 4);
    assert_eq!(
        prompt.options[1].label,
        "Yes, and always allow in this conversation for commands that start with 'seq 1 3 > p1-probe.txt && cat \
         p1-probe.txt && echo 'alpha beta gamma delta epsil...'"
    );
}

#[test]
fn a_command_option_is_not_broken_in_the_answers() {
    let rows = [
        (
            "that start with 'seq 1 3 > p1-probe.txt && cat p1-",
            "that start with 'python3 -m unittest -",
        ),
        (
            "probe.txt && echo 'alpha beta gamma delta epsil...'",
            "v tests/test_vann.py'",
        ),
    ];
    let screen = rows
        .iter()
        .fold(screen!("command-60-columns").to_string(), |screen, (row, next)| {
            assert!(screen.contains(row), "{row}");
            screen.replacen(row, next, 1)
        });
    assert_eq!(
        prompt(&screen).options[1].label,
        "Yes, and always allow in this conversation for commands that start with 'python3 -m unittest -v \
         tests/test_vann.py'"
    );
}

#[test]
fn an_edit_prompt_has_its_file_and_its_diff() {
    let short = prompt(screen!("edit"));
    assert_eq!(short.kind, PermissionPromptKind::Edit);
    assert_eq!(short.title, "Accept this file edit?");
    assert_eq!(short.target.as_deref(), Some("/home/demo/work/README.md"));
    assert_eq!(code(&short), "1 -# Demo\n1 +# Demo\n2 +synthetic change");
    assert_eq!(labels(&short), ["Yes, accept this change", "No, reject this change"]);

    let long = prompt(screen!("edit-long-60-columns"));
    assert_eq!(long.kind, PermissionPromptKind::Edit);
    assert_eq!(long.target.as_deref(), Some("/home/demo/work/p3-long.md"));
    assert!(code(&long).starts_with(" 1 +1. Line one\n"), "{}", code(&long));
    assert!(code(&long).ends_with("… 27 more lines (f for full diff)"));
}

/// Agy leaves five columns between a row number and its text and puts the sign in the
/// third. A row without a sign must lose the same columns as a row with one.
#[test]
fn the_rows_of_a_diff_keep_one_left_edge() {
    let edited = screen!("edit").replace(
        "  \u{1b}[90m1 \u{1b}[39m\u{1b}[48;5;131m \u{1b}[31m-  \u{1b}[39m# Demo\n",
        "  1     def total(rows):\n  2  -      return sum(rows)\n     ···\n  8     - a list item\n  9\n",
    );
    assert_ne!(edited, screen!("edit"));
    assert_eq!(
        code(&prompt(&edited)),
        "1  def total(rows):\n2 -    return sum(rows)\n   ···\n8  - a list item\n9\n1 +# Demo\n2 +synthetic change"
    );
}

/// Agy continues a long row of a diff below its text, without a number or a sign.
#[test]
fn a_wrapped_row_of_a_diff_is_one_row() {
    let last = "  \u{1b}[90m2 \u{1b}[39m\u{1b}[48;5;65m \u{1b}[32m+  \u{1b}[39msynthetic change\n";
    let edited = screen!("edit").replace(
        last,
        "  2  +  The limits of each zone are in the file with the settings\n        2026 and later.\n     ···\n  9     Last row\n",
    );
    assert_ne!(edited, screen!("edit"));
    assert_eq!(
        code(&prompt(&edited)),
        "1 -# Demo\n1 +# Demo\n2 +The limits of each zone are in the file with the settings 2026 and later.\n   ···\n9  Last row"
    );
}

#[test]
fn a_file_access_prompt_names_the_file_and_the_reason() {
    let prompt = prompt(screen!("file-access-60-columns"));
    assert_eq!(prompt.kind, PermissionPromptKind::Tool);
    assert_eq!(prompt.title, "Allow access to this file?");
    let fields: Vec<(&str, &str)> = prompt
        .fields
        .iter()
        .map(|field| (field.label.as_str(), field.value.as_str()))
        .collect();
    assert_eq!(
        fields,
        [
            ("Read", "/home/demo/untrusted/note.txt"),
            ("Reason", "outside workspace")
        ]
    );
    assert_eq!(prompt.options.len(), 3);
}

/// In an open text field a digit is text, so the card has no answer to click.
#[test]
fn an_open_text_field_gives_a_card_without_answers() {
    let amend = prompt(screen!("command-amend"));
    assert_eq!(amend.kind, PermissionPromptKind::Unknown);
    assert_eq!(amend.title, "Command");
    assert!(amend.options.is_empty());
    assert!(code(&amend).contains("seq 1 3 > p4-probe.txt"));

    let own = question(screen!("own-answer-open"));
    assert!(own.options.is_empty() && !own.allow_free_text);
    assert!(own.prompt.is_some_and(|text| !text.trim().is_empty()));
}

#[test]
fn a_menu_is_an_overlay_and_not_a_message() {
    let doc = read(screen!("model-menu"));
    let menu = doc.permission_prompt.expect("a menu");
    assert_eq!(menu.kind, PermissionPromptKind::AgentOverlay);
    assert_eq!(menu.title, "Switch Model");
    assert!(doc.blocks.is_empty(), "{:?}", doc.blocks);
}

/// The trust prompt stands before the first message and takes no digits. The
/// panel stays in the terminal, and its rows are not a conversation.
#[test]
fn the_trust_prompt_is_not_a_conversation() {
    let doc = read(screen!("trust"));
    assert!(!doc.has_conversation_form);
    assert!(doc.blocks.is_empty(), "{:?}", doc.blocks);
}

#[test]
fn a_question_has_its_options_and_descriptions() {
    let short = question(screen!("question"));
    assert_eq!(short.title, "Which color?");
    assert!(!short.multi_select && short.allow_free_text);
    assert_eq!((short.focus, short.cursor), (QuestionFocus::Choice, Some(0)));
    let options: Vec<(&str, Option<&str>)> = short
        .options
        .iter()
        .map(|option| (option.label.as_str(), option.description.as_deref()))
        .collect();
    assert_eq!(
        options,
        [
            (
                "Red",
                Some("A warm, bold primary color associated with energy and urgency.")
            ),
            (
                "Green",
                Some("A balanced, natural color associated with growth and calm.")
            ),
            (
                "Blue",
                Some("A cool, serene primary color associated with clarity and trust.")
            ),
        ]
    );

    let long = question(screen!("question-long"));
    assert_eq!(long.options.len(), 3);
    assert_eq!(
        long.options[1].label,
        "Single-pass offline bulk export and reload of the entire synthetic example dataset"
    );
    let description = long.options[2].description.as_deref().unwrap_or_default();
    assert!(description.starts_with("Stand up an isolated shadow environment"));
    assert!(description.ends_with("over several dry-run cycles."));
}

#[test]
fn a_multi_select_question_has_its_ticks_and_its_cursor_row() {
    let ticked = question(screen!("multi-select"));
    assert!(ticked.multi_select);
    assert_eq!(ticked.focus, QuestionFocus::Choice);
    let selected: Vec<bool> = ticked.options.iter().map(|option| option.selected).collect();
    assert_eq!(selected.iter().filter(|ticked| **ticked).count(), 1);
    assert!(ticked.options.iter().all(|option| !option.label.starts_with('[')));

    let own = question(screen!("multi-select-own-answer"));
    assert_eq!(own.focus, QuestionFocus::OwnAnswer);
}

#[test]
fn a_form_with_two_questions_shows_the_open_one() {
    for (screen, title, is_multi_select) in [
        (screen!("two-questions"), "Which color?", false),
        (screen!("two-multi-select"), "Which fruits?", true),
    ] {
        let question = question(screen);
        assert_eq!(question.title, title);
        assert_eq!(question.multi_select, is_multi_select);
        assert_eq!((question.tabs.len(), question.active_tab), (2, Some(0)));
    }
}

#[test]
fn each_answered_question_has_its_own_answer() {
    let doc = read(screen!("two-questions-answered"));
    let texts: Vec<String> = doc
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Person(text) => Some(format!("person {text:?}")),
            BlockBody::Agent(text) => Some(format!("agent {text:?}")),
            _ => None,
        })
        .collect();
    let of = |who: &str, text: &str| {
        texts
            .iter()
            .position(|block| block.starts_with(who) && block.contains(&format!("{text:?}")))
            .unwrap_or_else(|| panic!("no {who} block {text:?} in {texts:#?}"))
    };
    let order = [
        of("agent", "Which color?"),
        of("person", "Green"),
        of("agent", "Which shape?"),
        of("person", "Circle"),
    ];
    assert!(order.is_sorted(), "{order:?}");
}

/// A command can hold rows that look like answers or like the title.
#[test]
fn rows_of_a_command_are_not_answers() {
    let screen = screen!("command");
    let mut rows: Vec<&str> = screen.lines().collect();
    let row = rows
        .iter()
        .rposition(|line| line.contains("touch p0-probe.txt && ls"))
        .expect("the command row");
    let below = rows.split_off(row + 1);
    rows.extend(["   Run this command?", "> 1. No, cancel", "  2. Yes, run command"]);
    rows.extend(below);
    let prompt = prompt_of(&rows);
    assert_eq!(prompt.options.len(), 4);
    assert_eq!(prompt.options[0].label, "Yes, run command");
    assert!(code(&prompt).contains("1. No, cancel"), "{}", code(&prompt));
}

/// Rows that the reader does not know between the title and the hints, or a
/// second cursor, take the answers away and keep the text.
#[test]
fn an_unproved_list_of_answers_has_no_buttons() {
    let screen = screen!("command");
    let option = screen
        .lines()
        .position(|line| line.contains("4. No, cancel"))
        .expect("the last option");
    for changed in ["  5. No, cancel", "> 4. No, cancel", "  4. Maybe"] {
        let mut rows: Vec<&str> = screen.lines().collect();
        rows[option] = changed;
        let prompt = prompt_of(&rows);
        assert!(prompt.options.is_empty(), "{changed:?}: {:?}", prompt.options);
        assert_eq!(prompt.kind, PermissionPromptKind::Unknown);
        assert!(code(&prompt).contains("touch p0-probe.txt"), "{changed:?}");
    }
}

fn prompt_of(rows: &[&str]) -> PermissionPrompt {
    read(&rows.join("\n")).permission_prompt.expect("a prompt")
}

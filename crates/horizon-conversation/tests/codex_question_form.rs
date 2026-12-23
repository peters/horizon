//! The open question form of Codex is a question card (CONV-119). The rows
//! have the styles that the program writes.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, PermissionPromptKind, Question};

const PERSON: &str = "\x1b[1;2m› \x1b[0mPlan the beds";
const REPLY: &str = "\x1b[2m• \x1b[0mI need one choice before I start.";
const BAND: &str = "\x1b[0;48;2;43;47;55m";
const DIM: &str = "\x1b[0;2;48;2;43;47;55m";
const ACCENT: &str = "\x1b[0;38;2;99;168;248;48;2;43;47;55m";
const CURSOR: &str = "\x1b[0;1;38;2;0;0;46;48;2;99;168;248m";
const CURSOR_DETAIL: &str = "\x1b[0;38;2;0;0;46;48;2;99;168;248m";
const NONE_DETAIL: &str = "Optionally, add details in notes (tab)";
const FOOTER: &str = "tab to add notes | enter to submit answer | esc to interrupt";

fn header(text: &str) -> String {
    format!("{BAND}  {DIM}{text}{BAND}   \x1b[0m")
}

fn question(text: &str) -> String {
    format!("{BAND}  {ACCENT}{text}{BAND}   \x1b[0m")
}

fn answered_question(text: &str) -> String {
    format!("{BAND}  {text}   \x1b[0m")
}

fn cursor(label: &str, detail: &str) -> String {
    format!("{BAND}  {CURSOR}{label}  {CURSOR_DETAIL}{detail}   \x1b[0m")
}

fn option(label: &str, detail: &str) -> String {
    format!("{BAND}  {label}  {DIM}{detail}{BAND}   \x1b[0m")
}

fn plain(text: &str) -> String {
    format!("{BAND}  {text}   \x1b[0m")
}

fn blank() -> String {
    format!("{BAND}      \x1b[0m")
}

/// The three parts of a form with a free row between them.
fn form(top: &[String], options: &[String], footer: &[String]) -> Vec<String> {
    let mut rows = vec![PERSON.to_owned(), String::new(), REPLY.to_owned(), String::new()];
    for part in [top, options, footer] {
        rows.push(blank());
        rows.extend_from_slice(part);
    }
    rows.push(blank());
    rows
}

fn beds() -> Vec<String> {
    vec![
        cursor("› 1. North bed (Recommended)", "It is dry."),
        option("  2. Wait                   ", ""),
        option("  3. 1. Both - on one day   ", "Two people | one frame each."),
        option("  4. None of the above      ", NONE_DETAIL),
    ]
}

fn one_question(options: &[String], footer: &str) -> Vec<String> {
    form(
        &[header("Question 1/1 (1 unanswered)"), question("Which bed is first?")],
        options,
        &[plain(footer)],
    )
}

fn document(rows: &[String]) -> ConversationDocument {
    let doc = build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, rows), None);
    assert_eq!(doc.validate(), Ok(()), "built document must satisfy DocumentLimits");
    doc
}

fn card(doc: &ConversationDocument) -> &Question {
    assert_eq!(doc.permission_prompt, None, "the form has one card");
    let [person, agent, card] = doc.blocks.as_slice() else {
        panic!("person, reply and card: {:?}", doc.blocks);
    };
    assert!(matches!(person.body, BlockBody::Person(_)));
    assert!(matches!(agent.body, BlockBody::Agent(_)));
    assert!(!format!("{:?}", agent.body).contains("bed"), "{:?}", agent.body);
    match &card.body {
        BlockBody::Question(question) => question,
        other => panic!("question card: {other:?}"),
    }
}

fn options(question: &Question) -> Vec<(&str, Option<&str>, bool)> {
    question
        .options
        .iter()
        .map(|option| (option.label.as_str(), option.description.as_deref(), option.selected))
        .collect()
}

fn assert_fallback(rows: &[String]) {
    let doc = document(rows);
    let prompt = doc.permission_prompt.as_ref().expect("fallback card");
    assert_eq!(prompt.kind, PermissionPromptKind::Unknown);
    assert!(
        !doc.blocks
            .iter()
            .any(|block| matches!(block.body, BlockBody::Question(_))),
        "{:?}",
        doc.blocks
    );
}

#[test]
fn an_open_question_is_a_card_with_its_options() {
    let doc = document(&one_question(&beds(), FOOTER));
    let card = card(&doc);
    assert_eq!(card.title, "Which bed is first?");
    assert_eq!(
        options(card),
        [
            ("North bed (Recommended)", Some("It is dry."), true),
            ("Wait", None, false),
            ("1. Both - on one day", Some("Two people | one frame each."), false),
            ("None of the above", None, false),
        ]
    );
    assert!(card.tabs.is_empty());
    // Typed text goes to the notes of an option, not to an option of its own.
    assert!(!card.allow_free_text && !card.multi_select);
}

#[test]
fn wrapped_labels_and_descriptions_are_joined() {
    let rows = form(
        &[
            header("Question 1/1 (1 unanswered)"),
            question("Which bed is first when the"),
            question("soil has rested?"),
        ],
        &[
            option("  1. Sow the north", "The hose must"),
            option("     bed first    ", "reach the path."),
            cursor("› 2. Sow the south", "It is wet"),
            cursor("     bed          ", "after the rain."),
            option("  3. None of the  ", "Optionally"),
            option("     above        ", ", add details"),
            option("                  ", "in notes (tab)"),
        ],
        &[
            plain("tab to add notes"),
            plain("enter to submit answer"),
            plain("esc to interrupt"),
        ],
    );
    let doc = document(&rows);
    let card = card(&doc);
    assert_eq!(card.title, "Which bed is first when the soil has rested?");
    assert_eq!(
        options(card),
        [
            ("Sow the north bed first", Some("The hose must reach the path."), false),
            ("Sow the south bed", Some("It is wet after the rain."), true),
            ("None of the above", None, false),
        ]
    );
}

#[test]
fn several_questions_have_one_tab_each() {
    let footer = "tab to add notes | enter to submit answer | ←/→ to navigate questions | esc to interrupt";
    let screen = |place: &str, title: String| {
        let doc = document(&form(&[header(place), title], &beds(), &[plain(footer)]));
        let card = card(&doc);
        let answered: Vec<bool> = card.tabs.iter().map(|tab| tab.answered).collect();
        (card.active_tab, answered)
    };
    let title = "Which bed is first?";
    assert_eq!(
        screen("Question 1/3 (3 unanswered)", question(title)),
        (Some(0), vec![false, false, false])
    );
    assert_eq!(
        screen("Question 2/3 (2 unanswered)", question(title)),
        (Some(1), vec![true, false, false])
    );
    // Back at an answered question, its text has no accent color.
    assert_eq!(
        screen("Question 1/3 (2 unanswered)", answered_question(title)),
        (Some(0), vec![true, false, false])
    );
}

#[test]
fn a_form_that_a_digit_does_not_answer_stays_in_the_fallback_card() {
    let mut with_note = beds();
    with_note.extend([blank(), plain("› Water it first")]);
    assert_fallback(&one_question(
        &with_note,
        "tab or esc to clear notes | enter to submit answer",
    ));
    // A short panel hides the last options.
    let short = "option 1/4 | tab to add notes | enter to submit answer | esc to interrupt";
    assert_fallback(&one_question(&beds()[..3], short));
    card(&document(&one_question(&beds(), short)));
    assert_fallback(&one_question(&beds(), "tab to add notes | enter to do something else"));
}

#[test]
fn text_without_the_styles_of_the_program_is_not_a_card() {
    let is_card = |rows: &[String]| {
        document(rows)
            .blocks
            .iter()
            .any(|block| matches!(block.body, BlockBody::Question(_)))
    };
    let styled = one_question(&beds(), FOOTER);
    assert!(is_card(&styled));
    let mut bright_header = styled.clone();
    bright_header[5] = plain("Question 1/1 (1 unanswered)");
    assert!(!is_card(&bright_header));
    // The label and the description have the same style.
    let mut one_style = styled.clone();
    one_style[10] = plain("  3. Both   Two people.");
    assert!(!is_card(&one_style));
    // The form is not the last thing on the screen.
    let mut answered = styled;
    answered.extend(["", "\x1b[2m• \x1b[0mThe north bed is first."].map(str::to_owned));
    assert!(!is_card(&answered));
}

#[test]
fn the_confirm_form_for_skipped_questions_is_not_in_the_reply() {
    let rows = form(
        &[
            plain("\x1b[1mSubmit with unanswered questions?"),
            header("2 unanswered questions"),
        ],
        &[
            cursor("› 1. Proceed", "Submit with 2 unanswered questions"),
            option("  2. Go back", "Return to the first unanswered question"),
        ],
        &[plain("Press enter to confirm or esc to go back")],
    );
    assert_fallback(&rows);
    let doc = document(&rows);
    assert_eq!(doc.blocks.len(), 2, "{:?}", doc.blocks);
    let reply = format!("{:?}", doc.blocks[1].body);
    assert!(
        reply.contains("I need one choice") && !reply.contains("unanswered"),
        "{reply}"
    );
}

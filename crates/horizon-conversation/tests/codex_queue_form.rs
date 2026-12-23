//! The open form of the waiting Codex questions (CONV-128). A digit answers at
//! once, so a card must have exactly the choices of the terminal.

use horizon_conversation::composer::QuestionCardForm;
use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Question, QuestionFocus};

macro_rules! screen {
    ($name:literal) => {
        include_str!(concat!("fixtures/codex-0-179-0-", $name, ".txt"))
    };
}

const FORM: &str = screen!("form");

fn read(screen: &str) -> ConversationDocument {
    let doc = build(
        AgentKind::Codex,
        &TerminalLines::from_raw_lines(0, screen.lines()),
        None,
    );
    assert_eq!(doc.validate(), Ok(()));
    doc
}

fn question_of(doc: &ConversationDocument) -> Option<&Question> {
    match doc.blocks.last().map(|block| &block.body) {
        Some(BlockBody::Question(question)) => Some(question),
        _ => None,
    }
}

/// The card, after a check that no row of the form is also in the reply.
fn question(screen: &str) -> Question {
    let doc = read(screen);
    assert_eq!(doc.permission_prompt, None);
    assert_eq!(doc.status, None, "Escape closes the form and stops no work");
    let question = question_of(&doc).expect("a question card").clone();
    let reply = format!("{:?}", &doc.blocks[..doc.blocks.len() - 1]);
    for text in ["Queued follow-up", "enter submit", "Working (", "? Which", "1. "] {
        assert!(!reply.contains(text), "{text:?} is also in the reply: {reply}");
    }
    question
}

fn choices(question: &Question) -> Vec<(&str, Option<&str>, bool)> {
    question
        .options
        .iter()
        .map(|option| (option.label.as_str(), option.description.as_deref(), option.selected))
        .collect()
}

#[test]
fn the_open_form_is_one_card_with_the_choices_of_the_terminal() {
    let card = question(FORM);
    assert_eq!(card.title, "Which color?");
    assert_eq!(
        choices(&card),
        [
            ("Red", Some("bold and warm"), true),
            ("Green", Some("fresh and natural"), false),
            ("Blue", Some("cool and calm"), false),
        ]
    );
    assert!(card.allow_free_text && !card.multi_select && card.tabs.is_empty());
    assert_eq!((card.focus, card.cursor), (QuestionFocus::Choice, Some(0)));
    let form = QuestionCardForm::from_question(&card);
    assert_eq!(form.option_digit(1), Some(b'2'));
    assert_eq!(form.free_text_digit(), Some(b'4'));
}

#[test]
fn a_form_with_several_questions_names_its_place() {
    for (screen, place, title, labels) in [
        (
            screen!("form-first-of-two"),
            "Question 1 of 2",
            "Which color?",
            ["Red", "Green"],
        ),
        (
            screen!("form-60-columns"),
            "Question 1 of 2",
            "Which color?",
            ["Red", "Green"],
        ),
        (
            screen!("form-last-of-two"),
            "Question 2 of 2",
            "Which shape?",
            ["Circle", "Square"],
        ),
    ] {
        let card = question(screen);
        assert_eq!(card.title, title);
        assert_eq!(choices(&card), [(labels[0], None, true), (labels[1], None, false)]);
        // No key of the card goes to the other question.
        assert_eq!(card.active_tab, None);
        assert_eq!(
            card.tabs.iter().map(|tab| tab.title.as_str()).collect::<Vec<_>>(),
            [place]
        );
    }
}

#[test]
fn a_narrow_panel_keeps_the_complete_choices() {
    let card = question(screen!("form-long-60-columns"));
    assert_eq!(
        card.title,
        "Which plan should we follow for the synthetic migration of the example data set?"
    );
    let choices = choices(&card);
    assert_eq!(
        choices.iter().map(|choice| choice.2).collect::<Vec<_>>(),
        [false, true, false]
    );
    assert_eq!(
        choices[1].0,
        "Migrate the entire example data set in one run and verify afterward"
    );
    assert!(
        choices[0]
            .1
            .is_some_and(|text| text.ends_with("affects the next batch."))
    );
    assert!(
        choices[2]
            .1
            .is_some_and(|text| text.ends_with("is explained or corrected."))
    );
}

#[test]
fn the_card_knows_when_a_digit_is_text() {
    let empty = question(screen!("form-other-empty"));
    assert_eq!((empty.focus, empty.cursor), (QuestionFocus::OwnAnswer, None));
    assert!(empty.allow_free_text);
    for screen in [screen!("form-other-text"), screen!("form-other-two-lines")] {
        let typed = question(screen);
        assert_eq!((typed.focus, typed.cursor), (QuestionFocus::OwnAnswer, None));
        assert_eq!(typed.options.len(), 3);
        assert!(!typed.allow_free_text, "a second answer would join the typed text");
        assert!(typed.options.iter().all(|option| !option.selected));
    }
}

#[test]
fn an_answered_question_has_no_card() {
    let doc = read(screen!("form-answered"));
    assert_eq!(doc.permission_prompt, None);
    assert!(
        doc.blocks
            .iter()
            .all(|block| !matches!(block.body, BlockBody::Question(_))),
        "{doc:?}"
    );
}

#[test]
fn a_changed_form_gives_no_choices() {
    for (from, to) in [
        ("\u{203a} 1. Red", "  1. Red"),
        ("    2. Green", "  \u{203a} 2. Green"),
        ("    2. Green", "    3. Green"),
        ("    2. Green", "  2. Green"),
        ("    4. Other", "    4. Another"),
        ("\x1b[1menter", "\x1b[22menter"),
        ("main prompt", "main menu"),
        ("  \x1b[38;2;99;168;248mWhich color?", "  Which color?"),
        ("Queued follow-up inputs", "Queued messages"),
        ("Queued follow-up inputs\n\n", "Queued follow-up inputs\n\n\n"),
    ] {
        assert!(FORM.contains(from), "{from:?}");
        let doc = read(&FORM.replacen(from, to, 1));
        assert!(
            question_of(&doc).is_none_or(|question| question.options.is_empty()),
            "{from:?} \u{2192} {to:?}: {doc:?}"
        );
        assert!(doc.permission_prompt.is_some(), "{from:?} \u{2192} {to:?}: {doc:?}");
    }
    let more = format!("{}\n\n  A later row.", FORM.trim_end());
    assert!(question_of(&read(&more)).is_none_or(|question| question.options.is_empty()));
}

#[test]
fn an_open_form_with_unknown_choices_opens_the_terminal() {
    let doc = read(&FORM.replacen("    2. Green", "    3. Green", 1));
    let prompt = doc.permission_prompt.as_ref().expect("a prompt");
    assert!(prompt.is_terminal_question(), "{prompt:?}");
    let code = prompt.code.as_ref().expect("the rows of the form");
    assert!(code.text.contains("Which color?") && code.text.contains("enter submit"));
    assert!(!format!("{:?}", doc.blocks).contains("Which color?\""), "{doc:?}");
}

#[test]
fn each_step_of_the_form_reads_the_same_when_it_grows() {
    let mut incremental = horizon_conversation::IncrementalDocumentBuilder::new(AgentKind::Codex);
    let history = "› Hello\n\n• Welcome.\n\n".repeat(42);
    let mut previous = None;
    for screen in [
        screen!("queue-after-message"),
        FORM,
        screen!("form-other-empty"),
        screen!("form-other-text"),
        FORM,
        screen!("form-answered"),
    ] {
        let screen = format!("{history}{screen}");
        let lines = TerminalLines::from_raw_lines(107, screen.lines());
        let doc = build(AgentKind::Codex, &lines, previous.as_ref());
        assert_eq!(incremental.build(&lines), &doc);
        previous = Some(doc);
    }
}

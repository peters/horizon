//! CONV-128. An open Codex form becomes a card with choices only when the
//! program drew the whole form and the selection is on a listed choice.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, PermissionPrompt, Question, QuestionCardForm};

/// A real Codex 0.178 screen after Shift+Left opened a single waiting question.
const OPEN_ONE: &str = include_str!("fixtures/codex-queue-opened-one.txt");
const SELECTED_FIRST: &str = "  \x1b[1;7m› 1. Apple";
const SEVERAL_FOOTER: &str = "main prompt\x1b[0m   \x1b[1mshift+←\x1b[0m next question";

fn build_from_screen(screen: &str) -> ConversationDocument {
    let lines: Vec<&str> = screen.split('\n').collect();
    let doc = build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, lines), None);
    assert_eq!(doc.validate(), Ok(()), "built document must satisfy DocumentLimits");
    doc
}

fn card(doc: &ConversationDocument) -> Option<&Question> {
    match &doc.blocks.last()?.body {
        BlockBody::Question(question) => Some(question),
        _ => None,
    }
}

fn is_read_only(doc: &ConversationDocument) -> bool {
    card(doc).is_none()
        && doc
            .permission_prompt
            .as_ref()
            .is_some_and(PermissionPrompt::is_terminal_question)
}

/// Move the selection of the recorded form to the `Other` row with `label`.
fn selection_on_other(label: &str) -> String {
    assert!(OPEN_ONE.contains(SELECTED_FIRST) && OPEN_ONE.contains("\n    3. Other\n"));
    let first_end = OPEN_ONE.find(SELECTED_FIRST).expect("selected row");
    let row_end = first_end + OPEN_ONE[first_end..].find('\n').expect("row end");
    let mut screen = OPEN_ONE.to_owned();
    screen.replace_range(first_end..row_end, "    1. Apple");
    screen.replacen("\n    3. Other\n", &format!("\n  \x1b[1;7m› 3. {label}\x1b[0m\n"), 1)
}

#[test]
fn a_single_open_form_is_a_card_with_its_listed_choices() {
    let doc = build_from_screen(OPEN_ONE);
    assert!(doc.permission_prompt.is_none(), "{doc:?}");
    let question = card(&doc).expect("question card");
    assert_eq!(question.title, "Which fruit?");
    assert_eq!(question.prompt.as_deref(), Some("For another answer, use Terminal."));
    let labels: Vec<_> = question
        .options
        .iter()
        .map(|o| (o.label.as_str(), o.selected))
        .collect();
    assert_eq!(labels, [("Apple", true), ("Pear", false)]);
    assert!(!question.allow_free_text && !question.multi_select && question.tabs.is_empty());
    assert_eq!(
        QuestionCardForm::from_question(question),
        QuestionCardForm::SingleSelect {
            option_count: 2,
            free_text_option: None,
            tab_count: 0,
            active_tab: None,
            has_cursor: true,
        }
    );
}

#[test]
fn one_question_of_several_shows_its_position() {
    let screen = OPEN_ONE
        .replacen(
            "Queued follow-up inputs\n\n\n",
            "Queued follow-up inputs\n\n  2 of 3\n",
            1,
        )
        .replacen("main prompt", SEVERAL_FOOTER, 1);
    let doc = build_from_screen(&screen);
    assert!(doc.permission_prompt.is_none(), "{doc:?}");
    let question = card(&doc).expect("question card");
    assert_eq!(question.title, "Which fruit?");
    assert_eq!(
        question.prompt.as_deref(),
        Some("Question 2 of 3. For another answer, use Terminal.")
    );
    assert_eq!(question.options.len(), 2);
}

#[test]
fn the_selection_on_the_other_row_keeps_the_read_only_prompt() {
    // On this row Codex takes a digit as typed text.
    for label in ["Other", "teal", "1"] {
        let doc = build_from_screen(&selection_on_other(label));
        assert!(is_read_only(&doc), "{label:?}: {doc:?}");
    }
}

#[test]
fn a_form_without_the_marks_of_the_program_keeps_the_read_only_prompt() {
    let plain_selection = OPEN_ONE.replacen(SELECTED_FIRST, "  › 1. Apple", 1);
    let plain_footer = OPEN_ONE.replacen("\x1b[1menter\x1b[0m submit", "enter submit", 1);
    let no_other = OPEN_ONE.replacen("    3. Other", "    3. Plum", 1);
    for (name, screen) in [
        ("selection", plain_selection),
        ("footer", plain_footer),
        ("other", no_other),
    ] {
        assert_ne!(screen, OPEN_ONE, "{name}");
        let doc = build_from_screen(&screen);
        assert!(is_read_only(&doc), "{name}: {doc:?}");
    }
}

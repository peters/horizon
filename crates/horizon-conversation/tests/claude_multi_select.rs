//! The multi-select question form of Claude Code 2.1.355, with the cursor on
//! each kind of row. The rows are from the real program with invented text.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Question, QuestionCardForm};

const FORMS: &str = include_str!("fixtures/claude-multi-select-2-1-355.txt");

fn form_document(name: &str) -> ConversationDocument {
    let lines: Vec<_> = FORMS
        .lines()
        .skip_while(|line| line.strip_prefix("=== ") != Some(name))
        .skip(1)
        .take_while(|line| !line.starts_with("=== "))
        .collect();
    assert!(!lines.is_empty(), "no form {name}");
    let doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, lines), None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

fn question(name: &str) -> Question {
    let doc = form_document(name);
    assert!(doc.permission_prompt.is_none(), "{name}: {:?}", doc.permission_prompt);
    let Some(BlockBody::Question(question)) = doc.blocks.last().map(|block| &block.body) else {
        panic!("{name}: expected a question in {doc:?}");
    };
    assert_eq!(question.title, "Which tools do you have?");
    assert!(question.multi_select);
    question.clone()
}

fn options(question: &Question) -> Vec<(&str, bool)> {
    question
        .options
        .iter()
        .map(|option| (option.label.as_str(), option.selected))
        .collect()
}

#[test]
fn a_multi_select_form_is_a_card_with_the_cursor_on_each_row() {
    for (name, hose, steps, cursor) in [
        ("tabs-option", false, 4, Some(0)),
        ("tabs-next", true, 0, None),
        ("lone-free-row", true, 1, None),
        ("lone-submit", false, 0, None),
    ] {
        let question = question(name);
        assert_eq!(
            options(&question),
            [("Rake", false), ("Hose", hose), ("Spade", false)],
            "{name}"
        );
        assert!(question.allow_free_text, "{name}");
        assert_eq!(question.submit_steps, Some(steps), "{name}");
        assert_eq!(question.cursor_option(), cursor, "{name}");
    }
}

#[test]
fn a_multi_select_tab_keeps_its_tabs_and_their_answers() {
    for (name, tools_answered) in [("tabs-option", false), ("tabs-next", true)] {
        let question = question(name);
        let tabs: Vec<_> = question
            .tabs
            .iter()
            .map(|tab| (tab.title.as_str(), tab.answered))
            .collect();
        assert_eq!(
            tabs,
            [("North bed", true), ("Tools", tools_answered), ("Start", false)],
            "{name}"
        );
        assert_eq!(question.active_tab, Some(1), "{name}");
    }
}

#[test]
fn a_typed_answer_is_a_checked_option() {
    for (name, hose, steps, cursor) in [
        ("typed-submit", true, 0, None),
        ("typed-option", true, 2, Some(2)),
        ("tabs-typed-next", false, 0, None),
    ] {
        let question = question(name);
        assert_eq!(
            options(&question),
            [("Rake", false), ("Hose", hose), ("Spade", false), ("Twine", true)],
            "{name}"
        );
        assert_eq!(question.options[3].description, None, "{name}");
        assert!(!question.allow_free_text, "{name}");
        assert_eq!(question.submit_steps, Some(steps), "{name}");
        assert_eq!(question.cursor_option(), cursor, "{name}");
    }
}

#[test]
fn the_cursor_place_does_not_make_a_different_card() {
    let form = |name| QuestionCardForm::from_question(&question(name));
    assert!(form("tabs-option").is_same_card(form("tabs-next")));
    assert!(form("lone-free-row").is_same_card(form("lone-submit")));
    assert!(!form("tabs-option").is_same_card(form("lone-submit")));
}

/// `Submit` in a reply is a word. It makes a form only below checkboxes.
#[test]
fn a_reply_that_ends_with_submit_is_not_a_question() {
    let reply = "\x1b[0;38;2;255;255;255m●\x1b[0m Choose a tool:\n\n    1. Rake\n    2. Hose\n       Submit\n";
    let doc = build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines(0, reply.lines()),
        None,
    );
    assert!(doc.permission_prompt.is_none());
    assert!(
        doc.blocks.iter().all(|block| matches!(block.body, BlockBody::Agent(_))),
        "{doc:?}"
    );
}

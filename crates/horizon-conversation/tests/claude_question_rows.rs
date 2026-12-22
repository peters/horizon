//! Rows of the question forms of Claude Code 2.1.355: which row has the
//! cursor, and which options are ticked. The meaning of a key depends on it.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, Question, QuestionFocus};

macro_rules! screen {
    ($name:literal) => {
        include_str!(concat!("fixtures/claude-2-1-355-", $name, ".txt"))
    };
}

fn question(screen: &str) -> Question {
    let doc = build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines(0, screen.lines()),
        None,
    );
    assert_eq!(doc.validate(), Ok(()));
    assert!(doc.permission_prompt.is_none(), "{:?}", doc.permission_prompt);
    match doc.blocks.into_iter().last().map(|block| block.body) {
        Some(BlockBody::Question(question)) => question,
        other => panic!("expected a question, got {other:?}"),
    }
}

fn labels(question: &Question) -> Vec<(&str, bool)> {
    question
        .options
        .iter()
        .map(|option| (option.label.as_str(), option.selected))
        .collect()
}

#[test]
fn the_cursor_row_of_a_multi_select_is_known() {
    let plain = [("Apple", false), ("Pear", false), ("Plum", false)];
    for (screen, focus) in [
        (screen!("multi-open"), QuestionFocus::Choice),
        (screen!("multi-own-empty"), QuestionFocus::OwnAnswer),
    ] {
        let question = question(screen);
        assert_eq!(question.title, "Which fruits?");
        assert!(question.multi_select && question.allow_free_text);
        assert_eq!(labels(&question), plain);
        assert_eq!(question.focus, focus);
    }
    let question = question(screen!("multi-submit-row"));
    assert_eq!(question.focus, QuestionFocus::Submit);
    assert_eq!(labels(&question), [("Apple", false), ("Pear", true), ("Plum", false)]);
}

#[test]
fn a_filled_own_answer_is_a_ticked_option() {
    for (screen, apple, focus) in [
        (screen!("multi-own-filled"), false, QuestionFocus::OwnAnswer),
        (screen!("multi-own-left"), true, QuestionFocus::Choice),
    ] {
        let question = question(screen);
        assert_eq!(
            labels(&question),
            [("Apple", apple), ("Pear", true), ("Plum", false), ("Fig", true)]
        );
        assert_eq!(question.focus, focus);
        assert!(!question.allow_free_text, "the row already holds the own answer");
    }
}

#[test]
fn an_empty_own_answer_row_of_a_single_select_has_the_focus() {
    let question = question(screen!("single-own-empty"));
    assert_eq!(question.focus, QuestionFocus::OwnAnswer);
    assert!(!question.multi_select && question.allow_free_text);
    assert_eq!(question.options.len(), 3);
}

#[test]
fn several_multi_selects_give_a_usable_card_for_each_question() {
    for (screen, title, active, focus) in [
        (screen!("tabs-open"), "Which fruits?", 0, QuestionFocus::Choice),
        (screen!("tabs-own-filled"), "Which fruits?", 0, QuestionFocus::OwnAnswer),
        (screen!("tabs-next-row"), "Which fruits?", 0, QuestionFocus::Submit),
        (screen!("tabs-second"), "Which colors?", 1, QuestionFocus::Choice),
    ] {
        let question = question(screen);
        assert_eq!(question.title, title);
        assert!(question.multi_select);
        assert_eq!(question.active_tab, Some(active), "{title}");
        assert_eq!(question.focus, focus);
        let tabs: Vec<_> = question.tabs.iter().map(|tab| tab.title.as_str()).collect();
        assert_eq!(tabs, ["Fruits", "Colors"]);
    }
}

#[test]
fn the_last_page_shows_the_answers() {
    let question = question(screen!("tabs-review"));
    let review: Vec<_> = question
        .review
        .iter()
        .map(|row| (row.question.as_str(), row.answer.as_str()))
        .collect();
    assert_eq!(review, [("Fruits", "Apple, Fig"), ("Colors", "Blue")]);
    assert_eq!(labels(&question).len(), 2);
    assert!(!question.multi_select);
}

/// A finished reply without an input field below it, for example while the program starts again. The list and the table
/// have the same characters as a form in a box.
#[test]
fn a_reply_with_a_list_and_a_table_is_not_a_question() {
    let rows: Vec<&str> = screen!("code-touching").lines().collect();
    let table = rows.iter().position(|row| row.contains('┌')).expect("table");
    for end in table..=rows.len() {
        let doc = build(
            AgentKind::Claude,
            &TerminalLines::from_raw_lines(0, rows[..end].iter().copied()),
            None,
        );
        let questions = doc
            .blocks
            .iter()
            .filter(|block| matches!(block.body, BlockBody::Question(_)))
            .count();
        assert_eq!(questions, 0, "row {end}");
        let text = format!("{:?}", doc.blocks);
        assert!(text.contains("Sow the seeds"), "row {end}: {text}");
    }
}

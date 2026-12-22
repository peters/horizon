//! Rows of the question forms of Claude Code 2.1.355: which row has the
//! cursor, and which options are ticked. The meaning of a key depends on it.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, PermissionPrompt, Question, QuestionCardForm, QuestionFocus};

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
    assert_eq!((question.focus, question.cursor), (QuestionFocus::OwnAnswer, None));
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

/// **Submit** without a tick and **Skip** go to this page. Without its two choices, the card has no way to answer.
#[test]
fn the_last_page_has_its_choices_when_a_question_has_no_answer() {
    for (screen, answers) in [
        (screen!("review-empty"), &[("Fruits", "Not answered")][..]),
        (
            screen!("tabs-review-empty"),
            &[("Fruits", "Not answered"), ("Colors", "Not answered")],
        ),
        (
            screen!("tabs-review-partial"),
            &[("Fruits", "Not answered"), ("Colors", "Red")],
        ),
    ] {
        let page = question(screen);
        let review: Vec<_> = page
            .review
            .iter()
            .map(|row| (row.question.as_str(), row.answer.as_str()))
            .collect();
        assert_eq!(review, answers);
        assert_eq!(labels(&page), [("Submit answers", true), ("Cancel", false)]);
        assert!(matches!(
            QuestionCardForm::from_question(&page),
            QuestionCardForm::Review {
                option_count: 2,
                has_cursor: true,
                ..
            }
        ));

        // The header of an open question looks the same. Only the answer rows make it the last page.
        let without_answers: Vec<&str> = screen.lines().filter(|row| !row.contains(":  ")).collect();
        assert!(question(&without_answers.join("\n")).review.is_empty());
    }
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

/// A full repaint moves the old screen into the history. The form that is
/// open now is the last one, also when the two forms look the same.
#[test]
fn an_older_form_in_the_history_is_not_the_open_question() {
    let forms = [
        screen!("multi-open"),
        screen!("multi-own-empty"),
        screen!("multi-own-filled"),
        screen!("multi-own-left"),
        screen!("multi-submit-row"),
        screen!("single-own-empty"),
        screen!("tabs-open"),
        screen!("tabs-second"),
        screen!("tabs-next-row"),
        screen!("tabs-review"),
        screen!("review-empty"),
        screen!("tabs-review-empty"),
        screen!("tabs-review-partial"),
    ];
    for old in forms {
        for open in forms {
            assert_eq!(question(&format!("{old}\n{open}")), question(open));
            assert_eq!(question(&format!("{old}\n\n{old}\n\n\n{open}")), question(open));
        }
    }
}

fn command_permission(command: &str) -> String {
    let rule = "─".repeat(60);
    format!(
        "{rule}\n Bash command\n\n   {command}\n   Run it\n\n This command requires approval\n\n \
         Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel · Tab to amend\n"
    )
}

fn permission(screen: &str) -> Option<PermissionPrompt> {
    let doc = build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines(0, screen.lines()),
        None,
    );
    assert_eq!(doc.validate(), Ok(()));
    let question = doc
        .blocks
        .iter()
        .any(|block| matches!(block.body, BlockBody::Question(_)));
    assert!(!question, "a question card hides the permission: {:?}", doc.blocks);
    doc.permission_prompt
}

/// The digit 1 approves a command. The card must thus never show an older
/// question or an older command while a permission is open.
#[test]
fn an_older_form_in_the_history_is_not_the_open_permission() {
    let open = command_permission("rm two.txt");
    let expected = permission(&open);
    assert!(expected.is_some());
    for old in [
        screen!("multi-open"),
        screen!("single-own-empty"),
        &command_permission("sleep 1"),
    ] {
        assert_eq!(permission(&format!("{old}\n{open}")), expected);
    }
    let old = command_permission("sleep 1");
    for open in [screen!("multi-open"), screen!("tabs-second")] {
        assert_eq!(question(&format!("{old}\n{open}")), question(open));
    }
}

/// A command can print the text of a key row. The card still shows all of it.
#[test]
fn a_command_that_prints_a_key_row_stays_complete() {
    let command = "rm one.txt\n   Esc to cancel · Tab to amend\n   ────────────────────\n   rm two.txt";
    let prompt = permission(&command_permission(command)).expect("permission");
    let code = prompt.code.expect("command").text;
    assert!(code.contains("rm one.txt") && code.contains("rm two.txt"), "{code}");
}

const RULE: &str = "────────────────────────────────────────";

/// The input box has a no-break space after its marker. An option has an
/// ordinary space after the cursor.
#[test]
fn a_numbered_draft_in_an_input_box_is_not_a_prompt() {
    let above = "● Done.\n\n  │ a │ b │\n\n";
    for draft in [
        "❯\u{a0}1. first\n  2. second",
        "❯\u{a0}1. first\n  2. Type something",
        "❯\u{a0}1. first\n  2. Other",
    ] {
        for end in [String::new(), format!("\n{RULE}\n  ? for shortcuts")] {
            let screen = format!("{above}{RULE}\n{draft}{end}");
            let doc = build(
                AgentKind::Claude,
                &TerminalLines::from_raw_lines(0, screen.lines()),
                None,
            );
            assert_eq!(doc.validate(), Ok(()));
            assert!(doc.permission_prompt.is_none(), "{screen}");
            assert_eq!(doc.blocks.len(), 1, "{screen}\n{:?}", doc.blocks);
            assert!(matches!(doc.blocks[0].body, BlockBody::Agent(_)), "{screen}");
        }
    }
}

#[test]
fn an_unfinished_diagram_in_a_reply_is_not_a_question() {
    for rows in ["  ┌──────────┐\n  │ Reader   │", "╭──────────╮\n│ Reader   │"]
    {
        let screen = format!("● The parts:\n\n{rows}");
        let doc = build(
            AgentKind::Claude,
            &TerminalLines::from_raw_lines(0, screen.lines()),
            None,
        );
        assert_eq!(doc.validate(), Ok(()));
        assert!(
            doc.blocks.iter().all(|block| matches!(block.body, BlockBody::Agent(_))),
            "{:?}",
            doc.blocks
        );
    }
}

/// A reply that still streams has no bottom border yet.
const CUT_TABLE: [&str; 4] = [
    "  ┌───────────┬──────────────────────────────────────────────┐",
    "  │ Bed       │ What to do next in the spring                │",
    "  ├───────────┼──────────────────────────────────────────────┤",
    "  │ North bed │ Water it each day until the rain comes back. │",
];

const CUT_BOX: [&str; 3] = [
    "  ┌──────────────────────────────────────────────┐",
    "  │ What to do next in the spring                │",
    "  │ Water it each day until the rain comes back. │",
];

#[test]
fn a_table_or_box_cut_before_its_bottom_border_is_not_a_question() {
    for all_rows in [CUT_TABLE.as_slice(), CUT_BOX.as_slice()] {
        for end in 1..=all_rows.len() {
            let rows = all_rows[..end].join("\n");
            for agent in [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy] {
                let screen = format!("● The parts:\n\n{rows}");
                let doc = build(agent, &TerminalLines::from_raw_lines(0, screen.lines()), None);
                assert_eq!(doc.validate(), Ok(()));
                assert!(doc.permission_prompt.is_none(), "{agent:?}\n{rows}");
                assert!(
                    !doc.blocks
                        .iter()
                        .any(|block| matches!(block.body, BlockBody::Question(_))),
                    "{agent:?}\n{rows}\n{:?}",
                    doc.blocks
                );
            }
        }
    }
}

/// The same rows with an ordinary space are a form that is open.
#[test]
fn a_form_below_a_rule_stays_a_prompt() {
    let screen = format!("● Done.\n\n{RULE}\n❯ 1. first\n  2. Type something\n\nEnter to select · Esc to cancel");
    let doc = build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines(0, screen.lines()),
        None,
    );
    let question = doc
        .blocks
        .iter()
        .any(|block| matches!(block.body, BlockBody::Question(_)));
    assert!(question || doc.permission_prompt.is_some(), "{:?}", doc.blocks);
}

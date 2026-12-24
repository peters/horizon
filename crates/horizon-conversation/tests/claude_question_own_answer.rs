//! A question form with one choice and a typed own answer (Claude Code 2.1.358).

use horizon_conversation::document::build;
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, PermissionPromptKind, Question, QuestionCardForm,
};

/// The person sent an own answer for `Zone` and went back to it from `Gear`.
const ANSWERED: &str = "\
● I need two choices.

────────────────────────────────────────────────────────────────────────────────
  Ask  Zone ✔   Gear   Submit

  Which zone?
  ❯ 1. High
       Use a high badge.
    2. Low
       Use a low badge.
    3. my own words ✔

  ↑/↓ to navigate · ←/→ to switch · enter to select · esc to cancel";

/// The person typed an own answer and moved up without sending it.
const TYPED: &str = "\
● I need one choice.

────────────────────────────────────────────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
    1. Green
       Use a green badge.
  ❯ 2. Blue
       Use a blue badge.
    3. my own words

  ↑/↓ to navigate · enter to select · esc to cancel";

/// A long own answer at 50 columns.
const WRAPPED: &str = "\
● I need one choice.

──────────────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
    1. Green
       Use a green badge.
  ❯ 2. Blue
       Use a blue badge.
    3. alpha beta gamma delta epsilon zeta eta
       theta iota kappa lambda

  enter to select · esc to cancel";

/// The cursor is still on the own answer.
const TYPING: &str = "\
● I need one choice.

────────────────────────────────────────────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
    1. Green
       Use a green badge.
    2. Blue
       Use a blue badge.
  ❯ 3. my own words

  ↑/↓ to navigate · enter to submit · ctrl+g to edit in Vim · esc to cancel";

fn read(screen: &str) -> ConversationDocument {
    let terminal = TerminalLines {
        base_line: 0,
        lines: screen.lines().map(TerminalLine::from_raw).collect(),
    };
    build(AgentKind::Claude, &terminal, None)
}

fn question(screen: &str) -> Question {
    read(screen)
        .blocks
        .into_iter()
        .find_map(|block| match block.body {
            BlockBody::Question(question) => Some(question),
            _ => None,
        })
        .expect("a question card")
}

#[track_caller]
fn assert_choices(screen: &str, title: &str, choices: [&str; 2]) -> Question {
    let question = question(screen);
    let labels: Vec<&str> = question.options.iter().map(|option| option.label.as_str()).collect();
    assert_eq!(question.title, title);
    assert_eq!(labels.get(..2), Some(&choices[..]), "{labels:?}");
    question
}

#[test]
fn a_sent_own_answer_keeps_the_choices_and_the_tabs() {
    let question = assert_choices(ANSWERED, "Which zone?", ["High", "Low"]);
    let tabs: Vec<&str> = question.tabs.iter().map(|tab| tab.title.as_str()).collect();
    assert_eq!(tabs, ["Zone", "Gear"]);
}

#[test]
fn a_typed_own_answer_keeps_the_choices() {
    assert_choices(TYPED, "Which color should it have?", ["Green", "Blue"]);
}

/// A key is a character of the answer here, so the card offers none.
#[test]
fn a_form_offers_no_choice_while_the_person_types_in_it() {
    let question = question(TYPING);
    assert!(question.options.is_empty() && !question.allow_free_text, "{question:?}");
}

/// Claude Code answers with the words when it gets the digit of their row.
#[test]
fn the_own_answer_is_the_last_choice_and_the_card_takes_no_other_text() {
    for (screen, label) in [
        (ANSWERED, "my own words ✔"),
        (TYPED, "my own words"),
        (WRAPPED, "alpha beta gamma delta epsilon zeta eta"),
    ] {
        let question = question(screen);
        let form = QuestionCardForm::from_question(&question);
        assert_eq!(question.options.len(), 3);
        assert_eq!(question.options[2].label, label);
        assert_eq!(form.option_digit(2), Some(b'3'));
        assert_eq!(form.free_text_digit(), None);
    }
}

/// The key hints break over two rows in a panel of 40 to 56 columns.
#[test]
fn broken_key_hints_are_not_text_of_the_form() {
    for hints in [
        "  enter to submit · ctrl+g to edit in\n  Vim · esc to cancel",
        "  enter to submit · ctrl+g to edit in Vim\n  · esc to cancel",
        "  enter to submit · ctrl+g to edit in Vim · esc\n  to cancel",
        "  enter to submit · ctrl+g to edit in Vim · esc to\n  cancel",
    ] {
        let form = WRAPPED.split("    3. ").next().expect("the choices").replace('❯', " ");
        let screen = format!("{form}  ❯ 3. Type something else\n\n{hints}");
        let question = question(&screen);
        assert_eq!(question.title, "Which color should it have?");
        assert_eq!(question.options.len(), 2, "{question:?}");
        assert!(question.allow_free_text);
    }
}

/// The text of a command can look like the header of a question.
#[test]
fn a_permission_prompt_with_an_ask_row_in_its_command_stays_a_permission_prompt() {
    let doc = read(
        "\
● Bash(echo)
  ⎿  Running…

────────────────────────────────────────────────────────────
 Bash command

   echo first
   Ask · Badge color

 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and don't ask again for: echo
   3. No

 Esc to cancel · Tab to amend",
    );
    let prompt = doc.permission_prompt.expect("a permission prompt");
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.options.len(), 3);
    assert!(
        !doc.blocks
            .iter()
            .any(|block| matches!(block.body, BlockBody::Question(_)))
    );
}

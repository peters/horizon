//! A question form that Claude Code 2.1.358 shortens to the rows of its terminal.

use horizon_conversation::document::build;
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Question, QuestionCardForm};

/// Four choices at 60 columns and 14 rows.
const SHORT: &str = "\
● I need one choice.

────────────────────────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
  ❯ 1. Green
       Use a green badge.
    2. Blue
       Use a blue badge.
  ↓ 3. Red
       Use a red badge.
  +2 more options
  ↑/↓ to navigate · enter to select · esc to cancel";

/// The same form after three times `Down`.
const SCROLLED: &str = "\
● I need one choice.

────────────────────────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
  ↑ 2. Blue
       Use a blue badge.
    3. Red
       Use a red badge.
  ❯ 4. Yellow
       Use a yellow badge.
  +2 more options
  ↑/↓ to navigate · enter to select · esc to cancel";

/// The same form at 10 rows with the cursor on the own answer.
const OWN_ROW_ALONE: &str = "\
● I need one choice.

────────────────────────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
  ❯ 5. Type something else
  +4 more options
  enter to submit · ctrl+g to edit in Vim · esc to cancel";

/// Two choices at 40 columns and 11 rows.
const NARROW: &str = "\
● I need one choice.

────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
  ❯ 1. Green
       Use a green badge.
  +2 more options
  enter to select · esc to cancel";

const NARROW_OWN_ROW: &str = "\
● I need one choice.

────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
  ❯ 3. Type something else
  +2 more options
  enter to submit · ctrl+g to edit in
  Vim · esc to cancel";

/// The own answer has text and the cursor. Claude Code removes choices from the
/// top of the list, so the first choice is not on the screen.
const TYPED_OWN_ROW: &str = "\
● I need one choice.

────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
  ↑ 2. Blue
       Use a blue badge.
    3. Red
       Use a red badge.
    4. Yellow
       Use a yellow badge.
  ❯ 5. alpha beta gamma delta epsilon
       zeta eta theta iota
  +1 more option
  enter to submit · ctrl+g to edit in
  Vim · esc to cancel";

/// The terminal lost rows, and rows of an old copy of the form stay above it.
const OLD_COPY_ABOVE: &str = "\
● I need one choice.

────────────────────────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
    1. Green
       Use a green badge.
  Ask · Badge color

  Which color should it have?
  ❯ 5. alpha beta gamma
 ↑ 1 more line · +4 more options
  ↑/↓ to navigate · enter to submit · ctrl+g to edit in Vim · esc to cancel";

const TABS: &str = "\
● I need two choices.

────────────────────────────────────────────────────────────
  Ask  Zone   Gear   Submit

  Which zone?
  ❯ 1. High
       Use a high badge.
  +2 more options
  ←/→ to switch · enter to select · esc to cancel";

const MULTI_SELECT: &str = "\
● I need some choices.

────────────────────────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
  ❯ 1. [ ] Green
           Use a green badge.
    2. [✔] Blue
           Use a blue badge.
  ↓ 3. [ ] Red
           Use a red badge.
       Submit
  +2 more options
  ↑/↓ to navigate · space to toggle · esc to cancel";

const MULTI_SELECT_SUBMIT: &str = "\
● I need some choices.

────────────────────────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
  ↑ 3. [ ] Red
           Use a red badge.
    4. [✔] Yellow
           Use a yellow badge.
    5. [ ] Type something else
  ❯    Submit
  +2 more options
  ↑/↓ to navigate · enter to confirm · esc to cancel";

const PLAN_60: &str = include_str!("fixtures/claude-2-1-358-plan-question-60-columns.txt");

fn read(screen: &str) -> ConversationDocument {
    let terminal = TerminalLines {
        base_line: 0,
        lines: screen.trim_end().lines().map(TerminalLine::from_raw).collect(),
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

fn labels(question: &Question) -> Vec<&str> {
    question.options.iter().map(|option| option.label.as_str()).collect()
}

#[test]
fn a_shortened_form_has_the_choices_that_it_shows() {
    let question = question(SHORT);
    assert_eq!(
        (question.title.as_str(), labels(&question)),
        ("Which color should it have?", vec!["Green", "Blue", "Red"])
    );
}

#[test]
fn a_recorded_form_with_one_visible_choice_has_that_choice() {
    let question = question(PLAN_60);
    assert_eq!(
        (question.title.as_str(), labels(&question)),
        ("Which color should the badge be?", vec!["Green"])
    );
}

/// The digit of a choice is its place in the card, so it must be the number on the screen.
#[test]
fn each_choice_of_a_shortened_form_has_the_digit_on_the_screen() {
    for (screen, digits) in [(SHORT, &b"123"[..]), (NARROW, b"1"), (TABS, b"1"), (PLAN_60, b"1")] {
        let question = question(screen);
        let form = QuestionCardForm::from_question(&question);
        let found: Vec<u8> = (0..9).filter_map(|option| form.option_digit(option)).collect();
        assert_eq!(found, digits, "{question:?}");
        assert!(question.has_hidden_options(), "the card says that more choices exist");
        assert!(
            !question.allow_free_text,
            "the row of the own answer is not on the screen"
        );
    }
}

#[test]
fn a_shortened_form_keeps_its_tabs() {
    let question = question(TABS);
    let tabs: Vec<&str> = question.tabs.iter().map(|tab| tab.title.as_str()).collect();
    assert_eq!(tabs, ["Zone", "Gear"]);
}

/// The first choice is not on the screen, or the Submit key scrolls the list.
#[test]
fn a_form_without_usable_choices_has_its_question_and_names_the_terminal() {
    for screen in [
        SCROLLED,
        OWN_ROW_ALONE,
        NARROW_OWN_ROW,
        TYPED_OWN_ROW,
        MULTI_SELECT,
        MULTI_SELECT_SUBMIT,
    ] {
        let question = question(screen);
        assert_eq!(question.title, "Which color should it have?");
        assert!(question.has_hidden_options());
        assert_eq!(QuestionCardForm::from_question(&question), QuestionCardForm::Fallback);
    }
}

/// Each digit would be a letter of the answer that has the cursor.
#[test]
fn an_old_copy_of_the_form_gives_no_digit_for_a_typed_own_answer() {
    let question = question(OLD_COPY_ABOVE);
    assert_eq!(QuestionCardForm::from_question(&question), QuestionCardForm::Fallback);
    assert!(question.options.is_empty() && !question.allow_free_text);
}

#[test]
fn a_full_form_does_not_say_that_more_choices_exist() {
    let full = SHORT
        .replace("  ↓ 3. Red", "    3. Red")
        .replace("  +2 more options", "    4. Type something else\n");
    let question = question(&full);
    assert_eq!(labels(&question), ["Green", "Blue", "Red"]);
    assert!(!question.has_hidden_options() && question.allow_free_text);
}

/// Text of the agent in a description has a larger indent than the row of the program.
#[test]
fn a_description_does_not_hide_choices() {
    let full = SHORT
        .replace("Use a red badge.", "+2 more options")
        .replace("  ↓ 3. Red", "    3. Red")
        .replace("\n  +2 more options", "\n    4. Type something else\n");
    let question = question(&full);
    assert_eq!(question.options[2].description.as_deref(), Some("+2 more options"));
    assert!(!question.has_hidden_options());
}

/// Only the `Ask` row and the key hints of a question show that the rows are choices.
#[test]
fn shortened_rows_without_the_ask_row_or_the_question_keys_have_no_choices() {
    for screen in [
        SHORT.replace("  Ask · Badge color\n", ""),
        SHORT.replace(
            "↑/↓ to navigate · enter to select · esc to cancel",
            "Esc to cancel · Tab to amend",
        ),
    ] {
        let doc = read(&screen);
        let has_choices = doc
            .blocks
            .iter()
            .any(|block| matches!(&block.body, BlockBody::Question(question) if !question.options.is_empty()));
        assert!(!has_choices, "{screen}");
    }
}

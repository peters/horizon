//! A question form of Claude Code 2.1.358 below a reply with a list or a table.

use horizon_conversation::document::build;
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Question};

const FORM: &str = "\
────────────────────────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
  ❯ 1. Green
       Use a green badge.
    2. Blue
       Use a blue badge.
    3. Type something else

  ↑/↓ to navigate · enter to select · esc to cancel";

const LIST: &str = "\
❯ Pick a color

● Three things to know:

  1. Green is calm
  2. Blue is cold

  That is all.
";

const RULE: &str = "\
❯ Pick a color

● Before the rule.

  ---

  1. Green is calm
  2. Blue is cold

  That is all.
";

const MULTI_SELECT: &str = "\
────────────────────────────────────────────────────────────
  Ask · Badge color

  Which color should it have?
    1. [✔] Green
           Use a green badge.
    2. [ ] Blue
           Use a blue badge.
    3. [ ] Type something else
  ❯    Submit

  ↑/↓ to navigate · enter to confirm · esc to cancel";

const TABS: &str = "\
────────────────────────────────────────────────────────────────────────────────
  Ask  Zone ✔   Gear   Submit

  Which gear?
  ❯ 1. Rope
       Take a rope.
    2. Boat
       Take a boat.
    3. Type something else

  ↑/↓ to navigate · ←/→ to switch · enter to select · esc to cancel";

const REVIEW: &str = "\
────────────────────────────────────────────────────────────────────────────────
  Ask  Zone ✔   Gear ✔   Submit

  Zone:  High
  Gear:  Boat

  ❯ 1. Submit answers
    2. Cancel

  ↑/↓ to navigate · ←/→ to switch · enter to select · esc to cancel";

const TABLE: &str = "\
❯ Pick a color

● The colors:

  ┌───────┬──────┐
  │ Color │ Mood │
  ├───────┼──────┤
  │ Green │ calm │
  ├───────┼──────┤
  │ Blue  │ cold │
  └───────┴──────┘

  That is all.
";

fn read(reply: &str, form: &str) -> ConversationDocument {
    let screen = format!("{reply}\n{form}");
    let terminal = TerminalLines {
        base_line: 0,
        lines: screen.lines().map(TerminalLine::from_raw).collect(),
    };
    build(AgentKind::Claude, &terminal, None)
}

fn question(doc: &ConversationDocument) -> &Question {
    let question = doc.blocks.iter().find_map(|block| match &block.body {
        BlockBody::Question(question) => Some(question),
        _ => None,
    });
    question.expect("the form is a question card")
}

/// The text of the agent, without the form.
fn reply_text(doc: &ConversationDocument) -> String {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(format!("{nodes:?}")),
            _ => None,
        })
        .collect()
}

fn message_field() -> String {
    let rule = "─".repeat(60);
    format!("{rule}\n❯ \n{rule}\n  ? for shortcuts")
}

#[track_caller]
fn assert_form_and_reply(reply: &str, last_words: &str) {
    let doc = read(reply, FORM);
    let question = question(&doc);
    let labels: Vec<&str> = question.options.iter().map(|option| option.label.as_str()).collect();
    assert_eq!(
        (question.title.as_str(), labels),
        ("Which color should it have?", vec!["Green", "Blue"]),
        "the card shows the question and its choices"
    );
    let text = reply_text(&doc);
    assert!(text.contains(last_words), "the reply keeps its end: {text}");
    assert_eq!(
        text,
        reply_text(&read(reply, &message_field())),
        "the form takes no row of the reply and adds none"
    );
}

#[test]
fn a_question_below_a_plain_reply_has_its_choices() {
    assert_form_and_reply("❯ Pick a color\n\n● I need one choice.\n", "I need one choice.");
}

#[test]
fn a_question_below_a_numbered_list_has_its_choices() {
    assert_form_and_reply(LIST, "That is all.");
}

#[test]
fn a_question_below_a_table_has_its_choices() {
    assert_form_and_reply(TABLE, "That is all.");
}

#[test]
fn a_question_below_a_rule_in_the_reply_has_its_choices() {
    assert_form_and_reply(RULE, "That is all.");
}

#[test]
fn each_kind_of_form_below_a_list_or_a_table_is_the_form_below_a_plain_reply() {
    for form in [FORM, MULTI_SELECT, TABS, REVIEW] {
        let plain = read("❯ Pick a color\n\n● I need one choice.\n", form);
        assert!(!question(&plain).options.is_empty());
        for reply in [LIST, TABLE, RULE] {
            assert_eq!(question(&read(reply, form)), question(&plain), "{reply}");
        }
    }
}

/// An open permission prompt has no `Ask` row and its choices are not those of a question.
#[test]
fn a_permission_prompt_below_a_list_stays_a_permission_prompt() {
    let prompt = "\
────────────────────────────────────────────────────────────
 Bash command

   echo first

 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and don't ask again for: echo
   3. No

 Esc to cancel · Tab to amend";
    for reply in [LIST, RULE] {
        let doc = read(reply, prompt);
        assert_eq!(
            doc.permission_prompt.map(|prompt| prompt.options.len()),
            Some(3),
            "{reply}"
        );
        assert!(
            !doc.blocks
                .iter()
                .any(|block| matches!(block.body, BlockBody::Question(_)))
        );
    }
}

/// The message field is below a reply, so its rows are not an open form.
#[test]
fn a_reply_that_shows_a_form_is_not_a_question() {
    let quoted = format!("  {}\n", FORM.replace('\n', "\n  "));
    let doc = read(&format!("{LIST}\n{quoted}"), &message_field());
    assert!(
        !doc.blocks
            .iter()
            .any(|block| matches!(block.body, BlockBody::Question(_)))
    );
}

//! The reply to a prompt with its text, against the live screens of the agents (SYNC-28).
use super::enter_list::from_device;
use super::submit::{LONG_AFTER, SETTLE_TIME, delivered, ended, field};
use super::*;

const REPLY_LEFT_AFTER_A_KEY: &str =
    "somebody typed in this terminal before the Enter; the reply can still stand in the input field";
const CLAUDE_QUESTION: &str = screen!("terminal/q1-single-two-options");
const CLAUDE_TWO_QUESTIONS: &str = screen!("terminal/q4-two-questions");
const CODEX_FIRST_OF_TWO: &str = screen!("codex-0-179-0-form-first-of-two");
/// The question form of a Codex plan. No recording has it, so these rows have the styles of the program.
const CODEX_PLAN: &str = concat!(
    "\x1b[1;2m› \x1b[0mPlan the beds\n\n",
    "\x1b[2m• \x1b[0mI need one choice before I start.\n\n",
    "\x1b[0;48;2;43;47;55m      \x1b[0m\n",
    "\x1b[0;48;2;43;47;55m  \x1b[2mQuestion 1/1 (1 unanswered)\x1b[22m   \x1b[0m\n",
    "\x1b[0;48;2;43;47;55m  \x1b[38;2;99;168;248mWhich bed is first?\x1b[39m   \x1b[0m\n",
    "\x1b[0;48;2;43;47;55m      \x1b[0m\n",
    "\x1b[0;48;2;43;47;55m  \x1b[1;38;2;0;0;46;48;2;99;168;248m› 1. North bed  \x1b[22mIt is dry.   \x1b[0m\n",
    "\x1b[0;48;2;43;47;55m    2. South bed  \x1b[2mIt is warm.\x1b[22m   \x1b[0m\n",
    "\x1b[0;48;2;43;47;55m      \x1b[0m\n",
    "\x1b[0;48;2;43;47;55m  tab to add notes | enter to submit answer | esc to interrupt   \x1b[0m\n",
    "\x1b[0;48;2;43;47;55m      \x1b[0m\n"
);

fn reply(text: &str) -> ClientInput {
    ClientInput {
        payload: Some(ClientInputPayload::PromptAction(PromptAction {
            prompt_id: "hook-1".into(),
            decision: PromptDecision::ReplyText as i32,
            reply_text: text.into(),
        })),
        ..raw(b"", false)
    }
}

impl Home {
    /// An agent with a published prompt and its question on the screen.
    fn asks(kind: PanelKind, screen: &str) -> Self {
        let mut home = Self::new(kind, screen);
        home.panel.active_prompt = Some(SyncActivePrompt {
            prompt_id: "hook-1".into(),
            label: "Question".into(),
            approve_bytes: Vec::new(),
            reject_bytes: Vec::new(),
        });
        home
    }
}

#[test]
fn sync_reply_text_only_answers_the_open_question() {
    for text in ["use Fig", "4", "9"] {
        let mut home = Home::asks(PanelKind::Codex, CODEX_FORM);
        assert_eq!(home.input(&reply(text)), refused(CHOOSE));
        assert_eq!(home.writes(), b"");
    }
    for (screen, text) in [(CODEX_FORM, "2"), (CODEX_OTHER_TEXT, "Fig")] {
        let mut home = Home::asks(PanelKind::Codex, screen);
        assert_eq!(home.input(&reply(text)), Ok(()));
        assert_eq!(home.writes(), text.as_bytes());
    }
}

/// The number alone answers a question of this form. An Enter after it would go to what the agent opens next.
fn is_answered_with_the_number_alone(kind: PanelKind, question: &str) {
    for number in ["2", " 2\n"] {
        let mut home = Home::asks(kind, question);
        assert_eq!(home.submit(&reply(number)), Some(delivered()), "{number:?}");
        home.panel.active_prompt = None;
        assert!(home.pass(LONG_AFTER).is_empty(), "{number:?}");
        assert_eq!(home.writes(), b"2", "{number:?}");
    }
}

#[test]
fn sync_reply_with_a_number_is_one_key_in_a_claude_question() {
    is_answered_with_the_number_alone(PanelKind::Claude, CLAUDE_QUESTION);
}

/// The Enter would answer the second question with its first option.
#[test]
fn sync_reply_with_a_number_is_one_key_in_a_codex_question_form() {
    is_answered_with_the_number_alone(PanelKind::Codex, CODEX_FORM);
    is_answered_with_the_number_alone(PanelKind::Codex, CODEX_FIRST_OF_TWO);
}

#[test]
fn sync_reply_with_a_number_is_one_key_in_a_codex_plan_form() {
    is_answered_with_the_number_alone(PanelKind::Codex, CODEX_PLAN);
}

#[test]
fn sync_reply_with_a_number_is_one_key_in_an_agy_question() {
    is_answered_with_the_number_alone(PanelKind::Agy, AGY_QUESTION);
}

#[test]
fn sync_reply_with_a_number_keeps_its_enter_where_the_agent_reads_text() {
    for (kind, screen) in [
        (PanelKind::Claude, CLAUDE_OWN_ANSWER),
        (PanelKind::Codex, CODEX_OTHER_TEXT),
        (PanelKind::Claude, IDLE),
    ] {
        let mut home = Home::asks(kind, screen);
        assert_eq!(home.submit(&reply("2")), None, "{screen}");
        assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{screen}");
        assert_eq!(home.writes(), b"2\r", "{screen}");
    }
}

/// One key does not finish these forms.
#[test]
fn sync_reply_with_a_number_goes_to_no_other_form() {
    let two_plan_questions = CODEX_PLAN.replace("1/1 (1 ", "1/2 (2 ");
    for (kind, screen) in [
        (PanelKind::Claude, CLAUDE_MULTI),
        (PanelKind::Claude, CLAUDE_TWO_QUESTIONS),
        (PanelKind::Claude, CLAUDE_REVIEW),
        (PanelKind::Codex, two_plan_questions.as_str()),
        (PanelKind::Agy, AGY_MULTI_ROW),
        (PanelKind::Agy, AGY_TEXT_FIELD),
    ] {
        let mut home = Home::asks(kind, screen);
        let refused = ended(InputOutcome::Refused, CHOOSE);
        assert_eq!(home.submit(&reply("1")), Some(refused), "{screen}");
        assert_eq!(home.writes(), b"", "{screen}");
    }
}

/// Esc closes the question in the agent, and the home still publishes its prompt when the Enter is due.
#[test]
fn sync_reply_gets_no_enter_after_a_key_at_the_home() {
    let mut home = Home::asks(PanelKind::Claude, CLAUDE_OWN_ANSWER);
    assert_eq!(home.submit(&reply("Fig")), None);
    assert!(home.pass(SETTLE_TIME / 2).is_empty());
    home.terminal.write_input(b"\x1b");
    assert_eq!(
        home.pass(SETTLE_TIME / 2),
        [ended(InputOutcome::PromptStale, REPLY_LEFT_AFTER_A_KEY)]
    );
    assert!(home.pass(LONG_AFTER).is_empty());
    assert_eq!(home.writes(), b"Fig");
}

#[test]
fn sync_reply_gets_no_enter_after_a_key_of_another_device() {
    let mut home = Home::asks(PanelKind::Claude, CLAUDE_OWN_ANSWER);
    assert_eq!(home.submit(&reply("Fig")), None);
    assert!(home.pass(SETTLE_TIME / 2).is_empty());
    assert_eq!(home.input(&from_device("away-2", raw(b"\x1b", true))), Ok(()));
    assert_eq!(
        home.pass(SETTLE_TIME / 2),
        [ended(InputOutcome::PromptStale, REPLY_LEFT_AFTER_A_KEY)]
    );
    assert!(home.pass(LONG_AFTER).is_empty());
    assert_eq!(home.writes(), b"Fig\x1b");
}

#[test]
fn sync_reply_gets_its_enter_when_the_last_key_came_before_its_text() {
    let mut home = Home::asks(PanelKind::Claude, CLAUDE_OWN_ANSWER);
    home.terminal.write_input(b"\x1b[B");
    assert_eq!(home.submit(&reply("Fig")), None);
    assert_eq!(home.pass(SETTLE_TIME), [delivered()]);
    assert_eq!(home.writes(), b"Fig\r");
}

/// The text of the reply went to the message field, because the question closed first.
#[test]
fn sync_message_does_not_join_a_reply_without_its_enter() {
    let mut home = Home::asks(PanelKind::Claude, CLAUDE_OWN_ANSWER);
    assert_eq!(home.submit(&reply("Fig")), None);
    home.panel.active_prompt = None;
    home.show(&field(PanelKind::Claude, "Fig"));
    assert_eq!(home.pass(SETTLE_TIME).len(), 1);
    assert_eq!(home.send(PASTE), refused(FIELD_NOT_EMPTY));
    assert_eq!(home.writes(), b"Fig");
}

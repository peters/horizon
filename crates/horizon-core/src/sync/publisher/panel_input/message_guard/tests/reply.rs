//! The reply to a prompt with its text, against the live screens of the agents (SYNC-28).
use super::enter_list::from_device;
use super::submit::{LONG_AFTER, SETTLE_TIME, delivered, ended, field};
use super::*;

const REPLY_LEFT_AFTER_A_KEY: &str =
    "somebody typed in this terminal before the Enter; the reply can still stand in the input field";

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
    for text in ["use Fig", "9"] {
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

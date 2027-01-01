//! The reply to a prompt with its text, against the live screens of the agents (SYNC-28).
use std::path::{Path, PathBuf};

use super::enter_list::from_device;
use super::permission::CLAUDE_TRANSCRIPT_VIEW;
use super::submit::{CODEX_COMMAND, LONG_AFTER, SETTLE_TIME, delivered, ended, field, recorded};
use super::*;
use crate::panel::conversation::permission_decision::{PROMPT_ON_OWN_SCREEN, PROMPT_OUT_OF_VIEW};

const REPLY_LEFT_AFTER_A_KEY: &str =
    "somebody typed in this terminal before the Enter; the reply can still stand in the input field";
const REPLY_LEFT_BY_THE_SCREEN: &str =
    "the agent changed its screen before the Enter; the reply can still stand in the input field";
pub(super) const CLAUDE_QUESTION: &str = screen!("terminal/q1-single-two-options");
pub(super) const CLAUDE_TWO_QUESTIONS: &str = screen!("terminal/q4-two-questions");
pub(super) const CODEX_FIRST_OF_TWO: &str = screen!("codex-0-179-0-form-first-of-two");
const CODEX_OTHER_EMPTY: &str = screen!("codex-0-179-0-form-other-empty");
const CODEX_OTHER_LINES: &str = screen!("codex-0-179-0-form-other-two-lines");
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

/// A view over the question takes no text, so the reply would be lost.
#[test]
fn sync_reply_does_not_go_to_a_view_that_covers_the_question() {
    for text in ["1", "use Fig"] {
        let mut home = Home::asks(PanelKind::Claude, CLAUDE_TRANSCRIPT_VIEW);
        let refused = ended(InputOutcome::Refused, PROMPT_OUT_OF_VIEW);
        assert_eq!(home.submit(&reply(text)), Some(refused), "{text}");
        assert!(home.pass(LONG_AFTER).is_empty(), "{text}");
        assert_eq!(home.writes(), b"", "{text}");
    }
}

/// Grok marks "Yes, proceed" in its menu, so the Enter after a "no" would run the command.
#[test]
fn sync_reply_does_not_go_to_an_agent_that_asks_on_its_own_full_screen() {
    for text in ["1", "no"] {
        let mut home = Home::asks(PanelKind::Grok, "");
        home.terminal
            .feed_test_bytes(b"\x1b[?1049h\x1b[H3 (\xe2\x97\x8f) Yes, proceed\r\n4 ( ) No, reject");
        let refused = ended(InputOutcome::Refused, PROMPT_ON_OWN_SCREEN);
        assert_eq!(home.submit(&reply(text)), Some(refused), "{text}");
        assert!(home.pass(LONG_AFTER).is_empty(), "{text}");
        assert_eq!(home.writes(), b"", "{text}");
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

/// The home still publishes the prompt of the reply, because the hook of the new prompt comes later than its screen.
#[test]
fn sync_reply_gets_no_enter_in_a_prompt_that_opened_after_its_text() {
    for (kind, before, prompt) in [
        (PanelKind::Claude, CLAUDE_OWN_ANSWER, CLAUDE_COMMAND),
        (PanelKind::Claude, IDLE, CLAUDE_COMMAND),
        (PanelKind::Claude, IDLE, CLAUDE_QUESTION),
        (PanelKind::Codex, CODEX_OTHER_TEXT, CODEX_COMMAND),
        (PanelKind::Codex, IDLE, CODEX_FORM),
        (PanelKind::Agy, IDLE, AGY_COMMAND),
    ] {
        let mut home = Home::asks(kind, before);
        assert_eq!(home.submit(&reply("Fig")), None, "{before}");
        home.show(&recorded(prompt));
        let left = ended(InputOutcome::PromptStale, REPLY_LEFT_BY_THE_SCREEN);
        assert_eq!(home.pass(SETTLE_TIME), [left], "{prompt}");
        assert!(home.pass(LONG_AFTER).is_empty());
        assert_eq!(home.writes(), b"Fig", "{prompt}");
    }
}

/// The agent closed the question itself. The Enter would send what stands in the message field.
#[test]
fn sync_own_answer_gets_no_enter_after_its_question_closed() {
    let mut home = Home::asks(PanelKind::Claude, CLAUDE_OWN_ANSWER);
    assert_eq!(home.submit(&reply("Fig")), None);
    home.show(&field(PanelKind::Claude, "a draft of the person"));
    let left = ended(InputOutcome::PromptStale, REPLY_LEFT_BY_THE_SCREEN);
    assert_eq!(home.pass(SETTLE_TIME), [left]);
    assert_eq!(home.writes(), b"Fig");
}

#[test]
fn sync_own_answer_keeps_its_enter_when_its_row_shows_the_text() {
    let long = "Fig and plum ".repeat(20);
    let own_row = |text: &str| CLAUDE_OWN_ANSWER.replace("Type something else", text);
    let long_rows = own_row(&format!("{}\n     {}", &long[..180], &long[180..]));
    for (kind, before, text, after) in [
        (PanelKind::Claude, CLAUDE_OWN_ANSWER, "Fig", own_row("Fig")),
        (PanelKind::Claude, CLAUDE_OWN_ANSWER, "1", own_row("1")),
        (PanelKind::Claude, CLAUDE_OWN_ANSWER, long.as_str(), long_rows),
        (PanelKind::Claude, CLAUDE_MULTI_ROW, "Fig", CLAUDE_MULTI_FILLED.into()),
        (PanelKind::Codex, CODEX_OTHER_EMPTY, "Fig", CODEX_OTHER_TEXT.into()),
        (
            PanelKind::Codex,
            CODEX_OTHER_EMPTY,
            "first line\nsecond line",
            CODEX_OTHER_LINES.into(),
        ),
    ] {
        let mut home = Home::asks(kind, before);
        assert_eq!(home.submit(&reply(text)), None, "{text}");
        home.show(&after);
        assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{after}");
        assert_eq!(home.writes(), [text.as_bytes(), b"\r"].concat());
    }
}

/// A reply can look like a prompt. It is still a text in the input field.
#[test]
fn sync_reply_keeps_its_enter_when_its_text_looks_like_a_prompt() {
    let long = "Fig and plum ".repeat(30);
    let long_rows = format!("{}\n  {}\n  {}", &long[..180], &long[180..360], &long[360..]);
    for kind in [PanelKind::Claude, PanelKind::Codex, PanelKind::Agy] {
        for rows in [
            "1. Red\n  2. Green\n  3. Blue",
            "Do you want to proceed?\n  \u{276f} 1. Yes\n    2. No",
            "Which fruit?\n  \u{203a} 1. Apple\n    2. Pear\n  enter to submit",
            long_rows.as_str(),
        ] {
            let mut home = Home::asks(kind, &field(kind, ""));
            assert_eq!(home.submit(&reply("Fig")), None);
            home.show(&field(kind, rows));
            assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{kind:?} {rows}");
        }
    }
}

/// Each recorded screen of `agent`, with its file.
pub(super) fn recorded_screens(agent: &str) -> Vec<(PathBuf, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../horizon-conversation/tests/fixtures");
    let read = |path: &Path| std::fs::read_to_string(path).expect("a recorded file");
    // Only this list tells the agent of a screen in `terminal`.
    let list: Vec<serde_json::Value> =
        serde_json::from_str(&read(&root.join("expected/manifest.json"))).expect("the list of the screens");
    let mut files: Vec<PathBuf> = list
        .iter()
        .filter(|entry| entry["agent_kind"] == agent)
        .map(|entry| root.join("terminal").join(entry["file"].as_str().expect("a file name")))
        .collect();
    for folder in ["", "draft-chrome", "program-notices", "working_state", "wrap-row"] {
        for entry in std::fs::read_dir(root.join(folder)).expect("a folder with screens") {
            let file = entry.expect("a file").path();
            let is_screen = file.extension().is_some_and(|extension| extension == "txt");
            let name = file.file_stem().and_then(|name| name.to_str()).expect("a file name");
            if is_screen && name.split('-').any(|part| part == agent) {
                files.push(file);
            }
        }
    }
    files.sort();
    files.dedup();
    let with_screen = |file: PathBuf| (file.clone(), recorded(&read(&file)));
    files.into_iter().map(with_screen).collect()
}

/// The Enter stays out only in a question, a permission prompt or a menu. It goes out on each screen that takes a
/// reply. It also goes out on each screen with a text in the input field, because an agent shows the reply there.
#[test]
fn sync_reply_keeps_its_enter_on_each_recorded_screen_without_a_prompt() {
    let agents = [
        ("claude", PanelKind::Claude),
        ("codex", PanelKind::Codex),
        ("agy", PanelKind::Agy),
        ("grok", PanelKind::Grok),
        ("kiloCode", PanelKind::KiloCode),
        ("openCode", PanelKind::OpenCode),
        ("pi", PanelKind::Pi),
    ];
    let (mut with_enter, mut without_enter) = (0, 0);
    for (agent, kind) in agents {
        let mut home = Home::asks(kind, IDLE);
        for (file, screen) in recorded_screens(agent) {
            home.wait(LONG_AFTER);
            home.show(&screen);
            let refusal = home.submit(&reply("Fig")).map(|(_, reason)| reason);
            if refusal.is_some() {
                home.show(IDLE);
                assert_eq!(home.submit(&reply("Fig")), None);
                home.show(&screen);
            }
            let ends = home.pass(SETTLE_TIME);
            if refusal.is_none_or(|reason| reason == FIELD_NOT_EMPTY) {
                assert_eq!(ends, [delivered()], "{}", file.display());
                with_enter += 1;
            } else {
                let left = ended(InputOutcome::PromptStale, REPLY_LEFT_BY_THE_SCREEN);
                assert_eq!(ends, [left], "{}", file.display());
                without_enter += 1;
            }
        }
    }
    assert!(
        with_enter > 200 && without_enter > 70,
        "{with_enter} and {without_enter}"
    );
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

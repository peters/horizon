//! One character and the Enter behind it, as two inputs of a device that does not name the question of its digit
//! (SYNC-172).
use horizon_conversation::AgentKind;
use horizon_conversation::reader::input_field::AgentInputField;

use super::enter_list::{from_device, is_held, numbered};
use super::question_digit::{CLAUDE_SECOND_TAB, CLAUDE_TABS, CODEX_LAST_OF_TWO};
use super::reply::{CLAUDE_QUESTION, CLAUDE_TWO_QUESTIONS, CODEX_FIRST_OF_TWO};
use super::submit::{CODEX_COMMAND, LONG_AFTER, field, recorded};
use super::*;
use crate::PanelAgentState;
use crate::sync::publisher::panel_input::message_guard::one_character as rule;
use crate::sync::publisher::panel_input::tests::change_for;

const CLAUDE_MENU: &str = screen!("terminal/claude-model-picker-open");
const CODEX_MENU: &str = screen!("terminal/codex-model-picker-open");
const AGY_MENU: &str = screen!("agy-1-6-2-model-menu");
const AGY_FIRST_OF_TWO: &str = screen!("agy-1-6-2-two-questions");
const AGY_TICKS: &str = screen!("agy-1-6-2-multi-select");
const AGY_TICKS_OF_TWO: &str = screen!("agy-1-6-2-two-multi-select");

const QUESTION: &str = "a question was open; Enter was not sent, press Enter again to send it";
const PERMISSION: &str = "a permission prompt was open; Enter was not sent, press Enter again to send it";
const MENU: &str = "a menu was open; Enter was not sent, press Enter again to send it";
const OTHER_TEXT: &str = "the input field had other text; Enter was not sent, press Enter again to send it";
const STARTING: &str = "the agent was starting; Enter was not sent, press Enter again to send it";

const AGENTS: [PanelKind; 3] = [PanelKind::Claude, PanelKind::Codex, PanelKind::Agy];
const LATER: Duration = Duration::from_secs(5);

impl Home {
    /// The next Enter is refused with `reason`, and the one after it goes out.
    #[track_caller]
    fn stops_one_enter(&mut self, reason: &str) {
        let before = self.writes();
        assert_eq!(self.send(b"\r"), refused(reason), "after {before:?}");
        assert_eq!(self.writes(), before, "nothing was sent");
        assert_eq!(self.send(b"\r"), Ok(()), "a person pressed Enter again");
        assert_eq!(self.writes(), [before.as_slice(), b"\r"].concat());
    }

    /// End the model change that holds the inputs of the panel, and write each of them as the publisher does.
    fn release(&mut self, change: &(String, u64)) -> Vec<Result<(), String>> {
        self.held.finish_and_queue(change, self.now);
        let mut results = Vec::new();
        while let Some(next) = self.held.pop_next_due_release(self.now) {
            results.push(self.input(&next.input));
        }
        results
    }
}

/// The digit answers its question. The Enter behind it must not answer the next one, also before the agent draws it.
#[test]
fn sync_enter_behind_a_digit_never_answers_the_next_question() {
    for (kind, first, next) in [
        (PanelKind::Claude, CLAUDE_TWO_QUESTIONS, CLAUDE_REVIEW),
        (PanelKind::Claude, CLAUDE_TABS, CLAUDE_SECOND_TAB),
        (PanelKind::Codex, CODEX_FIRST_OF_TWO, CODEX_LAST_OF_TWO),
        (PanelKind::Agy, AGY_FIRST_OF_TWO, AGY_QUESTION),
    ] {
        for is_drawn in [false, true] {
            let mut home = Home::new(kind, &recorded(first));
            assert_eq!(home.send(b"1"), Ok(()), "{kind:?}");
            if is_drawn {
                home.show(&recorded(next));
            }
            home.stops_one_enter(QUESTION);
        }
    }
}

#[test]
fn sync_enter_behind_a_character_that_no_option_has_is_refused_one_time() {
    for (kind, question) in [
        (PanelKind::Claude, CLAUDE_QUESTION),
        (PanelKind::Claude, CLAUDE_REVIEW),
        (PanelKind::Codex, CODEX_FORM),
        (PanelKind::Agy, AGY_QUESTION),
    ] {
        for character in ["0", "9", "?", "y", "å"] {
            let mut home = Home::new(kind, &recorded(question));
            assert_eq!(home.send(character.as_bytes()), Ok(()), "{kind:?} {character}");
            home.stops_one_enter(QUESTION);
        }
    }
}

#[test]
fn sync_enter_behind_one_character_never_approves_a_command() {
    for (kind, prompt) in [
        (PanelKind::Claude, CLAUDE_COMMAND),
        (PanelKind::Claude, CLAUDE_EDIT),
        (PanelKind::Codex, CODEX_COMMAND),
        (PanelKind::Agy, AGY_COMMAND),
    ] {
        for character in ["0", "?", "k", "å"] {
            let mut home = Home::new(kind, &recorded(prompt));
            assert_eq!(home.send(character.as_bytes()), Ok(()), "{kind:?} {character}");
            home.stops_one_enter(PERMISSION);
        }
    }
}

#[test]
fn sync_enter_behind_one_character_never_chooses_in_a_menu() {
    for (kind, menu) in [
        (PanelKind::Claude, CLAUDE_MENU),
        (PanelKind::Codex, CODEX_MENU),
        (PanelKind::Agy, AGY_MENU),
    ] {
        let mut home = Home::new(kind, &recorded(menu));
        assert_eq!(home.send(b"2"), Ok(()), "{kind:?}");
        home.stops_one_enter(MENU);
    }
}

/// The character went into the empty field as a message. A prompt that opens before its Enter keeps that Enter out.
#[test]
fn sync_prompt_after_one_character_keeps_its_enter_out() {
    for (kind, prompt, reason) in [
        (PanelKind::Claude, CLAUDE_QUESTION, QUESTION),
        (PanelKind::Codex, CODEX_FORM, QUESTION),
        (PanelKind::Agy, AGY_QUESTION, QUESTION),
        (PanelKind::Claude, CLAUDE_COMMAND, PERMISSION),
        (PanelKind::Codex, CODEX_COMMAND, PERMISSION),
        (PanelKind::Agy, AGY_COMMAND, PERMISSION),
        (PanelKind::Claude, CLAUDE_MENU, MENU),
    ] {
        let mut home = Home::new(kind, &field(kind, ""));
        assert_eq!(home.send(b"1"), Ok(()), "{kind:?}");
        home.show(&recorded(prompt));
        home.wait(LATER);
        home.stops_one_enter(reason);
    }
}

#[test]
fn sync_message_of_one_character_keeps_its_enter() {
    for kind in AGENTS {
        for character in ["1", "0", "y", "?", "å"] {
            let mut home = Home::new(kind, &field(kind, ""));
            assert_eq!(home.send(character.as_bytes()), Ok(()));
            home.show(&field(kind, character));
            home.wait(LATER);
            assert_eq!(home.send(b"\r"), Ok(()), "{kind:?} {character}");
            assert_eq!(home.writes(), [character.as_bytes(), b"\r"].concat());
        }
    }
}

/// The field had a text before the character, so the Enter would send both.
#[test]
fn sync_one_character_never_sends_the_text_of_somebody_else() {
    for kind in AGENTS {
        let mut home = Home::new(kind, &field(kind, "left over"));
        assert_eq!(home.send(b"1"), Ok(()), "{kind:?}");
        home.show(&field(kind, "left over1"));
        home.stops_one_enter(OTHER_TEXT);
    }
}

/// Text of two or more characters is a message of its own, also behind a character of the same device.
#[test]
fn sync_text_behind_one_character_needs_an_empty_field() {
    for kind in AGENTS {
        for keys in [["a"].as_slice(), &["a", "\x1b[D"]] {
            let mut home = Home::new(kind, &field(kind, ""));
            for key in keys {
                assert_eq!(home.send(key.as_bytes()), Ok(()), "{kind:?} {keys:?}");
                home.show(&field(kind, "a"));
            }
            assert_eq!(home.send(b"bc"), refused(FIELD_NOT_EMPTY), "{kind:?} {keys:?}");
        }
    }
}

#[test]
fn sync_own_answer_of_one_character_on_its_open_row_keeps_its_enter() {
    for (kind, row) in [
        (PanelKind::Claude, CLAUDE_OWN_ANSWER),
        (PanelKind::Codex, CODEX_OTHER_TEXT),
        (PanelKind::Agy, AGY_TEXT_FIELD),
    ] {
        for character in ["7", "F", "?"] {
            let mut home = Home::new(kind, row);
            assert_eq!(home.send(character.as_bytes()), Ok(()));
            home.wait(LATER);
            assert_eq!(home.send(b"\r"), Ok(()), "{kind:?} {character}");
        }
    }
    let mut home = Home::new(PanelKind::Codex, CODEX_OTHER_TEXT);
    assert_eq!(home.send(b"7"), Ok(()));
    home.show(IDLE);
    home.stops_one_enter(CHANGED);
}

/// The digit opens the text field of the own answer. An Enter there would send an empty answer.
#[test]
fn sync_enter_behind_the_own_answer_digit_is_refused_one_time() {
    for (kind, question) in [(PanelKind::Codex, CODEX_FORM), (PanelKind::Agy, AGY_QUESTION)] {
        let mut home = Home::new(kind, question);
        assert_eq!(home.send(b"4"), Ok(()), "{kind:?}");
        home.stops_one_enter(QUESTION);
    }
}

#[test]
fn sync_enter_submits_the_ticks_of_agy() {
    for form in [AGY_TICKS, AGY_TICKS_OF_TWO] {
        for digits in [b"1".as_slice(), b"12"] {
            let mut home = Home::new(PanelKind::Agy, form);
            for digit in digits {
                assert_eq!(home.send(&[*digit]), Ok(()));
            }
            assert_eq!(home.send(b"\r"), Ok(()), "{digits:?}");
            assert_eq!(home.writes(), [digits, b"\r"].concat());
        }
        let mut home = Home::new(PanelKind::Agy, form);
        assert_eq!(home.send(b"x"), Ok(()));
        home.stops_one_enter(QUESTION);
    }
    // Another question is open, or the cursor is on the row of the own answer.
    for (form, now_open) in [(AGY_TICKS_OF_TWO, AGY_QUESTION), (AGY_TICKS, AGY_MULTI_ROW)] {
        let mut home = Home::new(PanelKind::Agy, form);
        assert_eq!(home.send(b"1"), Ok(()));
        home.show(now_open);
        home.stops_one_enter(QUESTION);
    }
}

/// On an option row the Enter of Claude Code changes a tick. It submits the ticks only on the Submit row.
#[test]
fn sync_enter_behind_a_tick_of_claude_submits_only_on_the_submit_row() {
    for character in [b"2", b"F"] {
        let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI);
        assert_eq!(home.send(character), Ok(()));
        home.stops_one_enter(QUESTION);
    }
    let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI);
    assert_eq!(home.send(b"2"), Ok(()));
    home.show(CLAUDE_MULTI_SUBMIT);
    assert_eq!(home.send(b"\r"), Ok(()));
    assert_eq!(home.writes(), b"2\r");

    let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI);
    assert_eq!(home.send(b"2"), Ok(()));
    assert_eq!(home.send(b"Fig"), refused(CHOOSE), "a tick opens no text row");
}

#[test]
fn sync_another_key_ends_the_pair_of_a_character_and_its_enter() {
    for key in [b"\x1b[B".as_slice(), b"\t", b"\x1b", b" ", b"\x7f"] {
        let mut home = Home::new(PanelKind::Codex, CODEX_FORM);
        assert_eq!(home.send(b"1"), Ok(()));
        assert_eq!(home.send(key), Ok(()), "{key:?}");
        assert_eq!(home.send(b"\r"), Ok(()), "{key:?}");
        assert_eq!(home.writes(), [b"1", key, b"\r"].concat());
    }
}

/// A released device sends each key of its Terminal view as one input without a mark.
#[test]
fn sync_line_typed_key_by_key_keeps_its_enter() {
    let keys: [(&[u8], &str); 8] = [
        (b"l", "l"),
        (b"s", "ls"),
        (b" ", "ls"),
        (b"x", "ls x"),
        (b"\x7f", "ls"),
        (b"-", "ls -"),
        (b"\x1b[D", "ls -"),
        (b"a", "ls a-"),
    ];
    for kind in AGENTS {
        let mut home = Home::new(kind, &field(kind, ""));
        for (key, shown) in keys {
            assert_eq!(home.send(key), Ok(()), "{kind:?} {key:?}");
            home.show(&field(kind, shown));
            home.wait(Duration::from_millis(200));
        }
        assert_eq!(home.send(b"\r"), Ok(()), "{kind:?}");
    }
}

/// The screen still shows the first line when the second one arrives.
#[test]
fn sync_two_lines_typed_in_one_burst_keep_their_enters() {
    for kind in AGENTS {
        let mut home = Home::new(kind, &field(kind, ""));
        for key in [b"l", b"s", b"\x7f"] {
            assert_eq!(home.send(key), Ok(()), "{kind:?}");
        }
        home.show(&field(kind, "l"));
        for key in [b"\r", b"y", b"\r"] {
            assert_eq!(home.send(key), Ok(()), "{kind:?} {key:?}");
        }
        assert_eq!(home.writes(), b"ls\x7f\ry\r");
    }
}

#[test]
fn sync_enter_outside_the_pair_passes() {
    for (character, enter) in [
        (raw(b"1", true), raw(b"\r", false)),
        (raw(b"1", false), raw(b"\r", true)),
        (raw(b"1", false), from_device("away-2", raw(b"\r", false))),
    ] {
        let mut home = Home::new(PanelKind::Codex, CODEX_FORM);
        assert_eq!(home.input(&character), Ok(()));
        assert_eq!(home.input(&enter), Ok(()));
    }
    let mut home = Home::new(PanelKind::Codex, CODEX_FORM);
    assert_eq!(home.send(b"1"), Ok(()));
    home.wait(LONG_AFTER);
    assert_eq!(home.send(b"\r"), Ok(()));
}

#[test]
fn sync_enter_behind_a_character_passes_when_the_home_cannot_read_the_agent() {
    let full_screen = format!("\x1b[?1049h{IDLE}");
    for (kind, screen) in [(PanelKind::Shell, CODEX_FORM), (PanelKind::Codex, full_screen.as_str())] {
        let mut home = Home::new(kind, screen);
        assert_eq!(home.send(b"0"), Ok(()), "{kind:?}");
        assert_eq!(home.send(b"\r"), Ok(()), "{kind:?}");
    }
}

/// The terminal of a starting agent takes no input, so this looks at the rule alone.
#[test]
fn sync_enter_behind_a_character_for_a_starting_agent_is_refused() {
    let now = Instant::now();
    let field = AgentInputField::Unavailable;
    for (at_character, at_enter) in [
        (PanelAgentState::Starting, PanelAgentState::WaitingForInput),
        (PanelAgentState::WaitingForInput, PanelAgentState::Starting),
    ] {
        let open = rule::message('1', (AgentKind::Codex, at_character), &field, now);
        assert_eq!(rule::enter(&open, (AgentKind::Codex, at_enter), now), Err(STARTING));
    }
}

/// A model change holds the inputs of its panel. The home looks at the screen when it writes each of them.
#[test]
fn sync_held_character_and_its_enter_are_judged_at_their_write() {
    let change = ("away-1".to_owned(), 1);
    let character = || numbered(2, raw(b"1", false));
    let enter = || numbered(3, raw(b"\r", false));
    let hold = |home: &mut Home, inputs: Vec<ClientInput>| {
        home.held.begin(change.clone(), &change_for("p1"), home.now);
        for input in inputs {
            assert!(is_held(&home.held.try_hold_at(input, home.now)));
        }
    };
    let empty = field(PanelKind::Codex, "");

    // The question opens while both wait.
    let mut home = Home::new(PanelKind::Codex, &empty);
    hold(&mut home, vec![character(), enter()]);
    home.show(CODEX_FORM);
    assert_eq!(home.release(&change), [Ok(()), refused(QUESTION)]);
    assert_eq!(home.writes(), b"1");
    assert_eq!(home.send(b"\r"), Ok(()));

    // Only the Enter waits, and the next question opens.
    let mut home = Home::new(PanelKind::Codex, CODEX_FIRST_OF_TWO);
    assert_eq!(home.input(&character()), Ok(()));
    hold(&mut home, vec![enter()]);
    home.show(CODEX_LAST_OF_TWO);
    assert_eq!(home.release(&change), [refused(QUESTION)]);

    // The question closes while both wait, so the character is a message.
    let mut home = Home::new(PanelKind::Codex, CODEX_FORM);
    hold(&mut home, vec![character(), enter()]);
    home.show(&empty);
    assert_eq!(home.release(&change), [Ok(()), Ok(())]);
    assert_eq!(home.writes(), b"1\r");
}

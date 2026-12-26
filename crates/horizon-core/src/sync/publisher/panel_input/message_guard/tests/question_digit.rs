//! The digit of a question card that names its question, against the live screens of the agents (SYNC-190).
use horizon_conversation::{PROMPT_SUBMIT_ENTER_DELAY, QuestionCardForm};
use horizon_sync_protocol::{
    ConversationQuestion, EnvelopePayload, QuestionAnswer, SyncEnvelope, conversation_block_from_model,
    decode_and_sanitize_envelope, encode_envelope,
};

use super::enter_list::{LIST_FULL, from_device, is_held, numbered};
use super::reply::{CLAUDE_QUESTION, CLAUDE_TWO_QUESTIONS, CODEX_FIRST_OF_TWO, recorded_screens};
use super::submit::{CODEX_COMMAND, Ended, LONG_AFTER, delivered, ended, field, recorded};
use super::*;
use crate::PanelAgentState;
use crate::panel::conversation::permission_decision::LiveAgentScreen;
use crate::sync::conversation::agent_kind_from_sync_panel;
use crate::sync::publisher::panel_input::text_submit::DRAW_TIME;

pub(super) const CODEX_LAST_OF_TWO: &str = screen!("codex-0-179-0-form-last-of-two");
pub(super) const CLAUDE_TABS: &str = screen!("claude-2-1-355-tabs-open");
pub(super) const CLAUDE_SECOND_TAB: &str = screen!("claude-2-1-355-tabs-second");
const MOMENT: Duration = Duration::from_millis(30);
const ALMOST: Duration = Duration::from_millis(969);
/// The own-answer row of [`CLAUDE_QUESTION`].
const CLAUDE_OWN_ROW: u8 = b'3';
/// The life of an input in milliseconds.
const LIFE_MS: u64 = 30_000;

const QUESTION_CHANGED: &str = "this question changed or closed; nothing was typed";
const SOMEBODY_TYPED: &str = "somebody typed in this terminal before the answer; the answer was not typed";
const ROW_NOT_OPEN: &str = "the row for this answer did not open; the text was not typed";
const OTHER_TEXT: &str = "another text is on its way to this input field; send again in a moment";

/// One question of each agent.
const QUESTIONS: [(PanelKind, &str); 3] = [
    (PanelKind::Claude, CLAUDE_QUESTION),
    (PanelKind::Codex, CODEX_FORM),
    (PanelKind::Agy, AGY_QUESTION),
];

fn stale(detail: &str) -> Ended {
    ended(InputOutcome::PromptStale, detail)
}

/// The input as the home receives it from a device that sends `bytes` for the row `digit` of `card`.
fn answer(card: &ConversationQuestion, digit: u8, bytes: &[u8]) -> ClientInput {
    let option = card.options.get(usize::from(digit - b'1'));
    let input = ClientInput {
        question_answer: Some(QuestionAnswer {
            title: card.title.clone(),
            active_tab: card.active_tab,
            option_label: option.map(|option| option.label.clone()),
        }),
        ..numbered(1, raw(bytes, false))
    };
    let sent = SyncEnvelope {
        payload: Some(EnvelopePayload::ClientInput(input)),
    };
    let received = decode_and_sanitize_envelope(&encode_envelope(&sent).expect("encode")).expect("decode");
    let Some(EnvelopePayload::ClientInput(input)) = received.payload else {
        panic!("expected an input");
    };
    input
}

/// A tap on the row `digit` of `card`.
fn tap(card: &ConversationQuestion, digit: u8) -> ClientInput {
    answer(card, digit, &[digit])
}

impl Home {
    /// The question on the screen and its card, as the home publishes it.
    fn question(&self) -> Option<(QuestionCardForm, ConversationQuestion)> {
        let kind = agent_kind_from_sync_panel(self.panel.summary.kind)?;
        let screen = LiveAgentScreen::read(kind, &self.terminal.sync_handle());
        let PanelAgentState::QuestionOpen(form) = screen.state else {
            return None;
        };
        let card = conversation_block_from_model(screen.document?.blocks.last()?).question?;
        Some((form, card))
    }

    fn card(&self) -> ConversationQuestion {
        self.question().expect("an open question").1
    }

    /// Press `key` at the home, and stop a moment later.
    fn press(&mut self, key: &[u8]) {
        self.terminal.write_input(key);
        self.go_to_last_input();
    }

    fn go_to_last_input(&mut self) {
        self.now = self.terminal.sync_handle().last_input_at() + MOMENT;
    }

    /// The question of `screen` a moment after a key at the home, with a tap on its row `digit` that arrives then.
    fn tapped_after_a_key(kind: PanelKind, screen: &str, digit: u8) -> Self {
        let mut home = Self::new(kind, &recorded(screen));
        let tap = tap(&home.card(), digit);
        home.press(b"\x1b[B");
        assert_eq!(home.submit(&tap), None, "{screen}");
        assert_eq!(home.writes(), b"", "{screen}");
        home
    }
}

#[test]
fn sync_named_digit_answers_its_question_at_once_when_nobody_typed() {
    for (kind, question) in QUESTIONS {
        let mut home = Home::new(kind, question);
        home.wait(LONG_AFTER);
        let tap = tap(&home.card(), b'1');
        assert_eq!(home.submit(&tap), Some(delivered()), "{kind:?}");
        assert_eq!(home.writes(), b"1", "{kind:?}");
    }
}

#[test]
fn sync_named_digit_waits_until_the_agent_had_time_to_draw() {
    for (kind, question) in QUESTIONS {
        let mut home = Home::tapped_after_a_key(kind, question, b'1');
        assert!(home.pass(ALMOST).is_empty(), "{kind:?}");
        assert_eq!(home.writes(), b"", "{kind:?}");
        assert_eq!(home.pass(Duration::from_millis(1)), [delivered()], "{kind:?}");
        assert!(home.pass(LONG_AFTER).is_empty(), "{kind:?} gives one result");
        assert_eq!(home.writes(), b"1", "{kind:?}");
    }
}

/// The person at the home answers, and the digit of the card arrives a moment later. The agent did not draw yet.
#[test]
fn sync_named_digit_never_reaches_what_opened_after_its_question() {
    for (kind, question, after) in [
        (PanelKind::Claude, CLAUDE_QUESTION, field(PanelKind::Claude, "")),
        (PanelKind::Claude, CLAUDE_QUESTION, recorded(CLAUDE_COMMAND)),
        (PanelKind::Claude, CLAUDE_QUESTION, recorded(CLAUDE_MULTI)),
        (PanelKind::Claude, CLAUDE_TABS, recorded(CLAUDE_SECOND_TAB)),
        (PanelKind::Codex, CODEX_FORM, field(PanelKind::Codex, "")),
        (PanelKind::Codex, CODEX_FORM, recorded(CODEX_COMMAND)),
        (PanelKind::Codex, CODEX_FIRST_OF_TWO, recorded(CODEX_LAST_OF_TWO)),
        (PanelKind::Agy, AGY_QUESTION, field(PanelKind::Agy, "")),
        (PanelKind::Agy, AGY_QUESTION, recorded(AGY_COMMAND)),
    ] {
        let mut home = Home::tapped_after_a_key(kind, question, b'1');
        assert!(home.pass(MOMENT).is_empty(), "{after}");
        home.show(&after);
        assert_eq!(home.pass(DRAW_TIME), [stale(QUESTION_CHANGED)], "{after}");
        assert!(home.pass(LONG_AFTER).is_empty(), "{after}");
        assert_eq!(home.writes(), b"", "{after}");
    }
}

#[test]
fn sync_named_digit_never_reaches_a_question_that_is_only_in_the_scrollback() {
    for (kind, question) in QUESTIONS {
        for rows in ["", "7", "◐"] {
            let mut home = Home::new(kind, question);
            home.wait(LONG_AFTER);
            let tap = tap(&home.card(), b'1');
            home.clear_and_show(rows);
            assert_eq!(home.submit(&tap), Some(stale(QUESTION_CHANGED)), "{kind:?} {rows:?}");
            assert_eq!(home.writes(), b"", "{kind:?} {rows:?}");
        }
    }
}

/// An older device sends no name. Its digit can be a key that the person pressed, so the home never holds it.
#[test]
fn sync_digit_without_a_name_stays_an_ordinary_key() {
    for (kind, screen) in [
        (PanelKind::Claude, recorded(CLAUDE_QUESTION)),
        (PanelKind::Claude, field(PanelKind::Claude, "")),
        (PanelKind::Codex, recorded(CODEX_COMMAND)),
    ] {
        let mut home = Home::new(kind, &screen);
        home.press(b"\x1b[B");
        assert_eq!(home.submit(&raw(b"1", false)), Some(delivered()), "{screen}");
        assert_eq!(home.writes(), b"1", "{screen}");
    }
}

/// The digit names its question, so the Enter behind it is an ordinary key.
#[test]
fn sync_enter_behind_a_named_digit_is_an_ordinary_key() {
    for (kind, question) in QUESTIONS {
        let mut home = Home::new(kind, &recorded(question));
        let tap = tap(&home.card(), b'1');
        home.wait(LONG_AFTER);
        assert_eq!(home.submit(&tap), Some(delivered()), "{kind:?}");
        assert_eq!(home.send(b"\r"), Ok(()), "{kind:?}");
        assert_eq!(home.writes(), b"1\r");
    }
}

/// Without a key at the home the screen can still change on its way, for example after an answer of another device.
#[test]
fn sync_named_digit_needs_its_own_question_tab_and_row() {
    let mut home = Home::new(PanelKind::Claude, &recorded(CLAUDE_TABS));
    home.wait(LONG_AFTER);
    let card = home.card();
    let mut other_title = tap(&card, b'1');
    let mut other_tab = other_title.clone();
    let mut other_row = other_title.clone();
    let mut no_tab = other_title.clone();
    let name = |input: &mut ClientInput, change: fn(&mut QuestionAnswer)| {
        change(input.question_answer.as_mut().expect("a name"));
    };
    name(&mut other_title, |name| name.title.push('?'));
    name(&mut other_tab, |name| name.active_tab = Some(1));
    name(&mut other_row, |name| name.option_label = Some("another row".into()));
    name(&mut no_tab, |name| name.active_tab = None);
    for input in [other_title, other_tab, other_row, no_tab] {
        assert_eq!(home.submit(&input), Some(stale(QUESTION_CHANGED)), "{input:?}");
    }
    assert_eq!(home.writes(), b"");
}

#[test]
fn sync_named_digit_gives_way_to_somebody_who_types_while_it_waits() {
    let mut home = Home::tapped_after_a_key(PanelKind::Claude, CLAUDE_QUESTION, b'1');
    home.terminal.write_input(b"2");
    home.show(&field(PanelKind::Claude, ""));
    assert_eq!(home.pass(DRAW_TIME), [stale(SOMEBODY_TYPED)]);
    assert_eq!(home.writes(), b"");

    let mut home = Home::tapped_after_a_key(PanelKind::Claude, CLAUDE_QUESTION, b'1');
    let direct = from_device("away-2", numbered(2, raw(b"2", true)));
    assert!(!is_held(&home.held.try_hold_at(direct.clone(), home.now)));
    assert_eq!(home.input(&direct), Ok(()));
    assert_eq!(home.pass(DRAW_TIME), [stale(SOMEBODY_TYPED)]);
    assert_eq!(home.writes(), b"2");
}

/// The name is the text of the question. The choice of the person holds when an agent asks the same again.
#[test]
fn sync_named_digit_answers_the_same_question_in_a_new_form() {
    let mut home = Home::tapped_after_a_key(PanelKind::Claude, CLAUDE_QUESTION, b'1');
    home.show(&recorded(CLAUDE_TWO_QUESTIONS));
    assert_eq!(home.pass(DRAW_TIME), [delivered()]);
    assert_eq!(home.writes(), b"1");
}

/// Another width can break a word of the question, which then reads as two words.
#[test]
fn sync_named_digit_finds_its_question_after_a_resize() {
    let mut home = Home::new(PanelKind::Claude, &recorded(CLAUDE_QUESTION));
    home.wait(LONG_AFTER);
    let card = home.card();
    home.show(&recorded(CLAUDE_QUESTION).replace("cache?", "ca │\n│ che?"));
    assert_ne!(home.card().title, card.title);
    assert_eq!(home.submit(&tap(&card, b'1')), Some(delivered()));
}

/// The first digit closed the question. Its card can still be on the device for a moment.
#[test]
fn sync_second_tap_on_an_answered_question_is_not_typed() {
    for (kind, question) in QUESTIONS {
        let mut home = Home::new(kind, question);
        home.wait(LONG_AFTER);
        let card = home.card();
        assert_eq!(home.submit(&tap(&card, b'1')), Some(delivered()), "{kind:?}");
        home.go_to_last_input();
        assert_eq!(home.submit(&tap(&card, b'2')), None, "{kind:?}");
        home.show(&field(kind, ""));
        assert_eq!(home.pass(DRAW_TIME), [stale(QUESTION_CHANGED)], "{kind:?}");
        assert_eq!(home.writes(), b"1", "{kind:?}");
    }
}

/// Each tick keeps the question open, so the next one need not wait for the screen.
#[test]
fn sync_ticks_of_one_question_go_out_without_a_wait() {
    let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI);
    home.wait(LONG_AFTER);
    let (form, card) = home.question().expect("an open question");
    let own_row = form.free_text_digit().expect("an own-answer row");
    for digit in [b'1', b'3', b'1', own_row] {
        assert_eq!(home.submit(&tap(&card, digit)), Some(delivered()), "{digit}");
        home.go_to_last_input();
    }
    assert_eq!(home.writes(), [b'1', b'3', b'1', own_row]);
}

#[test]
fn sync_tick_after_another_input_waits_for_the_screen() {
    let changes: [fn(&mut Home); 4] = [
        |home| home.press(b"\x1b[B"),
        |home| {
            let own_row = home.question().expect("a question").0.free_text_digit();
            let tap = tap(&home.card(), own_row.expect("an own-answer row"));
            assert_eq!(home.submit(&tap), Some(delivered()));
        },
        |home| home.show(CLAUDE_MULTI_ROW),
        |home| home.show(&recorded(CLAUDE_TABS)),
    ];
    for (case, change) in changes.into_iter().enumerate() {
        let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI);
        home.wait(LONG_AFTER);
        let card = home.card();
        assert_eq!(home.submit(&tap(&card, b'1')), Some(delivered()), "{case}");
        home.go_to_last_input();
        change(&mut home);
        home.go_to_last_input();
        assert_eq!(home.submit(&tap(&card, b'3')), None, "{case}");
    }
}

#[test]
fn sync_named_digit_leaves_the_own_answer_row_first() {
    let mut home = Home::new(PanelKind::Claude, CLAUDE_OWN_ANSWER);
    home.wait(LONG_AFTER);
    let card = home.card();
    assert_eq!(home.submit(&tap(&card, b'1')), Some(delivered()));
    assert_eq!(home.writes(), b"\x1b[A1", "on this row the digit alone is text");

    // The device saw the cursor on the row. It is on an option now, and one row up is another one.
    let mut home = Home::new(PanelKind::Claude, &recorded(CLAUDE_QUESTION));
    home.wait(LONG_AFTER);
    let card = home.card();
    assert_eq!(home.submit(&answer(&card, b'1', b"\x1b[A1")), Some(delivered()));
    assert_eq!(home.writes(), b"1");
}

#[test]
fn sync_digit_of_the_own_answer_row_is_not_typed_into_that_row() {
    for (kind, screen) in [
        (PanelKind::Claude, CLAUDE_OWN_ANSWER),
        (PanelKind::Claude, CLAUDE_MULTI_ROW),
        (PanelKind::Codex, CODEX_OTHER_TEXT),
    ] {
        let mut home = Home::new(kind, screen);
        home.wait(LONG_AFTER);
        let mut card = home.card();
        card.options.truncate(3);
        let own_row = b'4';
        assert_eq!(
            home.submit(&tap(&card, own_row)),
            Some(stale(QUESTION_CHANGED)),
            "{screen}"
        );
        assert_eq!(home.writes(), b"", "{screen}");
    }
}

#[test]
fn sync_own_answer_goes_in_after_its_named_digit() {
    let mut home = Home::new(PanelKind::Claude, &recorded(CLAUDE_QUESTION));
    home.wait(LONG_AFTER);
    let own_row = tap(&home.card(), CLAUDE_OWN_ROW);
    assert_eq!(home.submit(&own_row), Some(delivered()));
    // The screen can still show the options when the text arrives.
    assert_eq!(home.send(PASTE), Ok(()));
    home.show(CLAUDE_OWN_ANSWER);
    home.wait(Duration::from_secs(5));
    assert_eq!(home.send(b"\r"), Ok(()));
    assert_eq!(home.writes(), [&[CLAUDE_OWN_ROW], PASTE, b"\r"].concat());
}

/// The digit of an option leaves the own-answer row, so a text after it would go to the options.
#[test]
fn sync_named_digit_of_an_option_ends_an_own_answer() {
    let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI);
    home.wait(LONG_AFTER);
    let (form, card) = home.question().expect("an open question");
    let own_row = form.free_text_digit().expect("an own-answer row");
    assert_eq!(home.submit(&tap(&card, own_row)), Some(delivered()));
    home.show(CLAUDE_MULTI_ROW);
    assert_eq!(home.submit(&tap(&card, b'1')), Some(delivered()));
    home.show(CLAUDE_MULTI);
    assert_eq!(home.send(PASTE), refused(CHOOSE));
}

/// A device sends the digit, the text and the last key of an own answer without a wait for a result. Without its row
/// the text would be a message, and the key would send it.
#[test]
fn sync_text_of_an_own_answer_stays_out_when_its_digit_was_not_typed() {
    for last_key in [b"\r", b"\t"] {
        let mut home = Home::new(PanelKind::Claude, &recorded(CLAUDE_QUESTION));
        home.wait(LONG_AFTER);
        let own_row = tap(&home.card(), CLAUDE_OWN_ROW);
        home.show(&field(PanelKind::Claude, ""));
        assert_eq!(home.submit(&own_row), Some(stale(QUESTION_CHANGED)));
        for part in [b"\x1b[200~Fi", b"g\x1b[201~".as_slice(), last_key] {
            assert_eq!(home.send(part), refused(ROW_NOT_OPEN), "{part:?}");
        }

        // The parts arrive while the digit still waits.
        let mut home = Home::tapped_after_a_key(PanelKind::Claude, CLAUDE_QUESTION, CLAUDE_OWN_ROW);
        for (part, seq) in [PASTE, last_key].into_iter().zip(2..) {
            assert!(is_held(
                &home.held.try_hold_at(numbered(seq, raw(part, false)), home.now)
            ));
        }
        home.show(&field(PanelKind::Claude, ""));
        assert_eq!(home.pass(DRAW_TIME), [stale(QUESTION_CHANGED)]);
        for seq in 2..=3 {
            home.wait(PROMPT_SUBMIT_ENTER_DELAY);
            let part = home.held.pop_next_due_release(home.now).expect("a held part").input;
            assert_eq!(part.input_seq, seq);
            assert_eq!(home.input(&part), refused(ROW_NOT_OPEN), "{part:?}");
        }
        assert_eq!(home.writes(), b"");
    }
}

#[test]
fn sync_message_after_a_refused_own_answer_goes_in() {
    let later = |home: &mut Home| {
        home.wait(Duration::from_secs(2));
        ClientInput {
            created_at_ms: 3_000,
            ..raw(PASTE, false)
        }
    };
    let other_device = |_: &mut Home| from_device("away-2", raw(PASTE, false));
    let next_inputs: [&dyn Fn(&mut Home) -> ClientInput; 2] = [&later, &other_device];
    for next_input in next_inputs {
        let mut home = Home::new(PanelKind::Claude, &recorded(CLAUDE_QUESTION));
        home.wait(LONG_AFTER);
        let own_row = tap(&home.card(), CLAUDE_OWN_ROW);
        home.show(&field(PanelKind::Claude, ""));
        assert_eq!(home.submit(&own_row), Some(stale(QUESTION_CHANGED)));
        let input = next_input(&mut home);
        assert_eq!(home.input(&input), Ok(()));
        assert_eq!(home.writes(), PASTE);
    }
}

/// An option has no text behind it, so the next message of the device is not a part of this answer.
#[test]
fn sync_message_directly_after_a_refused_option_goes_in() {
    let mut home = Home::new(PanelKind::Claude, &recorded(CLAUDE_QUESTION));
    home.wait(LONG_AFTER);
    let option = tap(&home.card(), b'1');
    home.show(&field(PanelKind::Claude, ""));
    assert_eq!(home.submit(&option), Some(stale(QUESTION_CHANGED)));
    assert_eq!(home.send(PASTE), Ok(()));
}

#[test]
fn sync_named_digit_expires_with_its_time_to_live() {
    let mut home = Home::new(PanelKind::Claude, &recorded(CLAUDE_QUESTION));
    let own_row = tap(&home.card(), CLAUDE_OWN_ROW);
    home.press(b"\x1b[B");
    let expired = ended(InputOutcome::Expired, "");
    assert_eq!(home.submit_at(&own_row, own_row.created_at_ms + LIFE_MS - 300), None);
    assert_eq!(home.pass(DRAW_TIME), std::slice::from_ref(&expired));
    assert_eq!(home.send(PASTE), refused(ROW_NOT_OPEN));

    home.wait(LONG_AFTER);
    let too_late = own_row.created_at_ms + LIFE_MS + 1;
    assert_eq!(home.submit_at(&own_row, too_late), Some(expired));
    assert_eq!(
        home.send(PASTE),
        refused(ROW_NOT_OPEN),
        "its text is not a message either"
    );
    assert_eq!(home.writes(), b"");
}

#[test]
fn sync_named_digit_ends_with_its_terminal() {
    let ends: [fn(&mut Home); 3] = [
        |home| home.panel.terminal = None,
        |home| home.panel.terminal = Home::new(PanelKind::Claude, CLAUDE_QUESTION).panel.terminal.clone(),
        |home| {
            let _ = home.terminal.shutdown_with_timeout(Duration::from_secs(2));
        },
    ];
    for (case, end) in ends.into_iter().enumerate() {
        let mut home = Home::tapped_after_a_key(PanelKind::Claude, CLAUDE_QUESTION, b'1');
        end(&mut home);
        assert_eq!(home.pass(DRAW_TIME), [ended(InputOutcome::TargetMissing, "")], "{case}");
        assert_eq!(home.writes(), b"", "{case}");
    }
}

#[test]
fn sync_named_digit_that_cannot_wait_is_refused_with_its_text() {
    let mut home = Home::new(PanelKind::Claude, &recorded(CLAUDE_QUESTION));
    home.fill_the_list();
    let card = home.card();
    home.press(b"\x1b[B");
    let full = ended(InputOutcome::Refused, LIST_FULL);
    assert_eq!(home.submit(&tap(&card, CLAUDE_OWN_ROW)), Some(full));
    assert_eq!(home.send(PASTE), refused(ROW_NOT_OPEN));
    assert_eq!(home.writes(), b"");

    home.wait(LONG_AFTER);
    assert_eq!(
        home.submit(&tap(&card, b'1')),
        Some(delivered()),
        "this one need not wait"
    );
}

/// The hub sends an input again after the link of the home came back.
#[test]
fn sync_repeat_of_a_named_digit_that_waits_is_typed_once() {
    let mut home = Home::new(PanelKind::Claude, &recorded(CLAUDE_QUESTION));
    let tap = numbered(7, tap(&home.card(), b'1'));
    home.press(b"\x1b[B");
    assert_eq!(home.submit(&tap), None);
    assert!(is_held(&home.held.try_hold_at(tap, home.now)));
    assert_eq!(home.pass(DRAW_TIME), [delivered()]);
    assert!(home.held.pop_next_due_release(home.now).is_none());
    assert_eq!(home.writes(), b"1");
}

/// The digit would be a character of that text.
#[test]
fn sync_named_digit_never_joins_an_open_paste() {
    let mut home = Home::new(PanelKind::Claude, CLAUDE_OWN_ANSWER);
    home.wait(LONG_AFTER);
    let tap = tap(&home.card(), b'1');
    let start = from_device("away-2", raw(b"\x1b[200~Fi", false));
    assert_eq!(home.input(&start), Ok(()));
    assert_eq!(home.submit(&tap), Some(ended(InputOutcome::Refused, OTHER_TEXT)));
    assert_eq!(home.writes(), b"\x1b[200~Fi");
}

/// The open question refused the start of a longer text. The rest of that text must not become keys of the question.
#[test]
fn sync_named_digit_keeps_the_rest_of_a_refused_text_out() {
    let mut home = Home::new(PanelKind::Claude, &recorded(CLAUDE_QUESTION));
    home.wait(LONG_AFTER);
    let card = home.card();
    assert_eq!(home.send(b"\x1b[200~Fi"), refused(CHOOSE));
    for digit in [b'1', CLAUDE_OWN_ROW] {
        let result = home.submit(&tap(&card, digit));
        assert_eq!(result, Some(ended(InputOutcome::Refused, CHOOSE)), "{digit}");
    }
    for rest in [b"2", b"3\x1b[201~".as_slice(), b"\r"] {
        assert_eq!(home.send(rest), refused(CHOOSE), "{rest:?}");
    }
    assert_eq!(home.writes(), b"");

    // A digit that is too old is no sign that the Enter of that text will not come.
    assert_eq!(home.send(PASTE), refused(CHOOSE));
    let too_old = tap(&card, b'1');
    let result = home.submit_at(&too_old, too_old.created_at_ms + LIFE_MS + 1);
    assert_eq!(result, Some(ended(InputOutcome::Expired, "")));
    assert_eq!(home.send(b"\r"), refused(CHOOSE));

    // A complete text has no rest. The digit goes out, and the key after it does not belong to that text.
    assert_eq!(home.send(PASTE), refused(CHOOSE));
    assert_eq!(home.submit(&tap(&card, b'1')), Some(delivered()));
    assert_eq!(home.send(b"\t"), Ok(()));
    assert_eq!(home.writes(), b"1\t");
}

#[test]
fn sync_named_digit_leaves_the_other_checks_as_they_are() {
    // A digit is not an Enter: the text of somebody stays in the field and keeps the next message out.
    for is_drawn in [true, false] {
        let mut home = Home::new(PanelKind::Claude, &recorded(CLAUDE_QUESTION));
        let tap = tap(&home.card(), b'1');
        if is_drawn {
            home.wait(LONG_AFTER);
            assert_eq!(home.submit(&tap), Some(delivered()));
        } else {
            home.press(b"\x1b[B");
            assert_eq!(home.submit(&tap), None);
            assert_eq!(home.pass(DRAW_TIME), [delivered()]);
        }
        home.show(&field(PanelKind::Claude, "somebody writes"));
        assert_eq!(home.send(PASTE), refused(FIELD_NOT_EMPTY));
    }

    // A name on another input changes nothing.
    let named = |home: &Home, bytes: &[u8]| answer(&home.card(), b'1', bytes);
    let mut home = Home::new(PanelKind::Codex, CODEX_FORM);
    let other_inputs: [(&[u8], Ended); 5] = [
        (b"\t", delivered()),
        (b"\r", delivered()),
        (b"0", delivered()),
        (b"12", ended(InputOutcome::Refused, CHOOSE)),
        (PASTE, ended(InputOutcome::Refused, CHOOSE)),
    ];
    for (bytes, expected) in other_inputs {
        let input = named(&home, bytes);
        assert_eq!(home.submit(&input), Some(expected), "{bytes:?}");
    }
    assert_eq!(home.writes(), b"\t\r0");
}

/// Each row of each recorded question gets its own digit, and no digit goes to the question on the next screen.
#[test]
fn sync_named_digit_answers_each_recorded_question_and_no_other() {
    let (mut answered, mut kept_out) = (0, 0);
    for (agent, kind) in [
        ("claude", PanelKind::Claude),
        ("codex", PanelKind::Codex),
        ("agy", PanelKind::Agy),
    ] {
        let mut home = Home::new(kind, IDLE);
        let mut last: Option<ConversationQuestion> = None;
        for (file, screen) in recorded_screens(agent) {
            home.show(&screen);
            let question = home.question();
            if let Some(last) = last.as_ref().filter(|last| {
                let same = question.as_ref().filter(|(_, card)| card.title == last.title);
                same.is_none_or(|(_, card)| card.active_tab != last.active_tab)
            }) {
                for digit in b'1'..=b'4' {
                    home.wait(LONG_AFTER);
                    let before = home.writes();
                    let result = home.submit(&tap(last, digit));
                    assert_eq!(result, Some(stale(QUESTION_CHANGED)), "{}", file.display());
                    assert_eq!(home.writes(), before, "{}", file.display());
                    kept_out += 1;
                }
            }
            let Some((form, card)) = question else {
                continue;
            };
            for option in 0..card.options.len() {
                let Some(digit) = form.option_digit(option) else {
                    continue;
                };
                home.wait(LONG_AFTER);
                let before = home.writes().len();
                let result = home.submit(&tap(&card, digit));
                assert_eq!(result, Some(delivered()), "{} {option}", file.display());
                assert_eq!(home.writes()[before..].last(), Some(&digit), "{}", file.display());
                answered += 1;
            }
            last = Some(card);
        }
    }
    assert!(answered > 100 && kept_out > 100, "{answered} and {kept_out}");
}

/// A name must hold while the person moves the cursor or ticks options in the same question.
#[test]
fn sync_name_of_a_question_does_not_change_with_the_cursor_or_a_tick() {
    for (kind, screens) in [
        (
            PanelKind::Claude,
            vec![
                CLAUDE_MULTI,
                CLAUDE_MULTI_ROW,
                CLAUDE_MULTI_FILLED,
                CLAUDE_MULTI_LEFT,
                CLAUDE_MULTI_SUBMIT,
            ],
        ),
        (
            PanelKind::Codex,
            vec![CODEX_FORM, CODEX_OTHER_TEXT, screen!("codex-0-179-0-form-60-columns")],
        ),
    ] {
        let mut home = Home::new(kind, IDLE);
        for seen in &screens {
            home.show(seen);
            let card = home.card();
            for shown in &screens {
                home.show(shown);
                home.wait(LONG_AFTER);
                assert_eq!(home.submit(&tap(&card, b'1')), Some(delivered()), "{seen}\n{shown}");
            }
        }
    }
}

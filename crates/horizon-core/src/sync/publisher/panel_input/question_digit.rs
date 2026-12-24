//! The digit of a question card that names its question (SYNC-190).
//!
//! A digit answers at once, without an Enter. When the question closed before the digit arrives, the agent reads the
//! same key as a character in its input field, as the answer to the next question, or as a yes to a permission prompt.
//! A device can therefore send the question and the row with the digit. The home writes the digit only while the live
//! screen shows this question and the digit chooses this row.
//!
//! The screen can be older than the last input of the terminal. A digit that comes sooner waits until the agent had
//! time to draw, and somebody who types in that time comes first. A digit without a name stays an ordinary key, because
//! a person can have pressed it.

use std::time::Instant;

use horizon_conversation::{ForwardedKey, QuestionCardForm};
use horizon_sync_protocol::{ClientInput, ClientInputPayload, InputOutcome, QuestionAnswer};

use super::delayed_enter::{DelayedEnter, LIST_FULL_DETAIL, Look};
use super::text_submit::{DRAW_TIME, LOOK_INTERVAL, OTHER_TEXT, has_terminal, time_left};
use super::{HeldPanelInputs, InputTime, PanelInputEvaluation, RefusedPaste, RefusedPastePhase, message_guard};
use crate::panel::conversation::permission_decision::LiveAgentScreen;
use crate::sync::SyncPanelRegistration;
use crate::sync::conversation::agent_kind_from_sync_panel;
use crate::{PanelAgentState, SyncTerminalHandle, active_question, plan_question_option_bytes};

const QUESTION_CHANGED: &str = "this question changed or closed; nothing was typed";
const SOMEBODY_TYPED: &str = "somebody typed in this terminal before the answer; the answer was not typed";
const ROW_NOT_OPEN: &str = "the row for this answer did not open; the text was not typed";

/// A digit that goes out only to the question that it names.
pub(super) struct QuestionDigit {
    /// The panel and the device.
    sender: (String, String),
    terminal: SyncTerminalHandle,
    digit: u8,
    name: QuestionAnswer,
    /// The number of inputs of the terminal when the digit arrived.
    count: u64,
    time: InputTime,
    until: Instant,
}

/// The terminal of the last digit that chose an option, and its number of inputs with this digit as the last one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct SentDigit {
    terminal: u64,
    count: u64,
}

/// Write the digit of `input`, let it wait until the screen is drawn, or say why it was not typed. `None`: the input
/// is not a digit with a name, or it reaches no terminal, as `basic` or its panel says.
pub(super) fn evaluate(
    input: &ClientInput,
    basic: InputOutcome,
    panel: Option<&SyncPanelRegistration>,
    now_ms: u64,
    held: &mut HeldPanelInputs,
    now: Instant,
) -> Option<PanelInputEvaluation> {
    let name = input.question_answer.as_ref()?;
    if !matches!(basic, InputOutcome::Delivered | InputOutcome::Expired) {
        return None;
    }
    let Some(ClientInputPayload::RawBytes(bytes)) = &input.payload else {
        return None;
    };
    let digit = single_digit(bytes)?;
    let terminal = panel?.terminal.as_ref()?;
    let time = InputTime {
        arrived: now,
        sent_at_ms: input.created_at_ms,
    };
    let digit = QuestionDigit {
        sender: (input.target_panel_id.clone(), input.device_id.clone()),
        terminal: terminal.clone(),
        digit,
        name: name.clone(),
        count: terminal.input_count(),
        time,
        until: now + time_left(input, now_ms),
    };
    if now < digit.until
        && let Some(detail) = held.check_refused_paste_continuation(&digit.sender.0, &digit.sender.1, bytes, time)
    {
        return Some(PanelInputEvaluation::refused(detail));
    }
    let (outcome, detail) = match digit.look(panel, held, now) {
        Look::End(outcome, detail) => (outcome, detail),
        Look::Again(_) if held.enters_full() => {
            digit.keep_text_out(held, now);
            (InputOutcome::Refused, LIST_FULL_DETAIL)
        }
        Look::Again(at) => {
            return Some(PanelInputEvaluation {
                delayed_submit: Some(DelayedEnter::for_digit(input, digit, at)),
                ..PanelInputEvaluation::bare(InputOutcome::Delivered)
            });
        }
    };
    Some(PanelInputEvaluation {
        detail: (!detail.is_empty()).then(|| detail.to_owned()),
        ..PanelInputEvaluation::bare(outcome)
    })
}

impl QuestionDigit {
    /// Write the digit when the drawn screen shows its question, and end without it when it cannot go out any more.
    pub(super) fn look(&self, panel: Option<&SyncPanelRegistration>, held: &mut HeldPanelInputs, now: Instant) -> Look {
        let look = self.write_to_question(panel, held, now);
        if matches!(look, Look::End(outcome, _) if outcome != InputOutcome::Delivered) {
            self.keep_text_out(held, now);
        }
        look
    }

    fn write_to_question(
        &self,
        panel: Option<&SyncPanelRegistration>,
        held: &mut HeldPanelInputs,
        now: Instant,
    ) -> Look {
        let Some(panel) = panel.filter(|panel| has_terminal(panel, &self.terminal)) else {
            return Look::End(InputOutcome::TargetMissing, "");
        };
        if now >= self.until {
            return Look::End(InputOutcome::Expired, "");
        }
        if self.terminal.input_count() != self.count {
            return Look::End(InputOutcome::PromptStale, SOMEBODY_TYPED);
        }
        held.purge_expired_pastes(now);
        if held.active_pastes.contains_key(&self.sender.0) {
            return Look::End(InputOutcome::Refused, OTHER_TEXT);
        }
        let output = self.terminal.output_wake.generation();
        let choice = self.choice(panel);
        let drawn_at = self.terminal.last_input_at() + DRAW_TIME;
        if now < drawn_at && !self.follows_tick(choice.as_ref(), held.last_digit) {
            return Look::Again(drawn_at.min(self.until));
        }
        let Some((form, keys)) = choice else {
            return Look::End(InputOutcome::PromptStale, QUESTION_CHANGED);
        };
        if self.terminal.output_wake.generation() != output {
            // The agent painted since this look, so the screen can show something else already.
            return Look::Again((now + LOOK_INTERVAL).min(self.until));
        }
        let Some(count) = self.terminal.write_input_if_untouched(self.count, &keys) else {
            return if self.terminal.is_live() {
                Look::End(InputOutcome::PromptStale, SOMEBODY_TYPED)
            } else {
                Look::End(InputOutcome::TargetMissing, "")
            };
        };
        if self.name.option_label.is_some() {
            held.messages.close(&self.sender.0, &self.sender.1);
            held.last_digit = Some(self.sent(count));
        } else {
            held.messages.expect_own_answer(self.sender.clone(), form, now);
        }
        Look::End(InputOutcome::Delivered, "")
    }

    /// The open question and the keys that choose the named row, when the screen shows the named question.
    fn choice(&self, panel: &SyncPanelRegistration) -> Option<(QuestionCardForm, Vec<u8>)> {
        let kind = agent_kind_from_sync_panel(panel.summary.kind)?;
        let screen = LiveAgentScreen::read(kind, &self.terminal);
        let PanelAgentState::QuestionOpen(form) = screen.state else {
            return None;
        };
        let question = active_question(screen.document.as_ref())?;
        let active_tab = question.active_tab.and_then(|tab| u32::try_from(tab).ok());
        if active_tab != self.name.active_tab || !is_same_text(&question.title, &self.name.title) {
            return None;
        }
        let Some(label) = &self.name.option_label else {
            // With the cursor on this row the digit would be a character of the answer.
            let opens = form.free_text_digit() == Some(self.digit) && !message_guard::row_takes_text(kind, form);
            return opens.then(|| (form, vec![self.digit]));
        };
        let option = usize::from(self.digit - b'1');
        let shown = question.options.get(option)?;
        let keys = plan_question_option_bytes(form, option)?.initial;
        is_same_text(&shown.label, label).then_some((form, keys))
    }

    /// Whether only the digit of another option came directly before this one, in a question that takes more than one
    /// option. Such a digit does not close the question, so this one need not wait. On the own-answer row the keys
    /// depend on the cursor, and the screen can show an old one.
    fn follows_tick(&self, choice: Option<&(QuestionCardForm, Vec<u8>)>, last: Option<SentDigit>) -> bool {
        last == Some(self.sent(self.count))
            && choice.is_some_and(|(form, keys)| {
                matches!(form, QuestionCardForm::MultiSelect { .. }) && *keys == [self.digit]
            })
    }

    fn sent(&self, count: u64) -> SentDigit {
        SentDigit {
            terminal: self.terminal.output_wake.instance_id(),
            count,
        }
    }

    /// Refuse the text and the Enter that follow the digit of an own answer. A device sends them without a wait for the
    /// result of the digit, and without their row the agent would read them as a message or as keys.
    fn keep_text_out(&self, held: &mut HeldPanelInputs, now: Instant) {
        if self.name.option_label.is_some() {
            return;
        }
        let refused = RefusedPaste {
            phase: RefusedPastePhase::InPaste,
            last: InputTime {
                arrived: now,
                ..self.time
            },
            detail: ROW_NOT_OPEN.to_owned(),
            tail: Vec::new(),
        };
        held.insert_refused_paste(self.sender.clone(), refused);
    }
}

/// The digit of `bytes` that are one digit, or `ArrowUp` and one digit.
fn single_digit(bytes: &[u8]) -> Option<u8> {
    let key = bytes
        .strip_prefix(ForwardedKey::ArrowUp.terminal_bytes())
        .unwrap_or(bytes);
    match key {
        [digit @ b'1'..=b'9'] => Some(*digit),
        _ => None,
    }
}

/// A terminal with another width breaks the same text in other places.
fn is_same_text(shown: &str, named: &str) -> bool {
    let is_letter = |letter: &char| !letter.is_whitespace();
    shown.chars().filter(is_letter).eq(named.chars().filter(is_letter))
}

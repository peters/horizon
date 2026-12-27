//! The Enter that the home writes after a text (SYNC-28, SYNC-183), and the digit that waits for a drawn screen
//! (SYNC-190).
//!
//! The reply to a prompt and a message with its Enter put their text into the input field first. The Enter follows
//! after a settle time, because an agent reads an Enter directly behind a paste as a line break. Between the two, the
//! agent, the person at this computer or another device can change what the Enter does. So each waiting Enter has a
//! rule that looks at the panel directly before the write, and each one ends with one result for its sender. The digit
//! of a question card that names its question waits in the same list.

use std::time::Instant;

use horizon_conversation::composer::PROMPT_SUBMIT_ENTER_DELAY;
use horizon_sync_protocol::{ClientInput, InputOutcome, InputStatus};

use super::message_guard::ReplyText;
use super::question_digit::QuestionDigit;
use super::text_submit::{LOOK_INTERVAL, TypedMessage};
use super::{HOLD_FULL_DETAIL, HeldPanelInputs};
use crate::SyncTerminalHandle;
use crate::sync::{SyncNodeCatalog, SyncPanelRegistration};

/// The most texts that wait for their Enter. The home refuses a further one before its text goes out.
pub(super) const MAX_DELAYED_ENTERS: usize = 64;
pub(super) const LIST_FULL_DETAIL: &str = "too many messages wait for their Enter; send again in a moment";
const PROMPT_CLOSED: &str = "the prompt closed before the Enter; the reply stands in the input field";
const SOMEBODY_TYPED: &str =
    "somebody typed in this terminal before the Enter; the reply can still stand in the input field";
const SCREEN_CHANGED: &str =
    "the agent changed its screen before the Enter; the reply can still stand in the input field";

/// What must be true for the Enter or the digit to go out.
enum EnterRule {
    /// The reply to a prompt: the same prompt is still open, nobody typed after the reply, and in an agent the Enter
    /// still submits the text.
    Reply {
        prompt_id: String,
        terminal: SyncTerminalHandle,
        /// The input count of the terminal directly after the text of the reply.
        typed: u64,
        /// `None` for the key of a decision, whose Enter goes to the open prompt, and for a panel without an agent.
        text: Option<ReplyText>,
        enter: Vec<u8>,
    },
    /// A message: the input field shows exactly its text.
    Message(TypedMessage),
    /// A digit without an Enter: the drawn screen shows the question that it names.
    Digit(QuestionDigit),
}

/// What one look at the panel decided.
pub(super) enum Look {
    Again(Instant),
    End(InputOutcome, &'static str),
}

/// A text that stands in an input field and waits for its Enter, or a digit that waits for a drawn screen.
pub(in crate::sync::publisher) struct DelayedEnter {
    device_id: String,
    input_seq: u64,
    panel_id: String,
    next_look: Instant,
    rule: EnterRule,
}

impl DelayedEnter {
    pub(super) fn for_reply(
        input: &ClientInput,
        prompt_id: &str,
        terminal: SyncTerminalHandle,
        typed: u64,
        text: Option<ReplyText>,
        enter: &[u8],
        now: Instant,
    ) -> Self {
        let rule = EnterRule::Reply {
            prompt_id: prompt_id.to_owned(),
            terminal,
            typed,
            text,
            enter: enter.to_vec(),
        };
        Self::new(input, now + PROMPT_SUBMIT_ENTER_DELAY, rule)
    }

    pub(super) fn for_message(input: &ClientInput, message: TypedMessage, now: Instant) -> Self {
        Self::new(input, now + LOOK_INTERVAL, EnterRule::Message(message))
    }

    pub(super) fn for_digit(input: &ClientInput, digit: QuestionDigit, next_look: Instant) -> Self {
        Self::new(input, next_look, EnterRule::Digit(digit))
    }

    fn new(input: &ClientInput, next_look: Instant, rule: EnterRule) -> Self {
        Self {
            device_id: input.device_id.clone(),
            input_seq: input.input_seq,
            panel_id: input.target_panel_id.clone(),
            next_look,
            rule,
        }
    }

    fn is_from(&self, input: &ClientInput) -> bool {
        self.input_seq == input.input_seq && self.device_id == input.device_id
    }

    fn look(&mut self, panel: Option<&SyncPanelRegistration>, held: &mut HeldPanelInputs, now: Instant) -> Look {
        match &mut self.rule {
            EnterRule::Message(message) => message.look(panel, now),
            EnterRule::Digit(digit) => digit.look(panel, held, now),
            EnterRule::Reply {
                prompt_id,
                terminal,
                typed,
                text,
                enter,
            } => {
                if !terminal.is_live() {
                    return Look::End(InputOutcome::TargetMissing, "");
                }
                if terminal.input_count() != *typed {
                    return Look::End(InputOutcome::PromptStale, SOMEBODY_TYPED);
                }
                let is_open = panel
                    .and_then(SyncPanelRegistration::current_prompt)
                    .is_some_and(|prompt| prompt.prompt_id == *prompt_id);
                if !is_open {
                    return Look::End(InputOutcome::PromptStale, PROMPT_CLOSED);
                }
                if let Some(text) = text
                    && !panel.is_some_and(|panel| text.takes_enter(panel, terminal, now))
                {
                    return Look::End(InputOutcome::PromptStale, SCREEN_CHANGED);
                }
                match terminal.write_input_if_untouched(*typed, enter) {
                    Some(_) => Look::End(InputOutcome::Delivered, ""),
                    None if terminal.is_live() => Look::End(InputOutcome::PromptStale, SOMEBODY_TYPED),
                    None => Look::End(InputOutcome::TargetMissing, ""),
                }
            }
        }
    }

    fn result(&self, outcome: InputOutcome, detail: &str) -> InputStatus {
        InputStatus {
            device_id: self.device_id.clone(),
            input_seq: self.input_seq,
            outcome: outcome as i32,
            detail: detail.to_owned(),
        }
    }
}

impl HeldPanelInputs {
    pub(super) fn enters_full(&self) -> bool {
        self.delayed_enters.len() >= MAX_DELAYED_ENTERS
    }

    pub(super) fn waits_for_enter(&self, panel_id: &str) -> bool {
        self.delayed_enters.iter().any(|entry| entry.panel_id == panel_id)
    }

    pub(super) fn is_waiting_for_enter(&self, input: &ClientInput) -> bool {
        self.delayed_enters.iter().any(|entry| entry.is_from(input))
    }

    /// Keep `entry` until its Enter is due. The caller examined [`Self::enters_full`] before the text went out.
    pub(super) fn wait_for_enter(&mut self, entry: DelayedEnter) {
        self.delayed_enters.push(entry);
    }

    pub(super) fn next_enter_look(&self) -> Option<Instant> {
        self.delayed_enters.iter().map(|entry| entry.next_look).min()
    }

    pub(in crate::sync::publisher) fn has_due_enter(&self, now: Instant) -> bool {
        self.next_enter_look().is_some_and(|look| look <= now)
    }

    /// Direct terminal input goes out at once although a text waits for its Enter. The person types in the terminal
    /// itself, so the Enter of the text stays out. Only an earlier input of the same device keeps its place.
    pub(super) fn passes_waiting_enter(&self, input: &ClientInput) -> bool {
        let panel_id = &input.target_panel_id;
        let is_from_same_device = |held: &ClientInput| held.device_id == input.device_id;
        input.direct_terminal_input
            && self.waits_for_enter(panel_id)
            && !self.switches.values().any(|(switching, _)| switching == panel_id)
            && !self
                .release_ready
                .get(panel_id)
                .is_some_and(|ready| ready.inputs.iter().any(|held| is_from_same_device(&held.input)))
            && !self
                .held
                .get(panel_id)
                .is_some_and(|inputs| inputs.iter().any(|held| is_from_same_device(&held.input)))
    }

    /// Why the queue of `panel_id` takes no further input.
    pub(in crate::sync::publisher) fn full_detail(&self, panel_id: &str) -> &'static str {
        if self.waits_for_enter(panel_id) {
            LIST_FULL_DETAIL
        } else {
            HOLD_FULL_DETAIL
        }
    }

    /// Write or withhold each Enter and each digit that is due, and return one result for each one whose wait ended.
    pub(in crate::sync::publisher) fn finish_due_enters(
        &mut self,
        now: Instant,
        catalog: Option<&SyncNodeCatalog>,
    ) -> Vec<InputStatus> {
        let mut results = Vec::new();
        let mut ended = Vec::new();
        for mut entry in std::mem::take(&mut self.delayed_enters) {
            if now < entry.next_look {
                self.delayed_enters.push(entry);
                continue;
            }
            let panel = catalog.and_then(|catalog| {
                let mut panels = catalog.panels.iter();
                panels.find(|panel| panel.summary.panel_id == entry.panel_id)
            });
            match entry.look(panel, self, now) {
                Look::Again(at) => {
                    entry.next_look = at;
                    self.delayed_enters.push(entry);
                }
                Look::End(outcome, detail) => {
                    // A digit has no Enter, so the input field keeps its text.
                    if outcome == InputOutcome::Delivered && !matches!(entry.rule, EnterRule::Digit(_)) {
                        self.messages.note_enter(&entry.panel_id, now);
                        if matches!(&entry.rule, EnterRule::Message(message) if message.clears_context()) {
                            self.messages.note_clear(&entry.panel_id, now);
                        }
                    }
                    // A refused message does not stand in the field any more, so no later Enter belongs to it.
                    if matches!(outcome, InputOutcome::Delivered | InputOutcome::Refused)
                        && matches!(entry.rule, EnterRule::Message(_))
                    {
                        self.messages.close(&entry.panel_id, &entry.device_id);
                    }
                    results.push(entry.result(outcome, detail));
                    ended.push(entry.panel_id);
                }
            }
        }
        self.release_after_enters(ended, now);
        results
    }

    /// Forget each waiting Enter after a change of the hub store. The new hub does not know the requests, so nobody
    /// would read a result. No Enter goes out, and the inputs that waited behind the texts are free.
    pub(in crate::sync::publisher) fn drop_delayed_enters(&mut self, now: Instant) {
        let dropped = std::mem::take(&mut self.delayed_enters);
        self.release_after_enters(dropped.into_iter().map(|entry| entry.panel_id), now);
    }

    fn release_after_enters(&mut self, panels: impl IntoIterator<Item = String>, now: Instant) {
        for panel_id in panels {
            let released = self.release_if_free(&panel_id);
            self.enqueue_released(released, now);
        }
    }
}

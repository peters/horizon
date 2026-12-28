//! Terminal input from an away device to one home panel: its outcome and its bytes, and the inputs that wait while a
//! model change runs for their panel.
//!
//! The home types a model change into the agent's own input line on the UI thread, one key group after the other,
//! with pauses between them. Text or keys that the publisher wrote to the same panel in that time landed in the middle
//! of the model command: `/effort high` and the next message became one line, the agent never confirmed the change,
//! and the message was lost. The publisher therefore holds each terminal input for a panel from the moment that a
//! `SetAgentModel` action for that panel enters the board action queue until the outcome of that action comes back.
//! Then it delivers the held inputs in their order of arrival.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use horizon_conversation::composer::{
    BRACKETED_PASTE_END, BRACKETED_PASTE_START, PROMPT_SUBMIT_ENTER_DELAY, SUBMIT_ENTER_BYTES,
};
use horizon_sync_protocol::{
    BoardAction, BoardActionKind, ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, InputOutcome,
    InputStatus, PromptDecision, evaluate_node_input,
};

use self::delayed_enter::{DelayedEnter, LIST_FULL_DETAIL};
use self::message_guard::Reply;
use super::{SessionCtx, send_payload};
use crate::attention::TitleAnswer;
use crate::sync::device::dispatch_device_action;
use crate::sync::{SyncActivePrompt, SyncInboundBoardAction, SyncPanelRegistration, split_prompt_submit_bytes};

mod delayed_enter;
pub(super) mod home_hold;
mod message_guard;
mod permission_guard;
mod placeholder;
mod question_digit;
pub(in crate::sync::publisher) mod story_note;
mod text_submit;
mod waiting_questions;

/// The longest time that a model change holds the input of its panel. A model change ends in about 40 seconds at
/// most (settings capture, three confirmations and the settings restore each have a deadline), so this limit applies
/// only when its outcome never comes back.
pub(super) const MAX_HOLD: Duration = Duration::from_secs(60);
/// The most inputs that wait for one panel. A further input is refused with [`HOLD_FULL_DETAIL`].
pub(super) const MAX_HELD_PER_PANEL: usize = 64;
/// How long a `SetAgentModel` action waits for an already-started bracketed paste on the same panel to receive its
/// remaining chunks and delayed Enter (`\r`) before entering the board action queue, and how long a refused bracketed
/// paste pairs with its continuation chunks or delayed Enter (`\r`) from the same `(panel_id, device_id)` because
/// `ClientInputPayload::RawBytes` carries no wire pairing marker.
pub(super) const PASTE_ENTER_GRACE: Duration = Duration::from_millis(1_000);
/// How long a refused paste can still pair with a part that the network held back. The clock of the sender must then
/// put that part within [`PASTE_ENTER_GRACE`].
const REFUSED_PASTE_KEPT: Duration = Duration::from_secs(60);
const MAX_REFUSED_PASTES: usize = 256;
pub(super) const HOLD_FULL_DETAIL: &str = "the home is changing the model of this agent; send again in a moment";

/// An input that waits. It is checked for expiry when it is delivered, with the same deadline as the hub, so the home
/// never types an input that the hub already reported as expired to its sender.
pub(super) struct HeldInput {
    pub(super) input: ClientInput,
}

/// What the publisher does with one input.
pub(super) enum Hold {
    Deliver(ClientInput),
    Held,
    Full(ClientInput),
}

type ActionKey = (String, u64);

#[derive(Clone, Copy, PartialEq, Eq)]
enum PasteContinuation {
    None,
    DeliverNow,
    DelayUntil(Instant),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PastePhase {
    /// Delivered a bracketed-paste chunk that has not yet ended with `BRACKETED_PASTE_END`.
    InPaste,
    /// Delivered `BRACKETED_PASTE_END` at `ended_at`; waiting for the follow-up `SUBMIT_ENTER_BYTES`.
    AwaitingEnter { ended_at: Instant },
}

struct ActivePaste {
    device_id: String,
    phase: PastePhase,
    expires_at: Instant,
    /// The away device marked the paste as Terminal-view input, so its chunks and Enter skip the composer guard.
    direct: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RefusedPastePhase {
    /// A bracketed-paste start or continuation chunk was refused and `BRACKETED_PASTE_END` has not yet been seen.
    InPaste,
    /// The end of a refused bracketed paste was seen; awaiting the paired follow-up `SUBMIT_ENTER_BYTES`.
    AwaitingEnter,
}

/// When an input came to this home, and when the sender made it on its own clock.
#[derive(Clone, Copy)]
pub(super) struct InputTime {
    pub(super) arrived: Instant,
    pub(super) sent_at_ms: u64,
}

struct RefusedPaste {
    phase: RefusedPastePhase,
    /// The last refused part.
    last: InputTime,
    detail: String,
    tail: Vec<u8>,
}

impl RefusedPaste {
    fn is_kept(&self, now: Instant) -> bool {
        now < self.last.arrived + REFUSED_PASTE_KEPT
    }

    /// Whether an input at `time` belongs to this paste. A slow network can hold the Enter back, so the clock of
    /// the sender counts too. Without it a late Enter would answer the prompt that refused the text.
    fn pairs_with(&self, time: InputTime) -> bool {
        let grace_ms = u64::try_from(PASTE_ENTER_GRACE.as_millis()).unwrap_or(u64::MAX);
        time.arrived < self.last.arrived + PASTE_ENTER_GRACE
            || time.sent_at_ms < self.last.sent_at_ms.saturating_add(grace_ms)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PasteEndKind {
    NotEnded,
    EndsWithEnd,
    ContainsEndWithTrailing,
}

struct PendingRelease {
    due_at: Instant,
    inputs: VecDeque<HeldInput>,
}

struct DeferredBoardAction {
    panel_id: String,
    item: SyncInboundBoardAction,
    expires_at_ms: u64,
}

#[derive(Default)]
pub(super) struct HeldPanelInputs {
    /// The model changes in flight, by sender and sequence: the panel and the time the change entered the queue.
    switches: HashMap<ActionKey, (String, Instant)>,
    held: HashMap<String, VecDeque<HeldInput>>,
    /// Released inputs waiting to deliver in FIFO order (paced when a delayed Enter follows a bracketed paste).
    release_ready: HashMap<String, PendingRelease>,
    /// In-flight bracketed pastes per panel so a model change does not split a paste from its delayed Enter.
    active_pastes: HashMap<String, ActivePaste>,
    /// Recently refused bracketed pastes per `(panel_id, device_id)` so continuation chunks and the paired delayed
    /// Enter (`\r`) are also refused, see [`RefusedPaste::pairs_with`].
    refused_pastes: HashMap<(String, String), RefusedPaste>,
    /// `SetAgentModel` actions waiting briefly for an in-flight bracketed paste on the same panel to finish.
    deferred_board_actions: Vec<DeferredBoardAction>,
    /// Composer messages whose next part must still match the live screen.
    messages: message_guard::OpenMessages,
    /// Texts that stand in an input field and wait for their Enter, and digits that wait for a drawn screen.
    delayed_enters: Vec<DelayedEnter>,
    last_digit: Option<question_digit::SentDigit>,
}

impl HeldPanelInputs {
    /// Hold the terminal input of the panel that `action` changes the model of, until [`Self::finish`] for `key`.
    pub(super) fn begin(&mut self, key: ActionKey, action: &BoardAction, now: Instant) {
        if let Some(BoardActionKind::SetAgentModel(change)) = &action.action {
            self.switches.insert(key, (change.panel_id.clone(), now));
        }
    }

    /// Start holding terminal input for `item`'s panel if it is `SetAgentModel`. When an in-flight bracketed paste on
    /// that panel is still waiting for its remaining chunks or delayed Enter, defer pushing `item` to the UI queue
    /// until the paste completes or [`PASTE_ENTER_GRACE`] elapses.
    pub(super) fn begin_or_defer(
        &mut self,
        key: ActionKey,
        item: SyncInboundBoardAction,
        expires_at_ms: u64,
        now: Instant,
    ) -> Option<(SyncInboundBoardAction, u64)> {
        self.purge_expired_pastes(now);
        self.begin(key, &item.action, now);
        if let Some(BoardActionKind::SetAgentModel(change)) = &item.action.action
            && (self.active_pastes.contains_key(&change.panel_id) || self.waits_for_enter(&change.panel_id))
        {
            self.deferred_board_actions.push(DeferredBoardAction {
                panel_id: change.panel_id.clone(),
                item,
                expires_at_ms,
            });
            return None;
        }
        Some((item, expires_at_ms))
    }

    pub(super) fn is_busy_for_story_note(&mut self, panel_id: &str, now: Instant) -> bool {
        self.purge_expired_pastes(now);
        self.is_panel_held(panel_id)
            || self.active_pastes.contains_key(panel_id)
            || self.waits_for_enter(panel_id)
            || self.messages.field_can_be_old(panel_id, now)
    }

    pub(super) fn note_story_enter(&mut self, panel_id: &str, now: Instant) {
        self.messages.note_enter(panel_id, now);
    }

    pub(super) fn deferred_board_actions_len(&self) -> usize {
        self.deferred_board_actions.len()
    }

    /// Record a delivered input to track in-flight bracketed pastes, anchor any queued follow-up Enter delay to the
    /// actual write instant, and release any deferred `SetAgentModel` action whose paste just finished.
    pub(super) fn note_delivered(&mut self, inp: &ClientInput, now: Instant) -> Vec<(SyncInboundBoardAction, u64)> {
        self.purge_expired_pastes(now);
        if let Some(ClientInputPayload::RawBytes(bytes)) = &inp.payload {
            self.update_paste_state(
                &inp.target_panel_id,
                &inp.device_id,
                bytes,
                inp.direct_terminal_input,
                now,
            );
            if bytes.ends_with(BRACKETED_PASTE_END)
                && let Some(pending) = self.release_ready.get_mut(&inp.target_panel_id)
                && pending
                    .inputs
                    .front()
                    .is_some_and(|next| is_paste_followed_by_enter(inp, &next.input))
            {
                let due = now + PROMPT_SUBMIT_ENTER_DELAY;
                if pending.due_at < due {
                    pending.due_at = due;
                }
            }
        }
        self.drain_ready_board_actions()
    }

    /// Expire stale in-flight paste windows and return any deferred `SetAgentModel` actions ready for the UI queue.
    pub(super) fn take_ready_board_actions(&mut self, now: Instant) -> Vec<(SyncInboundBoardAction, u64)> {
        self.purge_expired_pastes(now);
        self.drain_ready_board_actions()
    }

    /// Hold `input` when a model change runs for its panel. A second copy of a held input is dropped.
    #[cfg(test)]
    pub(super) fn try_hold(&mut self, input: ClientInput) -> Hold {
        self.try_hold_at(input, Instant::now())
    }

    /// Hold `input` when a model change runs for its panel or when earlier released inputs for that panel are still
    /// waiting on a paste Enter delay. Allows an already-started bracketed paste's remaining chunks and delayed Enter
    /// to complete without being split by a newly started hold.
    pub(super) fn try_hold_at(&mut self, input: ClientInput, now: Instant) -> Hold {
        let is_terminal_input = matches!(
            input.payload,
            Some(
                ClientInputPayload::RawBytes(_)
                    | ClientInputPayload::PromptAction(_)
                    | ClientInputPayload::OpenWaitingQuestions(_)
            )
        );
        if !is_terminal_input {
            return Hold::Deliver(input);
        }
        self.purge_expired_pastes(now);
        let panel = input.target_panel_id.clone();

        if self.passes_waiting_enter(&input) {
            return Hold::Deliver(input);
        }
        if self.release_ready.contains_key(&panel) {
            return self.enqueue_into_release_ready(&panel, input, now);
        }

        match self.paste_continuation(&input, now) {
            PasteContinuation::DeliverNow => return Hold::Deliver(input),
            PasteContinuation::DelayUntil(due_at) => return self.enqueue_into_release_ready(&panel, input, due_at),
            PasteContinuation::None => {}
        }

        if !self.is_panel_held(&panel) {
            return Hold::Deliver(input);
        }
        if self.is_duplicate(&panel, &input) {
            return Hold::Held;
        }
        if self.panel_queued_len(&panel) >= MAX_HELD_PER_PANEL {
            return Hold::Full(input);
        }
        self.held.entry(panel).or_default().push_back(HeldInput { input });
        Hold::Held
    }

    /// End the model change `key` and return the inputs that its panel may now receive, oldest first. They stay held
    /// while another model change runs for the same panel.
    pub(super) fn finish(&mut self, key: &ActionKey) -> Vec<HeldInput> {
        match self.switches.remove(key) {
            Some((panel, _)) => self.release_if_free(&panel),
            None => Vec::new(),
        }
    }

    /// End the model change `key` and queue any freed inputs into the ordered release queue.
    pub(super) fn finish_and_queue(&mut self, key: &ActionKey, now: Instant) {
        let released = self.finish(key);
        self.enqueue_released(released, now);
    }

    /// End each model change that is older than [`MAX_HOLD`] and return the inputs that are free after it.
    pub(super) fn take_overdue(&mut self, now: Instant) -> Vec<HeldInput> {
        let mut overdue = Vec::new();
        self.switches.retain(|_, (panel, since)| {
            let keep = now.saturating_duration_since(*since) < MAX_HOLD;
            if !keep {
                overdue.push(panel.clone());
            }
            keep
        });
        overdue.iter().flat_map(|panel| self.release_if_free(panel)).collect()
    }

    /// End each overdue model change and queue any freed inputs into the ordered release queue.
    pub(super) fn take_overdue_and_queue(&mut self, now: Instant) {
        let overdue = self.take_overdue(now);
        self.enqueue_released(overdue, now);
    }

    /// Pop the next released input whose delivery time has arrived, preserving FIFO order and pacing a delayed Enter
    /// (`\r`) after a bracketed paste by [`PROMPT_SUBMIT_ENTER_DELAY`].
    pub(super) fn pop_next_due_release(&mut self, now: Instant) -> Option<HeldInput> {
        self.purge_expired_pastes(now);
        let ready_panel = self
            .release_ready
            .iter()
            .find(|(panel, pending)| {
                pending.due_at <= now
                    && (!self.is_panel_held(panel)
                        || pending
                            .inputs
                            .front()
                            .is_some_and(|h| self.is_paste_continuation(&h.input)))
            })
            .map(|(panel, _)| panel.clone())?;

        let pending = self.release_ready.get_mut(&ready_panel)?;
        let popped = pending.inputs.pop_front()?;
        if let Some(next) = pending.inputs.front()
            && is_paste_followed_by_enter(&popped.input, &next.input)
        {
            pending.due_at = now + PROMPT_SUBMIT_ENTER_DELAY;
        }
        if pending.inputs.is_empty() {
            self.release_ready.remove(&ready_panel);
        }
        Some(popped)
    }

    /// Earliest instant at which a paced release or a paste-grace deadline needs the publisher loop to wake.
    pub(super) fn next_wake(&self) -> Option<Instant> {
        let release_due = self
            .release_ready
            .iter()
            .filter(|(panel, pending)| {
                !self.is_panel_held(panel)
                    || pending
                        .inputs
                        .front()
                        .is_some_and(|h| self.is_paste_continuation(&h.input))
            })
            .map(|(_, pending)| pending.due_at)
            .min();
        let paste_due = self
            .deferred_board_actions
            .iter()
            .filter_map(|action| self.active_pastes.get(&action.panel_id).map(|p| p.expires_at))
            .min();
        [release_due, paste_due, self.next_enter_look()]
            .into_iter()
            .flatten()
            .min()
    }

    fn enqueue_released(&mut self, released: Vec<HeldInput>, now: Instant) {
        for held in released {
            let panel = held.input.target_panel_id.clone();
            let entry = self.release_ready.entry(panel).or_insert_with(|| PendingRelease {
                due_at: now,
                inputs: VecDeque::new(),
            });
            entry.inputs.push_back(held);
        }
    }

    fn enqueue_into_release_ready(&mut self, panel: &str, input: ClientInput, due_at: Instant) -> Hold {
        if self.is_duplicate(panel, &input) {
            return Hold::Held;
        }
        if self.panel_queued_len(panel) >= MAX_HELD_PER_PANEL {
            return Hold::Full(input);
        }
        let entry = self
            .release_ready
            .entry(panel.to_string())
            .or_insert_with(|| PendingRelease {
                due_at,
                inputs: VecDeque::new(),
            });
        entry.inputs.push_back(HeldInput { input });
        Hold::Held
    }

    fn is_panel_held(&self, panel: &str) -> bool {
        self.waits_for_enter(panel) || self.switches.values().any(|(switching, _)| switching == panel)
    }

    fn panel_queued_len(&self, panel: &str) -> usize {
        self.held.get(panel).map_or(0, VecDeque::len) + self.release_ready.get(panel).map_or(0, |r| r.inputs.len())
    }

    fn is_duplicate(&self, panel: &str, input: &ClientInput) -> bool {
        let same = |h: &HeldInput| h.input.device_id == input.device_id && h.input.input_seq == input.input_seq;
        self.is_waiting_for_enter(input)
            || self.held.get(panel).is_some_and(|q| q.iter().any(same))
            || self.release_ready.get(panel).is_some_and(|r| r.inputs.iter().any(same))
    }

    fn is_paste_continuation(&self, input: &ClientInput) -> bool {
        let Some(ClientInputPayload::RawBytes(bytes)) = &input.payload else {
            return false;
        };
        let Some(active) = self.active_pastes.get(&input.target_panel_id) else {
            return false;
        };
        if active.device_id != input.device_id {
            return false;
        }
        match active.phase {
            PastePhase::InPaste => true,
            PastePhase::AwaitingEnter { .. } => bytes.as_slice() == SUBMIT_ENTER_BYTES,
        }
    }

    fn paste_continuation(&self, input: &ClientInput, now: Instant) -> PasteContinuation {
        let Some(ClientInputPayload::RawBytes(bytes)) = input.payload.as_ref() else {
            return PasteContinuation::None;
        };
        let Some(active) = self.active_pastes.get(&input.target_panel_id) else {
            return PasteContinuation::None;
        };
        if active.device_id != input.device_id {
            return PasteContinuation::None;
        }
        match active.phase {
            PastePhase::InPaste => PasteContinuation::DeliverNow,
            PastePhase::AwaitingEnter { ended_at } if bytes.as_slice() == SUBMIT_ENTER_BYTES => {
                let due = ended_at + PROMPT_SUBMIT_ENTER_DELAY;
                if now < due {
                    PasteContinuation::DelayUntil(due)
                } else {
                    PasteContinuation::DeliverNow
                }
            }
            PastePhase::AwaitingEnter { .. } => PasteContinuation::None,
        }
    }

    fn update_paste_state(&mut self, panel: &str, device_id: &str, bytes: &[u8], direct: bool, now: Instant) {
        let expires_at = now + PASTE_ENTER_GRACE;
        let same_device = self
            .active_pastes
            .get(panel)
            .is_some_and(|active| active.device_id == device_id);
        let cur_phase = same_device
            .then(|| self.active_pastes.get(panel).map(|a| a.phase))
            .flatten();
        match cur_phase {
            Some(PastePhase::InPaste) => {
                let phase = if bytes.ends_with(BRACKETED_PASTE_END) {
                    PastePhase::AwaitingEnter { ended_at: now }
                } else {
                    PastePhase::InPaste
                };
                self.active_pastes.insert(
                    panel.to_string(),
                    ActivePaste {
                        device_id: device_id.to_string(),
                        phase,
                        expires_at,
                        direct,
                    },
                );
            }
            Some(PastePhase::AwaitingEnter { .. }) => {
                if bytes == SUBMIT_ENTER_BYTES {
                    self.active_pastes.remove(panel);
                } else if bytes.starts_with(BRACKETED_PASTE_START) {
                    let phase = if bytes.ends_with(BRACKETED_PASTE_END) {
                        PastePhase::AwaitingEnter { ended_at: now }
                    } else {
                        PastePhase::InPaste
                    };
                    self.active_pastes.insert(
                        panel.to_string(),
                        ActivePaste {
                            device_id: device_id.to_string(),
                            phase,
                            expires_at,
                            direct,
                        },
                    );
                } else {
                    self.active_pastes.remove(panel);
                }
            }
            None => {
                if bytes.starts_with(BRACKETED_PASTE_START) {
                    let phase = if bytes.ends_with(BRACKETED_PASTE_END) {
                        PastePhase::AwaitingEnter { ended_at: now }
                    } else {
                        PastePhase::InPaste
                    };
                    self.active_pastes.insert(
                        panel.to_string(),
                        ActivePaste {
                            device_id: device_id.to_string(),
                            phase,
                            expires_at,
                            direct,
                        },
                    );
                } else if bytes.ends_with(BRACKETED_PASTE_END) {
                    self.active_pastes.insert(
                        panel.to_string(),
                        ActivePaste {
                            device_id: device_id.to_string(),
                            phase: PastePhase::AwaitingEnter { ended_at: now },
                            expires_at,
                            direct,
                        },
                    );
                }
            }
        }
    }

    fn purge_expired_pastes(&mut self, now: Instant) {
        self.active_pastes.retain(|_, active| now < active.expires_at);
        self.refused_pastes.retain(|_, refused| refused.is_kept(now));
    }

    /// Check whether `bytes` is a continuation chunk or the paired follow-up Enter (`\r`) of a bracketed paste that
    /// was already refused for `(panel, device_id)` within [`PASTE_ENTER_GRACE`].
    pub(super) fn check_refused_paste_continuation(
        &mut self,
        panel: &str,
        device_id: &str,
        bytes: &[u8],
        time: InputTime,
    ) -> Option<String> {
        self.purge_expired_pastes(time.arrived);
        let key = (panel.to_string(), device_id.to_string());
        if !self.refused_pastes.get(&key)?.pairs_with(time) {
            self.refused_pastes.remove(&key);
            return None;
        }
        let entry = self.refused_pastes.get_mut(&key)?;
        match entry.phase {
            RefusedPastePhase::InPaste => {
                let detail = entry.detail.clone();
                match classify_paste_chunk_end(&entry.tail, bytes) {
                    PasteEndKind::EndsWithEnd => {
                        entry.phase = RefusedPastePhase::AwaitingEnter;
                        entry.last = time;
                        entry.tail.clear();
                    }
                    PasteEndKind::ContainsEndWithTrailing => {
                        self.refused_pastes.remove(&key);
                    }
                    PasteEndKind::NotEnded => {
                        entry.last = time;
                        update_paste_tail(&mut entry.tail, bytes);
                    }
                }
                Some(detail)
            }
            // Without its own answer a multi-select question must not get the Enter on its Submit row.
            RefusedPastePhase::AwaitingEnter if bytes == message_guard::SUBMIT_ROW_KEY => {
                entry.last = time;
                Some(entry.detail.clone())
            }
            RefusedPastePhase::AwaitingEnter => {
                let removed = self.refused_pastes.remove(&key)?;
                (bytes == SUBMIT_ENTER_BYTES).then_some(removed.detail)
            }
        }
    }

    /// Return `true` when `bytes` is a composer bracketed paste (`ESC[200~`), a continuation chunk of an in-flight
    /// bracketed paste from `(panel, device_id)`, or the paired follow-up Enter (`\r`) of an in-flight paste.
    pub(super) fn is_composer_paste_input(&self, panel: &str, device_id: &str, bytes: &[u8], now: Instant) -> bool {
        if bytes.starts_with(BRACKETED_PASTE_START) {
            return true;
        }
        let Some(active) = self.active_pastes.get(panel) else {
            return false;
        };
        if active.direct || active.device_id != device_id || now >= active.expires_at {
            return false;
        }
        match active.phase {
            PastePhase::InPaste => true,
            PastePhase::AwaitingEnter { .. } => bytes == SUBMIT_ENTER_BYTES,
        }
    }

    /// Record a refused composer paste chunk so its remaining chunks and paired follow-up Enter (`\r`) are refused
    /// within [`PASTE_ENTER_GRACE`], and clear any matching in-flight `active_pastes` entry.
    pub(super) fn record_refused_paste(
        &mut self,
        panel: &str,
        device_id: &str,
        bytes: &[u8],
        detail: String,
        time: InputTime,
    ) {
        self.purge_expired_pastes(time.arrived);
        let removed_active = self
            .active_pastes
            .get(panel)
            .is_some_and(|active| active.device_id == device_id)
            .then(|| self.active_pastes.remove(panel))
            .flatten();
        if let Some(active) = removed_active
            && matches!(active.phase, PastePhase::AwaitingEnter { .. })
            && bytes == SUBMIT_ENTER_BYTES
        {
            return;
        }
        let key = (panel.to_string(), device_id.to_string());
        match classify_paste_chunk_end(&[], bytes) {
            PasteEndKind::ContainsEndWithTrailing => {
                self.refused_pastes.remove(&key);
            }
            PasteEndKind::EndsWithEnd => {
                self.insert_refused_paste(
                    key,
                    RefusedPaste {
                        phase: RefusedPastePhase::AwaitingEnter,
                        last: time,
                        detail,
                        tail: Vec::new(),
                    },
                );
            }
            PasteEndKind::NotEnded => {
                let mut tail = Vec::new();
                update_paste_tail(&mut tail, bytes);
                self.insert_refused_paste(
                    key,
                    RefusedPaste {
                        phase: RefusedPastePhase::InPaste,
                        last: time,
                        detail,
                        tail,
                    },
                );
            }
        }
    }

    /// Refuse the Enter that follows refused text without paste marks.
    fn refuse_enter_of_plain_text(&mut self, key: (String, String), detail: String, time: InputTime) {
        self.insert_refused_paste(
            key,
            RefusedPaste {
                phase: RefusedPastePhase::AwaitingEnter,
                last: time,
                detail,
                tail: Vec::new(),
            },
        );
    }

    fn insert_refused_paste(&mut self, key: (String, String), entry: RefusedPaste) {
        if !self.refused_pastes.contains_key(&key)
            && self.refused_pastes.len() >= MAX_REFUSED_PASTES
            && let Some(oldest) = self
                .refused_pastes
                .iter()
                .min_by_key(|(_, refused)| refused.last.arrived)
                .map(|(k, _)| k.clone())
        {
            self.refused_pastes.remove(&oldest);
        }
        self.refused_pastes.insert(key, entry);
    }

    fn drain_ready_board_actions(&mut self) -> Vec<(SyncInboundBoardAction, u64)> {
        let mut ready = Vec::new();
        let mut still_waiting = Vec::new();
        for action in std::mem::take(&mut self.deferred_board_actions) {
            if self.active_pastes.contains_key(&action.panel_id) || self.waits_for_enter(&action.panel_id) {
                still_waiting.push(action);
            } else {
                ready.push((action.item, action.expires_at_ms));
            }
        }
        self.deferred_board_actions = still_waiting;
        ready
    }

    fn release_if_free(&mut self, panel: &str) -> Vec<HeldInput> {
        if self.is_panel_held(panel) {
            return Vec::new();
        }
        self.held.remove(panel).map(Vec::from).unwrap_or_default()
    }
}

fn classify_paste_chunk_end(prev_tail: &[u8], bytes: &[u8]) -> PasteEndKind {
    let end_len = BRACKETED_PASTE_END.len();
    if bytes.ends_with(BRACKETED_PASTE_END) {
        return PasteEndKind::EndsWithEnd;
    }
    if bytes.len() < end_len && prev_tail.len() + bytes.len() >= end_len {
        let mut combined = Vec::with_capacity(prev_tail.len() + bytes.len());
        combined.extend_from_slice(prev_tail);
        combined.extend_from_slice(bytes);
        if combined.ends_with(BRACKETED_PASTE_END) {
            return PasteEndKind::EndsWithEnd;
        }
        if combined.windows(end_len).any(|w| w == BRACKETED_PASTE_END) {
            return PasteEndKind::ContainsEndWithTrailing;
        }
        return PasteEndKind::NotEnded;
    }
    if !prev_tail.is_empty() {
        let prefix_len = bytes.len().min(end_len.saturating_sub(1));
        let mut bridge = Vec::with_capacity(prev_tail.len() + prefix_len);
        bridge.extend_from_slice(prev_tail);
        bridge.extend_from_slice(&bytes[..prefix_len]);
        if bridge.windows(end_len).any(|w| w == BRACKETED_PASTE_END) {
            return PasteEndKind::ContainsEndWithTrailing;
        }
    }
    if bytes.windows(end_len).any(|w| w == BRACKETED_PASTE_END) {
        return PasteEndKind::ContainsEndWithTrailing;
    }
    PasteEndKind::NotEnded
}

fn update_paste_tail(tail: &mut Vec<u8>, bytes: &[u8]) {
    let keep = BRACKETED_PASTE_END.len().saturating_sub(1);
    if keep == 0 {
        tail.clear();
        return;
    }
    if bytes.len() >= keep {
        tail.clear();
        tail.extend_from_slice(&bytes[bytes.len() - keep..]);
    } else {
        tail.extend_from_slice(bytes);
        if tail.len() > keep {
            let drain = tail.len() - keep;
            tail.drain(..drain);
        }
    }
}

fn is_paste_followed_by_enter(prev: &ClientInput, next: &ClientInput) -> bool {
    if prev.device_id != next.device_id || prev.target_panel_id != next.target_panel_id {
        return false;
    }
    let Some(ClientInputPayload::RawBytes(prev_bytes)) = &prev.payload else {
        return false;
    };
    let Some(ClientInputPayload::RawBytes(next_bytes)) = &next.payload else {
        return false;
    };
    prev_bytes.ends_with(BRACKETED_PASTE_END) && next_bytes.as_slice() == SUBMIT_ENTER_BYTES
}

/// Outcome of evaluating and delivering one away-device panel input at the home.
pub(super) struct PanelInputEvaluation {
    pub(super) outcome: InputOutcome,
    pub(super) detail: Option<String>,
    /// The text went out and waits for its Enter, or the digit waits. The result of the input follows after that.
    pub(super) delayed_submit: Option<DelayedEnter>,
}

impl PanelInputEvaluation {
    fn bare(outcome: InputOutcome) -> Self {
        Self {
            outcome,
            detail: None,
            delayed_submit: None,
        }
    }

    fn refused(detail: String) -> Self {
        Self {
            detail: Some(detail),
            ..Self::bare(InputOutcome::Refused)
        }
    }
}

/// Deliver one terminal, browser or device input to `panel`, checked against the home time `now_ms`. Returns the
/// outcome, any refusal detail, and for a text with an Enter behind it, the Enter to send later.
pub(super) fn evaluate_panel_input(
    inp: &ClientInput,
    panel: Option<&SyncPanelRegistration>,
    now_ms: u64,
    held_inputs: &mut HeldPanelInputs,
    pending_submit: bool,
    now: Instant,
) -> PanelInputEvaluation {
    if let Some(ClientInputPayload::BrowserAction(action)) = &inp.payload {
        let browser = panel.and_then(|p| p.browser.as_ref());
        let live = browser.is_some_and(crate::sync::SyncBrowserHandle::is_live);
        let mut oc = evaluate_node_input(DeviceRole::Full, inp, now_ms, live, None);
        if oc == InputOutcome::Delivered && !browser.is_some_and(|b| b.dispatch_action(action)) {
            oc = InputOutcome::TargetMissing;
        }
        return PanelInputEvaluation::bare(oc);
    }
    if let Some(ClientInputPayload::DeviceAction(action)) = &inp.payload {
        let oc = evaluate_node_input(DeviceRole::Full, inp, now_ms, true, None);
        if oc != InputOutcome::Delivered {
            return PanelInputEvaluation::bare(oc);
        }
        let device = panel.and_then(|p| p.device.as_ref());
        let oc = device.map_or(InputOutcome::TargetMissing, |d| dispatch_device_action(d, action));
        return PanelInputEvaluation::bare(oc);
    }
    let term = panel.and_then(|p| p.terminal.as_ref());
    let prompt = panel.and_then(SyncPanelRegistration::current_prompt);
    let pid = prompt.map(|p| p.prompt_id.as_str());
    let live = term.is_some_and(crate::SyncTerminalHandle::is_live);
    let mut oc = evaluate_node_input(DeviceRole::Full, inp, now_ms, live, pid);
    if oc == InputOutcome::Delivered
        && let (Some(ClientInputPayload::PromptAction(action)), Some(permission), Some(terminal)) =
            (&inp.payload, panel.and_then(|p| p.title_permission.as_ref()), term)
    {
        held_inputs.purge_expired_pastes(now);
        let busy = pending_submit || held_inputs.active_pastes.contains_key(&inp.target_panel_id);
        return PanelInputEvaluation::bare(screen_decision(inp, now_ms, busy, action, permission, terminal));
    }
    if let Some(ClientInputPayload::OpenWaitingQuestions(open)) = &inp.payload {
        if oc == InputOutcome::Delivered {
            held_inputs.purge_expired_pastes(now);
            let busy = pending_submit || held_inputs.active_pastes.contains_key(&inp.target_panel_id);
            oc = waiting_questions::open(inp, now_ms, busy, open.count, panel, term);
        }
        return PanelInputEvaluation::bare(oc);
    }
    if oc == InputOutcome::Delivered && inp.submit {
        return text_submit::type_message(inp, panel, now_ms, held_inputs, now);
    }
    if let Some(evaluation) = question_digit::evaluate(inp, oc, panel, now_ms, held_inputs, now) {
        return evaluation;
    }
    if oc == InputOutcome::Delivered
        && let Some(detail) = message_guard::refusal(inp, panel, term, held_inputs, now)
    {
        return PanelInputEvaluation::refused(detail);
    }
    let mut reply_text = None;
    let decision = (oc == InputOutcome::Delivered).then(|| {
        permission_guard::key(inp, panel, term).or_else(|| {
            match message_guard::reply(inp, panel, term, held_inputs, now)? {
                Ok(Reply::OptionKey(key)) => Some(Ok(vec![key])),
                Ok(Reply::Text(text)) => {
                    reply_text = Some(text);
                    None
                }
                Err(detail) => Some(Err(detail)),
            }
        })
    });
    let bytes = match decision.flatten() {
        Some(Err(detail)) => {
            return PanelInputEvaluation::refused(detail);
        }
        Some(Ok(key)) => Some(key),
        None => text_submit::one_paste_for_each_picture(inp, panel).or_else(|| resolve_input_bytes(inp, prompt)),
    };
    let mut delayed_submit = None;
    if oc == InputOutcome::Delivered {
        let is_prompt_action = matches!(&inp.payload, Some(ClientInputPayload::PromptAction(_)));
        match (term, bytes) {
            (Some(t), Some(b)) if is_prompt_action => {
                let (head, tail) = split_prompt_submit_bytes(&b);
                if tail.is_some() && held_inputs.enters_full() {
                    return PanelInputEvaluation::refused(LIST_FULL_DETAIL.to_owned());
                }
                if let Some(typed) = t.write_counted_input(head) {
                    if let (Some(tail), Some(prompt_id)) = (tail, pid) {
                        let terminal = t.clone();
                        let enter = DelayedEnter::for_reply(inp, prompt_id, terminal, typed, reply_text, tail, now);
                        delayed_submit = Some(enter);
                    }
                } else {
                    oc = InputOutcome::TargetMissing;
                }
            }
            (Some(t), Some(b)) if t.write_input(&b) => {}
            (_, None) if is_prompt_action => {
                oc = InputOutcome::PromptStale;
            }
            _ => oc = InputOutcome::TargetMissing,
        }
    }
    PanelInputEvaluation {
        delayed_submit,
        ..PanelInputEvaluation::bare(oc)
    }
}

fn screen_decision(
    input: &ClientInput,
    now_ms: u64,
    busy: bool,
    action: &crate::sync::SyncPromptAction,
    permission: &crate::TitlePermission,
    terminal: &crate::SyncTerminalHandle,
) -> InputOutcome {
    // The hub normalizes future timestamps. A client with a longer TTL
    // still gets only this window, including time spent in a model hold.
    if input.created_at_ms == 0
        || !matches!(now_ms.checked_sub(input.created_at_ms), Some(age) if age <= u64::from(crate::TitlePermission::MAX_AGE_MS))
    {
        return InputOutcome::Expired;
    }
    if busy {
        return InputOutcome::Refused;
    }
    let choice = match action.decision() {
        PromptDecision::Approve => b'1',
        PromptDecision::Reject => permission.refusal,
        _ => return InputOutcome::Refused,
    };
    match permission.answer_remote(&action.prompt_id, choice, terminal) {
        TitleAnswer::Sent => InputOutcome::Delivered,
        TitleAnswer::Stale => InputOutcome::PromptStale,
        TitleAnswer::NoProcess => InputOutcome::TargetMissing,
    }
}

pub(super) fn resolve_input_bytes(inp: &ClientInput, prompt: Option<&SyncActivePrompt>) -> Option<Vec<u8>> {
    match &inp.payload {
        Some(ClientInputPayload::RawBytes(bytes)) if !bytes.is_empty() => Some(bytes.clone()),
        Some(ClientInputPayload::PromptAction(act)) => prompt?.resolve_action_bytes(act),
        _ => None,
    }
}

/// Write one terminal, browser or device input to its panel, checked against the home time `at_ms`, and report
/// the outcome to the sender. A text that waits for its Enter has no outcome yet: [`HeldPanelInputs`] reports it.
pub(super) fn deliver_panel_input(ctx: &mut SessionCtx<'_>, inp: ClientInput, at_ms: u64) -> bool {
    let cat = ctx.slot.catalog_lock().clone();
    let panel = cat
        .as_ref()
        .and_then(|c| c.panels.iter().find(|p| p.summary.panel_id == inp.target_panel_id));
    let now = Instant::now();
    let pending_submit = ctx.rt.held_inputs.waits_for_enter(&inp.target_panel_id);
    let eval = evaluate_panel_input(&inp, panel, at_ms, &mut ctx.rt.held_inputs, pending_submit, now);
    let waits_for_enter = eval.delayed_submit.is_some();
    if let Some(enter) = eval.delayed_submit {
        ctx.rt.held_inputs.wait_for_enter(enter);
    }
    let ready = if eval.outcome == InputOutcome::Delivered && !inp.submit {
        ctx.rt.held_inputs.note_delivered(&inp, Instant::now())
    } else {
        ctx.rt.held_inputs.take_ready_board_actions(now)
    };
    ctx.slot.board_actions_lock().extend(ready);
    if waits_for_enter {
        return true;
    }
    let mut status = InputStatus::default();
    (status.device_id, status.input_seq, status.outcome) = (inp.device_id.clone(), inp.input_seq, eval.outcome as i32);
    if let Some(detail) = eval.detail {
        status.detail = detail;
    }
    ctx.record_recent_input(inp.device_id, inp.input_seq, status.clone());
    send_payload(ctx.ws, EnvelopePayload::InputStatus(status)).is_ok()
}

#[cfg(test)]
mod tests;

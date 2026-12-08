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
    BoardAction, BoardActionKind, ClientInput, ClientInputPayload, DeviceRole, InputOutcome, evaluate_node_input,
};

use crate::sync::device::dispatch_device_action;
use crate::sync::{SyncActivePrompt, SyncInboundBoardAction, SyncPanelRegistration, split_prompt_submit_bytes};

/// The longest time that a model change holds the input of its panel. A model change ends in about 40 seconds at
/// most (settings capture, three confirmations and the settings restore each have a deadline), so this limit applies
/// only when its outcome never comes back.
pub(super) const MAX_HOLD: Duration = Duration::from_secs(60);
/// The most inputs that wait for one panel. A further input is refused with [`HOLD_FULL_DETAIL`].
pub(super) const MAX_HELD_PER_PANEL: usize = 64;
/// How long a `SetAgentModel` action waits for an already-started bracketed paste on the same panel to receive its
/// remaining chunks and delayed Enter (`\r`) before entering the board action queue.
pub(super) const PASTE_ENTER_GRACE: Duration = Duration::from_millis(1_000);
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
    /// `SetAgentModel` actions waiting briefly for an in-flight bracketed paste on the same panel to finish.
    deferred_board_actions: Vec<DeferredBoardAction>,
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
            && self.active_pastes.contains_key(&change.panel_id)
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

    pub(super) fn deferred_board_actions_len(&self) -> usize {
        self.deferred_board_actions.len()
    }

    /// Record a delivered input to track in-flight bracketed pastes, anchor any queued follow-up Enter delay to the
    /// actual write instant, and release any deferred `SetAgentModel` action whose paste just finished.
    pub(super) fn note_delivered(&mut self, inp: &ClientInput, now: Instant) -> Vec<(SyncInboundBoardAction, u64)> {
        self.purge_expired_pastes(now);
        if let Some(ClientInputPayload::RawBytes(bytes)) = &inp.payload {
            self.update_paste_state(&inp.target_panel_id, &inp.device_id, bytes, now);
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
            Some(ClientInputPayload::RawBytes(_) | ClientInputPayload::PromptAction(_))
        );
        if !is_terminal_input {
            return Hold::Deliver(input);
        }
        self.purge_expired_pastes(now);
        let panel = input.target_panel_id.clone();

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
        match (release_due, paste_due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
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
        self.switches.values().any(|(switching, _)| switching == panel)
    }

    fn panel_queued_len(&self, panel: &str) -> usize {
        self.held.get(panel).map_or(0, VecDeque::len) + self.release_ready.get(panel).map_or(0, |r| r.inputs.len())
    }

    fn is_duplicate(&self, panel: &str, input: &ClientInput) -> bool {
        let same = |h: &HeldInput| h.input.device_id == input.device_id && h.input.input_seq == input.input_seq;
        self.held.get(panel).is_some_and(|q| q.iter().any(same))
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

    fn update_paste_state(&mut self, panel: &str, device_id: &str, bytes: &[u8], now: Instant) {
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
                        },
                    );
                } else if bytes.ends_with(BRACKETED_PASTE_END) {
                    self.active_pastes.insert(
                        panel.to_string(),
                        ActivePaste {
                            device_id: device_id.to_string(),
                            phase: PastePhase::AwaitingEnter { ended_at: now },
                            expires_at,
                        },
                    );
                }
            }
        }
    }

    fn purge_expired_pastes(&mut self, now: Instant) {
        self.active_pastes.retain(|_, active| now < active.expires_at);
    }

    fn drain_ready_board_actions(&mut self) -> Vec<(SyncInboundBoardAction, u64)> {
        let mut ready = Vec::new();
        let mut still_waiting = Vec::new();
        for action in self.deferred_board_actions.drain(..) {
            if self.active_pastes.contains_key(&action.panel_id) {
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

/// Deliver one terminal, browser or device input to `panel`, checked against the home time `now_ms`. Returns the
/// outcome and, for a prompt answer that ends with Enter, the Enter to send later.
pub(super) fn evaluate_panel_input(
    inp: &ClientInput,
    panel: Option<&SyncPanelRegistration>,
    now_ms: u64,
) -> (InputOutcome, Option<(String, crate::SyncTerminalHandle, Vec<u8>)>) {
    if let Some(ClientInputPayload::BrowserAction(action)) = &inp.payload {
        let browser = panel.and_then(|p| p.browser.as_ref());
        let live = browser.is_some_and(crate::sync::SyncBrowserHandle::is_live);
        let mut oc = evaluate_node_input(DeviceRole::Full, inp, now_ms, live, None);
        if oc == InputOutcome::Delivered && !browser.is_some_and(|b| b.dispatch_action(action)) {
            oc = InputOutcome::TargetMissing;
        }
        return (oc, None);
    }
    if let Some(ClientInputPayload::DeviceAction(action)) = &inp.payload {
        let oc = evaluate_node_input(DeviceRole::Full, inp, now_ms, true, None);
        if oc != InputOutcome::Delivered {
            return (oc, None);
        }
        let device = panel.and_then(|p| p.device.as_ref());
        return (
            device.map_or(InputOutcome::TargetMissing, |d| dispatch_device_action(d, action)),
            None,
        );
    }
    let term = panel.and_then(|p| p.terminal.as_ref());
    let prompt = panel.and_then(|p| p.active_prompt.as_ref());
    let pid = prompt.map(|p| p.prompt_id.as_str());
    let live = term.is_some_and(crate::SyncTerminalHandle::is_live);
    let mut oc = evaluate_node_input(DeviceRole::Full, inp, now_ms, live, pid);
    let bytes = resolve_input_bytes(inp, prompt);
    let mut delayed_submit = None;
    if oc == InputOutcome::Delivered {
        let is_prompt_action = matches!(&inp.payload, Some(ClientInputPayload::PromptAction(_)));
        match (term, bytes) {
            (Some(t), Some(b)) if is_prompt_action => {
                let (head, tail) = split_prompt_submit_bytes(&b);
                if t.write_input(head) {
                    if let (Some(tail), Some(prompt_id)) = (tail, pid) {
                        delayed_submit = Some((prompt_id.to_owned(), t.clone(), tail.to_vec()));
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
    (oc, delayed_submit)
}

pub(super) fn resolve_input_bytes(inp: &ClientInput, prompt: Option<&SyncActivePrompt>) -> Option<Vec<u8>> {
    match &inp.payload {
        Some(ClientInputPayload::RawBytes(bytes)) if !bytes.is_empty() => Some(bytes.clone()),
        Some(ClientInputPayload::PromptAction(act)) => prompt?.resolve_action_bytes(act),
        _ => None,
    }
}

#[cfg(test)]
mod tests;

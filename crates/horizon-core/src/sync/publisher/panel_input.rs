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

use horizon_sync_protocol::{
    BoardAction, BoardActionKind, ClientInput, ClientInputPayload, DeviceRole, InputOutcome, evaluate_node_input,
};

use crate::sync::device::dispatch_device_action;
use crate::sync::{SyncActivePrompt, SyncPanelRegistration, split_prompt_submit_bytes};

/// The longest time that a model change holds the input of its panel. A model change ends in about 40 seconds at
/// most (settings capture, three confirmations and the settings restore each have a deadline), so this limit applies
/// only when its outcome never comes back.
pub(super) const MAX_HOLD: Duration = Duration::from_secs(60);
/// The most inputs that wait for one panel. A further input is refused with [`HOLD_FULL_DETAIL`].
pub(super) const MAX_HELD_PER_PANEL: usize = 64;
pub(super) const HOLD_FULL_DETAIL: &str = "the home is changing the model of this agent; send again in a moment";

/// An input that waits, and the home time at which it arrived. It is checked for expiry at that time: the wait comes
/// from the home, not from the sender.
pub(super) struct HeldInput {
    pub(super) input: ClientInput,
    pub(super) received_at_ms: u64,
}

/// What the publisher does with one input.
pub(super) enum Hold {
    Deliver(ClientInput),
    Held,
    Full(ClientInput),
}

type ActionKey = (String, u64);

#[derive(Default)]
pub(super) struct HeldPanelInputs {
    /// The model changes in flight, by sender and sequence: the panel and the time the change entered the queue.
    switches: HashMap<ActionKey, (String, Instant)>,
    held: HashMap<String, VecDeque<HeldInput>>,
}

impl HeldPanelInputs {
    /// Hold the terminal input of the panel that `action` changes the model of, until [`Self::finish`] for `key`.
    pub(super) fn begin(&mut self, key: ActionKey, action: &BoardAction, now: Instant) {
        if let Some(BoardActionKind::SetAgentModel(change)) = &action.action {
            self.switches.insert(key, (change.panel_id.clone(), now));
        }
    }

    /// Hold `input` when a model change runs for its panel. A second copy of a held input is dropped.
    pub(super) fn try_hold(&mut self, input: ClientInput, received_at_ms: u64) -> Hold {
        let is_terminal_input = matches!(
            input.payload,
            Some(ClientInputPayload::RawBytes(_) | ClientInputPayload::PromptAction(_))
        );
        let panel = &input.target_panel_id;
        if !is_terminal_input || !self.switches.values().any(|(switching, _)| switching == panel) {
            return Hold::Deliver(input);
        }
        let queue = self.held.entry(panel.clone()).or_default();
        let same =
            |held: &HeldInput| held.input.device_id == input.device_id && held.input.input_seq == input.input_seq;
        if queue.iter().any(same) {
            return Hold::Held;
        }
        if queue.len() >= MAX_HELD_PER_PANEL {
            return Hold::Full(input);
        }
        queue.push_back(HeldInput { input, received_at_ms });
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

    fn release_if_free(&mut self, panel: &str) -> Vec<HeldInput> {
        if self.switches.values().any(|(switching, _)| switching == panel) {
            return Vec::new();
        }
        self.held.remove(panel).map(Vec::from).unwrap_or_default()
    }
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

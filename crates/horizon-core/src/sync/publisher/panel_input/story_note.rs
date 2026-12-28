//! Home-side delivery of initial `stories-v1` action notes (`SYNC-231`).
//!
//! Sends each queued note as PTY input using the same `SYNC-183` / composer
//! checks as a device message with its Enter:
//! - waits until the new agent is `WaitingForInput`, composer submit writes,
//!   input field is empty, screen is drawn, and no prompt/question/permission
//!   or menu is open;
//! - expires after [`NOTE_TIMEOUT_MS`] (3 minutes) or when the panel exits or
//!   cannot be proven, marking `note = NOT_SENT` and story `waits` to
//!   `"Open the agent and send the note"`;
//! - commits `waiting -> sent` in `stories.sqlite` BEFORE writing Enter so a
//!   note is never sent twice even across a home restart.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use horizon_conversation::AgentKind;
use horizon_conversation::composer::{
    BRACKETED_PASTE_END, BRACKETED_PASTE_START, PROMPT_SUBMIT_ENTER_DELAY, SUBMIT_ENTER_BYTES,
};
use horizon_conversation::reader::input_field::AgentInputField;

use super::text_submit::{
    DRAW_TIME, FIELD_SHOW_TIME, LOOK_INTERVAL, can_prove_note, field_shows_pasted, has_readable_field, has_terminal,
    is_drawn,
};
use super::{HeldPanelInputs, message_guard};
use crate::stories::{NOTE_TIMEOUT_MS, NoteCommit, StoryActionHandle, StoryNoteRecord};
use crate::sync::conversation::agent_kind_from_sync_panel;
use crate::sync::{SyncNodeCatalog, SyncPanelRegistration};
use crate::{
    ComposerKeyWrite, PanelAgentState, SYNC_PROMPT_LABEL_INPUT, SyncTerminalHandle, plan_composer_submit_rule,
};

const READY_POLL_INTERVAL: Duration = Duration::from_millis(100);

struct InFlightNote {
    terminal: SyncTerminalHandle,
    kind: AgentKind,
    text: String,
    typed: u64,
    not_before: Instant,
    until: Instant,
    next_look: Instant,
    seen: Option<u64>,
}

/// Drives delivery of persisted `WAITING` initial notes on the home publisher thread.
#[derive(Default)]
pub(in crate::sync::publisher) struct StoryNoteDeliverer {
    in_flight: HashMap<String, InFlightNote>,
    next_poll: Option<Instant>,
}

impl StoryNoteDeliverer {
    /// Earliest instant the publisher should wake to step waiting story notes.
    #[must_use]
    pub(in crate::sync::publisher) fn next_wake(&self) -> Option<Instant> {
        let flight = self.in_flight.values().map(|f| f.next_look).min();
        match (self.next_poll, flight) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Steps every persisted `WAITING` note against the live home catalog.
    pub(in crate::sync::publisher) fn step(
        &mut self,
        actions: &StoryActionHandle,
        catalog: Option<&SyncNodeCatalog>,
        held: &mut HeldPanelInputs,
        now: Instant,
        now_ms: i64,
    ) {
        let notes = actions.waiting_notes();
        if notes.is_empty() {
            self.in_flight.clear();
            self.next_poll = None;
            return;
        }
        let active_panels: HashSet<&str> = notes.iter().map(|n| n.panel.as_str()).collect();
        self.in_flight.retain(|panel, _| active_panels.contains(panel.as_str()));

        let mut still_waiting = false;
        for note in &notes {
            if self.step_one(note, actions, catalog, held, now, now_ms) {
                still_waiting = true;
            }
        }
        self.next_poll = still_waiting.then_some(now + READY_POLL_INTERVAL);
    }

    /// Returns `true` when `note` remains waiting and should be checked again.
    fn step_one(
        &mut self,
        note: &StoryNoteRecord,
        actions: &StoryActionHandle,
        catalog: Option<&SyncNodeCatalog>,
        held: &mut HeldPanelInputs,
        now: Instant,
        now_ms: i64,
    ) -> bool {
        if now_ms >= note.queued_ms.saturating_add(NOTE_TIMEOUT_MS) {
            self.in_flight.remove(&note.panel);
            actions.mark_note_not_sent(&note.panel, now_ms);
            return false;
        }
        let panel = catalog.and_then(|cat| cat.panels.iter().find(|p| p.summary.panel_id == note.panel));

        if self.in_flight.contains_key(&note.panel) {
            return self.step_in_flight(&note.panel, panel, actions, held, now, now_ms);
        }

        let Some(panel) = panel else {
            return true;
        };
        let Some(terminal) = panel.terminal.as_ref() else {
            return true;
        };
        if !terminal.is_live() {
            actions.mark_note_not_sent(&note.panel, now_ms);
            return false;
        }
        let Some(kind) = agent_kind_from_sync_panel(panel.summary.kind).filter(|&k| has_readable_field(k)) else {
            actions.mark_note_not_sent(&note.panel, now_ms);
            return false;
        };
        if note.note_text.trim().is_empty() || note.note_text.contains('\x1b') {
            actions.mark_note_not_sent(&note.panel, now_ms);
            return false;
        }
        if held.is_busy_for_story_note(&note.panel, now) {
            return true;
        }
        if panel
            .current_prompt()
            .is_some_and(|p| p.label != SYNC_PROMPT_LABEL_INPUT)
        {
            return true;
        }

        let count = terminal.input_count();
        let Some((live_kind, screen)) = message_guard::live_agent(panel, terminal) else {
            actions.mark_note_not_sent(&note.panel, now_ms);
            return false;
        };
        if live_kind != kind || screen.state == PanelAgentState::Exited {
            actions.mark_note_not_sent(&note.panel, now_ms);
            return false;
        }
        if screen.state != PanelAgentState::WaitingForInput
            || plan_composer_submit_rule(screen.state, Some(kind)).terminal_write != ComposerKeyWrite::Write
        {
            return true;
        }
        if screen.field != AgentInputField::Empty || !is_drawn(terminal, now, DRAW_TIME) {
            return true;
        }
        if note.note_text.contains('\n') && !terminal.takes_bracketed_paste() {
            return true;
        }
        if !can_prove_note(kind, &note.note_text, terminal.screen_size()) {
            return true;
        }

        let paste = wrap_bracketed_paste(&note.note_text);
        let Some(typed) = terminal.write_input_if_untouched(count, &paste) else {
            if !terminal.is_live() {
                actions.mark_note_not_sent(&note.panel, now_ms);
                return false;
            }
            return true;
        };
        self.in_flight.insert(
            note.panel.clone(),
            InFlightNote {
                terminal: terminal.clone(),
                kind,
                text: note.note_text.clone(),
                typed,
                not_before: now + PROMPT_SUBMIT_ENTER_DELAY,
                until: now + FIELD_SHOW_TIME,
                next_look: now + LOOK_INTERVAL,
                seen: None,
            },
        );
        true
    }

    fn step_in_flight(
        &mut self,
        panel_id: &str,
        panel: Option<&SyncPanelRegistration>,
        actions: &StoryActionHandle,
        held: &mut HeldPanelInputs,
        now: Instant,
        now_ms: i64,
    ) -> bool {
        let Some(flight) = self.in_flight.get_mut(panel_id) else {
            return false;
        };
        if now < flight.next_look {
            return true;
        }
        let Some(panel) = panel.filter(|p| has_terminal(p, &flight.terminal)) else {
            self.in_flight.remove(panel_id);
            actions.mark_note_not_sent(panel_id, now_ms);
            return false;
        };
        if flight.terminal.input_count() != flight.typed
            || panel
                .current_prompt()
                .is_some_and(|p| p.label != SYNC_PROMPT_LABEL_INPUT)
            || now >= flight.until
        {
            self.in_flight.remove(panel_id);
            actions.mark_note_not_sent(panel_id, now_ms);
            return false;
        }
        let output = flight.terminal.output_wake.generation();
        if flight.seen == Some(output) {
            flight.next_look = (now + LOOK_INTERVAL).min(flight.until);
            return true;
        }
        let Some((kind, screen)) = message_guard::live_agent(panel, &flight.terminal) else {
            self.in_flight.remove(panel_id);
            actions.mark_note_not_sent(panel_id, now_ms);
            return false;
        };
        if kind != flight.kind
            || matches!(
                screen.state,
                PanelAgentState::Exited
                    | PanelAgentState::PermissionOpen(_)
                    | PanelAgentState::QuestionOpen(_)
                    | PanelAgentState::OverlayOpen
            )
        {
            self.in_flight.remove(panel_id);
            actions.mark_note_not_sent(panel_id, now_ms);
            return false;
        }
        let ready = screen.state == PanelAgentState::WaitingForInput
            && plan_composer_submit_rule(screen.state, Some(kind)).terminal_write == ComposerKeyWrite::Write
            && field_shows_pasted(kind, &screen.field, &flight.text, true);
        if !ready {
            flight.seen = Some(output);
            flight.next_look = (now + LOOK_INTERVAL).min(flight.until);
            return true;
        }
        if now < flight.not_before {
            flight.next_look = flight.not_before.min(flight.until);
            return true;
        }
        if flight.terminal.output_wake.generation() != output {
            flight.next_look = (now + LOOK_INTERVAL).min(flight.until);
            return true;
        }

        // SYNC-231: commit `waiting -> sent` in stories.sqlite BEFORE writing Enter.
        let commit = actions.commit_note_sent(panel_id, now_ms);
        if commit == NoteCommit::Busy {
            flight.next_look = (now + LOOK_INTERVAL).min(flight.until);
            return true;
        }
        let entered = commit == NoteCommit::Committed
            && flight
                .terminal
                .write_input_if_untouched(flight.typed, SUBMIT_ENTER_BYTES)
                .is_some();
        self.in_flight.remove(panel_id);
        if entered {
            held.note_story_enter(panel_id, now);
        } else {
            // The text can stand in the field without its Enter. The person sends it from the agent.
            actions.mark_note_not_sent(panel_id, now_ms);
        }
        false
    }
}

fn wrap_bracketed_paste(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(BRACKETED_PASTE_START.len() + text.len() + BRACKETED_PASTE_END.len());
    bytes.extend_from_slice(BRACKETED_PASTE_START);
    bytes.extend_from_slice(text.as_bytes());
    bytes.extend_from_slice(BRACKETED_PASTE_END);
    bytes
}

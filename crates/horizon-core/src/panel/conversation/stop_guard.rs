//! Stop guard of the conversation composer: one record of the last Stop per
//! panel.
//!
//! Both real agent programs go idle 100 to 150 ms after the first interrupt.
//! A key that the person repeats by habit then reaches an idle program as a
//! different command, and a click on the place of the Stop control can land
//! on Send.
//!
//! The rule has no phases and reads no derived agent state after the Stop:
//!
//! 1. **Stop window:** when the composer writes an interrupt-like key while
//!    it shows the agent as working (the Stop control, `Esc`, or `Ctrl+C`),
//!    the guard records the time. For [`STOP_POST_COOLDOWN`] after that time,
//!    [`decide_interrupt`] swallows each further interrupt-like key on each
//!    path of the panel, in each view, for each agent kind. A swallowed key
//!    does not move the window. After the window, the next interrupt-like key
//!    is written again, also when the agent still works.
//! 2. **Cards:** `Esc` or `Ctrl+C` to an open permission card, question card,
//!    or agent overlay is a different command. The path
//!    ([`InterruptPath::CardOrOverlay`]) identifies it, and it is always
//!    written at once. The card of waiting questions is the exception: it
//!    takes no key, so the message field keeps the working or idle path.
//! 3. **Send in the window:** [`decide_submit`] refuses a pointer click on
//!    Send during the window, and refuses `Enter` when Stop restored the
//!    stopped prompt in the window. A text edit by the person lifts both.
//! 4. **Stuck working state:** [`StopGuard::effective_agent_state`] shows
//!    Send again when the screen still shows the same working status
//!    [`STOP_FALLBACK_RELEASE_AFTER`] after a Stop and the panel is quiet.
//!    Output after that time ends this until the next Stop
//!    ([`StopGuard::note_output`]).
//!    It is a pure function of the record of the last Stop. It changes the
//!    displayed state only and can never swallow a key.
//!
//! Nothing here must be advanced once per frame, so a view that does not
//! render cannot leave the guard in an old state.

mod interrupt_keys;

use std::time::{Duration, Instant};

use horizon_conversation::{ConversationDocument, QuestionCardForm};

use crate::agents::AgentStatus;

use super::composer::PanelAgentState;

pub use interrupt_keys::{
    OutgoingPanelAction, classify_interrupt_like_action, is_interrupt_like_terminal_bytes, stops_agent,
};

/// Stop window. Chosen from real Claude Code and Codex stop-burst recordings
/// where the agent returns to idle in 100-150 ms, the prompt restore arrives
/// at +136 ms, a trailing click lands on the switched Send button at +249 ms,
/// and trailing `Esc` presses arrive up to +595 ms after Stop.
pub const STOP_POST_COOLDOWN: Duration = Duration::from_millis(600);

/// How long after a Stop a quiet panel that still shows the same working
/// status is shown as [`PanelAgentState::WaitingForInput`] (Send) again.
pub const STOP_FALLBACK_RELEASE_AFTER: Duration = Duration::from_secs(2);

/// Path on which an interrupt-like key (`Esc` in any encoding, `Ctrl+C`, or
/// the Stop control) travels to a panel's PTY.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterruptPath {
    /// The composer (Stop control or keyboard) while it shows the agent as
    /// working. A write on this path is a Stop and starts the Stop window.
    ComposerWhileWorking,
    /// The composer keyboard while it shows the agent as idle, exited, or on
    /// the alternate screen.
    ComposerWhileIdle,
    /// The panel terminal keyboard handler (Terminal view, or Conversation
    /// view when the composer does not hold focus) with no card open.
    TerminalHandler,
    /// The composer or the terminal keyboard handler while a permission
    /// card, question card, or agent overlay is open.
    CardOrOverlay,
}

impl InterruptPath {
    /// Path of an interrupt-like composer action in `effective_state`.
    ///
    /// `status_active` tells whether the document shows an active work
    /// status. Only the card of waiting questions reads it: the agent can
    /// work behind that card, and then the key is a Stop.
    #[must_use]
    pub const fn for_composer(effective_state: PanelAgentState, status_active: bool) -> Self {
        match effective_state {
            PanelAgentState::Working => Self::ComposerWhileWorking,
            PanelAgentState::QuestionOpen(QuestionCardForm::Queued) => {
                if status_active {
                    Self::ComposerWhileWorking
                } else {
                    Self::ComposerWhileIdle
                }
            }
            PanelAgentState::PermissionOpen(_) | PanelAgentState::QuestionOpen(_) | PanelAgentState::OverlayOpen => {
                Self::CardOrOverlay
            }
            PanelAgentState::WaitingForInput
            | PanelAgentState::Starting
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => Self::ComposerWhileIdle,
        }
    }

    /// Path of interrupt-like bytes from the panel terminal keyboard handler.
    #[must_use]
    pub const fn for_terminal_handler(card_or_overlay_open: bool) -> Self {
        if card_or_overlay_open {
            Self::CardOrOverlay
        } else {
            Self::TerminalHandler
        }
    }
}

/// Text of the working status line that `doc` shows, if it shows one.
/// [`StopGuard::apply_interrupt`] and [`StopGuard::effective_agent_state`]
/// compare this text.
#[must_use]
pub fn active_status_text(doc: Option<&ConversationDocument>) -> Option<&str> {
    doc.and_then(|doc| doc.status.as_ref())
        .filter(|status| status.is_active_work())
        .map(|status| status.text.as_str())
}

/// How long an interrupt-like key stays out after the Enter of a clear command. The agent shows its hook later.
const CLEAR_HOLD: Duration = Duration::from_secs(1);

/// Whether an interrupt-like key must stay out because the agent clears its context (CONV-335). Claude Code waits for
/// its `SessionEnd` hook then. An Escape in that time does not stop the clear, and it puts the command back into the
/// input field, where it joins the next message.
///
/// `sent_at`: when the Enter of the last clear command went out.
#[must_use]
pub fn clear_holds_interrupt(doc: Option<&ConversationDocument>, sent_at: Option<Instant>, now: Instant) -> bool {
    sent_at.is_some_and(|at| now.saturating_duration_since(at) < CLEAR_HOLD)
        || active_status_text(doc).is_some_and(|text| text.contains("running SessionEnd hook"))
}

/// What to do with one interrupt-like key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterruptDecision {
    /// Write the key and record it as a Stop: the Stop window starts now.
    WriteAsStop,
    /// Write the key. The Stop window does not start or move.
    Write,
    /// Write zero bytes.
    Swallow,
}

/// Whether `now` is inside the Stop window that started at `last_stop_at`.
#[must_use]
pub fn in_stop_window(now: Instant, last_stop_at: Option<Instant>) -> bool {
    last_stop_at.is_some_and(|at| now.saturating_duration_since(at) < STOP_POST_COOLDOWN)
}

/// The one decision for every interrupt-like key of a panel.
///
/// The inputs are the time, the time of the last Stop, and the path. The key
/// class is not an input: [`classify_interrupt_like_action`] gives `Esc`,
/// `Ctrl+C`, and the Stop control the same path value.
#[must_use]
pub fn decide_interrupt(now: Instant, last_stop_at: Option<Instant>, path: InterruptPath) -> InterruptDecision {
    match (path, in_stop_window(now, last_stop_at)) {
        (InterruptPath::ComposerWhileWorking, false) => InterruptDecision::WriteAsStop,
        (InterruptPath::CardOrOverlay, true | false)
        | (InterruptPath::ComposerWhileIdle | InterruptPath::TerminalHandler, false) => InterruptDecision::Write,
        (
            InterruptPath::ComposerWhileWorking | InterruptPath::ComposerWhileIdle | InterruptPath::TerminalHandler,
            true,
        ) => InterruptDecision::Swallow,
    }
}

/// How the person asks the composer to send the draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitPath {
    /// A pointer click on the Send control.
    SendButtonClick,
    /// The `Enter` key in the composer.
    EnterKey,
}

/// Facts about the last Stop that [`decide_submit`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StopWindowFacts {
    /// The time is inside the Stop window.
    pub in_window: bool,
    /// Stop prompt recovery put the stopped prompt back into the composer
    /// inside the window.
    pub prompt_restored: bool,
    /// The person edited the composer text after the Stop.
    pub text_edited: bool,
}

/// Whether the composer accepts a send request on `path`.
#[must_use]
pub const fn decide_submit(facts: StopWindowFacts, path: SubmitPath) -> bool {
    match (path, facts.in_window, facts.text_edited) {
        (SubmitPath::SendButtonClick | SubmitPath::EnterKey, false, true | false)
        | (SubmitPath::SendButtonClick | SubmitPath::EnterKey, true, true) => true,
        (SubmitPath::SendButtonClick, true, false) => false,
        (SubmitPath::EnterKey, true, false) => !facts.prompt_restored,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StopRecord {
    at: Instant,
    status_text: Option<String>,
    prompt_restored: bool,
    text_edited: bool,
    /// The agent printed something [`STOP_FALLBACK_RELEASE_AFTER`] or later
    /// after this Stop, so it is not stuck.
    output_after_release: bool,
}

/// Per-panel record of the last Stop. All decisions are pure functions of
/// this record and the current time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StopGuard {
    last_stop: Option<StopRecord>,
}

impl StopGuard {
    /// Create a guard with no Stop recorded.
    #[must_use]
    pub const fn new() -> Self {
        Self { last_stop: None }
    }

    /// Time of the last Stop, if any.
    #[must_use]
    pub fn last_stop_at(&self) -> Option<Instant> {
        self.last_stop.as_ref().map(|stop| stop.at)
    }

    /// Decide one interrupt-like key on `path` without recording anything.
    /// The terminal keyboard handler uses this: its keys never start a window.
    #[must_use]
    pub fn decide_interrupt(&self, path: InterruptPath, now: Instant) -> InterruptDecision {
        decide_interrupt(now, self.last_stop_at(), path)
    }

    /// Decide one interrupt-like composer key on `path`, and record the Stop
    /// when the decision is [`InterruptDecision::WriteAsStop`].
    ///
    /// `active_status_text` is the working status line that the screen shows
    /// now, for [`Self::effective_agent_state`].
    pub fn apply_interrupt(
        &mut self,
        path: InterruptPath,
        active_status_text: Option<&str>,
        now: Instant,
    ) -> InterruptDecision {
        let decision = self.decide_interrupt(path, now);
        if decision == InterruptDecision::WriteAsStop {
            self.last_stop = Some(StopRecord {
                at: now,
                status_text: active_status_text.map(str::to_owned),
                prompt_restored: false,
                text_edited: false,
                output_after_release: false,
            });
        }
        decision
    }

    /// Record that the panel received terminal output at `now`. Output that
    /// comes [`STOP_FALLBACK_RELEASE_AFTER`] or later after the last Stop
    /// shows that the agent did not stay stuck. The status text cannot show
    /// that: its clock has the same value again in a later turn.
    pub fn note_output(&mut self, now: Instant) {
        if let Some(stop) = self.last_stop.as_mut()
            && now.saturating_duration_since(stop.at) >= STOP_FALLBACK_RELEASE_AFTER
        {
            stop.output_after_release = true;
        }
    }

    /// Record that Stop prompt recovery restored the stopped prompt into the
    /// composer at `now`. Inside the Stop window, `Enter` then waits for the
    /// end of the window or for a text edit.
    pub fn note_prompt_restored(&mut self, now: Instant) {
        if let Some(stop) = self.last_stop.as_mut()
            && in_stop_window(now, Some(stop.at))
        {
            stop.prompt_restored = true;
        }
    }

    /// Record that the person edited the composer text. Send and `Enter` are
    /// accepted again at once. Interrupt-like keys stay swallowed until the
    /// Stop window ends.
    pub fn note_user_text_edit(&mut self) {
        if let Some(stop) = self.last_stop.as_mut() {
            stop.text_edited = true;
        }
    }

    fn window_facts(&self, now: Instant) -> StopWindowFacts {
        self.last_stop.as_ref().map_or(
            StopWindowFacts {
                in_window: false,
                prompt_restored: false,
                text_edited: false,
            },
            |stop| StopWindowFacts {
                in_window: in_stop_window(now, Some(stop.at)),
                prompt_restored: stop.prompt_restored,
                text_edited: stop.text_edited,
            },
        )
    }

    /// Whether the Send button is painted disabled and ignores pointer clicks
    /// at `now`.
    #[must_use]
    pub fn is_send_button_disabled(&self, now: Instant) -> bool {
        !decide_submit(self.window_facts(now), SubmitPath::SendButtonClick)
    }

    /// Whether `Enter` does not submit at `now` because Stop restored the
    /// stopped prompt inside the Stop window.
    #[must_use]
    pub fn is_enter_submit_blocked(&self, now: Instant) -> bool {
        !decide_submit(self.window_facts(now), SubmitPath::EnterKey)
    }

    /// State that the composer shows and plans writes with.
    ///
    /// Returns `raw_state`, with one exception: `raw_state` is
    /// [`PanelAgentState::Working`], the last Stop is at least
    /// [`STOP_FALLBACK_RELEASE_AFTER`] old, the panel is quiet
    /// ([`AgentStatus::Idle`]) with no output since that time
    /// ([`Self::note_output`]), and the screen shows the same working status
    /// text as at that Stop. Then the Stop did not change the screen, the
    /// working state is taken as wrong, and the result is
    /// [`PanelAgentState::WaitingForInput`] so the person can send. New
    /// output, a changed status text, or a later Stop ends the exception.
    #[must_use]
    pub fn effective_agent_state(
        &self,
        raw_state: PanelAgentState,
        panel_status: AgentStatus,
        active_status_text: Option<&str>,
        now: Instant,
    ) -> PanelAgentState {
        let stuck_after_stop = self.last_stop.as_ref().is_some_and(|stop| {
            now.saturating_duration_since(stop.at) >= STOP_FALLBACK_RELEASE_AFTER
                && !stop.output_after_release
                && stop.status_text.as_deref() == active_status_text
        });
        if raw_state == PanelAgentState::Working && panel_status == AgentStatus::Idle && stuck_after_stop {
            PanelAgentState::WaitingForInput
        } else {
            raw_state
        }
    }

    /// Next time after `now` at which a decision of this guard can change
    /// with no new input: the end of the Stop window, then the stuck-state
    /// check.
    #[must_use]
    pub fn next_wake(&self, now: Instant) -> Option<Instant> {
        let at = self.last_stop_at()?;
        [at + STOP_POST_COOLDOWN, at + STOP_FALLBACK_RELEASE_AFTER]
            .into_iter()
            .find(|deadline| *deadline > now)
    }

    /// Forget the last Stop (for example when the panel restarts).
    pub fn reset(&mut self) {
        self.last_stop = None;
    }
}

#[cfg(test)]
mod tests;

//! Checked multi-step terminal write state machine for the conversation
//! composer.
//!
//! Every multi-step composer write (plain prompt paste then Enter; free-text
//! question digit + paste then Enter; multi-select Space/digit then Submit) is
//! represented as an explicit sequence of [`CheckedWriteStep`]s. Each step
//! names the exact [`ExpectedPanelStates`] that must hold in the live terminal
//! when that step fires.
//!
//! When a delayed step fires and the live state matches `expected_states`, the
//! step writes its bytes and advances the sequence. When the live state does
//! not match, the remaining steps are dropped with a visible [`ComposerError`]
//! and any snapshotted [`ComposerDraft`] is returned so typed text and
//! attachments are never lost silently.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use horizon_conversation::{
    AgentKind, ComposerDraft, ComposerError, DelayedWrite, QuestionCardForm, QuestionFocus, SUBMIT_ENTER_BYTES,
    TerminalWritePlan,
};

use crate::panel::PanelId;

use super::composer::PanelAgentState;

/// Explicit set of [`PanelAgentState`]s expected to hold before a checked
/// write step fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExpectedPanelStates {
    /// Plain prompt submission: the agent is still idle and waiting for input
    /// (including while pasted text sits in the agent's input box).
    WaitingForInput,
    /// A message to an agent that also takes one while it works. The turn can
    /// start or end between the paste and the Enter; a prompt, a menu or an
    /// exit still withholds the Enter.
    WaitingOrWorking,
    /// Free-text answer to a parsed question card: accepts either the original
    /// parsed card form (before the terminal echoes the edit) or the named
    /// transitional [`QuestionCardForm::Fallback`] form produced by the Claude
    /// reader once the typed text replaces the `"Type something."` row while
    /// the card footer and cursor remain visible.
    ///
    /// Keeping the reader's strict parser unchanged avoids misclassifying
    /// genuine choice-only cards without `"Type something."` as free-text
    /// cards; `Fallback` is accepted only for the follow-up step of a
    /// free-text submit that was already validated against `initial_form`.
    FreeTextQuestionEdit { initial_form: QuestionCardForm },
    /// The same multi-select question as `form`, with the terminal cursor on a
    /// `row` where Enter submits and does not tick an option. The step waits a
    /// short time for the terminal to show that row.
    MultiSelectRow { form: QuestionCardForm, row: QuestionFocus },
    /// Exact single state match.
    Exact(PanelAgentState),
}

impl ExpectedPanelStates {
    /// Whether `current` is one of the expected states for this step.
    #[must_use]
    pub fn matches(self, current: PanelAgentState) -> bool {
        match self {
            Self::WaitingForInput => matches!(current, PanelAgentState::WaitingForInput),
            Self::WaitingOrWorking => {
                matches!(current, PanelAgentState::WaitingForInput | PanelAgentState::Working)
            }
            Self::FreeTextQuestionEdit { initial_form } => match current {
                PanelAgentState::QuestionOpen(form) => {
                    form == initial_form || form == QuestionCardForm::Fallback || is_own_answer_of(initial_form, form)
                }
                PanelAgentState::PermissionOpen(_)
                | PanelAgentState::OverlayOpen
                | PanelAgentState::WaitingForInput
                | PanelAgentState::Working
                | PanelAgentState::Starting
                | PanelAgentState::Exited
                | PanelAgentState::AlternateScreen => false,
            },
            Self::MultiSelectRow { form, row } => {
                matches!(current, PanelAgentState::QuestionOpen(now) if form.is_same_multi_select(now) && now.focus() == row)
            }
            Self::Exact(expected) => current == expected,
        }
    }

    /// Whether the expected state can still come: the question is open, but the
    /// terminal does not show the cursor on the wanted row yet.
    #[must_use]
    pub fn can_follow(self, current: PanelAgentState) -> bool {
        matches!(
            (self, current),
            (Self::MultiSelectRow { form, .. }, PanelAgentState::QuestionOpen(now)) if form.is_same_multi_select(now)
        )
    }

    /// Expectation for the delayed Enter of a message to an agent of `kind`.
    #[must_use]
    pub const fn for_message_enter(initial_state: PanelAgentState, kind: AgentKind) -> Self {
        match initial_state {
            PanelAgentState::WaitingForInput | PanelAgentState::Working if kind.accepts_message_while_working() => {
                Self::WaitingOrWorking
            }
            _ => Self::for_submit_enter(initial_state),
        }
    }

    /// Derive the fire-time expectation for the delayed Enter of a submit
    /// initiated in `initial_state`.
    #[must_use]
    pub const fn for_submit_enter(initial_state: PanelAgentState) -> Self {
        match initial_state {
            PanelAgentState::WaitingForInput => Self::WaitingForInput,
            // For Queued, this Enter submits an ordinary message and must
            // never land in the form that opens after Shift+Left.
            PanelAgentState::QuestionOpen(QuestionCardForm::Queued)
            | PanelAgentState::PermissionOpen(_)
            | PanelAgentState::OverlayOpen
            | PanelAgentState::Working
            | PanelAgentState::Starting
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => Self::Exact(initial_state),
            PanelAgentState::QuestionOpen(form) => Self::FreeTextQuestionEdit { initial_form: form },
        }
    }
}

/// Whether `now` is `initial` after the person's own answer was typed in it.
fn is_own_answer_of(initial: QuestionCardForm, now: QuestionCardForm) -> bool {
    initial.is_same_multi_select(now) && (now.focus() == QuestionFocus::OwnAnswer || initial.gained_own_answer(now))
}

/// Interval between two looks at the terminal while a step waits for its row.
const ROW_CHECK_INTERVAL: Duration = Duration::from_millis(50);

/// Time that a step waits for its row before the sequence stops. It covers a
/// slow link to a home; a person sees the question open in the meantime.
const ROW_WAIT_LIMIT: Duration = Duration::from_secs(3);

/// One checked step in a multi-step terminal write sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedWriteStep {
    /// Delay after the previous step completes (`Duration::ZERO` for immediate).
    pub delay: Duration,
    /// Exact bytes to write to the panel PTY when this step fires.
    pub bytes: Vec<u8>,
    /// Terminal states that must hold when this step fires.
    pub expected_states: ExpectedPanelStates,
}

/// Ordered sequence of checked write steps plus an optional [`ComposerDraft`]
/// snapshot to restore if any step is aborted before completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedWriteSequence {
    steps: VecDeque<CheckedWriteStep>,
    restore_draft: Option<ComposerDraft>,
}

impl CheckedWriteSequence {
    /// Build a checked sequence from explicit steps and an optional draft
    /// snapshot to restore on abort.
    #[must_use]
    pub fn from_steps(steps: Vec<CheckedWriteStep>, restore_draft: Option<ComposerDraft>) -> Self {
        Self {
            steps: VecDeque::from(steps),
            restore_draft,
        }
    }

    /// Build a checked sequence for the delayed follow-up step(s) of a submit
    /// whose initial bytes have already been written in `initial_state`.
    #[must_use]
    pub fn from_delayed_submit(
        initial_state: PanelAgentState,
        write: DelayedWrite,
        restore_draft: Option<ComposerDraft>,
    ) -> Self {
        let mut steps = VecDeque::new();
        if !write.bytes.is_empty() {
            steps.push_back(CheckedWriteStep {
                delay: write.delay,
                bytes: write.bytes,
                expected_states: ExpectedPanelStates::for_submit_enter(initial_state),
            });
        }
        Self { steps, restore_draft }
    }

    /// Build a full checked sequence (initial write + optional delayed Enter)
    /// from a [`TerminalWritePlan`] planned in `initial_state`.
    #[must_use]
    pub fn from_submit_plan(
        initial_state: PanelAgentState,
        plan: TerminalWritePlan,
        restore_draft: Option<ComposerDraft>,
    ) -> Self {
        let mut steps = VecDeque::with_capacity(2);
        if !plan.initial.is_empty() {
            steps.push_back(CheckedWriteStep {
                delay: Duration::ZERO,
                bytes: plan.initial,
                expected_states: ExpectedPanelStates::Exact(initial_state),
            });
        }
        if let Some(follow_up) = plan.follow_up
            && !follow_up.bytes.is_empty()
        {
            steps.push_back(CheckedWriteStep {
                delay: follow_up.delay,
                bytes: follow_up.bytes,
                expected_states: ExpectedPanelStates::for_submit_enter(initial_state),
            });
        }
        Self { steps, restore_draft }
    }

    /// Whether no steps remain in this sequence.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Delay of the next pending step, if any.
    #[must_use]
    pub fn next_delay(&self) -> Option<Duration> {
        self.steps.front().map(|step| step.delay)
    }

    /// Whether the next step must look again later instead of a write or a stop.
    fn waits_in(&self, current_state: PanelAgentState) -> bool {
        self.steps.front().is_some_and(|step| {
            !step.expected_states.matches(current_state) && step.expected_states.can_follow(current_state)
        })
    }

    /// Validate and advance the next step against `current_state`.
    ///
    /// Returns `None` if the sequence has no remaining steps.
    pub fn advance(&mut self, current_state: PanelAgentState) -> Option<StepAdvanceOutcome> {
        let step = self.steps.pop_front()?;
        match validate_step(step.expected_states, current_state, step.bytes) {
            DelayedWriteDecision::Write(bytes) => {
                let next_delay = self.steps.front().map(|next| next.delay);
                let restore_draft = if next_delay.is_none() {
                    self.restore_draft.take()
                } else {
                    None
                };
                Some(StepAdvanceOutcome::Write {
                    bytes,
                    next_delay,
                    restore_draft,
                })
            }
            DelayedWriteDecision::Dropped { reason } => {
                self.steps.clear();
                let restore_draft = self.restore_draft.take();
                Some(StepAdvanceOutcome::Aborted { reason, restore_draft })
            }
        }
    }
}

/// Result of validating one step against the panel's current [`PanelAgentState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DelayedWriteDecision {
    /// The state permits the write; send `bytes` to the PTY.
    Write(Vec<u8>),
    /// The terminal state did not match the expected states; drop the bytes
    /// and display `reason` to the person.
    Dropped { reason: ComposerError },
}

/// Outcome of advancing one due step in a [`CheckedWriteSequence`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepAdvanceOutcome {
    /// Write `bytes` to the PTY. `next_delay` is `Some(d)` when another step
    /// remains in the sequence, or `None` when the sequence is complete.
    Write {
        bytes: Vec<u8>,
        next_delay: Option<Duration>,
        /// The last step releases its draft to the caller. Restore it only if
        /// dispatch refuses the step before writing it. Never replay a key.
        restore_draft: Option<ComposerDraft>,
    },
    /// The live terminal state did not match the step's expected states.
    /// Remaining steps were dropped; display `reason` and restore
    /// `restore_draft` (if present) so typed text is never lost silently.
    Aborted {
        reason: ComposerError,
        restore_draft: Option<ComposerDraft>,
    },
}

/// Validate a checked write step against `current_state`.
#[must_use]
pub fn validate_step(
    expected: ExpectedPanelStates,
    current_state: PanelAgentState,
    bytes: Vec<u8>,
) -> DelayedWriteDecision {
    if expected.matches(current_state) {
        return DelayedWriteDecision::Write(bytes);
    }
    let reason = match current_state {
        PanelAgentState::Starting => ComposerError::AgentStarting,
        PanelAgentState::Exited => ComposerError::AgentExited,
        PanelAgentState::Working => ComposerError::AgentBusy,
        PanelAgentState::AlternateScreen => ComposerError::AlternateScreenActive,
        PanelAgentState::PermissionOpen(_)
        | PanelAgentState::OverlayOpen
        | PanelAgentState::QuestionOpen(_)
        | PanelAgentState::WaitingForInput => ComposerError::SubmitStateChanged,
    };
    DelayedWriteDecision::Dropped { reason }
}

/// Re-validate a delayed submit write (such as the trailing `\r`) at fire time
/// using [`ExpectedPanelStates::for_submit_enter`].
#[must_use]
pub fn validate_delayed_submit_write(
    expected_state: PanelAgentState,
    current_state: PanelAgentState,
    bytes: Vec<u8>,
) -> DelayedWriteDecision {
    validate_step(
        ExpectedPanelStates::for_submit_enter(expected_state),
        current_state,
        bytes,
    )
}

/// One due delayed write returned by [`DelayedTerminalWrites::poll_due`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DueDelayedWrite {
    /// Target panel for the write.
    pub panel_id: PanelId,
    /// Expected terminal states that must hold when this step fires.
    pub expected_states: ExpectedPanelStates,
    /// Raw bytes to write if validation succeeds.
    pub bytes: Vec<u8>,
    /// Draft snapshot to restore if validation fails.
    pub restore_draft: Option<ComposerDraft>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingSequence {
    panel_id: PanelId,
    next_due_at: Instant,
    /// Last moment to wait for the row of the step that is due.
    wait_until: Instant,
    sequence: CheckedWriteSequence,
}

/// Non-blocking, cancellable queue of checked multi-step terminal writes (such
/// as the trailing Enter after `PROMPT_SUBMIT_ENTER_DELAY`).
///
/// Uses an injected [`Instant`] clock so tests verify exact byte order,
/// timing, transitional-state re-validation, draft restoration, and
/// cancellation on panel close without sleeping.
#[derive(Clone, Debug, Default)]
pub struct DelayedTerminalWrites {
    entries: Vec<PendingSequence>,
}

impl DelayedTerminalWrites {
    /// Create an empty delayed-write queue.
    #[must_use]
    pub const fn new() -> Self {
        Self { entries: Vec::new() }
    }

    /// Whether there are no pending delayed writes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// A card action must not open a form between a paste and its Enter.
    #[must_use]
    pub fn has_pending_for_panel(&self, panel_id: PanelId) -> bool {
        self.entries.iter().any(|entry| entry.panel_id == panel_id)
    }

    /// The original message while its trailing Enter is outstanding. Do not
    /// present a reply to a question as an ordinary outgoing message.
    #[must_use]
    pub fn sending_draft(&self, panel_id: PanelId) -> Option<&ComposerDraft> {
        let entry = self.entries.iter().find(|entry| entry.panel_id == panel_id)?;
        let step = entry.sequence.steps.front()?;
        if !matches!(
            step.expected_states,
            ExpectedPanelStates::WaitingForInput
                | ExpectedPanelStates::WaitingOrWorking
                | ExpectedPanelStates::Exact(PanelAgentState::QuestionOpen(QuestionCardForm::Queued))
        ) || step.bytes != SUBMIT_ENTER_BYTES
        {
            return None;
        }
        entry.sequence.restore_draft.as_ref()
    }

    /// Schedule a checked multi-step `sequence` for `panel_id` starting at `now`.
    pub fn schedule_sequence(&mut self, panel_id: PanelId, now: Instant, sequence: CheckedWriteSequence) {
        let Some(delay) = sequence.next_delay() else {
            return;
        };
        self.entries.push(PendingSequence {
            panel_id,
            next_due_at: now + delay,
            wait_until: now + delay + ROW_WAIT_LIMIT,
            sequence,
        });
    }

    /// Schedule a delayed submit `write` for `panel_id` relative to `now`,
    /// recording `expected_state` and an optional `restore_draft` snapshot.
    pub fn schedule_submit_with_draft(
        &mut self,
        panel_id: PanelId,
        expected_state: PanelAgentState,
        now: Instant,
        write: DelayedWrite,
        restore_draft: Option<ComposerDraft>,
    ) {
        let sequence = CheckedWriteSequence::from_delayed_submit(expected_state, write, restore_draft);
        self.schedule_sequence(panel_id, now, sequence);
    }

    /// Schedule the checked `steps` that follow the first write of an action,
    /// with the draft to give back when a step is withheld.
    pub fn schedule_steps(
        &mut self,
        panel_id: PanelId,
        now: Instant,
        steps: Vec<CheckedWriteStep>,
        restore_draft: Option<ComposerDraft>,
    ) {
        self.schedule_sequence(panel_id, now, CheckedWriteSequence::from_steps(steps, restore_draft));
    }

    /// Schedule `write` for `panel_id` relative to `now`, recording the
    /// `expected_state` whose follow-up expectations must hold when it fires.
    pub fn schedule(&mut self, panel_id: PanelId, expected_state: PanelAgentState, now: Instant, write: DelayedWrite) {
        self.schedule_submit_with_draft(panel_id, expected_state, now, write, None);
    }

    /// Cancel all pending delayed writes belonging to `panel_id` (for example
    /// when the panel closes or restarts).
    pub fn cancel_panel(&mut self, panel_id: PanelId) {
        self.entries.retain(|entry| entry.panel_id != panel_id);
    }

    /// Advance every due step whose deadline is at or before `now`, validating
    /// each step against the live [`PanelAgentState`] returned by
    /// `state_for_panel`.
    ///
    /// If a sequence has further steps after a successful write, the remaining
    /// steps are re-scheduled relative to `now`. If a step fails validation,
    /// its remaining steps are dropped and [`StepAdvanceOutcome::Aborted`]
    /// carries the visible reason and draft snapshot to restore.
    pub fn advance_due(
        &mut self,
        now: Instant,
        state_for_panel: impl FnMut(PanelId) -> Option<PanelAgentState>,
    ) -> Vec<(PanelId, StepAdvanceOutcome)> {
        self.advance_due_guarded(now, state_for_panel, |_, _| true)
    }

    /// The live state can still have the same form after its contents
    /// change. Let the caller reject a stale target before a write.
    pub fn advance_due_guarded(
        &mut self,
        now: Instant,
        mut state_for_panel: impl FnMut(PanelId) -> Option<PanelAgentState>,
        mut is_current: impl FnMut(PanelId, PanelAgentState) -> bool,
    ) -> Vec<(PanelId, StepAdvanceOutcome)> {
        if self.entries.is_empty() {
            return Vec::new();
        }
        let mut outcomes = Vec::new();
        let mut remaining = Vec::with_capacity(self.entries.len());
        for mut entry in self.entries.drain(..) {
            if now < entry.next_due_at {
                remaining.push(entry);
                continue;
            }
            let panel_id = entry.panel_id;
            let Some(current_state) = state_for_panel(panel_id) else {
                continue;
            };
            if !is_current(panel_id, current_state) {
                outcomes.push((
                    panel_id,
                    StepAdvanceOutcome::Aborted {
                        reason: ComposerError::SubmitStateChanged,
                        restore_draft: entry.sequence.restore_draft,
                    },
                ));
                continue;
            }
            if now < entry.wait_until && entry.sequence.waits_in(current_state) {
                entry.next_due_at = now + ROW_CHECK_INTERVAL;
                remaining.push(entry);
                continue;
            }
            if let Some(outcome) = entry.sequence.advance(current_state) {
                if let StepAdvanceOutcome::Write {
                    next_delay: Some(delay),
                    ..
                } = &outcome
                {
                    entry.next_due_at = now + *delay;
                    entry.wait_until = entry.next_due_at + ROW_WAIT_LIMIT;
                    remaining.push(entry);
                }
                outcomes.push((panel_id, outcome));
            }
        }
        self.entries = remaining;
        outcomes
    }

    /// Drain and return the next due step of every entry whose deadline is at
    /// or before `now`, preserving insertion order.
    pub fn poll_due(&mut self, now: Instant) -> Vec<DueDelayedWrite> {
        if self.entries.is_empty() {
            return Vec::new();
        }
        let mut due = Vec::new();
        let mut remaining = Vec::with_capacity(self.entries.len());
        for mut entry in self.entries.drain(..) {
            if now >= entry.next_due_at
                && let Some(step) = entry.sequence.steps.pop_front()
            {
                let restore_draft = if entry.sequence.steps.is_empty() {
                    entry.sequence.restore_draft.take()
                } else {
                    entry.sequence.restore_draft.clone()
                };
                due.push(DueDelayedWrite {
                    panel_id: entry.panel_id,
                    expected_states: step.expected_states,
                    bytes: step.bytes,
                    restore_draft,
                });
                if let Some(next_delay) = entry.sequence.next_delay() {
                    entry.next_due_at = now + next_delay;
                    remaining.push(entry);
                }
            } else if now < entry.next_due_at {
                remaining.push(entry);
            }
        }
        self.entries = remaining;
        due
    }

    /// Remaining duration until the earliest pending write is due, or `None`
    /// when the queue is empty (so an idle window requests no repaint).
    #[must_use]
    pub fn next_due_delay(&self, now: Instant) -> Option<Duration> {
        self.entries
            .iter()
            .map(|entry| entry.next_due_at)
            .min()
            .map(|earliest| earliest.saturating_duration_since(now))
    }
}

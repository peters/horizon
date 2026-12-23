//! Shared Stop restored-prompt recovery and non-empty input-field send guard
//! for both the desktop conversation composer and the away-device sync input
//! path.
//!
//! When an agent (such as Claude Code) is interrupted before it emits any
//! reply, it restores the interrupted prompt back into its own terminal input
//! field. Both desktop and away-device surfaces drive [`StopPromptRecovery`]
//! and [`check_input_field_for_composer_send`] from the reader's live
//! [`AgentInputField`] observation so the two paths cannot drift:
//!
//! - If the field holds the exact prompt that the composer last sent
//!   (normalized for agent line-wrapping), return it to the composer and clear
//!   the agent's field in bounded screen-confirmed `Ctrl-U` rounds until the
//!   reader observes [`AgentInputField::Empty`].
//! - If the field holds foreign text (typed by the person in Terminal view),
//!   never clear it; refuse composer sends with
//!   [`ComposerError::TerminalInputNotEmpty`] until the field is empty.

use std::time::{Duration, Instant};

use horizon_conversation::{AgentInputField, ComposerDraft, ComposerError, ComposerLimits, QuestionCardForm};

use super::composer::PanelAgentState;

/// How long after Stop Horizon watches the agent's input field for a restored
/// prompt. Measured restoration happens in ~50 ms; 1 s covers loaded systems
/// without leaving a stale watch open indefinitely.
pub const STOP_RESTORE_OBSERVE_WINDOW: Duration = Duration::from_millis(1_000);

/// Minimum interval between `Ctrl-U` clear rounds while waiting for the
/// terminal screen to confirm that the agent's input field is empty.
pub const STOP_CLEAR_OBSERVE_STEP: Duration = Duration::from_millis(80);

/// Control byte (`Ctrl-U`, `0x15`) that deletes to the start of the line in
/// Claude Code's input editor (and removes a line break on an empty line).
pub const STOP_CLEAR_BYTE: u8 = 0x15;

/// Maximum `Ctrl-U` presses written in one clear round.
pub const MAX_CLEAR_PRESSES_PER_ROUND: usize = 16;

/// Maximum screen-confirmed clear rounds for a single restored prompt before
/// stopping and letting the general non-empty input-field guard protect sends.
pub const MAX_CLEAR_ROUNDS: usize = 8;

/// Messages of one turn that Stop recovery remembers.
const MAX_QUEUED_PROMPTS: usize = 16;

/// Validate whether a composer free-text submission is permitted given the
/// panel's live `state`, the reader's observed `input_field`, and whether a
/// Stop restored-prompt clear is currently running.
///
/// Called by both the desktop composer planner and the away-device sync input
/// guard so neither surface can concatenate onto foreign text in the agent's
/// own input field.
///
/// # Errors
///
/// Returns [`ComposerError::StopClearInProgress`] while a restored prompt is
/// being cleared, or [`ComposerError::TerminalInputNotEmpty`] when the agent
/// waits for input or works and its terminal input field already contains text.
pub const fn check_input_field_for_composer_send(
    state: PanelAgentState,
    input_field: &AgentInputField,
    clearing_stopped_prompt: bool,
) -> Result<(), ComposerError> {
    if !matches!(
        state,
        PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::QuestionOpen(QuestionCardForm::Queued)
    ) {
        return Ok(());
    }
    if clearing_stopped_prompt {
        return Err(ComposerError::StopClearInProgress);
    }
    if input_field.is_non_empty() {
        return Err(ComposerError::TerminalInputNotEmpty);
    }
    Ok(())
}

/// Whether sending Stop / interrupt while the panel is in `state` may arm
/// restored-prompt recovery.
///
/// While a question card, permission prompt, or agent overlay is open, Esc
/// cancels that interactive dialog rather than interrupting an in-flight
/// prompt, so recovery must not start.
#[must_use]
pub const fn stop_recovery_allowed_in_state(state: PanelAgentState) -> bool {
    match state {
        PanelAgentState::Working | PanelAgentState::WaitingForInput => true,
        PanelAgentState::QuestionOpen(_)
        | PanelAgentState::PermissionOpen(_)
        | PanelAgentState::OverlayOpen
        | PanelAgentState::Starting
        | PanelAgentState::Exited
        | PanelAgentState::AlternateScreen => false,
    }
}

/// Number of `Ctrl-U` presses to write in one clear round for an input field
/// currently occupying `line_count` visual rows (~2 presses per line, capped
/// by [`MAX_CLEAR_PRESSES_PER_ROUND`]).
#[must_use]
pub const fn clear_presses_for_lines(line_count: usize) -> usize {
    let rows = if line_count == 0 { 1 } else { line_count };
    let presses = rows.saturating_mul(2);
    if presses > MAX_CLEAR_PRESSES_PER_ROUND {
        MAX_CLEAR_PRESSES_PER_ROUND
    } else {
        presses
    }
}

/// Build one bounded batch of `Ctrl-U` bytes for `line_count` visual rows.
#[must_use]
pub fn clear_bytes_for_lines(line_count: usize) -> Vec<u8> {
    vec![STOP_CLEAR_BYTE; clear_presses_for_lines(line_count)]
}

/// Return `true` when `observed` (extracted from the agent's input box) is
/// equal to `sent` after normalizing for agent line-wrapping (both word-wrap
/// and mid-word soft-wrap) and non-breaking spaces.
#[must_use]
pub fn field_text_matches_sent(sent: &str, observed: &str) -> bool {
    match_sent_remainder(sent, observed)
        .as_deref()
        .is_some_and(str::is_empty)
}

/// Return `true` when `observed` is a prefix of `sent` (after normalizing for
/// agent line-wrapping). Used only during active clearing after a full match
/// has already been proved so partial `Ctrl-U` deletion continues safely while
/// any foreign text immediately halts clearing.
#[must_use]
pub fn field_text_is_sent_prefix(sent: &str, observed: &str) -> bool {
    match_sent_remainder(sent, observed).is_some()
}

fn match_sent_remainder(sent: &str, observed: &str) -> Option<String> {
    let sent_norm = collapse_whitespace(sent);
    if sent_norm.is_empty() {
        return None;
    }
    let obs_lines: Vec<String> = observed
        .replace('\r', "\n")
        .split('\n')
        .map(collapse_whitespace)
        .filter(|line| !line.is_empty())
        .collect();
    if obs_lines.is_empty() {
        return None;
    }
    let mut rest = sent_norm.as_str();
    for line in &obs_lines {
        let after = rest.strip_prefix(line.as_str())?;
        rest = after.strip_prefix(' ').unwrap_or(after);
    }
    Some(rest.to_owned())
}

fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() || ch == '\u{00A0}' {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    out
}

/// Outcome of one observation step in [`StopPromptRecovery::observe`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopRecoveryStep {
    /// No write or UI action needed on this observation.
    Noop,
    /// The agent restored the exact prompt that the composer last sent.
    /// Move `restored_text` / `restored_draft` back to the composer (without
    /// merging onto an existing draft) and write `clear_bytes` to clear the
    /// agent's field.
    RestoreAndClear {
        restored_text: String,
        restored_draft: Option<ComposerDraft>,
        clear_bytes: Vec<u8>,
    },
    /// The agent's field still holds a remaining prefix of the restored prompt
    /// after the previous clear round; write another bounded `clear_bytes`
    /// batch.
    ClearMore { clear_bytes: Vec<u8> },
    /// The screen confirmed that the agent's input field is now empty.
    Completed,
    /// The agent's input field holds foreign text that does not match what the
    /// composer last sent; never clear it.
    StoppedForeignText,
    /// The observation window or bounded clear-round limit elapsed.
    Expired,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum StopRecoveryPhase {
    #[default]
    Idle,
    Observing {
        started_at: Instant,
    },
    Clearing {
        next_check_at: Instant,
        attempts: usize,
    },
}

/// Per-panel state machine for recovering and clearing a prompt restored into
/// the agent's own input field after Stop.
#[derive(Clone, Debug, Default)]
pub struct StopPromptRecovery {
    /// Messages of the current turn, oldest first: the one that started it and
    /// those that the agent took while it worked.
    sent: Vec<SentPrompt>,
    phase: StopRecoveryPhase,
}

#[derive(Clone, Debug)]
struct SentPrompt {
    text: String,
    draft: Option<ComposerDraft>,
}

/// Join the drafts of several messages, or `None` when one has no draft or the
/// result is over a composer limit.
fn join_drafts(prompts: &[SentPrompt]) -> Option<ComposerDraft> {
    let mut joined = ComposerDraft::new();
    let mut text = String::new();
    for (index, prompt) in prompts.iter().enumerate() {
        let draft = prompt.draft.as_ref()?;
        if index > 0 {
            text.push('\n');
        }
        text.push_str(&draft.text);
        joined.attachments.extend(draft.attachments.iter().cloned());
    }
    if joined.attachments.len() > ComposerLimits::MAX_ATTACHMENTS {
        return None;
    }
    joined.set_text(text).ok()?;
    Some(joined)
}

impl StopPromptRecovery {
    /// Create an idle recovery tracker.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            sent: Vec::new(),
            phase: StopRecoveryPhase::Idle,
        }
    }

    /// Record the sanitized text (and optional desktop draft snapshot) of a
    /// composer prompt submission.
    pub fn note_composer_submit(&mut self, sent_text: String, draft: Option<ComposerDraft>) {
        if sent_text.trim().is_empty() {
            return;
        }
        self.sent.clear();
        self.note_queued_submit(sent_text, draft);
    }

    /// Record a message that the agent takes while it works. A Stop can put all
    /// of the turn's waiting messages back into the agent's field, one per line.
    pub fn note_queued_submit(&mut self, sent_text: String, draft: Option<ComposerDraft>) {
        if sent_text.trim().is_empty() {
            return;
        }
        if self.sent.len() >= MAX_QUEUED_PROMPTS {
            self.sent.remove(0);
        }
        self.sent.push(SentPrompt { text: sent_text, draft });
        self.phase = StopRecoveryPhase::Idle;
    }

    /// The newest sent messages that together fill the agent's field with
    /// `observed`, joined to one prompt. The composer gets one draft back, so
    /// several messages match only when their joined draft fits its limits.
    fn restored_prompt(&self, observed: &str) -> Option<SentPrompt> {
        (0..self.sent.len()).rev().find_map(|start| {
            let prompts = &self.sent[start..];
            if let [only] = prompts {
                return field_text_matches_sent(&only.text, observed).then(|| only.clone());
            }
            let texts: Vec<&str> = prompts.iter().map(|prompt| prompt.text.as_str()).collect();
            let text = texts.join("\n");
            if !field_text_matches_sent(&text, observed) {
                return None;
            }
            let draft = Some(join_drafts(prompts)?);
            Some(SentPrompt { text, draft })
        })
    }

    /// Record that Stop / interrupt was sent to the agent at `now`, arming the
    /// bounded screen-observation window if a composer prompt was previously
    /// sent.
    pub fn note_interrupt(&mut self, now: Instant) {
        if !self.sent.is_empty() {
            self.phase = StopRecoveryPhase::Observing { started_at: now };
        }
    }

    /// Record that Stop / interrupt was sent to the agent in `state` at `now`,
    /// arming the bounded screen-observation window only when `state` permits
    /// restored-prompt recovery and a composer prompt was previously sent.
    pub fn note_interrupt_in_state(&mut self, state: PanelAgentState, now: Instant) {
        if stop_recovery_allowed_in_state(state) {
            self.note_interrupt(now);
        }
    }

    /// Cancel any active observation or clearing pass (for example on panel
    /// close or restart).
    pub fn cancel(&mut self) {
        self.phase = StopRecoveryPhase::Idle;
    }

    /// Whether a screen-confirmed clear pass is currently writing `Ctrl-U`
    /// rounds to empty a restored prompt.
    #[must_use]
    pub const fn is_clearing(&self) -> bool {
        matches!(self.phase, StopRecoveryPhase::Clearing { .. })
    }

    /// Whether this tracker is currently observing or clearing after a Stop.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        !matches!(self.phase, StopRecoveryPhase::Idle)
    }

    /// Next instant at which the host should wake to check expiry or issue the
    /// next clear round, or `None` when idle.
    #[must_use]
    pub fn next_wake(&self) -> Option<Instant> {
        match self.phase {
            StopRecoveryPhase::Idle => None,
            StopRecoveryPhase::Observing { started_at } => Some(started_at + STOP_RESTORE_OBSERVE_WINDOW),
            StopRecoveryPhase::Clearing { next_check_at, .. } => Some(next_check_at),
        }
    }

    /// Advance the state machine using the reader's live `input_field` at
    /// `now`.
    pub fn observe(&mut self, now: Instant, input_field: &AgentInputField) -> StopRecoveryStep {
        match self.phase {
            StopRecoveryPhase::Idle => StopRecoveryStep::Noop,
            StopRecoveryPhase::Observing { started_at } => self.observe_waiting(now, started_at, input_field),
            StopRecoveryPhase::Clearing {
                next_check_at,
                attempts,
            } => self.observe_clearing(now, next_check_at, attempts, input_field),
        }
    }

    fn observe_waiting(
        &mut self,
        now: Instant,
        started_at: Instant,
        input_field: &AgentInputField,
    ) -> StopRecoveryStep {
        match input_field {
            AgentInputField::NonEmpty { text, line_count } => {
                let Some(SentPrompt {
                    text: restored_text,
                    draft: restored_draft,
                }) = self.restored_prompt(text)
                else {
                    self.phase = StopRecoveryPhase::Idle;
                    return StopRecoveryStep::StoppedForeignText;
                };
                self.sent = vec![SentPrompt {
                    text: restored_text.clone(),
                    draft: None,
                }];
                self.phase = StopRecoveryPhase::Clearing {
                    next_check_at: now + STOP_CLEAR_OBSERVE_STEP,
                    attempts: 1,
                };
                StopRecoveryStep::RestoreAndClear {
                    restored_text,
                    restored_draft,
                    clear_bytes: clear_bytes_for_lines(*line_count),
                }
            }
            AgentInputField::Empty | AgentInputField::Unavailable => {
                if now.saturating_duration_since(started_at) >= STOP_RESTORE_OBSERVE_WINDOW {
                    self.phase = StopRecoveryPhase::Idle;
                    StopRecoveryStep::Expired
                } else {
                    StopRecoveryStep::Noop
                }
            }
        }
    }

    fn observe_clearing(
        &mut self,
        now: Instant,
        next_check_at: Instant,
        attempts: usize,
        input_field: &AgentInputField,
    ) -> StopRecoveryStep {
        match input_field {
            AgentInputField::Empty => {
                self.phase = StopRecoveryPhase::Idle;
                StopRecoveryStep::Completed
            }
            AgentInputField::Unavailable => {
                self.phase = StopRecoveryPhase::Idle;
                StopRecoveryStep::Expired
            }
            AgentInputField::NonEmpty { text, line_count } => {
                let still_ours = self
                    .sent
                    .last()
                    .is_some_and(|sent| field_text_is_sent_prefix(&sent.text, text));
                if !still_ours {
                    self.phase = StopRecoveryPhase::Idle;
                    return StopRecoveryStep::StoppedForeignText;
                }
                if now < next_check_at {
                    return StopRecoveryStep::Noop;
                }
                if attempts >= MAX_CLEAR_ROUNDS {
                    self.phase = StopRecoveryPhase::Idle;
                    return StopRecoveryStep::Expired;
                }
                self.phase = StopRecoveryPhase::Clearing {
                    next_check_at: now + STOP_CLEAR_OBSERVE_STEP,
                    attempts: attempts.saturating_add(1),
                };
                StopRecoveryStep::ClearMore {
                    clear_bytes: clear_bytes_for_lines(*line_count),
                }
            }
        }
    }
}

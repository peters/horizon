//! Episode-scoped idempotent Stop guard and bounded wrong-Working lockout
//! fallback for the conversation composer.
//!
//! Guarantees two safety invariants even if a terminal screen ever enters a
//! wrong or stuck `Working` state:
//!
//! 1. **Idempotent Stop per working episode:** at most one interrupt byte
//!    sequence (`\x1b`, or `\x03` for Grok) is written per working episode.
//!    Repeated Stop clicks or `Esc` presses in the same working episode write
//!    zero bytes until the screen leaves `Working` and enters a new working
//!    episode (preventing a second `Esc` from opening Codex's transcript
//!    rewind browser).
//! 2. **Bounded lockout:** if Stop was sent and the panel remains quiet
//!    (`AgentStatus::Idle`, meaning no live working output) with the same
//!    active status for [`STOP_FALLBACK_RELEASE_AFTER`], the composer falls
//!    back to [`PanelAgentState::WaitingForInput`] (Send) so the person is
//!    never locked out permanently, re-arming automatically if a new working
//!    episode begins.

//! 3. **Post-Stop safety cooldown ([`STOP_POST_COOLDOWN`]):** a control that
//!    changes under the pointer (Stop -> Send) or a key repeated by habit
//!    (`Esc` or repeated Stop clicks) must not act as a different command when
//!    the agent returns to idle in 100-150 ms. For [`STOP_POST_COOLDOWN`] after
//!    Stop is sent, (a) further `Esc` and Stop are swallowed even if the state
//!    already went idle, (b) the Send button at the Stop coordinate is painted
//!    disabled and refuses clicks, and (c) `Enter` is unaffected unless Stop
//!    restored the stopped prompt within that window (in which case a new key
//!    press after the window is required). Any text edit by the person ends the
//!    window early.

use std::time::{Duration, Instant};

use horizon_conversation::{ComposerAction, ForwardedKey};

use crate::agents::AgentStatus;

use super::composer::PanelAgentState;

/// How long after a Stop interrupt on a quiet (`AgentStatus::Idle`) panel a
/// stuck `Working` state is released back to `WaitingForInput` (Send).
pub const STOP_FALLBACK_RELEASE_AFTER: Duration = Duration::from_secs(2);

/// Post-Stop safety cooldown window. Chosen from real Claude Code and Codex
/// stop-burst recordings where the agent returns to idle in 100-150 ms, prompt
/// restore arrives at +136 ms, a trailing click lands on the switched Send
/// button at +249 ms, and trailing `Esc` presses arrive up to +578 ms after
/// Stop.
pub const STOP_POST_COOLDOWN: Duration = Duration::from_millis(600);

/// Input checked against [`StopEpisodeGuard`] after a Stop interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostStopInput {
    /// Clicking Stop or pressing `Esc` / `Ctrl+C` in the composer while the
    /// agent is `Working`.
    StopOrEscWhileWorking,
    /// Pressing `Esc` / `Ctrl+C` in the composer while the agent is idle (no
    /// permission card, question card, or agent overlay open).
    EscWhileIdle,
    /// Pressing `Esc` (or clicking Skip / Cancel) while a permission card,
    /// question card, or agent overlay is open. This is a deliberate different
    /// command and is always allowed immediately.
    CardOrOverlayEsc,
    /// Pressing plain `Esc` or plain `Ctrl+C` in the panel's terminal keyboard
    /// handler (either in Conversation view when the composer does not hold
    /// focus, or in Terminal view). Blocked during [`STOP_POST_COOLDOWN`] when
    /// no permission/question/overlay card is open.
    TerminalEscOrInterrupt,
    /// Clicking the Send button with the pointer.
    SendButtonClick,
    /// Pressing `Enter` to submit the composer draft.
    EnterSubmit,
}

impl PostStopInput {
    /// Classify a composer Stop, `Esc`, or `Ctrl+C` action based on the
    /// panel's effective [`PanelAgentState`].
    ///
    /// Permission cards, question cards, and agent overlays map to
    /// [`Self::CardOrOverlayEsc`] so cancelling an open card works immediately
    /// even inside [`STOP_POST_COOLDOWN`].
    #[must_use]
    pub const fn for_composer_esc(effective_state: PanelAgentState) -> Self {
        match effective_state {
            PanelAgentState::Working => Self::StopOrEscWhileWorking,
            PanelAgentState::PermissionOpen(_) | PanelAgentState::QuestionOpen(_) | PanelAgentState::OverlayOpen => {
                Self::CardOrOverlayEsc
            }
            PanelAgentState::WaitingForInput | PanelAgentState::Exited | PanelAgentState::AlternateScreen => {
                Self::EscWhileIdle
            }
        }
    }

    /// Classify a terminal keyboard handler plain `Esc` or `Ctrl+C` event
    /// based on whether a permission card, question card, or agent overlay is
    /// currently open on this panel.
    #[must_use]
    pub const fn for_terminal_interrupt(card_or_overlay_open: bool) -> Self {
        if card_or_overlay_open {
            Self::CardOrOverlayEsc
        } else {
            Self::TerminalEscOrInterrupt
        }
    }
}

/// Outgoing panel action evaluated by [`classify_interrupt_like_action`] before
/// bytes are written to a panel's PTY.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutgoingPanelAction<'a> {
    /// Action produced by the conversation composer (Stop control click or
    /// composer keyboard dispatch) in `effective_state`.
    Composer {
        action: &'a ComposerAction,
        effective_state: PanelAgentState,
    },
    /// Raw bytes produced by the panel terminal keyboard handler (Conversation
    /// view when the composer does not hold focus, or Terminal view).
    TerminalBytes {
        bytes: &'a [u8],
        card_or_overlay_open: bool,
    },
}

/// Classify an outgoing panel action as a [`PostStopInput`] when it is
/// interrupt-like (`Esc` in every encoding, `Ctrl+C`, or the Stop control),
/// independent of [`horizon_conversation::AgentKind`].
///
/// Returns `None` for non-interrupt actions so normal typing, arrows, `Enter`,
/// `Shift+Tab`, option answers, `SkipQuestion`, and `Submit` are never
/// swallowed by the interrupt gate.
#[must_use]
pub fn classify_interrupt_like_action(outgoing: OutgoingPanelAction<'_>) -> Option<PostStopInput> {
    match outgoing {
        OutgoingPanelAction::Composer {
            action,
            effective_state,
        } => match action {
            ComposerAction::Interrupt | ComposerAction::ForwardKey(ForwardedKey::Esc | ForwardedKey::CtrlC) => {
                Some(PostStopInput::for_composer_esc(effective_state))
            }
            ComposerAction::Submit { .. }
            | ComposerAction::ForwardKey(
                ForwardedKey::Tab
                | ForwardedKey::ShiftTab
                | ForwardedKey::Enter
                | ForwardedKey::Space
                | ForwardedKey::ArrowUp
                | ForwardedKey::ArrowDown
                | ForwardedKey::ArrowLeft
                | ForwardedKey::ArrowRight,
            )
            | ComposerAction::InsertNewline
            | ComposerAction::AttachImage(_)
            | ComposerAction::RemoveAttachment { .. }
            | ComposerAction::HistoryPrev
            | ComposerAction::HistoryNext
            | ComposerAction::AnswerQuestion { .. }
            | ComposerAction::AnswerPermission { .. }
            | ComposerAction::SwitchToTerminal
            | ComposerAction::OpenModelPicker
            | ComposerAction::SubmitQuestion
            | ComposerAction::SkipQuestion
            | ComposerAction::SwitchQuestionTab { .. } => None,
        },
        OutgoingPanelAction::TerminalBytes {
            bytes,
            card_or_overlay_open,
        } => {
            is_interrupt_like_terminal_bytes(bytes).then(|| PostStopInput::for_terminal_interrupt(card_or_overlay_open))
        }
    }
}

/// Return `true` when `bytes` is a non-empty sequence of interrupt-like
/// terminal encodings (`Esc` in legacy, Kitty CSI-u, or xterm modifyOtherKeys
/// form, or plain `Ctrl+C` in legacy, Kitty CSI-u, or xterm modifyOtherKeys
/// form).
#[must_use]
pub fn is_interrupt_like_terminal_bytes(mut bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    while !bytes.is_empty() {
        let Some(consumed) = parse_interrupt_like_prefix(bytes) else {
            return false;
        };
        bytes = &bytes[consumed..];
    }
    true
}

fn parse_interrupt_like_prefix(bytes: &[u8]) -> Option<usize> {
    match *bytes.first()? {
        0x03 => Some(1),
        0x1b => match bytes.get(1).copied() {
            None | Some(0x03 | 0x1b) => Some(1),
            Some(b'[') => parse_csi_interrupt_sequence(bytes),
            Some(_) => None,
        },
        _ => None,
    }
}

fn parse_csi_interrupt_sequence(bytes: &[u8]) -> Option<usize> {
    let mut idx = 2;
    while idx < bytes.len() && matches!(bytes[idx], b'0'..=b'9' | b':' | b';') {
        idx += 1;
    }
    let final_byte = *bytes.get(idx)?;
    let params = &bytes[2..idx];
    let matched = match final_byte {
        b'u' => is_kitty_esc_or_ctrl_c(params),
        b'~' => params == b"27;1;27" || params == b"27;5;99",
        _ => false,
    };
    matched.then_some(idx + 1)
}

fn is_kitty_esc_or_ctrl_c(params: &[u8]) -> bool {
    const NON_LOCK_MOD_MASK: u32 = 0x3F;
    const CTRL_BIT: u32 = 0x04;

    let mut fields = params.split(|&b| b == b';');
    let Some(key_field) = fields.next() else {
        return false;
    };
    let Some(codepoint) = key_field.split(|&b| b == b':').next().and_then(parse_ascii_u32) else {
        return false;
    };
    let mods = match fields.next() {
        None => 1,
        Some(mod_field) => match mod_field.split(|&b| b == b':').next() {
            None | Some(b"") => 1,
            Some(raw) => match parse_ascii_u32(raw) {
                Some(v) => v,
                None => return false,
            },
        },
    };
    let Some(mod_bits) = mods.checked_sub(1) else {
        return false;
    };
    let non_lock_mods = mod_bits & NON_LOCK_MOD_MASK;
    (codepoint == 27 && non_lock_mods == 0) || (codepoint == 99 && non_lock_mods == CTRL_BIT)
}

fn parse_ascii_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0_u32;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
    }
    Some(value)
}

/// Pure input event for [`transition_stop_guard`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopGuardEvent<'a> {
    /// Observe the panel's raw derived state and live `AgentStatus`.
    Observe {
        raw_state: PanelAgentState,
        panel_status: AgentStatus,
        active_status_text: Option<&'a str>,
        now: Instant,
    },
    /// Evaluate one [`PostStopInput`] against the guard; when `input` is
    /// [`PostStopInput::StopOrEscWhileWorking`] and allowed, starts the stop
    /// episode and [`STOP_POST_COOLDOWN`] window.
    Input {
        input: PostStopInput,
        active_status_text: Option<&'a str>,
        now: Instant,
    },
    /// Record that Stop prompt recovery restored the stopped prompt into the
    /// composer at `now`.
    PromptRestored { now: Instant },
    /// End the post-Stop cooldown window early when the person edits text in
    /// the composer.
    UserTextEdit,
    /// Reset the guard completely (for example on panel restart).
    Reset,
}

/// Result of one pure [`transition_stop_guard`] step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopGuardTransition {
    /// Next guard state.
    pub next: StopEpisodeGuard,
    /// Whether the input was allowed (for [`StopGuardEvent::Input`]; `true`
    /// for non-input events).
    pub allow: bool,
    /// Effective [`PanelAgentState`] produced by [`StopGuardEvent::Observe`],
    /// if any.
    pub effective_state: Option<PanelAgentState>,
    /// `true` when this transition started a new [`STOP_POST_COOLDOWN`]
    /// window.
    pub started_stop_cooldown: bool,
}

/// Pure state-transition function for [`StopEpisodeGuard`].
#[must_use]
pub fn transition_stop_guard(state: &StopEpisodeGuard, event: StopGuardEvent<'_>) -> StopGuardTransition {
    let mut next = state.clone();
    match event {
        StopGuardEvent::Observe {
            raw_state,
            panel_status,
            active_status_text,
            now,
        } => {
            if next.cooldown.is_some_and(|cooldown| now >= cooldown.until) {
                next.cooldown = None;
            }
            let effective = observe_stop_phase(&mut next, raw_state, panel_status, active_status_text, now);
            StopGuardTransition {
                next,
                allow: true,
                effective_state: Some(effective),
                started_stop_cooldown: false,
            }
        }
        StopGuardEvent::Input {
            input,
            active_status_text,
            now,
        } => {
            if next.cooldown.is_some_and(|cooldown| now >= cooldown.until) {
                next.cooldown = None;
            }
            let allow = next.allows_input(input, now);
            let mut started_stop_cooldown = false;
            if allow && input == PostStopInput::StopOrEscWhileWorking {
                next.phase = StopEpisodePhase::StopSent {
                    sent_at: now,
                    status_text: active_status_text.map(str::to_owned),
                };
                next.cooldown = Some(PostStopCooldown {
                    until: now + STOP_POST_COOLDOWN,
                    restored_prompt_in_window: false,
                });
                started_stop_cooldown = true;
            }
            StopGuardTransition {
                next,
                allow,
                effective_state: None,
                started_stop_cooldown,
            }
        }
        StopGuardEvent::PromptRestored { now } => {
            if let Some(cooldown) = next.cooldown.as_mut()
                && now < cooldown.until
            {
                cooldown.restored_prompt_in_window = true;
            }
            StopGuardTransition {
                next,
                allow: true,
                effective_state: None,
                started_stop_cooldown: false,
            }
        }
        StopGuardEvent::UserTextEdit => {
            next.cooldown = None;
            StopGuardTransition {
                next,
                allow: true,
                effective_state: None,
                started_stop_cooldown: false,
            }
        }
        StopGuardEvent::Reset => StopGuardTransition {
            next: StopEpisodeGuard::new(),
            allow: true,
            effective_state: None,
            started_stop_cooldown: false,
        },
    }
}

fn observe_stop_phase(
    next: &mut StopEpisodeGuard,
    raw_state: PanelAgentState,
    panel_status: AgentStatus,
    active_status_text: Option<&str>,
    now: Instant,
) -> PanelAgentState {
    if raw_state == PanelAgentState::Working {
        match &next.phase {
            StopEpisodePhase::Ready => PanelAgentState::Working,
            StopEpisodePhase::StopSent { sent_at, status_text } => {
                if panel_status == AgentStatus::Idle
                    && status_text.as_deref() == active_status_text
                    && now.saturating_duration_since(*sent_at) >= STOP_FALLBACK_RELEASE_AFTER
                {
                    next.phase = StopEpisodePhase::FallbackReleased {
                        released_status_text: active_status_text.map(str::to_owned),
                    };
                    PanelAgentState::WaitingForInput
                } else {
                    PanelAgentState::Working
                }
            }
            StopEpisodePhase::FallbackReleased { released_status_text } => {
                if panel_status == AgentStatus::Working || released_status_text.as_deref() != active_status_text {
                    next.phase = StopEpisodePhase::Ready;
                    PanelAgentState::Working
                } else {
                    PanelAgentState::WaitingForInput
                }
            }
        }
    } else {
        next.phase = StopEpisodePhase::Ready;
        raw_state
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PostStopCooldown {
    until: Instant,
    restored_prompt_in_window: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum StopEpisodePhase {
    #[default]
    Ready,
    StopSent {
        sent_at: Instant,
        status_text: Option<String>,
    },
    FallbackReleased {
        released_status_text: Option<String>,
    },
}

/// Per-panel guard that makes Stop idempotent per working episode, bounds
/// any stuck `Working` state so the composer cannot lock out sends forever,
/// and enforces the [`STOP_POST_COOLDOWN`] safety window after Stop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StopEpisodeGuard {
    phase: StopEpisodePhase,
    cooldown: Option<PostStopCooldown>,
}

impl StopEpisodeGuard {
    /// Create a fresh guard ready for the next working episode.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            phase: StopEpisodePhase::Ready,
            cooldown: None,
        }
    }

    fn cooldown_at(&self, now: Instant) -> Option<PostStopCooldown> {
        self.cooldown.filter(|cooldown| now < cooldown.until)
    }

    /// Observe the panel's raw derived state and return the effective
    /// [`PanelAgentState`] for composer rendering and write planning.
    ///
    /// - Leaving `Working` resets the episode so the next working turn can be
    ///   stopped again.
    /// - After Stop was sent, if `panel_status` is [`AgentStatus::Idle`] for at
    ///   least [`STOP_FALLBACK_RELEASE_AFTER`] while the active status text has
    ///   not changed to a new working phase, returns
    ///   [`PanelAgentState::WaitingForInput`] so the composer falls back to
    ///   Send.
    /// - Once released, stays released until the raw state leaves `Working`,
    ///   `panel_status` becomes [`AgentStatus::Working`], or `active_status_text`
    ///   changes.
    pub fn observe(
        &mut self,
        raw_state: PanelAgentState,
        panel_status: AgentStatus,
        active_status_text: Option<&str>,
        now: Instant,
    ) -> PanelAgentState {
        let transition = transition_stop_guard(
            self,
            StopGuardEvent::Observe {
                raw_state,
                panel_status,
                active_status_text,
                now,
            },
        );
        *self = transition.next;
        transition.effective_state.unwrap_or(raw_state)
    }

    /// Evaluate a classified [`PostStopInput`] against the guard, updating the
    /// guard state and returning `(allowed, started_stop_cooldown)`.
    pub fn evaluate_input(
        &mut self,
        input: PostStopInput,
        active_status_text: Option<&str>,
        now: Instant,
    ) -> (bool, bool) {
        let transition = transition_stop_guard(
            self,
            StopGuardEvent::Input {
                input,
                active_status_text,
                now,
            },
        );
        *self = transition.next;
        (transition.allow, transition.started_stop_cooldown)
    }

    /// Attempt to start a Stop interrupt or forward `Esc` / `Ctrl+C` in
    /// `effective_state`.
    ///
    /// Returns `true` if the byte should be written, or `false` if:
    /// - the [`STOP_POST_COOLDOWN`] window after a recent Stop is still active
    ///   (swallowing further `Esc` and Stop even if the agent already went
    ///   idle), unless a permission card, question card, or agent overlay is
    ///   open ([`PostStopInput::CardOrOverlayEsc`] is always allowed
    ///   immediately), or
    /// - Stop was already sent in the current `Working` episode.
    pub fn try_begin_stop(
        &mut self,
        effective_state: PanelAgentState,
        active_status_text: Option<&str>,
        now: Instant,
    ) -> bool {
        self.evaluate_input(
            PostStopInput::for_composer_esc(effective_state),
            active_status_text,
            now,
        )
        .0
    }

    /// Record that Stop prompt recovery restored the stopped prompt into the
    /// composer at `now`. If the post-Stop cooldown window is active, `Enter`
    /// submits are blocked until the window ends (or the person edits text).
    pub fn note_prompt_restored(&mut self, now: Instant) {
        let transition = transition_stop_guard(self, StopGuardEvent::PromptRestored { now });
        *self = transition.next;
    }

    /// End the post-Stop cooldown window early when the person edits text in
    /// the composer.
    pub fn note_user_text_edit(&mut self) {
        let transition = transition_stop_guard(self, StopGuardEvent::UserTextEdit);
        *self = transition.next;
    }

    /// Pure decision function for every [`PostStopInput`] at `now`.
    #[must_use]
    pub fn allows_input(&self, input: PostStopInput, now: Instant) -> bool {
        let active_cooldown = self.cooldown_at(now);
        match input {
            PostStopInput::StopOrEscWhileWorking => {
                active_cooldown.is_none() && matches!(self.phase, StopEpisodePhase::Ready)
            }
            PostStopInput::CardOrOverlayEsc => true,
            PostStopInput::EscWhileIdle | PostStopInput::TerminalEscOrInterrupt | PostStopInput::SendButtonClick => {
                active_cooldown.is_none()
            }
            PostStopInput::EnterSubmit => active_cooldown.is_none_or(|cooldown| !cooldown.restored_prompt_in_window),
        }
    }

    /// Whether the Send button should be painted disabled and ignore pointer
    /// clicks at `now`.
    #[must_use]
    pub fn is_send_button_disabled(&self, now: Instant) -> bool {
        !self.allows_input(PostStopInput::SendButtonClick, now)
    }

    /// Whether `Enter` submission is blocked at `now` because the stopped
    /// prompt was restored within the active cooldown window.
    #[must_use]
    pub fn is_enter_submit_blocked(&self, now: Instant) -> bool {
        !self.allows_input(PostStopInput::EnterSubmit, now)
    }

    /// Whether a Stop interrupt has already been sent in the current working
    /// episode.
    #[must_use]
    pub const fn stop_sent_in_episode(&self) -> bool {
        matches!(self.phase, StopEpisodePhase::StopSent { .. })
    }

    /// Whether a stuck `Working` state is currently released back to Send.
    #[must_use]
    pub const fn is_fallback_released(&self) -> bool {
        matches!(self.phase, StopEpisodePhase::FallbackReleased { .. })
    }

    /// Next wake deadline at which the post-Stop cooldown expires or a quiet
    /// post-Stop panel should be re-checked for fallback release, if any.
    #[must_use]
    pub fn next_wake(&self, panel_status: AgentStatus) -> Option<Instant> {
        let fallback_wake = match self.phase {
            StopEpisodePhase::StopSent { sent_at, .. } if panel_status == AgentStatus::Idle => {
                Some(sent_at + STOP_FALLBACK_RELEASE_AFTER)
            }
            _ => None,
        };
        let cooldown_wake = self.cooldown.map(|cooldown| cooldown.until);
        match (fallback_wake, cooldown_wake) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Reset the guard completely (for example when a panel restarts).
    pub fn reset(&mut self) {
        self.phase = StopEpisodePhase::Ready;
        self.cooldown = None;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::agents::AgentStatus;
    use crate::panel::conversation::composer::PanelAgentState;

    use super::{
        PostStopInput, STOP_FALLBACK_RELEASE_AFTER, STOP_POST_COOLDOWN, StopEpisodeGuard, StopGuardEvent,
        transition_stop_guard,
    };

    #[test]
    fn stop_is_idempotent_per_working_episode_regardless_of_delay() {
        let mut guard = StopEpisodeGuard::new();
        let t0 = Instant::now();

        assert!(guard.try_begin_stop(PanelAgentState::Working, Some("Working…"), t0));
        assert!(guard.stop_sent_in_episode());

        // Immediate double-click (80 ms), Codex rewind timing (170 ms), and
        // slower repeated click (1.5 s) in the same working episode all send 0 bytes.
        assert!(!guard.try_begin_stop(
            PanelAgentState::Working,
            Some("Working…"),
            t0 + Duration::from_millis(80),
        ));
        assert!(!guard.try_begin_stop(
            PanelAgentState::Working,
            Some("Working…"),
            t0 + Duration::from_millis(170),
        ));
        assert!(!guard.try_begin_stop(
            PanelAgentState::Working,
            Some("Working…"),
            t0 + Duration::from_millis(1_500),
        ));

        // Leaving Working ends the episode; a subsequent Working episode allows Stop again.
        assert_eq!(
            guard.observe(
                PanelAgentState::WaitingForInput,
                AgentStatus::Idle,
                None,
                t0 + Duration::from_secs(2),
            ),
            PanelAgentState::WaitingForInput
        );
        assert!(!guard.stop_sent_in_episode());
        assert!(guard.try_begin_stop(PanelAgentState::Working, Some("Thinking…"), t0 + Duration::from_secs(3),));
    }

    #[test]
    fn stuck_working_falls_back_to_send_when_quiet_after_stop_and_rearms_on_new_work() {
        let mut guard = StopEpisodeGuard::new();
        let t0 = Instant::now();

        assert!(guard.try_begin_stop(PanelAgentState::Working, Some("Working…"), t0));
        assert!(guard.next_wake(AgentStatus::Idle).is_some());

        // Before the settle deadline, still Working.
        assert_eq!(
            guard.observe(
                PanelAgentState::Working,
                AgentStatus::Idle,
                Some("Working…"),
                t0 + STOP_FALLBACK_RELEASE_AFTER.saturating_sub(Duration::from_millis(1)),
            ),
            PanelAgentState::Working
        );

        // If the panel is genuinely still active (AgentStatus::Working), do not release.
        assert_eq!(
            guard.observe(
                PanelAgentState::Working,
                AgentStatus::Working,
                Some("Working…"),
                t0 + STOP_FALLBACK_RELEASE_AFTER + Duration::from_secs(1),
            ),
            PanelAgentState::Working
        );

        // Once quiet (AgentStatus::Idle) past the deadline with unchanged status,
        // fall back to WaitingForInput (Send) so the user is never locked out.
        assert_eq!(
            guard.observe(
                PanelAgentState::Working,
                AgentStatus::Idle,
                Some("Working…"),
                t0 + STOP_FALLBACK_RELEASE_AFTER,
            ),
            PanelAgentState::WaitingForInput
        );
        assert!(guard.is_fallback_released());

        // Stays released across the delayed-Enter window while still quiet with the same status.
        assert_eq!(
            guard.observe(
                PanelAgentState::Working,
                AgentStatus::Idle,
                Some("Working…"),
                t0 + STOP_FALLBACK_RELEASE_AFTER + Duration::from_millis(50),
            ),
            PanelAgentState::WaitingForInput
        );

        // When genuine new work starts (AgentStatus::Working or changed status text),
        // returns to Working and re-arms Stop for the new episode.
        assert_eq!(
            guard.observe(
                PanelAgentState::Working,
                AgentStatus::Working,
                Some("Working…"),
                t0 + STOP_FALLBACK_RELEASE_AFTER + Duration::from_millis(200),
            ),
            PanelAgentState::Working
        );
        assert!(!guard.is_fallback_released());
        assert!(guard.try_begin_stop(
            PanelAgentState::Working,
            Some("Working…"),
            t0 + STOP_FALLBACK_RELEASE_AFTER + Duration::from_millis(300),
        ));
    }

    fn assert_decision_row(guard: &StopEpisodeGuard, now: Instant, expected: [bool; 6], label: &str) {
        let inputs = [
            PostStopInput::StopOrEscWhileWorking,
            PostStopInput::EscWhileIdle,
            PostStopInput::CardOrOverlayEsc,
            PostStopInput::TerminalEscOrInterrupt,
            PostStopInput::SendButtonClick,
            PostStopInput::EnterSubmit,
        ];
        for (input, allow) in inputs.into_iter().zip(expected) {
            assert_eq!(
                guard.allows_input(input, now),
                allow,
                "{label}: unexpected decision for {input:?}"
            );
        }
    }

    #[test]
    fn post_stop_cooldown_decision_table_covers_every_cell() {
        let t0 = Instant::now();
        let inside = t0 + Duration::from_millis(200);
        let after = t0 + STOP_POST_COOLDOWN;

        // 1. Fresh Ready (no cooldown): all six inputs allowed; only StopOrEscWhileWorking starts cooldown.
        let fresh = StopEpisodeGuard::new();
        assert_decision_row(&fresh, t0, [true; 6], "fresh Ready");
        for input in [
            PostStopInput::StopOrEscWhileWorking,
            PostStopInput::EscWhileIdle,
            PostStopInput::CardOrOverlayEsc,
            PostStopInput::TerminalEscOrInterrupt,
            PostStopInput::SendButtonClick,
            PostStopInput::EnterSubmit,
        ] {
            let tr = transition_stop_guard(
                &fresh,
                StopGuardEvent::Input {
                    input,
                    active_status_text: Some("Working…"),
                    now: t0,
                },
            );
            assert!(tr.allow);
            assert_eq!(tr.started_stop_cooldown, input == PostStopInput::StopOrEscWhileWorking);
        }

        // 2. StopSent inside cooldown, prompt NOT restored.
        let working_no_restore = transition_stop_guard(
            &fresh,
            StopGuardEvent::Input {
                input: PostStopInput::StopOrEscWhileWorking,
                active_status_text: Some("Working…"),
                now: t0,
            },
        )
        .next;
        assert_decision_row(
            &working_no_restore,
            inside,
            [false, false, true, false, false, true],
            "StopSent inside cooldown without restore",
        );

        // 3. StopSent inside cooldown, prompt restored.
        let working_restored = transition_stop_guard(
            &working_no_restore,
            StopGuardEvent::PromptRestored {
                now: t0 + Duration::from_millis(136),
            },
        )
        .next;
        assert_decision_row(
            &working_restored,
            inside,
            [false, false, true, false, false, false],
            "StopSent inside cooldown with restore",
        );

        // 4. Went Idle (Ready) inside cooldown, prompt NOT restored.
        let idle_tr = transition_stop_guard(
            &working_no_restore,
            StopGuardEvent::Observe {
                raw_state: PanelAgentState::WaitingForInput,
                panel_status: AgentStatus::Idle,
                active_status_text: None,
                now: t0 + Duration::from_millis(130),
            },
        );
        assert_eq!(idle_tr.effective_state, Some(PanelAgentState::WaitingForInput));
        let idle_no_restore = idle_tr.next;
        assert_decision_row(
            &idle_no_restore,
            inside,
            [false, false, true, false, false, true],
            "Idle inside cooldown without restore",
        );

        // 5. Went Idle (Ready) inside cooldown, prompt restored.
        let idle_restored = transition_stop_guard(
            &idle_no_restore,
            StopGuardEvent::PromptRestored {
                now: t0 + Duration::from_millis(136),
            },
        )
        .next;
        assert_decision_row(
            &idle_restored,
            inside,
            [false, false, true, false, false, false],
            "Idle inside cooldown with restore",
        );

        assert_post_cooldown_and_edit_rows(&working_no_restore, &idle_restored, t0, inside, after);
        assert_input_classification_rules();
    }

    fn assert_post_cooldown_and_edit_rows(
        working_no_restore: &StopEpisodeGuard,
        idle_restored: &StopEpisodeGuard,
        t0: Instant,
        inside: Instant,
        after: Instant,
    ) {
        // 6. StopSent after cooldown: Stop still blocked by episode, all other inputs allowed.
        assert_decision_row(
            working_no_restore,
            after,
            [false, true, true, true, true, true],
            "StopSent after cooldown",
        );

        // 7. FallbackReleased after cooldown: Stop still blocked by episode, all other inputs allowed.
        let t_fallback = t0 + STOP_FALLBACK_RELEASE_AFTER;
        let fallback_tr = transition_stop_guard(
            working_no_restore,
            StopGuardEvent::Observe {
                raw_state: PanelAgentState::Working,
                panel_status: AgentStatus::Idle,
                active_status_text: Some("Working…"),
                now: t_fallback,
            },
        );
        assert_eq!(fallback_tr.effective_state, Some(PanelAgentState::WaitingForInput));
        assert_decision_row(
            &fallback_tr.next,
            t_fallback,
            [false, true, true, true, true, true],
            "FallbackReleased after cooldown",
        );

        // 8. Went Idle (Ready) after cooldown and 9. User text edit inside cooldown.
        assert_decision_row(idle_restored, after, [true; 6], "Idle after cooldown");
        let edited = transition_stop_guard(idle_restored, StopGuardEvent::UserTextEdit).next;
        assert_decision_row(&edited, inside, [true; 6], "After user text edit");
        assert_eq!(edited.next_wake(AgentStatus::Idle), None);
    }

    fn assert_input_classification_rules() {
        assert_eq!(
            PostStopInput::for_composer_esc(PanelAgentState::Working),
            PostStopInput::StopOrEscWhileWorking
        );
        assert_eq!(
            PostStopInput::for_composer_esc(PanelAgentState::WaitingForInput),
            PostStopInput::EscWhileIdle
        );
        assert_eq!(
            PostStopInput::for_composer_esc(PanelAgentState::OverlayOpen),
            PostStopInput::CardOrOverlayEsc
        );
        assert_eq!(
            PostStopInput::for_composer_esc(PanelAgentState::PermissionOpen(
                horizon_conversation::PermissionPromptForm::Unknown
            )),
            PostStopInput::CardOrOverlayEsc
        );
        assert_eq!(
            PostStopInput::for_composer_esc(PanelAgentState::QuestionOpen(
                horizon_conversation::QuestionCardForm::Fallback
            )),
            PostStopInput::CardOrOverlayEsc
        );
        assert_eq!(
            PostStopInput::for_terminal_interrupt(true),
            PostStopInput::CardOrOverlayEsc
        );
        assert_eq!(
            PostStopInput::for_terminal_interrupt(false),
            PostStopInput::TerminalEscOrInterrupt
        );
    }

    #[test]
    fn card_or_overlay_esc_works_immediately_inside_post_stop_cooldown() {
        let mut guard = StopEpisodeGuard::new();
        let t0 = Instant::now();
        assert!(guard.try_begin_stop(PanelAgentState::Working, Some("Working…"), t0));

        // A permission card, question card, or overlay opens 150 ms after Stop:
        // Esc on that card is a deliberate different command and works at once.
        let t_card = t0 + Duration::from_millis(150);
        for card_state in [
            PanelAgentState::PermissionOpen(horizon_conversation::PermissionPromptForm::Unknown),
            PanelAgentState::QuestionOpen(horizon_conversation::QuestionCardForm::Fallback),
            PanelAgentState::OverlayOpen,
        ] {
            assert!(
                guard.try_begin_stop(card_state, None, t_card),
                "Esc must work immediately on {card_state:?} even inside post-Stop cooldown"
            );
        }
        // Terminal keyboard handler also allows Esc when a card/overlay is open,
        // while still blocking non-card terminal Esc in the same window.
        assert!(guard.allows_input(PostStopInput::for_terminal_interrupt(true), t_card));
        assert!(!guard.allows_input(PostStopInput::for_terminal_interrupt(false), t_card));
    }

    #[test]
    fn recorded_burst_a_stop_clicks_then_unfocused_terminal_esc_blocked_on_claude_and_codex() {
        // Exact timestamps from Run 3 claude-10-A-rep1.in.jsonl:
        // +0 ms (1796841485.0739): Stop click 1 (0x1b, composer focused)
        // +26.5 ms: FocusOut / +48.5 ms: FocusIn (focus moved to terminal)
        // +210.9 ms: Stop click 2
        // +391.4 ms: Stop click 3
        // +516.8 ms (1796841485.5907): Esc #1 via terminal handler (unfocused composer)
        // +595.2 ms (1796841485.6691): Esc #2 via terminal handler (unfocused composer)
        let mut claude = StopEpisodeGuard::new();
        let t0 = Instant::now();
        assert!(claude.try_begin_stop(PanelAgentState::Working, Some("Working…"), t0));
        assert!(!claude.try_begin_stop(
            PanelAgentState::Working,
            Some("Working…"),
            t0 + Duration::from_micros(210_900),
        ));
        assert!(!claude.try_begin_stop(
            PanelAgentState::Working,
            Some("Working…"),
            t0 + Duration::from_micros(391_400),
        ));
        // Even if Claude already returned to idle and focus moved to the terminal
        // handler, both trailing Esc events inside 600 ms are blocked.
        assert_eq!(
            claude.observe(
                PanelAgentState::WaitingForInput,
                AgentStatus::Idle,
                None,
                t0 + Duration::from_millis(450),
            ),
            PanelAgentState::WaitingForInput
        );
        assert!(!claude.allows_input(
            PostStopInput::for_terminal_interrupt(false),
            t0 + Duration::from_micros(516_800),
        ));
        assert!(!claude.allows_input(
            PostStopInput::for_terminal_interrupt(false),
            t0 + Duration::from_micros(595_200),
        ));

        // Exact timestamps from Run 3 codex-10-A-rep1.in.jsonl:
        // +0 ms (1796842291.0888): Stop click 1 (0x1b, composer focused)
        // +191.4 ms: Stop click 2
        // +388.0 ms: Stop click 3
        // +514.2 ms (1796842291.6030): Esc #1 press + +537.5 ms release (terminal handler)
        // +594.8 ms (1796842291.6836): Esc #2 press + release (terminal handler)
        let mut codex = StopEpisodeGuard::new();
        assert!(codex.try_begin_stop(PanelAgentState::Working, Some("Working (4s • esc to interrupt)"), t0));
        assert!(!codex.try_begin_stop(
            PanelAgentState::Working,
            Some("Working (4s • esc to interrupt)"),
            t0 + Duration::from_micros(191_400),
        ));
        assert!(!codex.try_begin_stop(
            PanelAgentState::Working,
            Some("Working (4s • esc to interrupt)"),
            t0 + Duration::from_millis(388),
        ));
        assert_eq!(
            codex.observe(
                PanelAgentState::WaitingForInput,
                AgentStatus::Idle,
                None,
                t0 + Duration::from_millis(450),
            ),
            PanelAgentState::WaitingForInput
        );
        assert!(!codex.allows_input(
            PostStopInput::for_terminal_interrupt(false),
            t0 + Duration::from_micros(514_200),
        ));
        assert!(!codex.allows_input(
            PostStopInput::for_terminal_interrupt(false),
            t0 + Duration::from_micros(537_500),
        ));
        assert!(!codex.allows_input(
            PostStopInput::for_terminal_interrupt(false),
            t0 + Duration::from_micros(594_800),
        ));
    }

    #[test]
    fn recorded_burst_b_early_stop_restore_switched_send_and_unfocused_esc_blocked() {
        // Exact timestamps from Run 3 claude-10-B-rep1.in.jsonl:
        // +0 ms (1796841518.2308): Stop click 1 (0x1b, early stop)
        // +254.4 ms: Click 2 on switched Send button
        // +265.4 ms: prompt restored into composer & terminal cleared
        // +430.8 ms: Click 3 on switched Send button
        // +559.6 ms: Esc #1 via terminal handler (unfocused composer)
        let mut claude = StopEpisodeGuard::new();
        let t0 = Instant::now();
        assert!(claude.try_begin_stop(PanelAgentState::Working, Some("Working…"), t0));
        assert_eq!(
            claude.observe(
                PanelAgentState::WaitingForInput,
                AgentStatus::Idle,
                None,
                t0 + Duration::from_millis(150),
            ),
            PanelAgentState::WaitingForInput
        );
        assert!(!claude.allows_input(PostStopInput::SendButtonClick, t0 + Duration::from_micros(254_400)));
        claude.note_prompt_restored(t0 + Duration::from_micros(265_400));
        assert!(!claude.allows_input(PostStopInput::SendButtonClick, t0 + Duration::from_micros(430_800)));
        assert!(!claude.allows_input(PostStopInput::EnterSubmit, t0 + Duration::from_micros(430_800)));
        assert!(!claude.allows_input(
            PostStopInput::for_terminal_interrupt(false),
            t0 + Duration::from_micros(559_600),
        ));

        // Exact timestamps from Run 3 codex-10-B-rep1.in.jsonl:
        // +0 ms (1796842326.3296): Stop click 1 (0x1b)
        // +173.7 ms: Click 2 on switched Send button
        // +372.5 ms: Esc #1 press (+401.0 ms release) via terminal handler
        // +514.3 ms: Esc #2 press (+538.0 ms release) via terminal handler
        let mut codex = StopEpisodeGuard::new();
        assert!(codex.try_begin_stop(PanelAgentState::Working, Some("Working (1s • esc to interrupt)"), t0));
        assert_eq!(
            codex.observe(
                PanelAgentState::WaitingForInput,
                AgentStatus::Idle,
                None,
                t0 + Duration::from_millis(150),
            ),
            PanelAgentState::WaitingForInput
        );
        assert!(!codex.allows_input(PostStopInput::SendButtonClick, t0 + Duration::from_micros(173_700)));
        assert!(!codex.allows_input(
            PostStopInput::for_terminal_interrupt(false),
            t0 + Duration::from_micros(372_500),
        ));
        assert!(!codex.allows_input(
            PostStopInput::for_terminal_interrupt(false),
            t0 + Duration::from_millis(401),
        ));
        assert!(!codex.allows_input(
            PostStopInput::for_terminal_interrupt(false),
            t0 + Duration::from_micros(514_300),
        ));
        assert!(!codex.allows_input(
            PostStopInput::for_terminal_interrupt(false),
            t0 + Duration::from_millis(538),
        ));
    }

    #[test]
    fn recorded_burst_c_composer_focused_5x_esc_burst_sends_single_interrupt() {
        // Exact timestamps from Run 3 claude-10-C-rep1.in.jsonl and codex-10-C-rep1.in.jsonl:
        // 5x Esc 80 ms apart (+0, +80, +160, +240, +320 ms) while composer keeps focus;
        // Claude restores prompt at +243.6 ms (1796841546.6678 - 1796841546.4242).
        let mut guard = StopEpisodeGuard::new();
        let t0 = Instant::now();
        assert!(guard.try_begin_stop(PanelAgentState::Working, Some("Working…"), t0));
        assert!(!guard.try_begin_stop(
            PanelAgentState::Working,
            Some("Working…"),
            t0 + Duration::from_millis(80),
        ));
        assert_eq!(
            guard.observe(
                PanelAgentState::WaitingForInput,
                AgentStatus::Idle,
                None,
                t0 + Duration::from_millis(150),
            ),
            PanelAgentState::WaitingForInput
        );
        assert!(!guard.try_begin_stop(PanelAgentState::WaitingForInput, None, t0 + Duration::from_millis(160),));
        assert!(!guard.try_begin_stop(PanelAgentState::WaitingForInput, None, t0 + Duration::from_millis(240),));
        guard.note_prompt_restored(t0 + Duration::from_micros(243_600));
        assert!(!guard.try_begin_stop(PanelAgentState::WaitingForInput, None, t0 + Duration::from_millis(320),));
        // After 600 ms window ends, composer idle Esc works again.
        assert!(guard.try_begin_stop(PanelAgentState::WaitingForInput, None, t0 + STOP_POST_COOLDOWN));
    }

    #[test]
    fn recorded_burst_claude_10_ep1_swallows_trailing_esc_after_fast_idle() {
        // Exact timestamps from claude-10-ep1-burst.in.jsonl:
        // +0 ms: Stop click 1 (0x1b)
        // ~+130 ms: Claude returns to idle
        // +149.4 ms (1796834855.0527 - 1796834854.9033): trailing Esc #1
        // +165.2 ms (1796834855.0685 - 1796834854.9033): trailing Esc #2
        let mut guard = StopEpisodeGuard::new();
        let t0 = Instant::now();

        assert!(guard.try_begin_stop(PanelAgentState::Working, Some("Working…"), t0));
        assert!(!guard.try_begin_stop(
            PanelAgentState::Working,
            Some("Working…"),
            t0 + Duration::from_millis(40)
        ));
        assert!(!guard.try_begin_stop(
            PanelAgentState::Working,
            Some("Working…"),
            t0 + Duration::from_millis(80)
        ));

        assert_eq!(
            guard.observe(
                PanelAgentState::WaitingForInput,
                AgentStatus::Idle,
                None,
                t0 + Duration::from_millis(130),
            ),
            PanelAgentState::WaitingForInput
        );
        assert!(!guard.try_begin_stop(
            PanelAgentState::WaitingForInput,
            None,
            t0 + Duration::from_micros(149_400),
        ));
        assert!(!guard.try_begin_stop(
            PanelAgentState::WaitingForInput,
            None,
            t0 + Duration::from_micros(165_200),
        ));
        // After cooldown expires, idle Esc works again.
        assert!(guard.try_begin_stop(PanelAgentState::WaitingForInput, None, t0 + STOP_POST_COOLDOWN));
    }

    #[test]
    fn recorded_burst_claude_10a_single_ep_blocks_send_click_and_restored_enter_and_trailing_esc() {
        // Exact timestamps from claude-10a-single-ep.in.jsonl:
        // +0 ms (1796834408.1745): Stop click 1 (0x1b)
        // +136.2 ms (1796834408.3107): Claude goes idle and prompt is restored
        // +248.9 ms (1796834408.4234): Click 3 lands on switched Send button
        // +500.5 ms (1796834408.6750): Enter press on restored prompt
        // +529.9 ms (1796834408.7044): trailing Esc #1
        // +577.6 ms (1796834408.7521): trailing Esc #2
        let mut guard = StopEpisodeGuard::new();
        let t0 = Instant::now();

        assert!(guard.try_begin_stop(PanelAgentState::Working, Some("Working…"), t0));
        assert_eq!(
            guard.observe(
                PanelAgentState::WaitingForInput,
                AgentStatus::Idle,
                None,
                t0 + Duration::from_micros(136_200),
            ),
            PanelAgentState::WaitingForInput
        );
        guard.note_prompt_restored(t0 + Duration::from_micros(136_200));

        // Click 3 at +248.9 ms on the switched Send control is blocked.
        let t_click3 = t0 + Duration::from_micros(248_900);
        assert!(guard.is_send_button_disabled(t_click3));
        assert!(!guard.allows_input(PostStopInput::SendButtonClick, t_click3));

        // Enter at +500.5 ms on the restored prompt is blocked until after the window.
        let t_enter = t0 + Duration::from_micros(500_500);
        assert!(guard.is_enter_submit_blocked(t_enter));

        // Trailing Esc #1 (+529.9 ms) and Esc #2 (+577.6 ms) are swallowed.
        assert!(!guard.try_begin_stop(
            PanelAgentState::WaitingForInput,
            None,
            t0 + Duration::from_micros(529_900),
        ));
        assert!(!guard.try_begin_stop(
            PanelAgentState::WaitingForInput,
            None,
            t0 + Duration::from_micros(577_600),
        ));

        // Once the 600 ms window ends, Send click and Enter both work again.
        let t_after = t0 + STOP_POST_COOLDOWN;
        assert!(!guard.is_send_button_disabled(t_after));
        assert!(!guard.is_enter_submit_blocked(t_after));
    }

    #[test]
    fn recorded_burst_codex_10a_swallows_trailing_esc_and_allows_next_episode() {
        // Exact timestamps from codex-10a-burst.in.jsonl:
        // +0 ms (1796835270.6739): Stop click 1 (0x1b)
        // ~+130 ms: Codex returns to idle
        // +160.8 ms (1796835270.8347): trailing Esc #1
        // +176.1 ms (1796835270.8500): trailing Esc #2
        let mut guard = StopEpisodeGuard::new();
        let t0 = Instant::now();

        assert!(guard.try_begin_stop(PanelAgentState::Working, Some("Working (4s • esc to interrupt)"), t0));
        assert_eq!(
            guard.observe(
                PanelAgentState::WaitingForInput,
                AgentStatus::Idle,
                None,
                t0 + Duration::from_millis(130),
            ),
            PanelAgentState::WaitingForInput
        );
        assert!(!guard.try_begin_stop(
            PanelAgentState::WaitingForInput,
            None,
            t0 + Duration::from_micros(160_800),
        ));
        assert!(!guard.try_begin_stop(
            PanelAgentState::WaitingForInput,
            None,
            t0 + Duration::from_micros(176_100),
        ));

        // Next working episode after cooldown can be stopped cleanly.
        let t_next = t0 + Duration::from_secs(1);
        assert_eq!(
            guard.observe(
                PanelAgentState::Working,
                AgentStatus::Working,
                Some("Working (1s • esc to interrupt)"),
                t_next,
            ),
            PanelAgentState::Working
        );
        assert!(guard.try_begin_stop(
            PanelAgentState::Working,
            Some("Working (1s • esc to interrupt)"),
            t_next + Duration::from_millis(50),
        ));
    }

    #[test]
    fn classify_interrupt_like_action_covers_every_encoding_and_non_interrupt_keys() {
        assert_composer_action_classification();
        assert_terminal_byte_classification();
    }

    fn assert_composer_action_classification() {
        use horizon_conversation::{ComposerAction, ForwardedKey, ImageAttachmentData};

        use super::{OutgoingPanelAction, classify_interrupt_like_action};

        let interrupt_actions = [
            ComposerAction::Interrupt,
            ComposerAction::ForwardKey(ForwardedKey::Esc),
            ComposerAction::ForwardKey(ForwardedKey::CtrlC),
        ];
        for action in &interrupt_actions {
            assert_eq!(
                classify_interrupt_like_action(OutgoingPanelAction::Composer {
                    action,
                    effective_state: PanelAgentState::Working,
                }),
                Some(PostStopInput::StopOrEscWhileWorking)
            );
            assert_eq!(
                classify_interrupt_like_action(OutgoingPanelAction::Composer {
                    action,
                    effective_state: PanelAgentState::WaitingForInput,
                }),
                Some(PostStopInput::EscWhileIdle)
            );
            assert_eq!(
                classify_interrupt_like_action(OutgoingPanelAction::Composer {
                    action,
                    effective_state: PanelAgentState::OverlayOpen,
                }),
                Some(PostStopInput::CardOrOverlayEsc)
            );
        }

        let non_interrupt_actions = [
            ComposerAction::Submit {
                text: "hi".to_owned(),
                attachments: Vec::new(),
            },
            ComposerAction::ForwardKey(ForwardedKey::Tab),
            ComposerAction::ForwardKey(ForwardedKey::ShiftTab),
            ComposerAction::ForwardKey(ForwardedKey::Enter),
            ComposerAction::ForwardKey(ForwardedKey::Space),
            ComposerAction::ForwardKey(ForwardedKey::ArrowUp),
            ComposerAction::ForwardKey(ForwardedKey::ArrowDown),
            ComposerAction::ForwardKey(ForwardedKey::ArrowLeft),
            ComposerAction::ForwardKey(ForwardedKey::ArrowRight),
            ComposerAction::InsertNewline,
            ComposerAction::AttachImage(ImageAttachmentData::PickFile),
            ComposerAction::RemoveAttachment { index: 0 },
            ComposerAction::HistoryPrev,
            ComposerAction::HistoryNext,
            ComposerAction::AnswerQuestion { option: 0 },
            ComposerAction::AnswerPermission { option: 0 },
            ComposerAction::SwitchToTerminal,
            ComposerAction::OpenModelPicker,
            ComposerAction::SubmitQuestion,
            ComposerAction::SkipQuestion,
            ComposerAction::SwitchQuestionTab { tab: 0 },
        ];
        for action in &non_interrupt_actions {
            assert_eq!(
                classify_interrupt_like_action(OutgoingPanelAction::Composer {
                    action,
                    effective_state: PanelAgentState::Working,
                }),
                None,
                "non-interrupt composer action {action:?} must not classify as interrupt-like"
            );
        }
    }

    fn assert_terminal_byte_classification() {
        use super::{OutgoingPanelAction, classify_interrupt_like_action, is_interrupt_like_terminal_bytes};

        let interrupt_encodings: [&[u8]; 18] = [
            b"\x1b",
            b"\x03",
            b"\x1b[27u",
            b"\x1b[27;1u",
            b"\x1b[27;1:1u",
            b"\x1b[27;1:2u",
            b"\x1b[27;1:3u",
            b"\x1b[27;65:3u",
            b"\x1b[27;1;27~",
            b"\x1b[27u\x1b[27;1:3u",
            b"\x1b[99;5u",
            b"\x1b[99;5:1u",
            b"\x1b[99;5:2u",
            b"\x1b[99;5:3u",
            b"\x1b[99:67;5u",
            b"\x1b[99;69u",
            b"\x1b[27;5;99~",
            b"\x1b[99;5u\x1b[99;5:3u",
        ];
        for bytes in interrupt_encodings {
            assert!(
                is_interrupt_like_terminal_bytes(bytes),
                "encoding {bytes:?} must classify as interrupt-like"
            );
            assert_eq!(
                classify_interrupt_like_action(OutgoingPanelAction::TerminalBytes {
                    bytes,
                    card_or_overlay_open: false,
                }),
                Some(PostStopInput::TerminalEscOrInterrupt)
            );
            assert_eq!(
                classify_interrupt_like_action(OutgoingPanelAction::TerminalBytes {
                    bytes,
                    card_or_overlay_open: true,
                }),
                Some(PostStopInput::CardOrOverlayEsc)
            );
        }

        let non_interrupt_encodings: [&[u8]; 14] = [
            b"",
            b"a",
            b"c",
            b"\x1b[99u",
            b"\x1b[99;6u",
            b"\x1b[97u",
            b"\x1b[A",
            b"\x1b[Z",
            b"\x1bx",
            b"\x1bOP",
            b"\x1b[200~hello\x1b[201~",
            b"\x04",
            b"\x1a",
            b"\x1c",
        ];
        for bytes in non_interrupt_encodings {
            assert!(
                !is_interrupt_like_terminal_bytes(bytes),
                "non-interrupt encoding {bytes:?} must not classify as interrupt-like"
            );
            assert_eq!(
                classify_interrupt_like_action(OutgoingPanelAction::TerminalBytes {
                    bytes,
                    card_or_overlay_open: false,
                }),
                None
            );
        }
    }
}

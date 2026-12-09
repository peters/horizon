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

/// Composer input checked against [`StopEpisodeGuard`] after a Stop interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostStopInput {
    /// Clicking Stop or pressing `Esc` while the agent is `Working`.
    StopOrEscWhileWorking,
    /// Pressing `Esc` while the agent is not `Working` (for example idle+empty).
    EscWhileNotWorking,
    /// Clicking the Send button with the pointer.
    SendButtonClick,
    /// Pressing `Enter` to submit the composer draft.
    EnterSubmit,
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
        if self.cooldown.is_some_and(|cooldown| now >= cooldown.until) {
            self.cooldown = None;
        }
        if raw_state != PanelAgentState::Working {
            self.phase = StopEpisodePhase::Ready;
            return raw_state;
        }
        match &self.phase {
            StopEpisodePhase::Ready => PanelAgentState::Working,
            StopEpisodePhase::StopSent { sent_at, status_text } => {
                if panel_status == AgentStatus::Idle
                    && status_text.as_deref() == active_status_text
                    && now.saturating_duration_since(*sent_at) >= STOP_FALLBACK_RELEASE_AFTER
                {
                    self.phase = StopEpisodePhase::FallbackReleased {
                        released_status_text: active_status_text.map(str::to_owned),
                    };
                    PanelAgentState::WaitingForInput
                } else {
                    PanelAgentState::Working
                }
            }
            StopEpisodePhase::FallbackReleased { released_status_text } => {
                if panel_status == AgentStatus::Working || released_status_text.as_deref() != active_status_text {
                    self.phase = StopEpisodePhase::Ready;
                    PanelAgentState::Working
                } else {
                    PanelAgentState::WaitingForInput
                }
            }
        }
    }

    /// Attempt to start a Stop interrupt or forward `Esc` in `effective_state`.
    ///
    /// Returns `true` if the byte should be written, or `false` if:
    /// - the [`STOP_POST_COOLDOWN`] window after a recent Stop is still active
    ///   (swallowing further `Esc` and Stop even if the agent already went idle), or
    /// - Stop was already sent in the current `Working` episode.
    ///
    /// Outside the cooldown window, non-`Working` states (such as idle `Esc`,
    /// or cancelling a permission prompt, question card, or overlay) return
    /// `true`.
    pub fn try_begin_stop(
        &mut self,
        effective_state: PanelAgentState,
        active_status_text: Option<&str>,
        now: Instant,
    ) -> bool {
        if self.cooldown_at(now).is_some() {
            return false;
        }
        self.cooldown = None;
        if effective_state != PanelAgentState::Working {
            return true;
        }
        match self.phase {
            StopEpisodePhase::Ready => {
                self.phase = StopEpisodePhase::StopSent {
                    sent_at: now,
                    status_text: active_status_text.map(str::to_owned),
                };
                self.cooldown = Some(PostStopCooldown {
                    until: now + STOP_POST_COOLDOWN,
                    restored_prompt_in_window: false,
                });
                true
            }
            StopEpisodePhase::StopSent { .. } | StopEpisodePhase::FallbackReleased { .. } => false,
        }
    }

    /// Record that Stop prompt recovery restored the stopped prompt into the
    /// composer at `now`. If the post-Stop cooldown window is active, `Enter`
    /// submits are blocked until the window ends (or the person edits text).
    pub fn note_prompt_restored(&mut self, now: Instant) {
        if let Some(cooldown) = self.cooldown.as_mut()
            && now < cooldown.until
        {
            cooldown.restored_prompt_in_window = true;
        }
    }

    /// End the post-Stop cooldown window early when the person edits text in
    /// the composer.
    pub fn note_user_text_edit(&mut self) {
        self.cooldown = None;
    }

    /// Pure decision function for every [`PostStopInput`] at `now`.
    #[must_use]
    pub fn allows_input(&self, input: PostStopInput, now: Instant) -> bool {
        let active_cooldown = self.cooldown_at(now);
        match input {
            PostStopInput::StopOrEscWhileWorking => {
                active_cooldown.is_none() && matches!(self.phase, StopEpisodePhase::Ready)
            }
            PostStopInput::EscWhileNotWorking | PostStopInput::SendButtonClick => active_cooldown.is_none(),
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

    use super::{PostStopInput, STOP_FALLBACK_RELEASE_AFTER, STOP_POST_COOLDOWN, StopEpisodeGuard};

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

    #[test]
    fn post_stop_cooldown_decision_table_covers_every_cell() {
        let t0 = Instant::now();
        let inside = t0 + Duration::from_millis(200);
        let after = t0 + STOP_POST_COOLDOWN;

        // 1. Fresh Ready (no cooldown): all inputs allowed.
        let fresh = StopEpisodeGuard::new();
        for input in [
            PostStopInput::StopOrEscWhileWorking,
            PostStopInput::EscWhileNotWorking,
            PostStopInput::SendButtonClick,
            PostStopInput::EnterSubmit,
        ] {
            assert!(fresh.allows_input(input, t0), "fresh Ready must allow {input:?}");
        }

        // 2. StopSent inside cooldown, prompt NOT restored: Stop/Esc/Send blocked, Enter allowed.
        let mut working_no_restore = StopEpisodeGuard::new();
        assert!(working_no_restore.try_begin_stop(PanelAgentState::Working, Some("Working…"), t0));
        assert!(!working_no_restore.allows_input(PostStopInput::StopOrEscWhileWorking, inside));
        assert!(!working_no_restore.allows_input(PostStopInput::EscWhileNotWorking, inside));
        assert!(!working_no_restore.allows_input(PostStopInput::SendButtonClick, inside));
        assert!(working_no_restore.allows_input(PostStopInput::EnterSubmit, inside));

        // 3. StopSent inside cooldown, prompt restored: all four inputs blocked.
        let mut working_restored = working_no_restore.clone();
        working_restored.note_prompt_restored(t0 + Duration::from_millis(136));
        assert!(!working_restored.allows_input(PostStopInput::StopOrEscWhileWorking, inside));
        assert!(!working_restored.allows_input(PostStopInput::EscWhileNotWorking, inside));
        assert!(!working_restored.allows_input(PostStopInput::SendButtonClick, inside));
        assert!(!working_restored.allows_input(PostStopInput::EnterSubmit, inside));

        // 4. Went Idle (Ready) inside cooldown, prompt NOT restored: Stop/Esc/Send still blocked, Enter allowed.
        let mut idle_no_restore = working_no_restore.clone();
        assert_eq!(
            idle_no_restore.observe(
                PanelAgentState::WaitingForInput,
                AgentStatus::Idle,
                None,
                t0 + Duration::from_millis(130),
            ),
            PanelAgentState::WaitingForInput
        );
        assert!(!idle_no_restore.allows_input(PostStopInput::StopOrEscWhileWorking, inside));
        assert!(!idle_no_restore.allows_input(PostStopInput::EscWhileNotWorking, inside));
        assert!(!idle_no_restore.allows_input(PostStopInput::SendButtonClick, inside));
        assert!(idle_no_restore.allows_input(PostStopInput::EnterSubmit, inside));

        // 5. Went Idle (Ready) inside cooldown, prompt restored: all four inputs blocked.
        let mut idle_restored = idle_no_restore.clone();
        idle_restored.note_prompt_restored(t0 + Duration::from_millis(136));
        assert!(!idle_restored.allows_input(PostStopInput::StopOrEscWhileWorking, inside));
        assert!(!idle_restored.allows_input(PostStopInput::EscWhileNotWorking, inside));
        assert!(!idle_restored.allows_input(PostStopInput::SendButtonClick, inside));
        assert!(!idle_restored.allows_input(PostStopInput::EnterSubmit, inside));

        // 6. StopSent after cooldown: Stop still blocked by episode, idle Esc/Send/Enter allowed.
        assert!(!working_no_restore.allows_input(PostStopInput::StopOrEscWhileWorking, after));
        assert!(working_no_restore.allows_input(PostStopInput::EscWhileNotWorking, after));
        assert!(working_no_restore.allows_input(PostStopInput::SendButtonClick, after));
        assert!(working_no_restore.allows_input(PostStopInput::EnterSubmit, after));

        // 7. Went Idle (Ready) after cooldown: all four inputs allowed again.
        assert!(idle_restored.allows_input(PostStopInput::StopOrEscWhileWorking, after));
        assert!(idle_restored.allows_input(PostStopInput::EscWhileNotWorking, after));
        assert!(idle_restored.allows_input(PostStopInput::SendButtonClick, after));
        assert!(idle_restored.allows_input(PostStopInput::EnterSubmit, after));

        // 8. User text edit inside cooldown ends the window early for all inputs.
        idle_restored.note_user_text_edit();
        assert!(idle_restored.allows_input(PostStopInput::StopOrEscWhileWorking, inside));
        assert!(idle_restored.allows_input(PostStopInput::EscWhileNotWorking, inside));
        assert!(idle_restored.allows_input(PostStopInput::SendButtonClick, inside));
        assert!(idle_restored.allows_input(PostStopInput::EnterSubmit, inside));
        assert_eq!(idle_restored.next_wake(AgentStatus::Idle), None);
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
}

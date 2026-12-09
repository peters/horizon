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

use std::time::{Duration, Instant};

use crate::agents::AgentStatus;

use super::composer::PanelAgentState;

/// How long after a Stop interrupt on a quiet (`AgentStatus::Idle`) panel a
/// stuck `Working` state is released back to `WaitingForInput` (Send).
pub const STOP_FALLBACK_RELEASE_AFTER: Duration = Duration::from_secs(2);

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

/// Per-panel guard that makes Stop idempotent per working episode and bounds
/// any stuck `Working` state so the composer cannot lock out sends forever.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StopEpisodeGuard {
    phase: StopEpisodePhase,
}

impl StopEpisodeGuard {
    /// Create a fresh guard ready for the next working episode.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            phase: StopEpisodePhase::Ready,
        }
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

    /// Attempt to start a Stop interrupt in `effective_state`.
    ///
    /// Returns `true` if the interrupt byte should be written, or `false` if
    /// Stop was already sent in the current `Working` episode (so the caller
    /// must write zero bytes).
    ///
    /// Non-`Working` states (such as cancelling a permission prompt, question
    /// card, or overlay) are not working episodes and always return `true`.
    pub fn try_begin_stop(
        &mut self,
        effective_state: PanelAgentState,
        active_status_text: Option<&str>,
        now: Instant,
    ) -> bool {
        if effective_state != PanelAgentState::Working {
            return true;
        }
        match self.phase {
            StopEpisodePhase::Ready => {
                self.phase = StopEpisodePhase::StopSent {
                    sent_at: now,
                    status_text: active_status_text.map(str::to_owned),
                };
                true
            }
            StopEpisodePhase::StopSent { .. } | StopEpisodePhase::FallbackReleased { .. } => false,
        }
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

    /// Next wake deadline at which a quiet post-Stop panel should be re-checked
    /// for fallback release, if any.
    #[must_use]
    pub fn next_wake(&self, panel_status: AgentStatus) -> Option<Instant> {
        match self.phase {
            StopEpisodePhase::StopSent { sent_at, .. } if panel_status == AgentStatus::Idle => {
                Some(sent_at + STOP_FALLBACK_RELEASE_AFTER)
            }
            _ => None,
        }
    }

    /// Reset the guard completely (for example when a panel restarts).
    pub fn reset(&mut self) {
        self.phase = StopEpisodePhase::Ready;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::agents::AgentStatus;
    use crate::panel::conversation::composer::PanelAgentState;

    use super::{STOP_FALLBACK_RELEASE_AFTER, StopEpisodeGuard};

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
}

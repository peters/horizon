//! After a planned restart, the windowless home types [`WAKE_PROMPT`] into
//! each agent panel of the wake list whose program ran on in its holder, so
//! that the agent continues its task without a person. A program that the
//! restart ended and Horizon started again gets no typed prompt.

use std::time::{Duration, Instant};

use horizon_core::Attention;
use horizon_core::restart_drain::{WAKE_PROMPT, WakeList};

use super::HorizonApp;

/// How long the home waits for a panel to come back and become ready.
const WAKE_TIMEOUT: Duration = Duration::from_secs(180);
/// An agent kind that reports no hook or title state is ready this long after
/// the start of the home.
const WAKE_QUIET: Duration = Duration::from_secs(15);
/// Codex reads a fast Enter after typed text as a new line, so Enter waits.
const ENTER_DELAY: Duration = Duration::from_secs(1);
const WAKE_POLL: Duration = Duration::from_millis(250);

/// The agent panels that the home still has to wake.
pub(crate) struct RestartWake {
    since: Instant,
    targets: Vec<WakeTarget>,
}

struct WakeTarget {
    local_id: String,
    enter_at: Option<Instant>,
}

impl HorizonApp {
    /// Schedules the wake of the agent panels of `wake`. Only the panels that
    /// attach again to a program that ran on in its holder, and that did not
    /// still work when the deadline ended the drain, get the prompt: a kept
    /// program that still worked continues its work itself.
    pub(crate) fn schedule_restart_wake(&mut self, wake: Option<WakeList>) {
        let Some(wake) = wake else {
            return;
        };
        let panels: Vec<String> = wake
            .panels
            .into_iter()
            .filter(|panel| !wake.still_working.contains(panel))
            .collect();
        if panels.is_empty() {
            return;
        }
        tracing::info!(
            panels = panels.len(),
            "waking the agent panels that worked before the restart"
        );
        self.restart_wake = Some(RestartWake {
            since: Instant::now(),
            targets: panels
                .into_iter()
                .map(|local_id| WakeTarget {
                    local_id,
                    enter_at: None,
                })
                .collect(),
        });
    }

    /// Types the wake prompt into each kept panel once it is idle or done, then
    /// presses Enter after [`ENTER_DELAY`]. A kept panel that still works, or
    /// works again on its own, gets no wake prompt.
    pub(super) fn poll_restart_wake(&mut self, ctx: &egui::Context) {
        let Some(mut wake) = self.restart_wake.take() else {
            return;
        };
        let now = Instant::now();
        let since = wake.since;
        wake.targets.retain_mut(|target| self.advance_wake(target, since, now));
        if wake.targets.is_empty() {
            return;
        }
        if now.saturating_duration_since(since) >= WAKE_TIMEOUT {
            tracing::warn!(
                panels = wake.targets.len(),
                "gave up waking agent panels that did not become ready after the restart"
            );
            return;
        }
        ctx.request_repaint_after(WAKE_POLL);
        self.restart_wake = Some(wake);
    }

    /// Advances one panel. Gives `false` when the panel needs nothing more.
    fn advance_wake(&mut self, target: &mut WakeTarget, since: Instant, now: Instant) -> bool {
        let Some(index) = self
            .board
            .panels
            .iter()
            .position(|panel| panel.local_id == target.local_id)
        else {
            return true;
        };
        if let Some(enter_at) = target.enter_at {
            if now < enter_at {
                return true;
            }
            self.board.panels[index].write_input(b"\r");
            tracing::info!(panel = %target.local_id, "woke an agent panel after the restart");
            return false;
        }
        let panel = &self.board.panels[index];
        if panel.is_starting() {
            return true;
        }
        let Some(terminal) = panel.terminal() else {
            return true;
        };
        if !panel.kind.is_agent() || terminal.child_exited() || !terminal.kept_through_restart() {
            return false;
        }
        let local_id = panel.local_id.as_str();
        match self.panel_attention(local_id) {
            Attention::Working => return false,
            Attention::NeedsYou | Attention::Background => return true,
            Attention::Idle | Attention::Done => {}
        }
        let states = self.attention.board();
        let reports_state = states.from_ledger(local_id) || states.from_title(local_id);
        if !reports_state && now.saturating_duration_since(since) < WAKE_QUIET {
            return true;
        }
        self.board.panels[index].write_input(WAKE_PROMPT.as_bytes());
        target.enter_at = Some(now + ENTER_DELAY);
        true
    }
}

#[cfg(test)]
impl RestartWake {
    pub(super) fn targets_for_test(&self) -> Vec<String> {
        self.targets.iter().map(|target| target.local_id.clone()).collect()
    }
}

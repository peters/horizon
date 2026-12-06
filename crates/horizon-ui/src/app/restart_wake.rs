//! After a planned restart, the windowless home types [`WAKE_PROMPT`] into
//! each agent panel of the wake list whose program ran on in its holder, so
//! that the agent continues its task without a person. A program that the
//! restart ended and Horizon started again gets no typed prompt.

use std::collections::BTreeSet;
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

/// The panels of the wake list that the first start of a relaunched program
/// may seed with the wake prompt, for [`WAKE_TIMEOUT`] after the start.
pub(crate) struct SeedWake {
    since: Instant,
    panels: BTreeSet<String>,
}

impl SeedWake {
    /// The seed wake of `panels`, from now on, or `None` without panels.
    pub(crate) fn armed(panels: Vec<String>) -> Option<Self> {
        (!panels.is_empty()).then(|| Self {
            since: Instant::now(),
            panels: panels.into_iter().collect(),
        })
    }
}

struct WakeTarget {
    local_id: String,
    enter_at: Option<Instant>,
}

impl HorizonApp {
    /// Schedules the wake of the agent panels of `wake`. Only the panels that
    /// attach again to a program that ran on in its holder, and that did not
    /// still work when the deadline ended the drain, get the typed prompt: a
    /// kept program that still worked continues its work itself. A relaunched
    /// Claude program gets the prompt as the seed of its start instead; see
    /// [`Self::takes_restart_seed_wake`].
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

    /// Whether the start of the restored panel `local_id` may seed the wake
    /// prompt. Gives `true` one time for each panel of the wake list that the
    /// home armed at its start ([`Self::new_after_restart`]).
    pub(super) fn takes_restart_seed_wake(&mut self, local_id: &str) -> bool {
        self.restart_seed_wake
            .as_mut()
            .is_some_and(|seed| seed.since.elapsed() < WAKE_TIMEOUT && seed.panels.remove(local_id))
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
            // A typed prompt still gets its Enter; only untyped panels are dropped.
            let before = wake.targets.len();
            wake.targets.retain(|target| target.enter_at.is_some());
            if wake.targets.len() < before {
                tracing::warn!(
                    panels = before - wake.targets.len(),
                    "gave up waking agent panels that did not become ready after the restart"
                );
            }
            if wake.targets.is_empty() {
                return;
            }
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
            // A panel that closed after its prompt was typed needs no Enter.
            return target.enter_at.is_none();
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

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use horizon_core::{Panel, PanelKind, PanelOptions};

    use super::{RestartWake, SeedWake, WAKE_TIMEOUT, WakeTarget};
    use crate::app::test_support::{end_board_programs, test_app};

    #[test]
    fn a_typed_prompt_gets_its_enter_after_the_timeout() {
        let (temp, mut app) = test_app();
        let workspace = app.board.ensure_workspace();
        let panel_id = app
            .create_panel_with_options(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec!["-c".into(), "read line; echo GOT-ENTER; exec cat".into()],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("panel");
        app.settle_panel_starts();
        let local_id = app.board.panel(panel_id).expect("panel").local_id.clone();
        let now = Instant::now();
        app.restart_wake = Some(RestartWake {
            since: now.checked_sub(WAKE_TIMEOUT + Duration::from_secs(1)).expect("past"),
            targets: vec![
                WakeTarget {
                    local_id: local_id.clone(),
                    enter_at: Some(now),
                },
                WakeTarget {
                    local_id: "never-ready".into(),
                    enter_at: None,
                },
                WakeTarget {
                    local_id: "closed-after-typing".into(),
                    enter_at: Some(now),
                },
            ],
        });
        app.poll_restart_wake(&egui::Context::default());
        assert!(app.restart_wake.is_none(), "every target is done or dropped");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app
            .board
            .panel(panel_id)
            .and_then(Panel::terminal)
            .is_some_and(|term| term.last_lines_text(5).contains("GOT-ENTER"))
        {
            assert!(Instant::now() < deadline, "the typed panel did not get its Enter");
            std::thread::sleep(Duration::from_millis(20));
        }
        end_board_programs(&mut app);
    }

    #[test]
    fn a_relaunched_panel_of_the_wake_list_takes_the_seed_one_time() {
        let (_temp, mut app) = test_app();
        assert!(!app.takes_restart_seed_wake("a"), "no wake list, no seed");
        app.restart_seed_wake = SeedWake::armed(vec!["a".into(), "b".into()]);
        assert!(
            app.takes_restart_seed_wake("b"),
            "a relaunched program that still worked lost its turn and gets the seed"
        );
        assert!(app.takes_restart_seed_wake("a"));
        assert!(!app.takes_restart_seed_wake("a"), "one time");
        assert!(!app.takes_restart_seed_wake("c"), "not in the list");
    }
}

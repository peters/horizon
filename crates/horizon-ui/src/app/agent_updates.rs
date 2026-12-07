//! Restarts each idle agent panel whose agent program was updated on disk
//! (`features.restart_updated_agents`).
//!
//! Every [`CHECK_EVERY`] the UI thread names the process of each agent panel
//! that it may restart ([`AgentUpdateProbe::of`], memory only), and the
//! coordination worker reads `/proc` for each. When a panel runs an older
//! program and still may restart, the home restarts that panel alone through
//! the normal restart path, which resumes the same conversation. A panel that
//! its person can use now waits: a panel whose agent works or asks a
//! question, a panel that has been idle for less than [`IDLE_FOR`] (by its
//! attention time, or by the checks themselves when the agent has not worked
//! since Horizon started), and, in a
//! window that draws, the focused panel. A windowless home has no local
//! person, so its focused panel restarts too.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use horizon_core::agent_update::{AgentUpdateProbe, OutdatedProgram};
use horizon_core::{Attention, Panel, PanelId};

use super::HorizonApp;

/// How often the home looks for agent panels on an older program.
const CHECK_EVERY: Duration = Duration::from_secs(60);
/// How long an agent panel must be idle before the home restarts it.
const IDLE_FOR: Duration = Duration::from_mins(2);

#[derive(Default)]
pub(crate) struct AgentUpdateRestarts {
    next_check: Option<Instant>,
    checking: bool,
    /// The program that each panel ran when the home restarted it for an
    /// update, until a check finds the panel on the current program. While it
    /// is kept, the panel restarts again only for another program, so an
    /// update that does not take cannot restart it in a loop.
    restarted_from: HashMap<PanelId, PathBuf>,
    /// Whether the focused panel waits: true in a window that draws.
    focus_waits: bool,
    /// The first check that found each panel idle, for a panel whose agent
    /// has not worked since Horizon started and so has no time of its own.
    idle_since: HashMap<PanelId, Instant>,
}

/// Where the home looks for updated agent programs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UpdateHost {
    /// A window that draws: a person can type in the focused panel.
    Window,
    /// A windowless home (`horizon home`): its focus is only a saved value.
    Windowless,
}

impl HorizonApp {
    /// Starts a check of the agent programs when one is due, and asks for the
    /// pass of the next check. Reads only memory.
    pub(super) fn poll_agent_updates(&mut self, ctx: &egui::Context, host: UpdateHost) {
        self.agent_updates.focus_waits = host == UpdateHost::Window;
        if !self.template_config.features.restart_updated_agents {
            if self.agent_updates.next_check.is_some() {
                self.agent_updates = AgentUpdateRestarts {
                    focus_waits: self.agent_updates.focus_waits,
                    ..AgentUpdateRestarts::default()
                };
            }
            return;
        }
        let now = Instant::now();
        if self.agent_updates.checking || self.agent_updates.next_check.is_some_and(|at| now < at) {
            return;
        }
        self.agent_updates.next_check = Some(now + CHECK_EVERY);
        ctx.request_repaint_after(CHECK_EVERY);
        self.note_idle_panels(now);
        let probes: Vec<AgentUpdateProbe> = self
            .board
            .panels
            .iter()
            .filter(|panel| self.may_restart_for_update(panel))
            .filter_map(AgentUpdateProbe::of)
            .collect();
        tracing::debug!(panels = probes.len(), "checking the agent programs of idle panels");
        if probes.is_empty() {
            return;
        }
        self.agent_updates.checking = true;
        self.browser_create_host.io.then_if_wake(
            move || {
                probes
                    .into_iter()
                    .map(|probe| {
                        let outdated = probe.outdated_program();
                        (probe, outdated)
                    })
                    .collect::<Vec<_>>()
            },
            |checked| checked.iter().any(|(_, outdated)| outdated.is_some()),
            |app, checked| app.restart_outdated_agents(checked.unwrap_or_default()),
        );
    }

    /// Applies a check: `checked` holds each probe with the older program
    /// that its panel runs, or `None` when the panel runs the current one.
    fn restart_outdated_agents(&mut self, checked: Vec<(AgentUpdateProbe, Option<OutdatedProgram>)>) {
        self.agent_updates.checking = false;
        let (found, current): (Vec<_>, Vec<_>) = checked.into_iter().partition(|(_, outdated)| outdated.is_some());
        tracing::debug!(outdated = found.len(), "the agent program check ended");
        if self.browser_create_host.io.applying_stale() {
            return;
        }
        let board = &self.board;
        let restarted_from = &mut self.agent_updates.restarted_from;
        restarted_from.retain(|panel_id, _| board.panel(*panel_id).is_some());
        for (probe, _) in current {
            restarted_from.remove(&probe.panel_id);
        }
        for (probe, outdated) in found
            .into_iter()
            .filter_map(|(probe, outdated)| Some((probe, outdated?)))
        {
            let still_the_same = self.board.panel(probe.panel_id).is_some_and(|panel| {
                self.may_restart_for_update(panel) && AgentUpdateProbe::of(panel) == Some(probe.clone())
            });
            if !still_the_same || self.agent_updates.restarted_from.get(&probe.panel_id) == Some(&outdated.executable) {
                continue;
            }
            tracing::info!(
                panel_id = probe.panel_id.0,
                pid = outdated.pid,
                executable = %outdated.executable.display(),
                "restarting an idle agent panel whose program was updated"
            );
            self.agent_updates
                .restarted_from
                .insert(probe.panel_id, outdated.executable);
            self.queue_panel_restart(probe.panel_id);
        }
    }

    /// Keeps, for each agent panel that is idle now, the first check that
    /// found it idle, and forgets a panel that works or is gone.
    fn note_idle_panels(&mut self, now: Instant) {
        let idle: Vec<PanelId> = self
            .board
            .panels
            .iter()
            .filter(|panel| panel.kind.is_agent() && is_idle(self.panel_attention_and_since(panel).0))
            .map(|panel| panel.id)
            .collect();
        let idle_since = &mut self.agent_updates.idle_since;
        idle_since.retain(|panel_id, _| idle.contains(panel_id));
        for panel_id in idle {
            idle_since.entry(panel_id).or_insert(now);
        }
    }

    /// Whether the home may restart `panel` now: a local agent panel that can
    /// resume its conversation, that no person uses, and that has been idle
    /// for [`IDLE_FOR`]. During a planned restart of the home, no panel
    /// restarts alone.
    fn may_restart_for_update(&self, panel: &Panel) -> bool {
        if !panel.kind.is_agent()
            || !panel.kind.supports_session_binding()
            || panel.child_exited()
            || panel.is_starting()
            || self.sync.is_mirror_panel(panel.id)
            || (self.agent_updates.focus_waits && self.board.focused == Some(panel.id))
            || self.panels_to_restart.contains(&panel.id)
            || self.panel_restarts.is_in_flight(panel.id)
            || self.attention.has_pending_restart(panel.id)
            || self.restart_drain_pending()
        {
            return false;
        }
        let (attention, since_millis) = self.panel_attention_and_since(panel);
        if !is_idle(attention) {
            return false;
        }
        if since_millis > 0 {
            let idle_ms = i64::try_from(IDLE_FOR.as_millis()).unwrap_or(i64::MAX);
            return horizon_core::current_unix_millis().saturating_sub(since_millis) >= idle_ms;
        }
        self.agent_updates
            .idle_since
            .get(&panel.id)
            .is_some_and(|first| first.elapsed() >= IDLE_FOR)
    }
}

const fn is_idle(attention: Attention) -> bool {
    matches!(attention, Attention::Idle | Attention::Done)
}

#[cfg(test)]
mod tests;

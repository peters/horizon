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
//!
//! An idle panel also waits while its agent process works: a child of the
//! agent that started later than the agent runs (a foreground tool call), or
//! the agent used more than the quiet CPU time since the check before
//! ([`QuietWatch::busy`], for example a sub-agent in the agent process). The
//! attention of a panel can show idle while a tool call runs without output,
//! so the process decides too.
//!
//! A panel whose agent ended its turn with background work waits until that
//! work has stopped: the turn ended [`BACKGROUND_ENDED_FOR`] ago (when the
//! home knows that time) and the agent process has been quiet for
//! [`BACKGROUND_QUIET_FOR`] ([`QuietWatch`]). The
//! home logs once why a panel on an older program waits, and again when the
//! reason changes.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use horizon_core::agent_update::{AgentActivity, AgentUpdateProbe, OutdatedProgram, QuietWatch};
use horizon_core::sync::SyncAgentUpdateWait;
use horizon_core::{Attention, Panel, PanelId};

use super::HorizonApp;

/// How often the home looks for agent panels on an older program.
const CHECK_EVERY: Duration = Duration::from_secs(60);
/// How long an agent panel must be idle before the home restarts it.
const IDLE_FOR: Duration = Duration::from_mins(2);
/// How long ago an agent with background work must have ended its turn
/// before the home may restart its panel.
const BACKGROUND_ENDED_FOR: Duration = Duration::from_mins(30);
/// How long the agent process of such a panel must be quiet.
const BACKGROUND_QUIET_FOR: Duration = Duration::from_mins(10);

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
    /// The samples of the agent process of each panel that is idle or has
    /// background work.
    quiet: HashMap<PanelId, QuietWatch>,
    /// How long the agent of each panel with background work was quiet at
    /// the last check.
    quiet_for: HashMap<PanelId, Duration>,
    /// Why each panel on an older program waited at the last check.
    waits: HashMap<PanelId, UpdateWait>,
}

impl AgentUpdateRestarts {
    pub(super) fn wait_for(&self, panel_id: PanelId) -> Option<UpdateWait> {
        self.waits.get(&panel_id).copied()
    }

    #[cfg(test)]
    pub(super) fn set_wait_for_test(&mut self, panel_id: PanelId, wait: Option<UpdateWait>) {
        if let Some(reason) = wait {
            self.waits.insert(panel_id, reason);
        } else {
            self.waits.remove(&panel_id);
        }
    }
}

/// What a check found for one agent panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AgentCheck {
    pub(super) probe: AgentUpdateProbe,
    /// The older program that the panel runs, or `None` for the current one.
    pub(super) outdated: Option<OutdatedProgram>,
    pub(super) activity: Option<AgentActivity>,
}

/// Why a panel on an older program does not restart now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum UpdateWait {
    Working,
    NeedsYou,
    BackgroundWork,
    IdleTooShort,
    Focused,
}

impl UpdateWait {
    const fn reason(self) -> &'static str {
        match self {
            Self::Working => "the agent works",
            Self::NeedsYou => "the panel needs attention",
            Self::BackgroundWork => "the agent still has background work",
            Self::IdleTooShort => "the panel has not been idle for long enough",
            Self::Focused => "the panel has the focus",
        }
    }

    /// The reason to show after the current turn filters the last restart check.
    pub(super) const fn tooltip_reason(self) -> &'static str {
        match self {
            Self::IdleTooShort => "the restart comes after two idle minutes",
            Self::NeedsYou => "the agent waits for an answer",
            other => other.reason(),
        }
    }

    pub(super) const fn to_sync(self) -> SyncAgentUpdateWait {
        match self {
            Self::Working => SyncAgentUpdateWait::Working,
            Self::NeedsYou => SyncAgentUpdateWait::NeedsYou,
            Self::BackgroundWork => SyncAgentUpdateWait::BackgroundWork,
            Self::IdleTooShort => SyncAgentUpdateWait::IdleTooShort,
            Self::Focused => SyncAgentUpdateWait::Focused,
        }
    }

    pub(super) fn from_sync(raw: i32) -> Option<Self> {
        match SyncAgentUpdateWait::try_from(raw).ok()? {
            SyncAgentUpdateWait::None => None,
            SyncAgentUpdateWait::Working => Some(Self::Working),
            SyncAgentUpdateWait::NeedsYou => Some(Self::NeedsYou),
            SyncAgentUpdateWait::BackgroundWork => Some(Self::BackgroundWork),
            SyncAgentUpdateWait::IdleTooShort => Some(Self::IdleTooShort),
            SyncAgentUpdateWait::Focused => Some(Self::Focused),
        }
    }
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
    /// Why `panel` waits for its agent-program update restart: local state
    /// for a local panel, or the home's published state for a mirror panel.
    pub(super) fn agent_update_wait(&self, panel: &Panel) -> Option<UpdateWait> {
        if self.sync.is_mirror_panel(panel.id) {
            self.sync.mirror_agent_update_wait(panel.id)
        } else {
            self.local_agent_update_wait(panel)
        }
    }

    pub(super) fn local_agent_update_wait(&self, panel: &Panel) -> Option<UpdateWait> {
        // The restart check runs once a minute. A failure or a new turn can end the wait for input sooner.
        self.agent_updates.wait_for(panel.id).filter(|wait| {
            *wait != UpdateWait::NeedsYou || self.panel_waits_for_input(panel, self.panel_attention_of(panel))
        })
    }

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
            .filter(|panel| self.may_check_for_update(panel))
            .filter_map(AgentUpdateProbe::of)
            .collect();
        // A wait is published to away devices, so a panel that this check
        // skips (its agent exited, or it restarts) loses its wait now.
        self.agent_updates
            .waits
            .retain(|panel_id, _| probes.iter().any(|probe| probe.panel_id == *panel_id));
        tracing::debug!(panels = probes.len(), "checking the agent programs of the agent panels");
        if probes.is_empty() {
            return;
        }
        self.agent_updates.checking = true;
        self.browser_create_host.io.then_if_wake(
            move || {
                probes
                    .into_iter()
                    .map(|probe| AgentCheck {
                        outdated: probe.outdated_program(),
                        activity: probe.activity(),
                        probe,
                    })
                    .collect::<Vec<_>>()
            },
            |checked| checked.iter().any(|check| check.outdated.is_some()),
            |app, checked| app.restart_outdated_agents(checked.unwrap_or_default()),
        );
    }

    /// Applies a check: each [`AgentCheck`] holds the older program that its
    /// panel runs, or `None` when the panel runs the current one.
    fn restart_outdated_agents(&mut self, checked: Vec<AgentCheck>) {
        self.restart_outdated_agents_at(checked, Instant::now());
    }

    fn restart_outdated_agents_at(&mut self, checked: Vec<AgentCheck>, now: Instant) {
        self.agent_updates.checking = false;
        tracing::debug!(
            outdated = checked.iter().filter(|check| check.outdated.is_some()).count(),
            "the agent program check ended"
        );
        if self.browser_create_host.io.applying_stale() {
            return;
        }
        self.observe_agent_processes(&checked, now);
        let board = &self.board;
        self.agent_updates
            .restarted_from
            .retain(|panel_id, _| board.panel(*panel_id).is_some());
        self.agent_updates
            .waits
            .retain(|panel_id, _| board.panel(*panel_id).is_some());
        for check in checked {
            let panel_id = check.probe.panel_id;
            let Some(outdated) = check.outdated else {
                self.agent_updates.restarted_from.remove(&panel_id);
                self.agent_updates.waits.remove(&panel_id);
                continue;
            };
            let Some(panel) = self.board.panel(panel_id) else {
                continue;
            };
            if !self.may_check_for_update(panel)
                || AgentUpdateProbe::of(panel).as_ref() != Some(&check.probe)
                || self.agent_updates.restarted_from.get(&panel_id) == Some(&outdated.executable)
            {
                self.agent_updates.waits.remove(&panel_id);
                continue;
            }
            if let Some(wait) = self.update_wait(panel) {
                if self.agent_updates.waits.insert(panel_id, wait) != Some(wait) {
                    tracing::info!(
                        panel_id = panel_id.0,
                        executable = %outdated.executable.display(),
                        reason = wait.reason(),
                        "an agent panel on an older program waits for its restart"
                    );
                }
                continue;
            }
            tracing::info!(
                panel_id = panel_id.0,
                pid = outdated.pid,
                executable = %outdated.executable.display(),
                "restarting an idle agent panel whose program was updated"
            );
            self.agent_updates.waits.remove(&panel_id);
            self.agent_updates.restarted_from.insert(panel_id, outdated.executable);
            self.queue_panel_restart_without_notice(panel_id);
        }
    }

    /// Keeps the samples of the agent process of each checked panel whose
    /// agent is idle or has background work, and forgets the other panels.
    fn observe_agent_processes(&mut self, checked: &[AgentCheck], now: Instant) {
        let mut quiet = std::mem::take(&mut self.agent_updates.quiet);
        let mut quiet_for = HashMap::new();
        let mut kept = HashMap::new();
        for check in checked {
            let panel_id = check.probe.panel_id;
            let watched = self.board.panel(panel_id).is_some_and(|panel| {
                let attention = self.panel_attention_and_since(panel).0;
                attention == Attention::Background || is_idle(attention)
            });
            if !watched {
                continue;
            }
            let mut watch = quiet.remove(&panel_id).unwrap_or_default();
            if let Some(duration) = watch.observe(check.activity, now) {
                quiet_for.insert(panel_id, duration);
            }
            kept.insert(panel_id, watch);
        }
        self.agent_updates.quiet = kept;
        self.agent_updates.quiet_for = quiet_for;
    }

    /// Why the home may not restart `panel` for an update now, or `None` when
    /// it may.
    fn update_wait(&self, panel: &Panel) -> Option<UpdateWait> {
        if self.agent_updates.focus_waits && self.board.focused == Some(panel.id) {
            return Some(UpdateWait::Focused);
        }
        let (attention, since_millis) = self.panel_attention_and_since(panel);
        match attention {
            Attention::Working => Some(UpdateWait::Working),
            Attention::NeedsYou => Some(UpdateWait::NeedsYou),
            Attention::Background => {
                (!self.background_work_stopped(panel.id, since_millis)).then_some(UpdateWait::BackgroundWork)
            }
            Attention::Idle | Attention::Done => {
                if !self.idle_long_enough(panel.id, since_millis) {
                    Some(UpdateWait::IdleTooShort)
                } else if self.agent_process_busy(panel.id) {
                    Some(UpdateWait::Working)
                } else {
                    None
                }
            }
        }
    }

    /// Whether the last check found the agent process of `panel_id` at work,
    /// whatever its attention shows.
    fn agent_process_busy(&self, panel_id: PanelId) -> bool {
        self.agent_updates.quiet.get(&panel_id).is_some_and(QuietWatch::busy)
    }

    fn background_work_stopped(&self, panel_id: PanelId, ended_millis: i64) -> bool {
        let quiet_long_enough = self
            .agent_updates
            .quiet_for
            .get(&panel_id)
            .is_some_and(|quiet| *quiet >= BACKGROUND_QUIET_FOR);
        quiet_long_enough && (ended_millis <= 0 || elapsed_since(ended_millis) >= BACKGROUND_ENDED_FOR)
    }

    fn idle_long_enough(&self, panel_id: PanelId, since_millis: i64) -> bool {
        if since_millis > 0 {
            return elapsed_since(since_millis) >= IDLE_FOR;
        }
        self.agent_updates
            .idle_since
            .get(&panel_id)
            .is_some_and(|first| first.elapsed() >= IDLE_FOR)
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

    /// Whether the home checks the program of `panel`: a local agent panel
    /// that can resume its conversation and that no restart holds now. During
    /// a planned restart of the home, no panel restarts alone.
    fn may_check_for_update(&self, panel: &Panel) -> bool {
        panel.kind.is_agent()
            && panel.kind.supports_session_binding()
            && !panel.child_exited()
            && !panel.is_starting()
            && !self.sync.is_mirror_panel(panel.id)
            && !self.panels_to_restart.contains(&panel.id)
            && !self.panel_restarts.is_in_flight(panel.id)
            && !self.attention.has_pending_restart(panel.id)
            && !self.restart_drain_pending()
    }
}

const fn is_idle(attention: Attention) -> bool {
    matches!(attention, Attention::Idle | Attention::Done)
}

/// The time since `unix_millis`, zero for a time in the future.
fn elapsed_since(unix_millis: i64) -> Duration {
    let elapsed = horizon_core::current_unix_millis().saturating_sub(unix_millis);
    Duration::from_millis(u64::try_from(elapsed).unwrap_or(0))
}

#[cfg(test)]
mod tests;

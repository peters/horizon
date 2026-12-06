//! Off-UI-thread controller for watching remote `tmux` sessions and agent
//! states on registered machines.
//!
//! `MachineWatch::reconcile_hosts` starts and stops per-machine `ssh` watcher
//! threads, so it runs on a lazy background coordinator worker and never on the
//! UI thread. When no registered machines exist, zero threads are started.
//!
//! Each frame (and each undrawn `App::logic` pass) reads only the latest
//! immutable [`MachineWatchSnapshot`], marks any focused attached session seen,
//! surfaces watched states onto attached SSH panels, and queues unfocused
//! desktop notifications for attached and unattached remote sessions
//! transitioning to `NeedsYou` or `Done`.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::mpsc::{self, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::machine_watch::{
    AgentPrograms, MachineWatch, MachineWatchLink, MachineWatchSnapshot, STOP_TIMEOUT, WatchRefusal, WatchedAgentState,
    attach_session_options, extract_attached_tmux_session,
};
use horizon_core::machines_file::validate_session_name;
use horizon_core::notify::ChangeKind;
use horizon_core::{
    Attention, Panel, PanelId, PanelKind, RemoteHost, RemoteHostCatalog, SshConnectionStatus, current_unix_millis,
};

use super::HorizonApp;

const WORKER_JOIN_POLL: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ObservedRemoteAgent {
    state: WatchedAgentState,
    since_millis: i64,
    first_observation: bool,
}

#[derive(Default)]
struct RemoteAgentTransitions {
    attached: Vec<(String, Attention)>,
    unattached: Vec<(String, ChangeKind)>,
}

/// Watched remote agent metadata surfaced onto an open attached `PanelKind::Ssh` panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct WatchedSshAgent {
    pub kind: PanelKind,
    pub attention: Attention,
    pub since_millis: i64,
    pub label: String,
}

/// Unattached watched remote `tmux` session eligible for `go_to_next_attention`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct WaitingRemoteSession {
    pub machine: String,
    pub session: String,
    pub attention: Attention,
    pub since_millis: i64,
}

enum ReconcileCommand {
    Reconcile { hosts: Vec<RemoteHost>, enabled: bool },
    Retry { machine: String },
    Stop,
}

struct ReconcileWorker {
    tx: Option<Sender<ReconcileCommand>>,
    handle: Option<JoinHandle<()>>,
}

impl ReconcileWorker {
    fn spawn(watch: Arc<MachineWatch>) -> Option<Self> {
        let (tx, rx) = mpsc::channel::<ReconcileCommand>();
        let spawned = std::thread::Builder::new()
            .name("machine-watch-ctrl".to_owned())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    let mut latest_reconcile: Option<(Vec<RemoteHost>, bool)> = None;
                    let mut retries: BTreeSet<String> = BTreeSet::new();
                    let mut should_stop = false;

                    let mut next_cmd = Some(first);
                    while let Some(command) = next_cmd.take() {
                        match command {
                            ReconcileCommand::Reconcile { hosts, enabled } => {
                                latest_reconcile = Some((hosts, enabled));
                            }
                            ReconcileCommand::Retry { machine } => {
                                retries.insert(machine);
                            }
                            ReconcileCommand::Stop => {
                                should_stop = true;
                                break;
                            }
                        }
                        // Coalesce bursty catalog/settings updates to the latest target set.
                        next_cmd = rx.try_recv().ok();
                    }
                    if should_stop {
                        watch.stop_all();
                        return;
                    }
                    if let Some((hosts, enabled)) = latest_reconcile {
                        watch.reconcile_hosts(&hosts, enabled);
                    }
                    for machine in retries {
                        let _ = watch.retry_machine(&machine);
                    }
                }
                watch.stop_all();
            });
        match spawned {
            Ok(handle) => Some(Self {
                tx: Some(tx),
                handle: Some(handle),
            }),
            Err(error) => {
                tracing::warn!(%error, "could not start machine watch coordinator thread");
                None
            }
        }
    }

    fn send(&self, command: ReconcileCommand) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(command);
        }
    }

    fn stop_blocking(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(ReconcileCommand::Stop);
        }
        if let Some(handle) = self.handle.take() {
            let deadline = Instant::now() + STOP_TIMEOUT;
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(WORKER_JOIN_POLL);
            }
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                tracing::warn!("machine watch coordinator exceeded stop timeout during exit");
            }
        }
    }
}

impl Drop for ReconcileWorker {
    fn drop(&mut self) {
        self.stop_blocking();
    }
}

/// UI-side state owning the remote `tmux` watcher and its lazy coordinator.
pub(in crate::app) struct MachineWatchController {
    /// Core watcher supervisor (swappable in tests with a stand-in `ssh` program).
    pub(in crate::app) watch: Arc<MachineWatch>,
    /// Last published snapshot observed on the UI thread.
    pub(in crate::app) snapshot: Arc<MachineWatchSnapshot>,
    /// Last connected agent state and transition timestamp per `(machine, session)`,
    /// preserved across transient `Offline`/`Connecting` drops to prevent duplicate
    /// desktop notifications on reconnect.
    last_agent_states: BTreeMap<(String, String), ObservedRemoteAgent>,
    /// Newest real agent activity timestamp per machine (ASCII-lowercased name),
    /// preserved after sessions exit and dropped when the machine leaves the watch set.
    last_machine_activity: BTreeMap<String, i64>,
    /// Refused machines already retried once after an interactive SSH panel connected.
    retried_refusals: BTreeSet<String>,
    reconciled: Option<u64>,
    programs: Option<u64>,
    wake_ctx: Option<Context>,
    worker: Option<ReconcileWorker>,
}

impl Default for MachineWatchController {
    fn default() -> Self {
        Self::with_watch(Arc::new(MachineWatch::new()))
    }
}

impl MachineWatchController {
    pub(in crate::app) fn with_watch(watch: Arc<MachineWatch>) -> Self {
        let snapshot = watch.snapshot();
        Self {
            watch,
            snapshot,
            last_agent_states: BTreeMap::new(),
            last_machine_activity: BTreeMap::new(),
            retried_refusals: BTreeSet::new(),
            reconciled: None,
            programs: None,
            wake_ctx: None,
            worker: None,
        }
    }

    fn install_wake(&mut self, ctx: &Context) {
        if self.wake_ctx.is_none() {
            let wake_ctx = ctx.clone();
            self.watch.set_on_change(Arc::new(move || {
                wake_ctx.request_repaint();
            }));
            self.wake_ctx = Some(ctx.clone());
        }
    }

    /// Initiate asynchronous teardown during window shutdown without blocking the UI thread.
    pub(in crate::app) fn begin_stop(&mut self) {
        if let Some(worker) = &self.worker {
            worker.send(ReconcileCommand::Stop);
        }
    }

    /// Bounded synchronous teardown used by `run_exit_cleanup` and `Drop`.
    pub(in crate::app) fn stop_blocking(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            worker.stop_blocking();
        }
        if self.watch.active_reader_count() > 0 {
            self.watch.stop_all();
        }
    }

    fn ensure_worker(&mut self) -> &ReconcileWorker {
        let watch = &self.watch;
        self.worker.get_or_insert_with(|| {
            ReconcileWorker::spawn(Arc::clone(watch)).unwrap_or(ReconcileWorker { tx: None, handle: None })
        })
    }

    fn since_millis(&self, machine: &str, session: &str, state: WatchedAgentState) -> i64 {
        self.last_agent_states
            .get(&(machine.to_owned(), session.to_owned()))
            .filter(|held| held.state == state)
            .map_or(0, |held| held.since_millis)
    }

    fn record_machine_activity(&mut self, machine: &str, now_millis: i64) {
        if now_millis <= 0 {
            return;
        }
        let key = machine.to_ascii_lowercase();
        self.last_machine_activity
            .entry(key)
            .and_modify(|prev| *prev = (*prev).max(now_millis))
            .or_insert(now_millis);
    }

    /// Newest real agent activity or state-transition timestamp observed on
    /// `machine`, if any.
    ///
    /// Combines the per-machine activity map (which survives session exits)
    /// with remaining session entries. First observations (for example right
    /// after connecting or restarting) are excluded because the session may
    /// already have been in that state for an unknown duration.
    pub(in crate::app) fn latest_agent_activity_millis(&self, machine: &str) -> Option<i64> {
        let recorded = self
            .last_machine_activity
            .get(&machine.to_ascii_lowercase())
            .copied()
            .filter(|millis| *millis > 0);
        let session = self
            .last_agent_states
            .iter()
            .filter(|((name, _), observed)| name.eq_ignore_ascii_case(machine) && !observed.first_observation)
            .map(|(_, observed)| observed.since_millis)
            .filter(|millis| *millis > 0)
            .max();
        recorded.into_iter().chain(session).max()
    }

    #[cfg(test)]
    pub(in crate::app) fn set_agent_state_for_test(
        &mut self,
        machine: &str,
        session: &str,
        state: WatchedAgentState,
        since_millis: i64,
    ) {
        self.last_agent_states.insert(
            (machine.to_owned(), session.to_owned()),
            ObservedRemoteAgent {
                state,
                since_millis,
                first_observation: false,
            },
        );
    }
}

impl HorizonApp {
    /// Reconcile watched registered machines off the UI thread, consume the
    /// latest snapshot, mark any focused attached session seen, and emit
    /// unfocused desktop notifications for attached and unattached watched
    /// agent transitions.
    pub(in crate::app) fn poll_machine_watch(&mut self, ctx: &Context) {
        self.machine_watch.install_wake(ctx);

        self.sync_machine_watch_programs();
        self.reconcile_machine_watch();

        let mut next = self.machine_watch.watch.snapshot();
        if super::notify::window_in_front(ctx)
            && let Some((machine, session)) = self.focused_attached_machine_session()
        {
            let canonical = canonical_machine_name(&next, &machine);
            if self.machine_watch.watch.mark_session_seen(&canonical, &session) {
                next = self.machine_watch.watch.snapshot();
            }
        }

        self.consume_watch_snapshot(next, ctx);
        self.retry_refused_machines_after_ssh_connect();
    }

    fn consume_watch_snapshot(&mut self, next: Arc<MachineWatchSnapshot>, ctx: &Context) {
        if self.machine_watch.snapshot.version == next.version {
            return;
        }
        let transitions = self.machine_agent_transitions(&next);
        if !transitions.attached.is_empty() {
            self.note_attention_changes(transitions.attached, ctx);
        }
        if !transitions.unattached.is_empty() {
            self.note_panel_changes(transitions.unattached, ctx);
        }
        self.machine_watch.snapshot = next;
        self.attention.bump_version();
        ctx.request_repaint();
    }

    /// Monotonic version of the latest applied [`MachineWatchSnapshot`].
    pub(in crate::app) fn machine_watch_version(&self) -> u64 {
        self.machine_watch.snapshot.version
    }

    /// Return the watched remote agent metadata of an open SSH panel whose
    /// attached `(machine, session)` currently reports a live [`WatchedAgent`].
    pub(in crate::app) fn watched_ssh_panel_agent(&self, panel: &Panel) -> Option<WatchedSshAgent> {
        if panel.kind != PanelKind::Ssh {
            return None;
        }
        let (machine, session) = panel_attached_machine_session(panel, &self.remote_hosts_catalog)?;
        let machine_state = self
            .machine_watch
            .snapshot
            .machines
            .iter()
            .find(|entry| entry.machine.eq_ignore_ascii_case(&machine))?;
        if !machine_state.link.is_connected() {
            return None;
        }
        let watched_session = machine_state.sessions.iter().find(|entry| entry.name == session)?;
        let agent = watched_session.agent.as_ref()?;
        let since_millis = self
            .machine_watch
            .since_millis(&machine_state.machine, &session, agent.state);
        Some(WatchedSshAgent {
            kind: agent.kind,
            attention: agent.state.attention(),
            since_millis,
            label: agent.label.clone(),
        })
    }

    /// Return the watched remote agent [`Attention`] and transition timestamp of
    /// an open SSH panel whose attached `(machine, session)` currently reports a
    /// live [`WatchedAgent`].
    pub(in crate::app) fn watched_ssh_panel_attention(&self, panel: &Panel) -> Option<(Attention, i64)> {
        self.watched_ssh_panel_agent(panel)
            .map(|agent| (agent.attention, agent.since_millis))
    }

    /// Unattached watched remote `tmux` sessions currently waiting in `NeedsYou` or `Done`.
    pub(in crate::app) fn unattached_waiting_machine_sessions(&self) -> Vec<WaitingRemoteSession> {
        let mut waiting = Vec::new();
        for machine in &self.machine_watch.snapshot.machines {
            if !machine.link.is_connected() || self.remote_hosts_catalog.find(&machine.machine).is_none() {
                continue;
            }
            let open_sessions = self.open_machine_sessions_for(&machine.machine);
            for session in &machine.sessions {
                if open_sessions.contains(&session.name) {
                    continue;
                }
                let Some(agent) = &session.agent else {
                    continue;
                };
                let attention = agent.state.attention();
                if !attention.waits() {
                    continue;
                }
                let since_millis = self
                    .machine_watch
                    .since_millis(&machine.machine, &session.name, agent.state);
                waiting.push(WaitingRemoteSession {
                    machine: machine.machine.clone(),
                    session: session.name.clone(),
                    attention,
                    since_millis,
                });
            }
        }
        waiting
    }

    /// Mark the watched remote `tmux` session attached to `panel_id` as seen.
    pub(in crate::app) fn mark_attached_panel_session_seen(&mut self, panel_id: PanelId) -> bool {
        let Some((machine, session)) = self
            .board
            .panel(panel_id)
            .and_then(|panel| panel_attached_machine_session(panel, &self.remote_hosts_catalog))
        else {
            return false;
        };
        let wake = self
            .machine_watch
            .wake_ctx
            .clone()
            .or_else(|| self.attention.wake_context().cloned());
        self.mark_watched_session_seen(&machine, &session, wake.as_ref())
    }

    fn mark_watched_session_seen(&mut self, machine_name: &str, session_name: &str, ctx: Option<&Context>) -> bool {
        if let Some(ctx) = ctx {
            self.machine_watch.install_wake(ctx);
        }
        let current = self.machine_watch.watch.snapshot();
        let canonical = canonical_machine_name(&current, machine_name);
        let changed = self.machine_watch.watch.mark_session_seen(&canonical, session_name);
        let next = if changed {
            self.machine_watch.watch.snapshot()
        } else {
            current
        };
        if let Some(ctx) = ctx {
            self.consume_watch_snapshot(next, ctx);
        }
        changed
    }

    fn retry_refused_machines_after_ssh_connect(&mut self) {
        let mut known_machines = BTreeSet::new();
        let mut connected_links = BTreeSet::new();
        let mut refused_machines = Vec::new();
        for entry in &self.machine_watch.snapshot.machines {
            known_machines.insert(entry.machine.as_str());
            if entry.link.is_connected() {
                connected_links.insert(entry.machine.as_str());
            } else if matches!(
                entry.link,
                MachineWatchLink::Refused(refusal) if refusal != WatchRefusal::InvalidTarget
            ) {
                refused_machines.push(entry.machine.clone());
            }
        }
        let panels = &self.board.panels;
        self.machine_watch.retried_refusals.retain(|machine| {
            known_machines.contains(machine.as_str())
                && !connected_links.contains(machine.as_str())
                && has_connected_ssh_panel(panels, machine)
        });
        if refused_machines.is_empty() {
            return;
        }

        let to_retry: Vec<String> = refused_machines
            .into_iter()
            .filter(|machine| {
                !self.machine_watch.retried_refusals.contains(machine) && has_connected_ssh_panel(panels, machine)
            })
            .collect();
        if to_retry.is_empty() {
            return;
        }

        for machine in &to_retry {
            self.machine_watch.retried_refusals.insert(machine.clone());
        }
        let worker = self.machine_watch.ensure_worker();
        for machine in to_retry {
            worker.send(ReconcileCommand::Retry { machine });
        }
    }

    /// Focus an existing panel attached to `(machine_name, session_name)`, or
    /// open a new SSH `tmux` panel in the active workspace attached directly to
    /// that remote session.
    pub(in crate::app) fn open_watched_machine_session(
        &mut self,
        machine_name: &str,
        session_name: &str,
        ctx: &Context,
    ) -> Option<PanelId> {
        let Ok(valid_session) = validate_session_name(session_name) else {
            tracing::warn!(machine = machine_name, "refused to open malformed tmux session name");
            return None;
        };

        let _ = self.mark_watched_session_seen(machine_name, &valid_session, Some(ctx));

        if let Some(existing) = self.find_attached_machine_session_panel(machine_name, &valid_session) {
            self.board.focus(existing);
            self.reveal_selected_panel(ctx, existing);
            return Some(existing);
        }

        let Some(host) = self.remote_hosts_catalog.find(machine_name).cloned() else {
            tracing::warn!(machine = machine_name, "watched machine is no longer in catalog");
            return None;
        };

        let opts = match attach_session_options(&host, &valid_session) {
            Ok(opts) => opts,
            Err(error) => {
                tracing::warn!(
                    machine = machine_name,
                    session = %valid_session,
                    %error,
                    "cannot attach remote tmux session"
                );
                return None;
            }
        };

        let workspace_id = self
            .board
            .active_workspace
            .filter(|id| {
                self.board
                    .workspace(*id)
                    .is_some_and(|workspace| workspace.remote_workspace.is_none())
            })
            .unwrap_or_else(|| self.ensure_workspace_visible(ctx));

        match self.create_panel_with_options(opts, workspace_id) {
            Ok(panel_id) => {
                self.reveal_new_panel(ctx, workspace_id, panel_id);
                self.mark_runtime_dirty();
                Some(panel_id)
            }
            Err(error) => {
                tracing::error!(
                    machine = machine_name,
                    session = %valid_session,
                    %error,
                    "failed to open remote tmux session panel"
                );
                None
            }
        }
    }

    /// Return the set of `tmux` session names on `machine_name` that currently
    /// have an attached SSH panel on the board.
    pub(in crate::app) fn open_machine_sessions_for(&self, machine_name: &str) -> BTreeSet<String> {
        self.board
            .panels
            .iter()
            .filter_map(|panel| panel_attached_machine_session(panel, &self.remote_hosts_catalog))
            .filter(|(machine, _)| machine.eq_ignore_ascii_case(machine_name))
            .map(|(_, session)| session)
            .collect()
    }

    fn find_attached_machine_session_panel(&self, machine_name: &str, session_name: &str) -> Option<PanelId> {
        self.board.panels.iter().find_map(|panel| {
            let (machine, session) = panel_attached_machine_session(panel, &self.remote_hosts_catalog)?;
            (machine.eq_ignore_ascii_case(machine_name) && session == session_name).then_some(panel.id)
        })
    }

    fn focused_attached_machine_session(&self) -> Option<(String, String)> {
        let focused = self.board.focused?;
        let panel = self.board.panel(focused)?;
        panel_attached_machine_session(panel, &self.remote_hosts_catalog)
    }

    #[cfg(test)]
    pub(in crate::app) fn observe_machine_watch_snapshot_at(
        &mut self,
        next: Arc<MachineWatchSnapshot>,
        now_millis: i64,
    ) {
        let _ = self.machine_agent_transitions_at(&next, now_millis);
        self.machine_watch.snapshot = next;
    }

    fn machine_agent_transitions(&mut self, next: &MachineWatchSnapshot) -> RemoteAgentTransitions {
        self.machine_agent_transitions_at(next, current_unix_millis())
    }

    fn machine_agent_transitions_at(&mut self, next: &MachineWatchSnapshot, now_millis: i64) -> RemoteAgentTransitions {
        let active_machines: BTreeSet<&str> = next.machines.iter().map(|m| m.machine.as_str()).collect();
        self.machine_watch
            .last_agent_states
            .retain(|(machine, _), _| active_machines.contains(machine.as_str()));
        let active_machine_keys: BTreeSet<String> =
            next.machines.iter().map(|m| m.machine.to_ascii_lowercase()).collect();
        self.machine_watch
            .last_machine_activity
            .retain(|machine_key, _| active_machine_keys.contains(machine_key));

        let mut transitions = RemoteAgentTransitions::default();
        for machine in &next.machines {
            if !machine.link.is_connected() {
                continue;
            }
            let live_agent_sessions: BTreeSet<&str> = machine
                .sessions
                .iter()
                .filter(|session| session.agent.is_some())
                .map(|session| session.name.as_str())
                .collect();
            let mut removed_activity = false;
            self.machine_watch
                .last_agent_states
                .retain(|(held_machine, held_session), held| {
                    let keep = held_machine != &machine.machine || live_agent_sessions.contains(held_session.as_str());
                    if !keep && (!held.first_observation || is_active_agent_state(held.state)) {
                        removed_activity = true;
                    }
                    keep
                });
            if removed_activity {
                self.machine_watch.record_machine_activity(&machine.machine, now_millis);
            }

            for session in &machine.sessions {
                let Some(agent) = &session.agent else {
                    continue;
                };
                let key = (machine.machine.clone(), session.name.clone());
                let prev = self.machine_watch.last_agent_states.get(&key).copied();
                if let Some(held) = prev
                    && held.state != agent.state
                    && is_active_agent_state(held.state)
                {
                    self.machine_watch.record_machine_activity(&machine.machine, now_millis);
                }
                let (since_millis, first_observation) = match prev {
                    Some(held) if held.state == agent.state => (held.since_millis, held.first_observation),
                    Some(_) => (now_millis, false),
                    None => (now_millis, true),
                };
                self.machine_watch.last_agent_states.insert(
                    key,
                    ObservedRemoteAgent {
                        state: agent.state,
                        since_millis,
                        first_observation,
                    },
                );
                let attention = agent.state.attention();
                let Some(kind) = super::notify::change_kind(attention) else {
                    continue;
                };
                if prev.is_some_and(|held| held.state == agent.state) {
                    continue;
                }
                if let Some(panel_id) = self.find_attached_machine_session_panel(&machine.machine, &session.name)
                    && let Some(panel) = self.board.panel(panel_id)
                {
                    transitions.attached.push((panel.local_id.clone(), attention));
                } else {
                    transitions
                        .unattached
                        .push((format!("{} \u{00B7} {}", machine.machine, session.name), kind));
                }
            }
        }
        transitions
    }

    fn sync_machine_watch_programs(&mut self) {
        let presets = &self.template_config.presets;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for preset in presets {
            preset.kind.hash(&mut hasher);
            preset.command.hash(&mut hasher);
        }
        let fingerprint = hasher.finish();
        if self.machine_watch.programs.replace(fingerprint) != Some(fingerprint) {
            self.machine_watch
                .watch
                .set_programs(AgentPrograms::builtin().with_presets(presets));
        }
    }

    fn reconcile_machine_watch(&mut self) {
        let enabled = self.template_config.features.watch_machine_sessions;
        let registered: Vec<RemoteHost> = self
            .remote_hosts_catalog
            .hosts
            .iter()
            .filter(|host| host.sources.machines_file)
            .cloned()
            .collect();

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        enabled.hash(&mut hasher);
        for host in &registered {
            host.label.hash(&mut hasher);
            host.ssh_connection.host.hash(&mut hasher);
            host.ssh_connection.user.hash(&mut hasher);
            host.ssh_connection.port.hash(&mut hasher);
            host.ssh_connection.identity_file.hash(&mut hasher);
            host.ssh_connection.proxy_jump.hash(&mut hasher);
            host.ssh_connection.extra_args.hash(&mut hasher);
        }
        let fingerprint = hasher.finish();
        if self.machine_watch.reconciled.replace(fingerprint) == Some(fingerprint) {
            return;
        }

        if !enabled || registered.is_empty() {
            let needs_stop = self.machine_watch.worker.is_some()
                || self.machine_watch.watch.active_reader_count() > 0
                || !self.machine_watch.snapshot.machines.is_empty();
            if needs_stop {
                self.machine_watch.ensure_worker().send(ReconcileCommand::Reconcile {
                    hosts: Vec::new(),
                    enabled: false,
                });
            }
            return;
        }

        self.machine_watch.ensure_worker().send(ReconcileCommand::Reconcile {
            hosts: registered,
            enabled: true,
        });
    }
}

fn is_active_agent_state(state: WatchedAgentState) -> bool {
    matches!(state, WatchedAgentState::Working | WatchedAgentState::NeedsYou)
}

fn canonical_machine_name(snapshot: &MachineWatchSnapshot, machine: &str) -> String {
    snapshot
        .machines
        .iter()
        .find(|entry| entry.machine.eq_ignore_ascii_case(machine))
        .map_or_else(|| machine.to_owned(), |entry| entry.machine.clone())
}

fn has_connected_ssh_panel(panels: &[Panel], machine: &str) -> bool {
    panels.iter().any(|panel| {
        panel.kind == PanelKind::Ssh
            && panel.ssh_status() == Some(SshConnectionStatus::Connected)
            && panel.machine().is_some_and(|held| held.eq_ignore_ascii_case(machine))
    })
}

fn panel_attached_machine_session(panel: &Panel, catalog: &RemoteHostCatalog) -> Option<(String, String)> {
    if panel.kind != PanelKind::Ssh {
        return None;
    }
    let connection = panel.ssh_connection.as_ref()?;
    let session = panel
        .machine_session()
        .map(str::to_owned)
        .or_else(|| extract_attached_tmux_session(connection.remote_command.as_deref()))?;
    let machine = panel.machine().map(str::to_owned).or_else(|| {
        catalog
            .hosts
            .iter()
            .find(|host| {
                host.sources.machines_file
                    && host.ssh_connection.host.eq_ignore_ascii_case(&connection.host)
                    && host.ssh_connection.port == connection.port
                    && host.ssh_connection.user == connection.user
            })
            .map(|host| host.label.clone())
    })?;
    Some((machine, session))
}

#[cfg(test)]
mod tests;

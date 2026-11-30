//! Off-UI-thread controller for watching remote `tmux` sessions and agent
//! states on registered machines.
//!
//! `MachineWatch::reconcile_hosts` starts and stops per-machine `ssh` watcher
//! threads, so it runs on a lazy background coordinator worker and never on the
//! UI thread. When no registered machines exist, zero threads are started.
//!
//! Each frame (and each undrawn `App::logic` pass) reads only the latest
//! immutable [`MachineWatchSnapshot`], marks any focused attached session seen,
//! and queues desktop notifications via [`HorizonApp::note_panel_changes`] for
//! unattached remote sessions transitioning to `NeedsYou` or `Done`.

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
use horizon_core::{Panel, PanelId, PanelKind, RemoteHost, RemoteHostCatalog, SshConnectionStatus};

use super::HorizonApp;

const WORKER_JOIN_POLL: Duration = Duration::from_millis(10);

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
    /// Last connected agent state seen per `(machine, session)`, preserved
    /// across transient `Offline`/`Connecting` drops to prevent duplicate
    /// desktop notifications on reconnect.
    last_agent_states: BTreeMap<(String, String), WatchedAgentState>,
    /// Refused machines already retried once after an interactive SSH panel connected.
    retried_refusals: BTreeSet<String>,
    reconciled: Option<u64>,
    programs: Option<u64>,
    wake_installed: bool,
    worker: Option<ReconcileWorker>,
}

impl Default for MachineWatchController {
    fn default() -> Self {
        let watch = Arc::new(MachineWatch::new());
        let snapshot = watch.snapshot();
        Self {
            watch,
            snapshot,
            last_agent_states: BTreeMap::new(),
            retried_refusals: BTreeSet::new(),
            reconciled: None,
            programs: None,
            wake_installed: false,
            worker: None,
        }
    }
}

impl MachineWatchController {
    #[cfg(test)]
    pub(in crate::app) fn with_watch(watch: Arc<MachineWatch>) -> Self {
        let snapshot = watch.snapshot();
        Self {
            watch,
            snapshot,
            last_agent_states: BTreeMap::new(),
            retried_refusals: BTreeSet::new(),
            reconciled: None,
            programs: None,
            wake_installed: false,
            worker: None,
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
}

impl HorizonApp {
    /// Reconcile watched registered machines off the UI thread, consume the
    /// latest snapshot, mark any focused attached session seen, and emit
    /// desktop notifications for unattached watched agent transitions.
    pub(in crate::app) fn poll_machine_watch(&mut self, ctx: &Context) {
        if !self.machine_watch.wake_installed {
            let wake_ctx = ctx.clone();
            self.machine_watch.watch.set_on_change(Arc::new(move || {
                wake_ctx.request_repaint();
            }));
            self.machine_watch.wake_installed = true;
        }

        self.sync_machine_watch_programs();
        self.reconcile_machine_watch();

        let mut next = self.machine_watch.watch.snapshot();
        if super::notify::window_in_front(ctx)
            && let Some((machine, session)) = self.focused_attached_machine_session()
            && self.machine_watch.watch.mark_session_seen(&machine, &session)
        {
            next = self.machine_watch.watch.snapshot();
        }

        if self.machine_watch.snapshot.version != next.version {
            let transitions = self.unattached_machine_agent_transitions(&next);
            if !transitions.is_empty() {
                self.note_panel_changes(transitions, ctx);
            }
            self.machine_watch.snapshot = next;
        }
        self.retry_refused_machines_after_ssh_connect();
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

        let worker = self.machine_watch.worker.get_or_insert_with(|| {
            ReconcileWorker::spawn(Arc::clone(&self.machine_watch.watch))
                .unwrap_or_else(|| ReconcileWorker { tx: None, handle: None })
        });
        for machine in to_retry {
            self.machine_watch.retried_refusals.insert(machine.clone());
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

        let _ = self.machine_watch.watch.mark_session_seen(machine_name, &valid_session);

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

    fn unattached_machine_agent_transitions(&mut self, next: &MachineWatchSnapshot) -> Vec<(String, ChangeKind)> {
        let active_machines: BTreeSet<&str> = next.machines.iter().map(|m| m.machine.as_str()).collect();
        self.machine_watch
            .last_agent_states
            .retain(|(machine, _), _| active_machines.contains(machine.as_str()));

        let mut transitions = Vec::new();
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
            self.machine_watch
                .last_agent_states
                .retain(|(held_machine, held_session), _| {
                    held_machine != &machine.machine || live_agent_sessions.contains(held_session.as_str())
                });

            for session in &machine.sessions {
                let Some(agent) = &session.agent else {
                    continue;
                };
                let prev_state = self
                    .machine_watch
                    .last_agent_states
                    .insert((machine.machine.clone(), session.name.clone()), agent.state);
                let Some(kind) = super::notify::change_kind(agent.state.attention()) else {
                    continue;
                };
                if prev_state == Some(agent.state) {
                    continue;
                }
                if self
                    .find_attached_machine_session_panel(&machine.machine, &session.name)
                    .is_some()
                {
                    continue;
                }
                transitions.push((format!("{} \u{00B7} {}", machine.machine, session.name), kind));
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
            if let Some(worker) = &self.machine_watch.worker {
                worker.send(ReconcileCommand::Reconcile {
                    hosts: Vec::new(),
                    enabled: false,
                });
            } else if self.machine_watch.watch.active_reader_count() > 0
                || !self.machine_watch.snapshot.machines.is_empty()
            {
                let worker = self.machine_watch.worker.get_or_insert_with(|| {
                    ReconcileWorker::spawn(Arc::clone(&self.machine_watch.watch))
                        .unwrap_or_else(|| ReconcileWorker { tx: None, handle: None })
                });
                worker.send(ReconcileCommand::Reconcile {
                    hosts: Vec::new(),
                    enabled: false,
                });
            }
            return;
        }

        let worker = self.machine_watch.worker.get_or_insert_with(|| {
            ReconcileWorker::spawn(Arc::clone(&self.machine_watch.watch))
                .unwrap_or_else(|| ReconcileWorker { tx: None, handle: None })
        });
        worker.send(ReconcileCommand::Reconcile {
            hosts: registered,
            enabled: true,
        });
    }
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

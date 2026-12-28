use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use horizon_core::{
    AgentSessionBinding, AgentSessionCatalog, AgentSessionKey, Board, PanelId, PanelKind, PanelResume,
    live_claude_session_ids,
};

use super::util::empty_string_as_none;
use super::{ActiveSession, DetachedWorkspaceViewportState, HorizonApp, ResolvedSession};

const SESSION_BINDING_ACTIVITY_WINDOW: Duration = Duration::from_secs(10);
const UNBOUND_LAUNCH_DISCOVERY_WINDOW: Duration = Duration::from_secs(30);
const SESSION_CATALOG_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const STARTUP_BOOTSTRAP_FAILURE_REPAINT_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct SessionCatalogRefreshState {
    pub receiver: Option<Receiver<horizon_core::Result<AgentSessionCatalog>>>,
    pub providers: HashMap<PanelKind, Receiver<horizon_core::Result<AgentSessionCatalog>>>,
    pub full_scan_superseded: bool,
    pub last_full_refresh: Option<Instant>,
    pub picker_times: HashMap<PanelKind, Instant>,
}

mod loading;
mod types;

pub(super) use loading::render_loading_view;
pub(super) use types::{
    StartupBootstrap, StartupBootstrapFailure, StartupBootstrapOutcome, StartupBootstrapValidationFailure,
};

#[derive(Clone)]
struct DynamicPanelBindingState {
    panel_id: PanelId,
    kind: PanelKind,
    cwd: String,
    launched_at_millis: i64,
    session_binding: Option<AgentSessionBinding>,
    recent_output: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StartupBootstrapFailureAction {
    Retry,
    ContinueWithoutExactResumes,
    OpenWithoutSaving,
}

fn collect_dynamic_binding_updates(
    dynamic_panels: &[DynamicPanelBindingState],
    reserved_session_keys: &HashSet<AgentSessionKey>,
    recent_for: impl Fn(PanelKind, Option<&str>) -> Vec<horizon_core::AgentSessionRecord>,
) -> Vec<(PanelId, AgentSessionBinding)> {
    let mut used_session_keys = reserved_session_keys.clone();
    used_session_keys.extend(dynamic_panels.iter().filter_map(|panel| {
        panel
            .session_binding
            .as_ref()
            .map(|binding| AgentSessionKey::new(panel.kind, &binding.session_id))
    }));

    let mut grouped_panels: HashMap<(PanelKind, String), Vec<&DynamicPanelBindingState>> = HashMap::new();
    for panel in dynamic_panels {
        grouped_panels
            .entry((panel.kind, panel.cwd.clone()))
            .or_default()
            .push(panel);
    }

    let mut ordered_groups: Vec<_> = grouped_panels.into_iter().collect();
    ordered_groups.sort_by(|((left_kind, left_cwd), _), ((right_kind, right_cwd), _)| {
        left_cwd
            .is_empty()
            .cmp(&right_cwd.is_empty())
            .then_with(|| left_kind.display_name().cmp(right_kind.display_name()))
            .then_with(|| left_cwd.cmp(right_cwd))
    });

    let mut assignments = Vec::new();
    for ((kind, cwd), panels) in ordered_groups {
        if kind == PanelKind::Claude {
            continue;
        }

        let mut candidates = recent_for(kind, empty_string_as_none(&cwd));
        candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.updated_at));

        let active_bound_panels: Vec<_> = panels
            .iter()
            .filter(|panel| panel.recent_output && panel.session_binding.is_some())
            .collect();
        if active_bound_panels.len() == 1 {
            let panel = active_bound_panels[0];
            let Some(current_binding) = panel.session_binding.as_ref() else {
                continue;
            };
            if let Some(candidate) = candidates.iter().find(|candidate| {
                candidate.session_id != current_binding.session_id
                    && candidate.updated_at > current_binding.updated_at.unwrap_or(0)
                    && !used_session_keys.contains(&AgentSessionKey::new(kind, &candidate.session_id))
            }) {
                used_session_keys.insert(AgentSessionKey::new(kind, &candidate.session_id));
                assignments.push((panel.panel_id, candidate.clone().into_binding()));
            }
        }

        let mut unbound_panels: Vec<_> = panels
            .iter()
            .filter(|panel| panel.session_binding.is_none())
            .copied()
            .collect();
        if unbound_panels.is_empty() {
            continue;
        }

        unbound_panels.sort_by_key(|panel| std::cmp::Reverse(panel.launched_at_millis));
        let oldest_launch = unbound_panels
            .iter()
            .map(|panel| panel.launched_at_millis)
            .min()
            .unwrap_or(0);
        let candidates: Vec<_> = candidates
            .into_iter()
            .filter(|candidate| {
                !used_session_keys.contains(&AgentSessionKey::new(kind, &candidate.session_id))
                    && candidate.updated_at >= oldest_launch.saturating_sub(300_000)
            })
            .collect();
        for (panel, candidate) in unbound_panels.into_iter().zip(candidates) {
            used_session_keys.insert(AgentSessionKey::new(kind, &candidate.session_id));
            assignments.push((panel.panel_id, candidate.into_binding()));
        }
    }

    assignments
}

fn panel_uses_dynamic_binding(panel: &horizon_core::Panel) -> bool {
    panel.kind != PanelKind::Claude
        && panel.kind.supports_session_binding()
        && !matches!(panel.resume, PanelResume::Session { .. })
}

fn panel_needs_dynamic_catalog_refresh(panel: &horizon_core::Panel, now_millis: i64) -> bool {
    if !panel_uses_dynamic_binding(panel) {
        return false;
    }
    if panel.had_recent_output_within(SESSION_BINDING_ACTIVITY_WINDOW) {
        return true;
    }
    let launch_window_millis = i64::try_from(UNBOUND_LAUNCH_DISCOVERY_WINDOW.as_millis()).unwrap_or(i64::MAX);
    panel.session_binding.is_none() && now_millis.saturating_sub(panel.launched_at_millis) <= launch_window_millis
}

fn runtime_state_has_local_agent_panel(runtime_state: &horizon_core::RuntimeState) -> bool {
    runtime_state.workspaces.iter().any(|workspace| {
        workspace.place.is_local()
            && workspace.panels.iter().any(|panel| {
                panel.remote_workspace.is_none()
                    && horizon_core::receives_named_secrets(panel.kind, panel.ssh_connection.as_ref(), None)
            })
    })
}

impl HorizonApp {
    pub(super) fn activate_persistent_session(&mut self, session: &ResolvedSession) {
        self.release_active_session_lease();
        self.transcript_root = Some(session.transcript_root.clone());
        self.startup_chooser = None;
        // The lease is written on the session writer thread, and its answer
        // establishes `lease_written` on a later frame or pass.
        let lease = self.session_store.new_lease(&session.session_id);
        let answer = self.session_store.queue_lease(lease.clone());
        self.active_session = Some(ActiveSession {
            session_id: session.session_id.clone(),
            lease: Some(lease),
            lease_answers: vec![answer],
            lease_written: false,
            last_lease_refresh: Some(Instant::now()),
            persistent: true,
        });
        let recent_path =
            horizon_core::recent_folders::recent_folders_path_for(self.session_store.home(), &self.config_path);
        self.recent_folders.set_storage_path(Some(recent_path));
        self.apply_runtime_state(&session.runtime_state);
    }

    pub(super) fn activate_ephemeral_session(&mut self, runtime_state: &horizon_core::RuntimeState) {
        self.release_active_session_lease();
        self.active_session = Some(ActiveSession {
            session_id: "ephemeral".to_string(),
            lease: None,
            lease_answers: Vec::new(),
            lease_written: false,
            last_lease_refresh: None,
            persistent: false,
        });
        self.recent_folders.set_storage_path(None);
        self.transcript_root = None;
        self.startup_chooser = None;
        self.apply_runtime_state(runtime_state);
    }

    pub(super) fn apply_runtime_state(&mut self, runtime_state: &horizon_core::RuntimeState) {
        // The board this state restores carries its panels again: mark them
        // before any coordination job can remove their transcripts.
        self.keep_transcripts_of_saved_board(runtime_state);
        // Coordination work asked for on the board this replaces no longer applies to a board.
        self.browser_create_host.io.replace_board();
        self.reset_native_file_input();
        self.arranged_panel_drag = None;
        self.window_config = runtime_state.window_or(&self.template_config.window).clone();
        self.detached_workspaces = runtime_state
            .detached_workspaces
            .iter()
            .filter(|workspace| !workspace.workspace_local_id.is_empty())
            .map(|workspace| {
                (
                    workspace.workspace_local_id.clone(),
                    DetachedWorkspaceViewportState::new(workspace.window.clone()),
                )
            })
            .collect();
        self.pending_detached_window_position_restore = self.detached_workspaces.keys().cloned().collect();
        self.pending_detached_reattach.clear();
        self.canvas_view = runtime_state.canvas_view_or_default();
        self.pan_target = None;
        self.initial_pan_done = runtime_state.has_persisted_canvas_view();
        self.arm_view_restore(runtime_state);
        self.startup_workspace_organization_pending = self.template_config.features.organize_workspaces_on_session_load;
        self.startup_selection_restored = false;
        self.arm_root_viewport_stabilizer(false, [self.window_config.width, self.window_config.height]);
        self.runtime_dirty_since = None;
        let needs_bootstrap = Self::runtime_state_needs_session_bootstrap(runtime_state);
        self.startup_bootstrap_failure = None;
        self.pending_startup_runtime_state = needs_bootstrap.then(|| runtime_state.clone());
        self.pending_startup_runtime_state_changed = false;
        let horizon_root = self.session_store.home().root().to_path_buf();
        self.startup_receiver =
            needs_bootstrap.then(|| Self::spawn_startup_bootstrap(runtime_state.clone(), horizon_root));
        if self.startup_receiver.is_some() {
            self.panel_starts.clear();
            self.panel_restarts.clear();
            self.attention.reset_board();
            self.stories.reset_board();
            self.board = Board::new();
            self.board.attach_output_wake(&self.output_wake);
        } else {
            self.restore_startup_runtime_state(runtime_state);
        }
    }

    pub(super) fn runtime_state_needs_session_bootstrap(runtime_state: &horizon_core::RuntimeState) -> bool {
        runtime_state.needs_agent_binding_bootstrap()
            || (horizon_core::named_secrets::publish_is_due() && runtime_state_has_local_agent_panel(runtime_state))
    }

    pub(super) fn spawn_startup_bootstrap(
        mut runtime_state: horizon_core::RuntimeState,
        horizon_root: std::path::PathBuf,
    ) -> Receiver<StartupBootstrapOutcome> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let waits_for_secrets = runtime_state_has_local_agent_panel(&runtime_state);
            if !runtime_state.needs_agent_binding_bootstrap() {
                if waits_for_secrets {
                    let _ =
                        horizon_core::named_secrets::wait_until_published(horizon_core::named_secrets::PUBLISH_BOUND);
                }
                let _ = tx.send(StartupBootstrapOutcome::Ready(Box::new(StartupBootstrap {
                    runtime_state,
                    session_catalog: AgentSessionCatalog::default(),
                    runtime_state_changed: false,
                })));
                return;
            }
            let needs_live_claude_sessions = runtime_state.needs_agent_binding_bootstrap_for(PanelKind::Claude);
            let busy_session_ids = if needs_live_claude_sessions {
                horizon_core::agent_work::live_claude_session_ids_for_horizon_root(&horizon_root)
            } else {
                HashSet::new()
            };
            let work_store = horizon_core::agent_work::WorkStore::new(&horizon_root);
            let work_repair = runtime_state.repair_drifted_bindings_from_work_store(&work_store, &busy_session_ids);
            let exact_session_ids = runtime_state.exact_session_ids_requiring_validation();
            let bootstrap_catalog = match AgentSessionCatalog::load_for_runtime_state(&runtime_state) {
                Ok(catalog) => catalog,
                Err(error) => {
                    tracing::warn!("failed to validate saved agent sessions: {error}");
                    let _ = tx.send(StartupBootstrapOutcome::ExactValidationFailed(Box::new(
                        StartupBootstrapValidationFailure {
                            runtime_state,
                            message: error.to_string(),
                            unavailable_exact_session_ids: exact_session_ids,
                            all_exact_session_ids: true,
                            runtime_state_changed: work_repair.changed,
                        },
                    )));
                    return;
                }
            };
            let unavailable_exact_session_ids = bootstrap_catalog.unavailable_exact_session_ids().clone();
            let runtime_state_changed = work_repair.changed
                | runtime_state.finish_agent_binding_bootstrap(&bootstrap_catalog, &busy_session_ids, &work_repair);
            if !unavailable_exact_session_ids.is_empty() {
                let count = unavailable_exact_session_ids.len();
                let message = format!(
                    "{count} saved exact {} could not be verified.",
                    if count == 1 { "resume" } else { "resumes" }
                );
                let _ = tx.send(StartupBootstrapOutcome::ExactValidationFailed(Box::new(
                    StartupBootstrapValidationFailure {
                        runtime_state,
                        message,
                        unavailable_exact_session_ids,
                        all_exact_session_ids: false,
                        runtime_state_changed,
                    },
                )));
                return;
            }
            if waits_for_secrets {
                let _ = horizon_core::named_secrets::wait_until_published(horizon_core::named_secrets::PUBLISH_BOUND);
            }
            let _ = tx.send(StartupBootstrapOutcome::Ready(Box::new(StartupBootstrap {
                runtime_state,
                session_catalog: bootstrap_catalog.into_catalog(),
                runtime_state_changed,
            })));
        });
        rx
    }

    fn spawn_session_catalog_refresh(
        provider: Option<PanelKind>,
    ) -> Receiver<horizon_core::Result<AgentSessionCatalog>> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(provider.map_or_else(AgentSessionCatalog::load, AgentSessionCatalog::load_provider));
        });
        rx
    }

    pub(super) fn poll_startup_bootstrap(&mut self) -> bool {
        if self.startup_bootstrap_failure.is_some() {
            return false;
        }
        let Some(receiver) = self.startup_receiver.take() else {
            return true;
        };

        match receiver.try_recv() {
            Ok(StartupBootstrapOutcome::Ready(bootstrap)) => {
                self.session_catalog = bootstrap.session_catalog;
                self.session_catalog_refresh.last_full_refresh = Some(Instant::now());
                let runtime_state_changed =
                    self.pending_startup_runtime_state_changed || bootstrap.runtime_state_changed;
                if runtime_state_changed
                    && let Err(error) = self.save_recovered_startup_runtime_state(&bootstrap.runtime_state)
                {
                    self.pending_startup_runtime_state = Some(bootstrap.runtime_state);
                    self.pending_startup_runtime_state_changed = true;
                    self.startup_bootstrap_failure =
                        Some(StartupBootstrapFailure::RecoverySaveFailed { message: error });
                    return false;
                }
                self.restore_startup_runtime_state(&bootstrap.runtime_state);
                self.pending_startup_runtime_state = None;
                self.pending_startup_runtime_state_changed = false;
                true
            }
            Ok(StartupBootstrapOutcome::ExactValidationFailed(failure)) => {
                self.pending_startup_runtime_state = Some(failure.runtime_state);
                self.pending_startup_runtime_state_changed |= failure.runtime_state_changed;
                self.startup_bootstrap_failure = Some(StartupBootstrapFailure::ExactValidationFailed {
                    message: failure.message,
                    unavailable_exact_session_ids: failure.unavailable_exact_session_ids,
                    all_exact_session_ids: failure.all_exact_session_ids,
                });
                false
            }
            Err(TryRecvError::Empty) => {
                self.startup_receiver = Some(receiver);
                false
            }
            Err(TryRecvError::Disconnected) => {
                tracing::warn!("startup bootstrap worker disconnected before sending runtime state");
                self.startup_bootstrap_failure = Some(StartupBootstrapFailure::WorkerDisconnected);
                false
            }
        }
    }

    pub(super) fn prepare_startup_bootstrap(&mut self, ui: &mut egui::Ui) -> bool {
        if self.poll_startup_bootstrap() {
            return true;
        }

        self.refresh_active_session_lease();
        self.poll_lease_answers();
        if let Some(action) = render_loading_view(ui, self.startup_bootstrap_failure.as_ref()) {
            self.handle_startup_bootstrap_failure(action);
            ui.request_repaint();
            return false;
        }
        let repaint_after = if self.startup_bootstrap_failure.is_some() {
            STARTUP_BOOTSTRAP_FAILURE_REPAINT_INTERVAL
        } else {
            Duration::from_millis(16)
        };
        ui.request_repaint_after(repaint_after);
        false
    }

    pub(super) fn handle_startup_bootstrap_failure(&mut self, action: StartupBootstrapFailureAction) {
        match action {
            StartupBootstrapFailureAction::Retry => {
                let Some(runtime_state) = self.pending_startup_runtime_state.clone() else {
                    return;
                };
                match self.startup_bootstrap_failure.as_ref() {
                    Some(
                        StartupBootstrapFailure::ExactValidationFailed { .. }
                        | StartupBootstrapFailure::WorkerDisconnected,
                    ) => {
                        self.startup_bootstrap_failure = None;
                        let horizon_root = self.session_store.home().root().to_path_buf();
                        self.startup_receiver = Some(Self::spawn_startup_bootstrap(runtime_state, horizon_root));
                    }
                    Some(StartupBootstrapFailure::RecoverySaveFailed { .. }) => {
                        if let Err(error) = self.save_recovered_startup_runtime_state(&runtime_state) {
                            self.startup_bootstrap_failure =
                                Some(StartupBootstrapFailure::RecoverySaveFailed { message: error });
                            return;
                        }
                        self.finish_startup_recovery(&runtime_state);
                    }
                    None => {}
                }
            }
            StartupBootstrapFailureAction::ContinueWithoutExactResumes => {
                let Some(mut runtime_state) = self.pending_startup_runtime_state.clone() else {
                    return;
                };
                let unavailable_exact_session_ids = match self.startup_bootstrap_failure.as_ref() {
                    Some(StartupBootstrapFailure::ExactValidationFailed {
                        unavailable_exact_session_ids,
                        ..
                    }) => unavailable_exact_session_ids.clone(),
                    Some(StartupBootstrapFailure::WorkerDisconnected) => {
                        runtime_state.exact_session_ids_requiring_validation()
                    }
                    Some(StartupBootstrapFailure::RecoverySaveFailed { .. }) | None => return,
                };
                runtime_state.neutralize_unverified_session_bindings(&unavailable_exact_session_ids);
                let busy_claude_session_ids = live_claude_session_ids();
                runtime_state.normalize_agent_bindings(&busy_claude_session_ids);
                self.pending_startup_runtime_state = Some(runtime_state.clone());
                self.pending_startup_runtime_state_changed = true;
                if let Err(error) = self.save_recovered_startup_runtime_state(&runtime_state) {
                    self.startup_bootstrap_failure =
                        Some(StartupBootstrapFailure::RecoverySaveFailed { message: error });
                    return;
                }
                self.finish_startup_recovery(&runtime_state);
            }
            StartupBootstrapFailureAction::OpenWithoutSaving => {
                if !matches!(
                    self.startup_bootstrap_failure,
                    Some(StartupBootstrapFailure::RecoverySaveFailed { .. })
                ) {
                    return;
                }
                let Some(runtime_state) = self.pending_startup_runtime_state.clone() else {
                    return;
                };
                self.finish_startup_recovery(&runtime_state);
            }
        }
    }

    fn finish_startup_recovery(&mut self, runtime_state: &horizon_core::RuntimeState) {
        self.restore_startup_runtime_state(runtime_state);
        self.session_catalog_refresh.last_full_refresh = None;
        if self.session_catalog_refresh.receiver.is_none() {
            self.session_catalog_refresh.receiver = Some(Self::spawn_session_catalog_refresh(None));
        }
        self.pending_startup_runtime_state = None;
        self.pending_startup_runtime_state_changed = false;
        self.startup_bootstrap_failure = None;
        self.startup_receiver = None;
    }

    fn restore_startup_runtime_state(&mut self, runtime_state: &horizon_core::RuntimeState) {
        let mut checkpoint = Instant::now();
        self.reset_native_file_input();
        self.panel_starts.clear();
        self.panel_restarts.clear();
        self.browser_create_host.io.replace_board();
        self.attention.reset_board();
        self.stories.reset_board();
        // Restore browser panels with the *current* browser config: a
        // persisted state predating the `browser` field carries none, and
        // `--config <path>` users' settings must always win.
        let mut runtime_state = (*runtime_state).clone();
        runtime_state.browser = self.template_config.browser.clone();
        self.board = Board::from_runtime_state_waiting(&runtime_state, self.transcript_root.as_deref()).unwrap_or_else(
            |error| {
                tracing::error!("failed to restore runtime state: {error}");
                Board::new()
            },
        );
        self.board.attach_output_wake(&self.output_wake);
        self.queue_panel_starts();
        self.close_unshown_holders();
        // The restored board carries the panels it saved again: a transcript
        // delete queued before the restore removes nothing.
        self.keep_restored_transcripts();
        self.startup_selection_restored = runtime_state_selection_was_restored(&self.board, &runtime_state);
        crate::desktop_profile::checkpoint(&mut checkpoint, "restore_board");
    }

    /// Ends the programs of any holders in this home whose panel is not shown
    /// on the restored board (or all holders when the setting is off). Queued
    /// on the coordination worker after `queue_panel_starts` so restored panels
    /// attach to their holders first.
    fn close_unshown_holders(&mut self) {
        let home = self.session_store.home().clone();
        let shown: std::collections::BTreeSet<String> = if self.template_config.features.keep_agents_through_restart {
            self.board
                .panels
                .iter()
                .filter(|panel| panel.kind.is_agent() && panel.ssh_connection.is_none() && panel.machine().is_none())
                .map(|panel| panel.local_id.clone())
                .collect()
        } else {
            std::collections::BTreeSet::new()
        };
        self.browser_create_host
            .io
            .write(move || match horizon_core::panel_holder::close_unshown(&home, &shown) {
                Ok(found) if found.ended > 0 || found.alive > 0 => {
                    tracing::info!(
                        ended = found.ended,
                        alive = found.alive,
                        "closed unshown panel holders on startup"
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(%error, "could not close unshown panel holders on startup");
                }
            });
    }

    pub(super) fn refresh_active_session_lease(&mut self) {
        const LEASE_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

        let Some(active_session) = self.active_session.as_mut() else {
            return;
        };
        if !active_session.persistent {
            return;
        }

        let Some(lease) = active_session.lease.as_mut() else {
            return;
        };
        if active_session
            .last_lease_refresh
            .is_some_and(|last_refresh| last_refresh.elapsed() < LEASE_REFRESH_INTERVAL)
        {
            return;
        }

        // The heartbeat moves in memory; the file write runs on the session
        // writer thread and reports back through `lease_answers`.
        lease.heartbeat();
        let answer = self.session_store.queue_lease(lease.clone());
        active_session.lease_answers.push(answer);
        active_session.last_lease_refresh = Some(Instant::now());
    }

    /// Applies the answers of lease writes finished by the session writer.
    /// `lease_written` becomes `true` only after a write succeeded and drops to
    /// `false` if a write or heartbeat failed or the lease was released.
    pub(super) fn poll_lease_answers(&mut self) {
        let Some(active_session) = self.active_session.as_mut() else {
            return;
        };
        let kept = active_session.lease.is_some();
        let mut written = active_session.lease_written;
        active_session
            .lease_answers
            .retain_mut(|answer| match answer.try_recv() {
                Ok(Ok(())) => {
                    written = kept;
                    false
                }
                Ok(Err(reason)) => {
                    tracing::warn!(reason, "the lease of this session was not written");
                    written = false;
                    false
                }
                Err(TryRecvError::Empty) => true,
                Err(TryRecvError::Disconnected) => {
                    tracing::warn!("the session writer stopped before it wrote the lease of this session");
                    written = false;
                    false
                }
            });
        active_session.lease_written = written;
    }

    pub(super) fn release_active_session_lease(&mut self) {
        let Some(active_session) = self.active_session.as_mut() else {
            return;
        };
        if !active_session.persistent || active_session.lease.is_none() {
            return;
        }

        let answer = self.session_store.queue_lease_release(&active_session.session_id);
        active_session.lease_answers.push(answer);
        active_session.lease = None;
        active_session.lease_written = false;
        active_session.last_lease_refresh = None;
    }

    pub(super) fn maybe_refresh_session_catalog(&mut self, ctx: &egui::Context) {
        self.poll_session_catalog_refreshes();

        let picker_providers: HashSet<_> = super::panels::session_picker_panels(ctx)
            .into_iter()
            .filter_map(|panel| self.board.panel(panel).map(|panel| panel.kind))
            .collect();
        if !picker_providers.is_empty() {
            for kind in picker_providers {
                self.refresh_session_catalog_for_picker(ctx, kind);
            }
            return;
        }

        if self.session_catalog_refresh.full_scan_superseded
            && self.session_catalog_refresh.last_full_refresh.is_none()
            && self.session_catalog_refresh.receiver.is_none()
            && self.session_catalog_refresh.providers.is_empty()
        {
            self.session_catalog_refresh.full_scan_superseded = false;
            self.session_catalog_refresh.receiver = Some(Self::spawn_session_catalog_refresh(None));
            return;
        }

        let mut dynamic_providers = Vec::new();
        let mut now_millis = None;
        for panel in &self.board.panels {
            if !panel_uses_dynamic_binding(panel) {
                continue;
            }
            let now = *now_millis.get_or_insert_with(horizon_core::current_unix_millis);
            if panel_needs_dynamic_catalog_refresh(panel, now) && !dynamic_providers.contains(&panel.kind) {
                dynamic_providers.push(panel.kind);
            }
        }
        for kind in dynamic_providers {
            self.request_provider_catalog_refresh_if_due(kind);
        }
    }

    fn poll_session_catalog_refreshes(&mut self) {
        let mut changed = false;
        if let Some(receiver) = self.session_catalog_refresh.receiver.take() {
            match receiver.try_recv() {
                Ok(result) => {
                    if !self.session_catalog_refresh.full_scan_superseded {
                        match result {
                            Ok(catalog) => {
                                self.session_catalog = catalog;
                                changed = true;
                            }
                            Err(error) => tracing::warn!("failed to refresh agent session catalog: {error}"),
                        }
                        self.session_catalog_refresh.last_full_refresh = Some(Instant::now());
                    }
                }
                Err(TryRecvError::Empty) => self.session_catalog_refresh.receiver = Some(receiver),
                Err(TryRecvError::Disconnected) => {
                    self.session_catalog_refresh.last_full_refresh = Some(Instant::now());
                    tracing::warn!("session catalog refresh worker disconnected");
                }
            }
        }
        let mut completed = Vec::new();
        self.session_catalog_refresh
            .providers
            .retain(|kind, receiver| match receiver.try_recv() {
                Ok(result) => {
                    completed.push((*kind, result));
                    false
                }
                Err(TryRecvError::Empty) => true,
                Err(TryRecvError::Disconnected) => {
                    completed.push((
                        *kind,
                        Err(horizon_core::Error::State("Provider scan disconnected".into())),
                    ));
                    false
                }
            });
        for (kind, result) in completed {
            self.session_catalog_refresh.picker_times.insert(kind, Instant::now());
            match result {
                Ok(catalog) => {
                    self.session_catalog.replace_provider(kind, catalog);
                    changed = true;
                }
                Err(error) => tracing::warn!(?kind, "failed to refresh provider sessions: {error}"),
            }
        }
        if changed {
            self.capture_new_agent_bindings();
        }
    }

    pub(super) fn refresh_session_catalog_for_picker(&mut self, ctx: &egui::Context, kind: PanelKind) {
        let should_refresh = self
            .session_catalog_refresh
            .picker_times
            .get(&kind)
            .is_none_or(|last| last.elapsed() >= SESSION_CATALOG_REFRESH_INTERVAL);
        if should_refresh && !self.session_catalog_refresh.providers.contains_key(&kind) {
            self.session_catalog_refresh.full_scan_superseded = true;
            self.session_catalog_refresh
                .providers
                .insert(kind, Self::spawn_session_catalog_refresh(Some(kind)));
        }
        ctx.request_repaint_after(SESSION_CATALOG_REFRESH_INTERVAL);
    }

    fn provider_refresh_is_due(&self, kind: PanelKind) -> bool {
        let last_provider = self.session_catalog_refresh.picker_times.get(&kind).copied();
        let last_full = self.session_catalog_refresh.last_full_refresh;
        let last_refresh = match (last_provider, last_full) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        last_refresh.is_none_or(|last| last.elapsed() >= SESSION_CATALOG_REFRESH_INTERVAL)
    }

    fn request_provider_catalog_refresh_if_due(&mut self, kind: PanelKind) {
        if self.session_catalog_refresh.receiver.is_some() && !self.session_catalog_refresh.full_scan_superseded {
            return;
        }
        if self.provider_refresh_is_due(kind) && !self.session_catalog_refresh.providers.contains_key(&kind) {
            self.session_catalog_refresh
                .providers
                .insert(kind, Self::spawn_session_catalog_refresh(Some(kind)));
        }
    }

    fn capture_new_agent_bindings(&mut self) {
        let reserved_session_keys: HashSet<AgentSessionKey> = self
            .board
            .panels
            .iter()
            .filter(|panel| matches!(panel.resume, PanelResume::Session { .. }))
            .filter_map(|panel| {
                panel
                    .session_binding
                    .as_ref()
                    .map(|binding| AgentSessionKey::new(panel.kind, &binding.session_id))
            })
            .collect();
        let dynamic_panels: Vec<_> = self
            .board
            .panels
            .iter()
            .filter(|panel| panel_uses_dynamic_binding(panel))
            .map(|panel| DynamicPanelBindingState {
                panel_id: panel.id,
                kind: panel.kind,
                cwd: panel
                    .launch_cwd
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default(),
                launched_at_millis: panel.launched_at_millis,
                session_binding: panel.session_binding.clone(),
                recent_output: panel.had_recent_output_within(SESSION_BINDING_ACTIVITY_WINDOW),
            })
            .collect();
        let assignments = collect_dynamic_binding_updates(&dynamic_panels, &reserved_session_keys, |kind, cwd| {
            self.session_catalog.recent_for(kind, cwd)
        });

        if assignments.is_empty() {
            return;
        }

        for (panel_id, binding) in assignments {
            if let Some(panel) = self.board.panel_mut(panel_id) {
                panel.set_session_binding(Some(binding));
            }
        }
        self.mark_runtime_dirty();
    }

    pub(super) fn session_rebind_options(&self, panel_id: PanelId) -> Vec<AgentSessionBinding> {
        let Some(panel) = self.board.panel(panel_id) else {
            return Vec::new();
        };
        if !panel.kind.supports_session_binding() {
            return Vec::new();
        }

        let cwd = panel.launch_cwd.as_ref().map(|path| path.display().to_string());
        let current_session_id = panel
            .session_binding
            .as_ref()
            .map(|binding| binding.session_id.as_str());
        let reserved_session_ids: HashSet<_> = self
            .board
            .panels
            .iter()
            .filter(|candidate| candidate.id != panel_id && candidate.kind == panel.kind)
            .filter_map(horizon_core::Panel::session_id)
            .collect();
        self.session_catalog
            .recent_for(panel.kind, cwd.as_deref())
            .into_iter()
            .filter(|session| {
                Some(session.session_id.as_str()) != current_session_id
                    && !reserved_session_ids.contains(session.session_id.as_str())
            })
            .map(horizon_core::AgentSessionRecord::into_binding)
            .collect()
    }

    pub(super) fn rebind_and_restart_panel_session(&mut self, panel_id: PanelId, binding: AgentSessionBinding) -> bool {
        let Some(panel) = self.board.panel(panel_id) else {
            return false;
        };
        if horizon_core::saved_session_deletion_pending(binding.kind, &binding.session_id)
            || panel.kind != binding.kind
            || self.board.panels.iter().any(|candidate| {
                candidate.id != panel_id
                    && candidate.kind == binding.kind
                    && candidate.session_id() == Some(binding.session_id.as_str())
            })
        {
            return false;
        }
        let Some(panel) = self.board.panel_mut(panel_id) else {
            return false;
        };

        panel.resume = PanelResume::Session {
            session_id: binding.session_id.clone(),
        };
        panel.set_session_binding(Some(binding));
        self.attention.mark_rebound_restart(panel_id);
        self.panel_restarts.cancel(panel_id);
        self.queue_panel_restart_without_notice(panel_id);
        true
    }
}

fn runtime_state_selection_was_restored(board: &Board, runtime_state: &horizon_core::RuntimeState) -> bool {
    runtime_state
        .active_workspace_local_id
        .as_ref()
        .is_some_and(|local_id| {
            board
                .active_workspace
                .and_then(|workspace_id| board.workspace(workspace_id))
                .is_some_and(|workspace| workspace.local_id == *local_id)
        })
        || runtime_state.focused_panel_local_id.as_ref().is_some_and(|local_id| {
            board
                .focused
                .and_then(|panel_id| board.panel(panel_id))
                .is_some_and(|panel| panel.local_id == *local_id)
        })
}

#[cfg(test)]
mod tests;

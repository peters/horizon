mod agent_status;
mod arrangement;
mod empty_workspace;
mod geometry;
mod shutdown;
mod workspaces;

pub use arrangement::{
    WorkspaceAlignment, WorkspaceTidy, WorkspaceTidyGeometry, WorkspaceTidyPlacement, plan_workspace_tidy_row,
};
use shutdown::FORCED_BROWSER_SHUTDOWN_WAIT;
pub use shutdown::{ForcedBrowserShutdownStatus, OrphanedRemoteHold, ShutdownProgress};
pub use workspaces::{MAX_PENDING_RECENT_FOLDER_EVENTS, RecentFolderEvent};

use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::error::{Error, Result};
use crate::panel::{Panel, PanelId, PanelKind, PanelOptions, PanelProcessActivity, PanelProcessOutput};
use crate::runtime_state::{PanelState, RuntimeState};
use crate::terminal::{OutputWake, Terminal};
use crate::workspace::{Workspace, WorkspaceId};

const PANEL_CHROME_PAD: f32 = 8.0;
const PANEL_CHROME_TITLEBAR: f32 = 34.0;
const TERMINAL_PANEL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
const BROWSER_PANEL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
fn vec2_eq(left: [f32; 2], right: [f32; 2]) -> bool {
    (left[0] - right[0]).abs() <= f32::EPSILON && (left[1] - right[1]).abs() <= f32::EPSILON
}

fn panel_restore_options(
    panel_state: &PanelState,
    transcript_root: Option<&Path>,
    browser_config: &crate::browser::BrowserConfig,
) -> PanelOptions {
    let mut options = panel_state.to_panel_options(browser_config);
    options.transcript_root = transcript_root.map(Path::to_path_buf);
    let attaches_tmux = crate::place::attaches_a_tmux_session(
        panel_state
            .ssh_connection
            .as_ref()
            .and_then(|conn| conn.remote_command.as_deref()),
    );
    options.restore_as_disconnected_snapshot =
        transcript_root.is_some() && panel_state.kind == PanelKind::Ssh && !attaches_tmux;
    options
}

fn panel_restore_label(panel_state: &PanelState) -> String {
    if panel_state.name.is_empty() {
        panel_state.kind.display_name().to_string()
    } else {
        format!("'{}'", panel_state.name)
    }
}

/// Predefined layout arrangements for panels inside a workspace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub enum WorkspaceLayout {
    /// Single column, panels stacked top-to-bottom.
    Rows,
    /// Single row, panels side by side.
    Columns,
    /// Square-ish grid (auto columns).
    #[default]
    Grid,
}

impl WorkspaceLayout {
    pub const ALL: [Self; 3] = [Self::Rows, Self::Columns, Self::Grid];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Rows => "Rows",
            Self::Columns => "Columns",
            Self::Grid => "Grid",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceDockSide {
    Left,
    Right,
    Above,
    Below,
}

pub struct Board {
    pub panels: Vec<Panel>,
    pub workspaces: Vec<Workspace>,
    pub cloud_groups: crate::runtime_state::cloud_groups::CloudGroupsState,
    /// Browser panels already removed from the board whose exact Chrome
    /// process is still retiring. Global shutdown must inherit these signals
    /// instead of losing them in detached cleanup work.
    retired_browser_shutdown_signals: Vec<shutdown::RetiredBrowserShutdown>,
    /// OSC 52 copies terminal panels made, collected every output pass so a
    /// copy is never tied to the pass that observed activity.
    pending_clipboard_writes: Vec<crate::terminal::ClipboardWrite>,
    pending_recent_folder_events: VecDeque<RecentFolderEvent>,
    /// Providers of remote sessions whose teardown finished without the
    /// driver establishing the release. Each entry keeps counting against
    /// that provider's `max_sessions` for the rest of this run, independent
    /// of teardown cleanup, so a slot the provider may still hold is never
    /// handed out again on Horizon's own authority.
    unreleased_remote_holds: Vec<UnreleasedRemoteHold>,
    retained_empty_workspaces: HashSet<WorkspaceId>,
    /// Panels kept off screen only while their cloud's disposal is shown. Saved state
    /// keeps them as they were, so quitting meanwhile never persists them as hidden.
    hidden_for_disposal: HashSet<PanelId>,
    pub focused: Option<PanelId>,
    pub active_workspace: Option<WorkspaceId>,
    /// Panels created via [`Self::create_panel_waiting`] whose preparation and
    /// PTY spawn have not yet been handed off to the coordination worker.
    pending_starts: Vec<crate::panel::StartRequest>,
    /// Window wake callback shared with every terminal panel on the board.
    output_wake: Option<OutputWake>,
    next_panel_id: u64,
    next_workspace_id: u64,
}

/// A remote teardown that finished without an established release, kept so
/// the provider (by name and by cross-instance identity) stays counted.
#[derive(Clone, Debug)]
pub(crate) struct UnreleasedRemoteHold {
    pub(crate) provider: String,
    pub(crate) quota_key: Option<String>,
    pub(crate) recovery: Option<browserctl_core::RemoteAllocation>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoardProcessOutput {
    pub activity: PanelProcessActivity,
    pub cwd_changed: bool,
    pub persisted_state_changed: bool,
}

impl Board {
    #[must_use]
    pub fn new() -> Self {
        Self {
            panels: Vec::new(),
            workspaces: Vec::new(),
            cloud_groups: crate::runtime_state::cloud_groups::CloudGroupsState::default(),
            retired_browser_shutdown_signals: Vec::new(),
            pending_clipboard_writes: Vec::new(),
            pending_recent_folder_events: VecDeque::new(),
            unreleased_remote_holds: Vec::new(),
            retained_empty_workspaces: HashSet::new(),
            hidden_for_disposal: HashSet::new(),
            focused: None,
            active_workspace: None,
            pending_starts: Vec::new(),
            output_wake: None,
            next_panel_id: 1,
            next_workspace_id: 1,
        }
    }

    /// Build a board from a YAML config.
    ///
    /// # Errors
    ///
    /// Returns an error if the generated runtime state cannot be restored.
    pub fn from_config(config: &Config) -> Result<Self> {
        Self::from_runtime_state(&RuntimeState::from_config(config))
    }

    /// Build a board from a persisted runtime state snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error if the runtime state cannot be restored.
    pub fn from_runtime_state(state: &RuntimeState) -> Result<Self> {
        Self::from_runtime_state_with_transcripts(state, None)
    }

    /// Build a board from a persisted runtime state snapshot and optional transcript root.
    ///
    /// # Errors
    ///
    /// Returns an error if the runtime state cannot be restored.
    pub fn from_runtime_state_with_transcripts(state: &RuntimeState, transcript_root: Option<&Path>) -> Result<Self> {
        Self::from_runtime_state_with_resume_limit(state, transcript_root, crate::agent_work::configured_resume_limit())
    }

    /// Build a board from a persisted runtime state snapshot and optional transcript
    /// root, deferring terminal/agent preparation and PTY spawning to a worker.
    ///
    /// # Errors
    ///
    /// Returns an error if the runtime state cannot be restored.
    pub fn from_runtime_state_waiting(state: &RuntimeState, transcript_root: Option<&Path>) -> Result<Self> {
        Self::from_runtime_state_waiting_with_resume_limit(
            state,
            transcript_root,
            crate::agent_work::configured_resume_limit(),
        )
    }

    /// Build a waiting board from a persisted runtime state snapshot with an
    /// explicit unattended work-resume budget shared across its background starts.
    ///
    /// # Errors
    ///
    /// Returns an error if the runtime state cannot be restored.
    pub fn from_runtime_state_waiting_with_resume_limit(
        state: &RuntimeState,
        transcript_root: Option<&Path>,
        maximum: usize,
    ) -> Result<Self> {
        Self::restore_runtime_state(state, transcript_root, maximum, true)
    }

    /// Restore with a maximum number of unattended work continuations.
    /// A zero limit asks for confirmation for every otherwise eligible panel.
    ///
    /// # Errors
    /// Returns an error if the runtime state cannot be restored.
    pub fn from_runtime_state_with_resume_limit(
        state: &RuntimeState,
        transcript_root: Option<&Path>,
        maximum: usize,
    ) -> Result<Self> {
        Self::restore_runtime_state(state, transcript_root, maximum, false)
    }

    fn restore_runtime_state(
        state: &RuntimeState,
        transcript_root: Option<&Path>,
        maximum: usize,
        waiting: bool,
    ) -> Result<Self> {
        state.validate_remote_references()?;
        let _budget = crate::agent_work::RestoreBudget::new(maximum);
        let shared_budget = waiting.then(|| Arc::new(AtomicUsize::new(maximum)));
        let mut board = Self::new();

        for workspace_state in &state.workspaces {
            let ws_id = board.create_workspace_record(workspace_state);
            for panel_state in &workspace_state.panels {
                let options = panel_restore_options(panel_state, transcript_root, &state.browser);
                if crate::runtime_state::cloud_groups::managed_member(&state.cloud_groups, &panel_state.local_id) {
                    board.create_panel_with(options, ws_id, |id, workspace, opts| {
                        Panel::cloud_placeholder(id, workspace, opts, crate::CloudWait::Unsupported)
                    })?;
                    continue;
                }
                let created = if waiting {
                    board.create_panel_waiting(options, ws_id)
                } else {
                    board.create_panel(options, ws_id)
                };
                if let Ok(panel_id) = created
                    && let Some(panel) = board.panel_mut(panel_id)
                {
                    panel.restore_reading_position(panel_state.reading_position);
                }
                if let Err(error) = created {
                    board.handle_panel_restore_failure(
                        &workspace_state.name,
                        panel_state,
                        ws_id,
                        transcript_root,
                        &state.browser,
                        &error,
                    );
                }
            }
            if let Some(workspace) = board.workspace_mut(ws_id) {
                workspace.layout = workspace_state.layout;
            }
        }
        if let Some(shared_budget) = shared_budget {
            for pending in &mut board.pending_starts {
                pending.restore_budget = Some(Arc::clone(&shared_budget));
            }
        }

        if let Some(local_id) = &state.active_workspace_local_id
            && let Some(workspace_id) = board.workspace_id_by_local_id(local_id)
        {
            board.active_workspace = Some(workspace_id);
        }

        if let Some(local_id) = &state.focused_panel_local_id
            && let Some(panel_id) = board.panel_id_by_local_id(local_id)
            && board.panel(panel_id).is_some_and(|panel| panel.visible)
        {
            board.focused = Some(panel_id);
            board.active_workspace = board.panel_workspace_id(panel_id);
        } else {
            board.focused = board.panels.iter().find(|panel| panel.visible).map(|panel| panel.id);
        }

        board.cloud_groups.clone_from(&state.cloud_groups);
        for local_id in crate::runtime_state::cloud_groups::workspace_ids(&state.cloud_groups) {
            if let Some(workspace) = board.workspace_id_by_local_id(local_id) {
                board.retained_empty_workspaces.insert(workspace);
            }
        }
        Ok(board)
    }

    fn handle_panel_restore_failure(
        &mut self,
        workspace_name: &str,
        panel_state: &PanelState,
        workspace_id: WorkspaceId,
        transcript_root: Option<&Path>,
        browser_config: &crate::browser::BrowserConfig,
        error: &Error,
    ) {
        let panel_label = panel_restore_label(panel_state);
        let error_message = error.to_string();
        tracing::error!(
            workspace = %workspace_name,
            panel = %panel_label,
            error = %error_message,
            "failed to restore panel"
        );

        let options = panel_restore_options(panel_state, transcript_root, browser_config);
        if let Err(placeholder_error) = self.create_failed_restore_panel(options, workspace_id, &error_message) {
            tracing::error!(
                workspace = %workspace_name,
                panel = %panel_label,
                error = %placeholder_error,
                "failed to create restore failure placeholder"
            );
        }
    }

    /// Set the directory of a workspace.
    ///
    /// A panel that runs in the previous directory of the workspace follows the
    /// new directory, so a workspace and its panels keep one directory. A panel
    /// with its own directory keeps it. Returns whether anything changed.
    pub fn set_workspace_directory(&mut self, workspace_id: WorkspaceId, directory: Option<&Path>) -> bool {
        let Some(directory) = directory else {
            return false;
        };
        let Some(previous) = self.workspace(workspace_id).map(|workspace| workspace.cwd.clone()) else {
            return false;
        };
        if previous.as_deref() == Some(directory) {
            return false;
        }
        if let Some(workspace) = self.workspace_mut(workspace_id) {
            workspace.cwd = Some(directory.to_path_buf());
        }
        self.push_recent_folder_event(RecentFolderEvent::Used(directory.to_path_buf()));
        for panel in &mut self.panels {
            if panel.workspace_id == workspace_id {
                panel.follow_workspace_directory(previous.as_deref(), directory);
            }
        }
        true
    }

    /// Live agent panels eligible for off-UI-thread attention and live-session polling.
    #[must_use]
    pub fn watched_agent_panels(&self) -> Vec<crate::agent_work::WatchedAgentPanel> {
        self.panels.iter().filter_map(Panel::watched_agent_panel).collect()
    }

    /// Whether `id` requires an off-UI-thread `WorkStore` or live-PID session check
    /// before its terminal process is restarted.
    #[must_use]
    pub fn panel_needs_restart_session_sync(&self, id: PanelId) -> bool {
        self.panel(id).is_some_and(Panel::needs_restart_session_sync)
    }

    /// Snapshots all watched agent panels plus any exited `target_ids` that still
    /// hold a `WorkStore` launch token, without performing file or process I/O.
    #[must_use]
    pub fn restart_sync_panels(&self, target_ids: &[PanelId]) -> Vec<crate::agent_work::WatchedAgentPanel> {
        let mut panels = self.watched_agent_panels();
        for target_id in target_ids {
            if panels.iter().all(|entry| entry.panel_id != *target_id)
                && let Some(watched) = self.panel(*target_id).and_then(Panel::restart_watched_agent_panel)
            {
                panels.push(watched);
            }
        }
        panels
    }

    /// Synchronizes a live panel's session binding when a lifecycle hook record
    /// authenticated by that launch's `owner_token` reports an in-process
    /// session change (such as `/clear`).
    pub fn sync_observed_work_session(
        &mut self,
        id: PanelId,
        owner_token: &str,
        ledger: &crate::agent_work::TurnLedger,
    ) -> bool {
        if !ledger.heard_an_event() || ledger.session_id.is_empty() {
            return false;
        }
        let Some(kind) = self
            .panel(id)
            .filter(|panel| panel.work_owner_token() == Some(owner_token))
            .map(|panel| panel.kind)
        else {
            return false;
        };
        self.apply_unique_observed_work_session(id, kind, &ledger.session_id, ledger.updated_at_millis, true)
    }

    /// Applies a batch of off-UI-thread `WorkStore` and live-PID session observations,
    /// enforcing per-provider uniqueness and refusing foreign live Claude sessions.
    pub fn apply_polled_agent_sessions(
        &mut self,
        sessions: &[crate::agent_work::ReconciledPanelSession],
        foreign_claude_sessions: &HashSet<String>,
    ) -> bool {
        self.apply_reconciled_sessions_batch(sessions, foreign_claude_sessions, true)
    }

    /// Applies off-UI-thread session observations collected for panels queued to restart.
    pub fn apply_reconciled_sessions_for_restart(
        &mut self,
        sessions: &[crate::agent_work::ReconciledPanelSession],
        foreign_claude_sessions: &HashSet<String>,
    ) -> bool {
        self.apply_reconciled_sessions_batch(sessions, foreign_claude_sessions, false)
    }

    /// Folds pre-teardown live-PID and `WorkStore` session observations captured by
    /// `progress` before terminal processes exited.
    pub fn apply_shutdown_reconciled_sessions(&mut self, progress: &ShutdownProgress) -> bool {
        let Some((sessions, foreign_claude_sessions)) = progress.take_reconciled_sessions() else {
            return false;
        };
        self.apply_reconciled_sessions_batch(&sessions, &foreign_claude_sessions, false)
    }

    fn apply_reconciled_sessions_batch(
        &mut self,
        sessions: &[crate::agent_work::ReconciledPanelSession],
        foreign_claude_sessions: &HashSet<String>,
        require_live_child: bool,
    ) -> bool {
        let mut changed = false;
        for entry in sessions {
            if entry.kind == PanelKind::Claude && foreign_claude_sessions.contains(&entry.session_id) {
                continue;
            }
            let Some(panel_id) = self
                .panel(entry.panel_id)
                .filter(|panel| panel.local_id == entry.local_id && panel.kind == entry.kind)
                .filter(|panel| {
                    entry.from_live_process
                        || entry
                            .work_owner_token
                            .as_deref()
                            .is_some_and(|token| panel.work_owner_token() == Some(token))
                })
                .map(|panel| panel.id)
            else {
                continue;
            };
            changed |= self.apply_unique_observed_work_session(
                panel_id,
                entry.kind,
                &entry.session_id,
                entry.updated_at_millis,
                require_live_child,
            );
        }
        changed
    }

    fn sync_panel_work_session_from_store(&mut self, id: PanelId) -> bool {
        let Some((kind, (session_id, updated_at))) = self
            .panel(id)
            .and_then(|panel| Some((panel.kind, panel.observed_work_session_from_store()?)))
        else {
            return false;
        };
        self.apply_unique_observed_work_session(id, kind, &session_id, updated_at, true)
    }

    fn apply_unique_observed_work_session(
        &mut self,
        id: PanelId,
        kind: PanelKind,
        session_id: &str,
        updated_at_millis: i64,
        require_live_child: bool,
    ) -> bool {
        if self
            .panels
            .iter()
            .any(|candidate| candidate.id != id && candidate.kind == kind && candidate.session_id() == Some(session_id))
        {
            return false;
        }
        self.panel_mut(id).is_some_and(|panel| {
            if require_live_child {
                panel.apply_observed_work_session(session_id, updated_at_millis)
            } else {
                panel.apply_reconciled_session_binding(session_id, updated_at_millis)
            }
        })
    }

    /// Restart a panel's terminal process in-place, preserving identity and
    /// session binding.
    ///
    /// # Errors
    ///
    /// Returns an error if the new terminal cannot be spawned.
    pub fn restart_panel(&mut self, id: PanelId) -> Result<()> {
        if self.panel(id).is_some_and(|panel| {
            crate::runtime_state::cloud_groups::managed_member(&self.cloud_groups, &panel.local_id)
        }) {
            return Err(Error::Config(
                "Reconnect the cloud to attach to its existing remote session".into(),
            ));
        }
        let _ = self.sync_panel_work_session_from_store(id);
        self.restart_panel_presynced(id)
    }

    /// Restarts `id` without reading `WorkStore` or live session registries on
    /// the calling thread, for UI callers that already reconciled off-thread.
    ///
    /// # Errors
    ///
    /// Returns an error if `id` belongs to a managed cloud group or the new
    /// terminal cannot be spawned.
    pub fn restart_panel_presynced(&mut self, id: PanelId) -> Result<()> {
        if self.panel(id).is_some_and(|panel| {
            crate::runtime_state::cloud_groups::managed_member(&self.cloud_groups, &panel.local_id)
        }) {
            return Err(Error::Config(
                "Reconnect the cloud to attach to its existing remote session".into(),
            ));
        }
        self.pending_starts.retain(|pending| pending.id != id);
        let panel = self
            .panels
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| Error::Pty(format!("panel {} not found", id.0)))?;
        panel.restart_inner(false)?;
        if let Some(wake) = &self.output_wake {
            panel.attach_output_wake(wake);
        }
        Ok(())
    }

    /// Begins an asynchronous restart for `id` on the calling thread without
    /// waiting for the previous process or reading disk, returning the
    /// [`crate::panel::RestartRequest`] to execute on a worker thread.
    ///
    /// # Errors
    ///
    /// Returns an error if `id` belongs to a managed cloud group, is not
    /// found, is a retired remote task, or has an invalid work-resume request.
    pub fn begin_panel_restart_presynced(&mut self, id: PanelId) -> Result<Option<crate::panel::RestartRequest>> {
        if self.panel(id).is_some_and(|panel| {
            crate::runtime_state::cloud_groups::managed_member(&self.cloud_groups, &panel.local_id)
        }) {
            return Err(Error::Config(
                "Reconnect the cloud to attach to its existing remote session".into(),
            ));
        }
        self.pending_starts.retain(|pending| pending.id != id);
        let panel = self
            .panels
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| Error::Pty(format!("panel {} not found", id.0)))?;
        panel.begin_restart_presynced()
    }

    /// Swaps a completed background [`crate::panel::PanelRestart`] into its
    /// waiting panel and attaches the board's output wake callback.
    pub fn apply_panel_restart(&mut self, id: PanelId, restart: crate::panel::PanelRestart) -> bool {
        let Some(panel) = self.panels.iter_mut().find(|panel| panel.id == id) else {
            return false;
        };
        if !panel.apply_restart(restart) {
            return false;
        }
        if let Some(wake) = &self.output_wake {
            panel.attach_output_wake(wake);
        }
        true
    }

    pub fn shutdown_terminal_panels(&mut self) {
        let horizon_home = crate::horizon_home::HorizonHome::resolve();
        let user_home = crate::local_store::user_home_dir();
        self.shutdown_terminal_panels_with_homes(Some(horizon_home.root()), user_home.as_deref());
    }

    pub fn shutdown_terminal_panels_with_homes(&mut self, horizon_home: Option<&Path>, user_home: Option<&Path>) {
        let shutdown = self.begin_async_shutdown_with_homes(horizon_home, user_home);
        if !shutdown.wait_for_completion(TERMINAL_PANEL_SHUTDOWN_TIMEOUT) {
            tracing::warn!(
                completed = shutdown.panels_completed(),
                total = shutdown.panel_count(),
                "timed out waiting for panel shutdown"
            );
        }
        let _ = self.apply_shutdown_reconciled_sessions(&shutdown);
        if !shutdown
            .wait_for_browser_shutdown(BROWSER_PANEL_SHUTDOWN_TIMEOUT.saturating_sub(shutdown.started_at().elapsed()))
        {
            tracing::warn!(
                forced_timeout_ms = FORCED_BROWSER_SHUTDOWN_WAIT.as_millis(),
                "failed to terminate all Chrome processes after the shared browser shutdown deadlines"
            );
        }
    }

    /// Begins shutting down all panels asynchronously.
    ///
    /// Sends shutdown signals to every terminal and spawns background threads
    /// to join their event loops. Returns a [`ShutdownProgress`] handle that
    /// can be polled each frame to track completion without blocking the UI.
    pub fn begin_async_shutdown(&mut self) -> ShutdownProgress {
        let horizon_home = crate::horizon_home::HorizonHome::resolve();
        let user_home = crate::local_store::user_home_dir();
        self.begin_async_shutdown_with_homes(Some(horizon_home.root()), user_home.as_deref())
    }

    /// Begins shutting down all panels asynchronously, reconciling live agent
    /// sessions from `horizon_home` and `user_home` on a worker thread before
    /// sending shutdown signals to agent terminals.
    pub fn begin_async_shutdown_with_homes(
        &mut self,
        horizon_home: Option<&Path>,
        user_home: Option<&Path>,
    ) -> ShutdownProgress {
        let completed = Arc::new(AtomicUsize::new(0));
        let mut panel_count = 0;
        let mut browser_shutdown_signals = Vec::new();
        let mut watched_agents = Vec::new();
        let mut deferred_agent_terminals = Vec::new();
        let reconciled_slot: shutdown::ShutdownReconciledSlot = Arc::new(std::sync::Mutex::new(None));

        for panel in &mut self.panels {
            if let Some(watched) = panel.watched_agent_panel()
                && let Some(terminal) = panel.terminal_mut()
                && let Some(deferred) = terminal.take_for_deferred_shutdown()
            {
                panel_count += 1;
                watched_agents.push(watched);
                deferred_agent_terminals.push(deferred);
                continue;
            }
            if let Some(terminal) = panel.terminal_mut()
                && terminal.begin_work_shutdown(&completed)
            {
                panel_count += 1;
            } else {
                panel.request_shutdown();
            }
        }

        if !deferred_agent_terminals.is_empty() {
            let done = Arc::clone(&completed);
            let slot = Arc::clone(&reconciled_slot);
            let horizon_home = horizon_home.map(Path::to_path_buf);
            let user_home = user_home.map(Path::to_path_buf);
            std::thread::spawn(move || {
                if let Some(root) = horizon_home.as_deref() {
                    let store = crate::agent_work::WorkStore::new(root);
                    let poll =
                        crate::agent_work::poll_watched_agent_panels(&store, user_home.as_deref(), &watched_agents);
                    *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some((poll.sessions, poll.foreign_claude_sessions));
                }
                for deferred in deferred_agent_terminals {
                    deferred.start(&done);
                }
            });
        }

        for panel in &mut self.panels {
            if let Some(terminal) = panel.terminal_mut()
                && terminal.begin_async_join(&completed)
            {
                panel_count += 1;
            }
            // Browser drivers tear down Chrome on their own threads; count
            // that teardown in the shutdown progress so the app cannot exit
            // while a driver still holds the profile lock.
            if let Some(signal) = panel.browser_shutdown_signal() {
                panel_count += 1;
                browser_shutdown_signals.push(signal.into());
            }
            if let Some(browser) = panel.browser_mut() {
                for (signal, guard) in browser.take_retiring_shutdown_signals() {
                    panel_count += 1;
                    browser_shutdown_signals.push(shutdown::RetiredBrowserShutdown {
                        signal,
                        _profile_guard: guard,
                    });
                }
            }
        }
        for retired in self.retired_browser_shutdown_signals.drain(..) {
            panel_count += 1;
            browser_shutdown_signals.push(retired);
        }

        // Unreleased holds leave with the teardowns: the progress keeps
        // counting them so a replacement board never sees the quota as free.
        ShutdownProgress::new(
            panel_count,
            completed,
            browser_shutdown_signals,
            std::mem::take(&mut self.unreleased_remote_holds),
        )
        .with_reconciled_sessions(reconciled_slot)
    }

    /// Allocations `provider` may still hold on this board: live remote
    /// panels whose release is not established, closed panels whose teardown
    /// is still retired here without an established release, and teardowns
    /// that finished this run without ever establishing it.
    #[must_use]
    pub fn remote_holds(&self, provider: &str) -> usize {
        self.count_remote_holds(
            |browser| browser.remote_provider() == Some(provider),
            |signal| signal.remote_provider() == Some(provider),
            |held| held.provider == provider,
        )
    }

    /// Allocations counted against one provider identity shared across
    /// Horizon instances (the quota key), whichever provider name the
    /// configuration gives it now.
    #[must_use]
    pub fn remote_holds_for_key(&self, key: &str) -> usize {
        self.count_remote_holds(
            |browser| browser.remote_quota_key() == Some(key),
            |signal| signal.remote_quota_key() == Some(key),
            |held| held.quota_key.as_deref() == Some(key),
        )
    }

    fn count_remote_holds(
        &self,
        live: impl Fn(&crate::browser::BrowserPanelState) -> bool,
        retired: impl Fn(&crate::browser::BrowserShutdownSignal) -> bool,
        unreleased: impl Fn(&UnreleasedRemoteHold) -> bool,
    ) -> usize {
        let live_count = self
            .panels
            .iter()
            .filter_map(|panel| panel.browser())
            .filter(|browser| live(browser) && browser.holds_remote_allocation())
            .count();
        let retired_count = self
            .retired_browser_shutdown_signals
            .iter()
            .filter(|entry| retired(&entry.signal) && entry.signal.holds_remote_allocation())
            .count();
        let unreleased_count = self
            .unreleased_remote_holds
            .iter()
            .filter(|held| {
                unreleased(held)
                    && !held
                        .recovery
                        .as_ref()
                        .is_some_and(browserctl_core::RemoteAllocation::is_released)
            })
            .count();
        live_count + retired_count + unreleased_count
    }

    /// Drop finished teardowns, remembering the provider of any remote
    /// session whose release was never established so it keeps counting
    /// without keeping cleanup polling alive.
    fn sweep_retired_browser_shutdowns(&mut self) {
        self.unreleased_remote_holds.retain(|hold| {
            !hold
                .recovery
                .as_ref()
                .is_some_and(browserctl_core::RemoteAllocation::is_released)
        });
        let (complete, pending): (Vec<_>, Vec<_>) = self
            .retired_browser_shutdown_signals
            .drain(..)
            .partition(|retired| retired.signal.is_complete());
        self.retired_browser_shutdown_signals = pending;
        let completed_any = !complete.is_empty();
        for retired in complete {
            let signal = retired.signal;
            if signal.holds_remote_allocation()
                && let Some(provider) = signal.remote_provider()
            {
                tracing::warn!(target: "browser", provider, "remote session ended without an established release; it keeps counting against the provider's limit");
                self.unreleased_remote_holds.push(UnreleasedRemoteHold {
                    provider: provider.to_string(),
                    quota_key: signal.remote_quota_key().map(str::to_string),
                    recovery: signal.remote_recovery(),
                });
            }
        }
        if completed_any {
            crate::browser::prune_idle_closing_profiles();
        }
    }

    /// Attaches the window wake callback to all terminal panels and retains it
    /// for panels created later in this session.
    pub fn attach_output_wake(&mut self, wake: &OutputWake) {
        self.output_wake = Some(Arc::clone(wake));
        for panel in &self.panels {
            panel.attach_output_wake(wake);
        }
    }

    /// Drain pending output from all panels. Returns `true` if any panel had activity.
    #[profiling::function]
    pub fn process_output(&mut self) -> BoardProcessOutput {
        self.sweep_retired_browser_shutdowns();
        self.process_panels(false)
    }

    /// Takes the events of the terminals whose program sent one, for a window
    /// that draws no frame. A panel with no event costs one load. A copy that
    /// a program asked for stays with its terminal until a frame takes it, so
    /// nothing reaches the clipboard here.
    pub fn process_unread_output(&mut self) -> BoardProcessOutput {
        self.process_panels(true)
    }

    fn process_panels(&mut self, unread_only: bool) -> BoardProcessOutput {
        let mut output = BoardProcessOutput::default();
        for panel in &mut self.panels {
            if unread_only && !panel.terminal().is_some_and(Terminal::has_unread_event) {
                continue;
            }
            let panel_output: PanelProcessOutput = panel.process_output_with(!unread_only);
            output.activity.terminal |= panel_output.activity.terminal;
            output.activity.browser |= panel.visible && panel_output.activity.browser;
            output.activity.answered_query |= panel_output.activity.answered_query;
            output.cwd_changed |= panel_output.cwd_changed;
            output.persisted_state_changed |= panel_output.persisted_state_changed;
            if !unread_only && let Some(terminal) = panel.terminal_mut() {
                self.pending_clipboard_writes.extend(terminal.take_clipboard_writes());
            }
            if unread_only && panel.kind.is_agent() && panel_output.activity.terminal {
                panel.agent_status = panel.detect_agent_status();
            }
        }
        // Working-status refresh runs every frame: the per-panel check is a
        // cheap timestamp compare for quiet panels, and the screen scan only
        // happens for panels with new output this frame.
        if unread_only {
            self.expire_stale_agent_status();
        } else {
            self.update_agent_status();
        }
        output
    }

    /// OSC 52 copy requests terminal panels made since the last call. Output
    /// passes collect them from every terminal, so a copy made before the first
    /// pass, or drained by a caller that ignores it, is still returned here.
    pub fn take_terminal_clipboard_writes(&mut self) -> Vec<crate::terminal::ClipboardWrite> {
        std::mem::take(&mut self.pending_clipboard_writes)
    }

    /// Whether a browser removed from the board still has process or profile
    /// cleanup in flight. The UI must keep polling output even when no panels
    /// remain so completion can be observed and retired state released.
    #[must_use]
    pub fn has_pending_browser_cleanup(&self) -> bool {
        !self.retired_browser_shutdown_signals.is_empty()
    }

    pub fn focus(&mut self, id: PanelId) {
        let Some(workspace_id) = self.panel_workspace_id(id) else {
            return;
        };
        let _ = self.set_panel_visible(id, true);
        self.focused = Some(id);
        self.active_workspace = Some(workspace_id);
    }

    pub fn focus_workspace(&mut self, id: WorkspaceId) {
        self.active_workspace = Some(id);
        self.focused = self.workspace(id).and_then(|workspace| {
            workspace
                .panels
                .iter()
                .rev()
                .copied()
                .find(|panel_id| self.panel(*panel_id).is_some_and(|panel| panel.visible))
        });
    }

    #[must_use]
    pub fn workspace(&self, id: WorkspaceId) -> Option<&Workspace> {
        self.workspaces.iter().find(|workspace| workspace.id == id)
    }

    pub fn workspace_mut(&mut self, id: WorkspaceId) -> Option<&mut Workspace> {
        self.workspaces.iter_mut().find(|workspace| workspace.id == id)
    }

    #[must_use]
    pub fn panel(&self, id: PanelId) -> Option<&Panel> {
        self.panels.iter().find(|panel| panel.id == id)
    }

    pub fn panel_mut(&mut self, id: PanelId) -> Option<&mut Panel> {
        self.panels.iter_mut().find(|panel| panel.id == id)
    }

    /// Takes a showing panel off screen for its cloud's disposal, and its focus with it.
    /// Returns whether it was showing. Saved state is unaffected; see [`Self::end_disposal_hiding`].
    pub fn hide_for_disposal(&mut self, id: PanelId) -> bool {
        let Some(panel) = self.panel_mut(id).filter(|panel| panel.visible) else {
            return false;
        };
        panel.visible = false;
        self.hidden_for_disposal.insert(id);
        if self.focused == Some(id) {
            self.focused = None;
        }
        true
    }

    /// Ends [`Self::hide_for_disposal`], showing the panel again when `show`.
    pub fn end_disposal_hiding(&mut self, id: PanelId, show: bool) {
        if self.hidden_for_disposal.remove(&id)
            && show
            && let Some(panel) = self.panel_mut(id)
        {
            panel.visible = true;
        }
    }

    /// Whether the panel is off screen only for its cloud's disposal.
    #[must_use]
    pub fn is_hidden_for_disposal(&self, id: PanelId) -> bool {
        self.hidden_for_disposal.contains(&id)
    }

    #[must_use]
    pub fn panel_workspace_id(&self, id: PanelId) -> Option<WorkspaceId> {
        self.panel(id).map(|panel| panel.workspace_id)
    }

    #[must_use]
    pub fn workspace_id_by_local_id(&self, local_id: &str) -> Option<WorkspaceId> {
        self.workspaces
            .iter()
            .find(|workspace| workspace.local_id == local_id)
            .map(|workspace| workspace.id)
    }

    #[must_use]
    pub fn panel_id_by_local_id(&self, local_id: &str) -> Option<PanelId> {
        self.panels
            .iter()
            .find(|panel| panel.local_id == local_id)
            .map(|panel| panel.id)
    }
}

impl Default for Board {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;

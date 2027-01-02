mod agent_sessions;
mod binding_bootstrap;
mod claude_live_sessions;
pub(crate) mod cloud_groups;
mod models;
mod session_display;
mod versioning;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::board::Board;
use crate::config::{Config, WindowConfig};
use crate::error::{Error, Result};
use crate::layout::workspace_slot_width;
use crate::panel::PanelKind;
use crate::terminal::Terminal;
use crate::view::CanvasViewState;
use models::valid_local_id;

pub(crate) use agent_sessions::load_sessions_of_home;
pub use agent_sessions::{
    AgentSessionBootstrapCatalog, AgentSessionCatalog, AgentSessionDeletionCleanupWarning, AgentSessionDeletionFailure,
    AgentSessionDeletionRecovery, AgentSessionDeletionReport, AgentSessionDeletionReservation, AgentSessionRecord,
    reserve_saved_session_deletions, saved_session_deletion_pending,
};
pub use binding_bootstrap::WorkStoreRepairOutcome;
pub(crate) use claude_live_sessions::live_claude_session_ids_in;
pub(crate) use claude_live_sessions::snapshot_live_claude_sessions_in;
pub use claude_live_sessions::{
    LiveClaudePanelProbe, LiveClaudeRegistrySnapshot, LivePanelProcess, claude_session_transcript_exists,
    live_claude_session_ids, live_claude_session_ids_for_horizon_root,
};
/// What a saved panel records about its browser: the profile it used, the
/// backend that served it, and the browser host of another machine when one
/// served the page, so a restart puts the panel back on that host and profile.
fn browser_profile_state(browser: &crate::browser::BrowserPanelState, hidden: bool) -> BrowserProfileState {
    BrowserProfileState {
        session_id: browser.shared_profile_id().map(str::to_string),
        root: browser.profile_root_for_persistence().map(Path::to_path_buf),
        backend: Some(browser.backend()),
        hidden,
        remote_target: browser.remote_target().map(str::to_string),
        host: browser.remote_host_target().map(|ssh_target| BrowserHostState {
            ssh_target: ssh_target.to_string(),
            profile: browser.remote_host_profile().map(str::to_string),
        }),
        route: browser.route(),
    }
}

pub use models::{
    AgentSessionBinding, AgentSessionKey, BrowserHostState, BrowserProfileState, DetachedWorkspaceState, PanelState,
    PanelTemplateRef, RemoteWorkspaceReference, WorkspaceState, WorkspaceTemplateRef,
};

const RUNTIME_STATE_VERSION: u32 = 3;
const DEFAULT_ROWS: u16 = 24;
const DEFAULT_COLS: u16 = 80;
const MAX_CLAUDE_SESSION_FILES: usize = 64;
const MAX_PI_SESSION_FILES: usize = 128;
const CLAUDE_SESSION_HEAD_LINE_LIMIT: usize = 48;
const CLAUDE_SESSION_TAIL_LINE_LIMIT: usize = 24;
const CLAUDE_SESSION_TAIL_BYTES: u64 = 32 * 1024;
const PI_SESSION_HEAD_LINE_LIMIT: usize = 64;
const PI_SESSION_TAIL_LINE_LIMIT: usize = 64;
const PI_SESSION_TAIL_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct RuntimeState {
    #[serde(default = "legacy_runtime_version", with = "versioning")]
    pub version: u32,
    pub window: Option<WindowConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_view: Option<CanvasViewState>,
    #[serde(default, skip_serializing)]
    pub pan_offset: Option<[f32; 2]>,
    /// The view of each board that the root window shows, with the workspace
    /// frames that the restore is relative to. `canvas_view` stays the raw view
    /// of the local board for a state without this field.
    #[serde(default, skip_serializing_if = "crate::view_restore::BoardViewsState::is_empty")]
    pub board_views: crate::view_restore::BoardViewsState,
    pub active_workspace_local_id: Option<String>,
    pub focused_panel_local_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detached_workspaces: Vec<DetachedWorkspaceState>,
    pub workspaces: Vec<WorkspaceState>,
    pub cloud_groups: cloud_groups::CloudGroupsState,
    /// Browser config injected by the app before restore. Core-only board
    /// snapshots store a default placeholder because a [`Board`] does not
    /// own the config that created it.
    #[serde(default)]
    pub browser: crate::browser::BrowserConfig,
}

impl RuntimeState {
    #[must_use]
    pub fn from_config(config: &Config) -> Self {
        let mut next_workspace_x = 0.0;
        let mut workspaces: Vec<_> = config
            .workspaces
            .iter()
            .enumerate()
            .map(|(workspace_index, workspace)| {
                let resolved_position = workspace.position.unwrap_or([next_workspace_x, 40.0]);
                next_workspace_x = next_workspace_x.max(resolved_position[0] + workspace_slot_width());
                WorkspaceState::from_config(workspace_index, workspace, resolved_position)
            })
            .collect();
        apply_template_browser_route(config, &mut workspaces);

        Self {
            version: RUNTIME_STATE_VERSION,
            window: None,
            canvas_view: None,
            pan_offset: None,
            board_views: crate::view_restore::BoardViewsState::default(),
            active_workspace_local_id: None,
            focused_panel_local_id: None,
            detached_workspaces: Vec::new(),
            workspaces,
            cloud_groups: cloud_groups::CloudGroupsState::default(),
            browser: config.browser.clone(),
        }
    }

    /// Load a persisted runtime state file if it exists.
    ///
    /// # Errors
    ///
    /// Returns an error if the state file exists but cannot be read or parsed,
    /// or its version is newer than this binary supports. Loading never rewrites
    /// the source file, including when migration fails.
    pub fn load(path: &Path) -> Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }

        let content = std::fs::read_to_string(path)?;
        Self::from_yaml(&content).map(Some)
    }

    /// Parse a runtime state snapshot from YAML and bring it to the current version.
    ///
    /// # Errors
    ///
    /// Returns an error if the snapshot cannot be parsed or validated, or its
    /// version is newer than this binary supports.
    pub fn from_yaml(content: &str) -> Result<Self> {
        let content = crate::retired_panel_kinds::without_retired(content);
        serde_yaml::from_str::<Self>(content.as_ref())
            .map_err(|error| Error::State(error.to_string()))?
            .into_current()
    }

    /// Validate a decoded snapshot and bring it to the current version, the
    /// same way for every store that it was read from.
    pub(crate) fn into_current(mut self) -> Result<Self> {
        self.validate_remote_references()?;
        self.ensure_local_ids();
        self.migrate_canvas_view();
        self.version = RUNTIME_STATE_VERSION;
        Ok(self)
    }

    /// Serialize this runtime state to YAML.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization fails or the state version is unsupported.
    pub fn to_yaml(&self) -> Result<String> {
        self.validate_remote_references()?;
        serde_yaml::to_string(self).map_err(|error| Error::State(error.to_string()))
    }

    #[must_use]
    pub fn window_or<'a>(&'a self, fallback: &'a WindowConfig) -> &'a WindowConfig {
        self.window.as_ref().unwrap_or(fallback)
    }

    #[must_use]
    pub fn canvas_view_or_default(&self) -> CanvasViewState {
        self.canvas_view
            .or_else(|| self.pan_offset.map(CanvasViewState::from_legacy_pan_offset))
            .unwrap_or_default()
            .clamped()
    }

    #[must_use]
    pub fn has_persisted_canvas_view(&self) -> bool {
        self.canvas_view.is_some() || self.pan_offset.is_some()
    }

    pub fn ensure_local_ids(&mut self) {
        // Remote-bearing snapshots require complete identities. Never repair away
        // an invalid binding before the load/save/restore validation boundary.
        if self.has_remote_references() {
            return;
        }
        if self.version == 0 {
            self.version = RUNTIME_STATE_VERSION;
        }

        let mut reserved_panel_local_ids = self
            .workspaces
            .iter()
            .flat_map(|workspace| &workspace.panels)
            .filter(|panel| !panel.local_id.is_empty())
            .map(|panel| panel.local_id.clone())
            .collect::<HashSet<_>>();
        let mut seen_panel_local_ids = HashSet::new();

        for workspace in &mut self.workspaces {
            if workspace.local_id.is_empty() {
                workspace.local_id = new_local_id();
            }
            for panel in &mut workspace.panels {
                if panel.local_id.is_empty() {
                    panel.local_id = reserve_new_local_id(&mut reserved_panel_local_ids);
                    seen_panel_local_ids.insert(panel.local_id.clone());
                } else if !seen_panel_local_ids.insert(panel.local_id.clone()) {
                    // Focus restoration resolves the first matching panel.
                    // Keep that identity stable and repair later duplicates.
                    panel.local_id = reserve_new_local_id(&mut reserved_panel_local_ids);
                    seen_panel_local_ids.insert(panel.local_id.clone());
                }
            }
        }
    }

    fn has_remote_references(&self) -> bool {
        self.workspaces.iter().any(|workspace| {
            workspace.remote_workspace.is_some()
                || workspace.panels.iter().any(|panel| panel.remote_workspace.is_some())
        })
    }

    /// Validate client references without provider I/O or ownership adoption.
    /// # Errors
    /// Remote-bearing snapshots require version 3, unique stable identities and
    /// SSH views with no local agent resume or incompatible workspace reference.
    pub fn validate_remote_references(&self) -> Result<()> {
        if !self.has_remote_references() {
            return Ok(());
        }
        if self.version != RUNTIME_STATE_VERSION {
            return Err(Error::State("remote references require runtime state version 3".into()));
        }
        let mut workspace_ids = HashSet::new();
        let mut panel_ids = HashSet::new();
        for workspace in &self.workspaces {
            if !valid_local_id(&workspace.local_id) || !workspace_ids.insert(&workspace.local_id) {
                return Err(Error::State(
                    "invalid or duplicate remote-view workspace identity".into(),
                ));
            }
            for panel in &workspace.panels {
                if !valid_local_id(&panel.local_id) || !panel_ids.insert(&panel.local_id) {
                    return Err(Error::State("invalid or duplicate remote-view panel identity".into()));
                }
                if workspace.remote_workspace.is_some() && panel.remote_workspace != workspace.remote_workspace {
                    return Err(Error::State("remote panel reference differs from its workspace".into()));
                }
                if panel.remote_workspace.is_some() {
                    RemoteWorkspaceReference::validate_client_panel(
                        &panel.local_id,
                        panel.kind,
                        &panel.resume,
                        panel.session_binding.as_ref(),
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Give copied browser panels fresh manifest and profile identities.
    /// Manifests use panel local IDs; profiles use the persisted session ID,
    /// falling back to the panel local ID for legacy standalone panels.
    /// Rekey shared groups together so a copied session preserves membership
    /// without sharing or removing its source session's files.
    pub(crate) fn regenerate_browser_local_ids(&mut self) {
        let mut groups: std::collections::HashMap<_, _> = self
            .workspaces
            .iter()
            .flat_map(|workspace| &workspace.panels)
            .filter(|panel| panel.kind == PanelKind::Browser)
            .map(|panel| (panel.local_id.clone(), new_local_id()))
            .collect();
        for workspace in &mut self.workspaces {
            for panel in &mut workspace.panels {
                if panel.kind != PanelKind::Browser {
                    continue;
                }
                if let Some(profile) = &mut panel.browser_profile
                    && let Some(session_id) = &mut profile.session_id
                    && !crate::browser::is_persistent_profile(session_id)
                {
                    session_id.clone_from(groups.entry(session_id.clone()).or_insert_with(new_local_id));
                }
                let replacement = groups
                    .entry(panel.local_id.clone())
                    .or_insert_with(new_local_id)
                    .clone();
                let old_local_id = std::mem::replace(&mut panel.local_id, replacement);
                if self.focused_panel_local_id.as_deref() == Some(old_local_id.as_str()) {
                    self.focused_panel_local_id.clone_from(&Some(panel.local_id.clone()));
                }
            }
        }
    }

    pub fn migrate_canvas_view(&mut self) {
        self.canvas_view = Some(self.canvas_view_or_default());
        self.pan_offset = None;
    }

    #[must_use]
    pub fn panel_count(&self) -> usize {
        self.workspaces.iter().map(|workspace| workspace.panels.len()).sum()
    }

    #[must_use]
    pub fn from_board(board: &Board, window: WindowConfig, canvas_view: CanvasViewState) -> Self {
        Self::from_board_with_detached_workspaces(board, window, canvas_view, Vec::new())
    }

    #[must_use]
    pub fn from_board_with_detached_workspaces(
        board: &Board,
        window: WindowConfig,
        canvas_view: CanvasViewState,
        mut detached_workspaces: Vec<DetachedWorkspaceState>,
    ) -> Self {
        let workspaces: Vec<WorkspaceState> = board
            .workspaces
            .iter()
            .filter_map(|workspace| {
                let panels: Vec<PanelState> = workspace
                    .panels
                    .iter()
                    .filter_map(|panel_id| board.panel(*panel_id))
                    .filter(|panel| !panel.transient && panel.device().is_none_or(|device| !device.is_shared_desktop()))
                    .map(|panel| panel_state_from_board(board, panel))
                    .collect();
                if (workspace.transient || !workspace.panels.is_empty()) && panels.is_empty() {
                    return None;
                }

                Some(WorkspaceState {
                    local_id: workspace.local_id.clone(),
                    remote_workspace: workspace.remote_workspace.clone(),
                    name: workspace.name.clone(),
                    cwd: workspace.cwd.as_ref().map(|path| path.display().to_string()),
                    place: workspace.place.clone(),
                    position: Some(workspace.position),
                    template: workspace.template.clone(),
                    layout: workspace.layout,
                    panels,
                })
            })
            .collect();
        detached_workspaces.retain(|d| workspaces.iter().any(|w| w.local_id == d.workspace_local_id));

        Self {
            version: RUNTIME_STATE_VERSION,
            window: Some(window),
            canvas_view: Some(canvas_view.clamped()),
            active_workspace_local_id: board
                .active_workspace
                .and_then(|workspace_id| board.workspace(workspace_id))
                .filter(|ws| workspaces.iter().any(|w| w.local_id == ws.local_id))
                .map(|workspace| workspace.local_id.clone()),
            focused_panel_local_id: board
                .focused
                .and_then(|panel_id| board.panel(panel_id))
                .filter(|panel| !panel.transient && panel.device().is_none_or(|device| !device.is_shared_desktop()))
                .map(|panel| panel.local_id.clone()),
            detached_workspaces,
            workspaces,
            cloud_groups: board.cloud_groups.clone(),
            // Save-path placeholder: the app refreshes this field with the
            // current config before any restore uses it.
            browser: crate::browser::BrowserConfig::default(),
            // The app sets the saved views; a board does not own a view.
            ..Self::default()
        }
    }
}

/// New templates enter the restore path after this step. Do not save an
/// unusable route or let a refused browser start on the direct network.
fn apply_template_browser_route(config: &Config, workspaces: &mut [WorkspaceState]) {
    if config.browser_routes.default_route().is_none() {
        return;
    }
    let mut browser = config.browser.clone();
    let profile = config
        .browser_routes
        .apply_to_new_panel(&mut browser, None)
        .map(|()| BrowserProfileState {
            backend: Some(browser.backend),
            route: crate::browser::route::of_config(&browser),
            root: browser.profile_root,
            ..BrowserProfileState::default()
        });
    for workspace in workspaces {
        workspace.panels.retain_mut(|panel| {
            if panel.kind != PanelKind::Browser {
                return true;
            }
            match &profile {
                Ok(profile) => {
                    panel.browser_profile = Some(profile.clone());
                    true
                }
                Err(error) => {
                    tracing::warn!(
                        workspace = %workspace.name,
                        panel = %panel.name,
                        %error,
                        "refused browser panel in workspace template"
                    );
                    false
                }
            }
        });
    }
}

fn panel_state_from_board(board: &Board, panel: &crate::panel::Panel) -> PanelState {
    let terminal = panel.terminal();
    let browser = panel.browser();

    PanelState {
        local_id: panel.local_id.clone(),
        remote_workspace: panel.remote_workspace().cloned(),
        name: panel.title.clone(),
        name_is_custom: Some(panel.name_is_custom()),
        kind: panel.kind,
        view: panel.view_override(),
        text_size: panel
            .conversation_text_size_override()
            .map(crate::panel::ConversationTextSize::percent),
        reading_position: panel.conversation_reading_position(),
        command: panel.launch_command.clone(),
        args: panel.launch_args.clone(),
        cwd: if panel.kind.is_agent() || panel.kind == PanelKind::Ssh {
            panel.launch_cwd.clone()
        } else {
            terminal
                .and_then(Terminal::current_cwd)
                .or_else(|| panel.launch_cwd.clone())
        }
        .map(|path| path.display().to_string()),
        rows: terminal.map_or(DEFAULT_ROWS, Terminal::rows),
        cols: terminal.map_or(DEFAULT_COLS, Terminal::cols),
        resume: panel.resume.clone(),
        work_resume: panel.work_resume.clone(),
        position: Some(panel.layout.position),
        size: Some(panel.layout.size),
        ssh_connection: panel.ssh_connection.clone(),
        session_binding: panel.session_binding.clone(),
        template: panel.template.clone(),
        device_identity: panel.device_identity().cloned(),
        browser_profile: browser
            .map(|browser| browser_profile_state(browser, !panel.visible && !board.is_hidden_for_disposal(panel.id)))
            .or_else(|| {
                panel.disconnected_browser_profile.clone().map(|mut profile| {
                    profile.hidden = !panel.visible && !board.is_hidden_for_disposal(panel.id);
                    profile
                })
            }),
        // `Some("")` is meaningful: Chrome committed its
        // blank startup target, so restore must not fall
        // back to the requested/configured URL.
        browser_url: browser
            .and_then(|browser| browser.committed_url_for_persistence().map(str::to_string))
            .or_else(|| {
                panel
                    .disconnected_browser_profile
                    .as_ref()
                    .and(panel.launch_command.clone())
            }),
    }
}

fn legacy_runtime_version() -> u32 {
    0
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self {
            version: RUNTIME_STATE_VERSION,
            window: None,
            canvas_view: None,
            pan_offset: None,
            board_views: crate::view_restore::BoardViewsState::default(),
            active_workspace_local_id: None,
            focused_panel_local_id: None,
            detached_workspaces: Vec::new(),
            workspaces: Vec::new(),
            cloud_groups: cloud_groups::CloudGroupsState::default(),
            browser: crate::browser::BrowserConfig::default(),
        }
    }
}

#[must_use]
pub fn new_local_id() -> String {
    Uuid::new_v4().to_string()
}

fn reserve_new_local_id(reserved: &mut HashSet<String>) -> String {
    loop {
        let local_id = new_local_id();
        if reserved.insert(local_id.clone()) {
            return local_id;
        }
    }
}

/// Lexically normalize a configured cwd so equivalent spellings match in
/// history lookups: `~` expands, and trailing or duplicate separators plus
/// interior `.` components fold. Parent components and symlinks remain unresolved.
fn normalize_cwd(cwd: Option<&str>) -> Option<String> {
    cwd.map(Config::expand_tilde)
        .map(|path| path.components().collect::<PathBuf>())
        .map(|path| path.display().to_string())
}

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::error::{Error, Result};
use crate::layout::WS_COLLISION_GAP;
use crate::panel::{DEFAULT_PANEL_SIZE, Panel, PanelId, PanelOptions};
use crate::place::{WorkspacePlace, extract_managed_tmux_session};
use crate::runtime_state::{WorkspaceState, cloud_groups};
use crate::workspace::{Workspace, WorkspaceId};

use super::arrangement::rects_overlap;
use super::{Board, WorkspaceDockSide, vec2_eq};

/// Maximum number of recent-folder events buffered on [`Board`] before the
/// oldest entry is dropped. Keeps memory bounded for tests, tools, and
/// windowless loops that never drain the queue.
pub const MAX_PENDING_RECENT_FOLDER_EVENTS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecentFolderEvent {
    Used(PathBuf),
    Closed(PathBuf),
}

impl RecentFolderEvent {
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Used(path) | Self::Closed(path) => path.as_path(),
        }
    }
}

impl Board {
    /// Queue a recent-folder event, coalescing any earlier pending event for
    /// the same path and dropping the oldest event if the queue is full.
    pub(super) fn push_recent_folder_event(&mut self, event: RecentFolderEvent) {
        let target = event.path();
        self.pending_recent_folder_events
            .retain(|existing| existing.path() != target);
        if self.pending_recent_folder_events.len() >= MAX_PENDING_RECENT_FOLDER_EVENTS {
            let _ = self.pending_recent_folder_events.pop_front();
        }
        self.pending_recent_folder_events.push_back(event);
    }

    /// Drain queued recent-folder usage and closure events for off-UI-thread persistence.
    pub fn take_recent_folder_events(&mut self) -> Vec<RecentFolderEvent> {
        self.pending_recent_folder_events.drain(..).collect()
    }

    /// Directories currently assigned to workspaces on the board.
    #[must_use]
    pub fn open_workspace_directories(&self) -> Vec<PathBuf> {
        self.workspaces
            .iter()
            .filter_map(|workspace| workspace.cwd.clone())
            .collect()
    }
    /// Focus the most recently created remaining panel and activate its
    /// workspace; used when the focused panel or selected workspace goes away.
    fn focus_most_recent_panel(&mut self) {
        self.focused = self.panels.last().map(|panel| panel.id);
        if let Some(focused) = self.focused {
            self.active_workspace = self.panel_workspace_id(focused);
        }
    }

    #[must_use]
    pub fn create_workspace(&mut self, name: &str) -> WorkspaceId {
        let id = WorkspaceId(self.next_workspace_id);
        self.next_workspace_id += 1;
        let color_idx = self.workspaces.len();
        let position = self.next_workspace_position();
        let mut ws = Workspace::new(id, name.to_string(), color_idx);
        ws.position = position;
        self.workspaces.push(ws);
        self.retained_empty_workspaces.insert(id);
        self.active_workspace.get_or_insert(id);
        tracing::info!(
            "created workspace '{}' ({}) at [{}, {}]",
            name,
            id.0,
            position[0],
            position[1]
        );
        id
    }

    /// Create a workspace at a specific canvas position.
    #[must_use]
    pub fn create_workspace_at(&mut self, name: &str, position: [f32; 2]) -> WorkspaceId {
        let id = self.create_workspace(name);
        if let Some(ws) = self.workspace_mut(id) {
            ws.position = position;
        }
        id
    }

    /// Ensures at least one workspace exists. Returns the active workspace,
    /// creating a default one if the board has none.
    pub fn ensure_workspace(&mut self) -> WorkspaceId {
        if let Some(id) = self.active_workspace {
            return id;
        }
        if let Some(ws) = self.workspaces.first() {
            let id = ws.id;
            self.active_workspace = Some(id);
            return id;
        }
        let name = format!("Workspace {}", self.workspaces.len() + 1);
        self.create_workspace(&name)
    }

    /// Select an ordinary local workspace for preparation that must not inherit a remote environment.
    pub fn ensure_local_workspace(&mut self, fallback_name: &str) -> WorkspaceId {
        let eligible = |workspace: &&Workspace| {
            if workspace.transient || cloud_groups::contains_workspace(&self.cloud_groups, &workspace.local_id) {
                return false;
            }
            workspace.remote_workspace.is_none()
        };
        if let Some(workspace) = self
            .active_workspace
            .and_then(|id| self.workspace(id).filter(eligible))
            .or_else(|| self.workspaces.iter().find(eligible))
        {
            return workspace.id;
        }
        self.create_workspace(fallback_name)
    }

    /// Create a panel inside a workspace.
    ///
    /// # Errors
    ///
    /// Returns an error if the underlying PTY-backed panel cannot be spawned.
    pub fn create_panel(&mut self, opts: PanelOptions, workspace: WorkspaceId) -> Result<PanelId> {
        self.create_panel_with(opts, workspace, Panel::spawn)
    }

    /// Create a panel immediately on the UI thread, deferring terminal/agent
    /// preparation and PTY spawning to a background worker.
    ///
    /// Call [`Self::take_pending_starts`] to obtain the queued [`crate::panel::StartRequest`]s
    /// and [`Self::apply_panel_start`] once the worker finishes.
    ///
    /// # Errors
    ///
    /// Returns an error if a non-deferred panel cannot be created or the panel's
    /// saved session is currently being deleted.
    pub fn create_panel_waiting(&mut self, mut opts: PanelOptions, workspace: WorkspaceId) -> Result<PanelId> {
        if opts.local_id.is_none() {
            opts.local_id = Some(crate::runtime_state::new_local_id());
        }
        let mut pending_request = None;
        let id = self.create_panel_with_layout(opts, workspace, true, |id, workspace, opts| {
            let local_id = opts.local_id.clone().unwrap_or_else(crate::runtime_state::new_local_id);
            let request = opts
                .waits_for_its_start()
                .then(|| crate::panel::StartRequest::from_options(id, local_id, &opts));
            let panel = Panel::spawn_waiting(id, workspace, opts)?;
            pending_request = request;
            Ok(panel)
        })?;
        if let Some(request) = pending_request {
            self.pending_starts.push(request);
        }
        Ok(id)
    }

    /// Drains pending background panel starts so the UI can dispatch them to
    /// the coordination worker.
    pub fn take_pending_starts(&mut self) -> Vec<crate::panel::StartRequest> {
        std::mem::take(&mut self.pending_starts)
    }

    /// Attaches a completed background [`crate::panel::PanelStart`] to its waiting
    /// panel. Returns `true` if the panel was still on the board; otherwise
    /// `start` is dropped and any spawned child process is terminated cleanly.
    pub fn apply_panel_start(&mut self, id: PanelId, start: crate::panel::PanelStart) -> bool {
        let Some(panel) = self.panels.iter_mut().find(|panel| panel.id == id) else {
            return false;
        };
        if !panel.apply_start(start) {
            return false;
        }
        if let Some(wake) = &self.output_wake {
            panel.attach_output_wake(wake);
        }
        true
    }

    /// Replaces a waiting panel's screen with a startup error when the worker
    /// could not produce a [`crate::panel::PanelStart`].
    pub fn fail_panel_start(&mut self, id: PanelId, error_message: &str) -> bool {
        let Some(panel) = self.panels.iter_mut().find(|panel| panel.id == id) else {
            return false;
        };
        panel.fail_start(error_message)
    }

    pub(super) fn create_failed_restore_panel(
        &mut self,
        opts: PanelOptions,
        workspace: WorkspaceId,
        error_message: &str,
    ) -> Result<PanelId> {
        self.create_panel_with(opts, workspace, |id, workspace, opts| {
            Panel::restore_failure(id, workspace, opts, error_message)
        })
    }

    pub(super) fn create_panel_with(
        &mut self,
        opts: PanelOptions,
        workspace: WorkspaceId,
        spawn_panel: impl FnOnce(PanelId, WorkspaceId, PanelOptions) -> Result<Panel>,
    ) -> Result<PanelId> {
        self.create_panel_with_layout(opts, workspace, true, spawn_panel)
    }

    fn create_panel_with_layout(
        &mut self,
        mut opts: PanelOptions,
        workspace: WorkspaceId,
        apply_layout: bool,
        spawn_panel: impl FnOnce(PanelId, WorkspaceId, PanelOptions) -> Result<Panel>,
    ) -> Result<PanelId> {
        if let Some(reference) = self
            .workspace(workspace)
            .and_then(|workspace| workspace.remote_workspace.as_ref())
        {
            if opts
                .remote_workspace
                .as_ref()
                .is_some_and(|panel_reference| panel_reference != reference)
            {
                return Err(Error::State("remote panel reference differs from its workspace".into()));
            }
            opts.remote_workspace = Some(reference.clone());
        }
        let id = PanelId(self.next_panel_id);
        self.next_panel_id += 1;
        let explicit_position = opts.position.is_some();
        if apply_layout && explicit_position {
            self.set_workspace_layout(workspace, None);
        }
        let workspace_layout = (apply_layout && !explicit_position)
            .then(|| self.workspace_layout_value(workspace))
            .flatten();
        let previous_frame = self.workspace_frame_rect(workspace);

        // Inherit workspace cwd if the panel doesn't specify one.
        if opts.cwd.is_none()
            && let Some(ws) = self.workspace(workspace)
        {
            opts.cwd.clone_from(&ws.cwd);
        }

        let layout_position = opts.position.unwrap_or_else(|| self.default_panel_position(workspace));
        let layout_size = opts.size.unwrap_or(DEFAULT_PANEL_SIZE);
        let visible = opts.visible;
        let mut panel = spawn_panel(id, workspace, opts)?;
        panel.visible = visible;
        panel.move_to(layout_position);
        panel.resize_layout(layout_size);
        if let Some(wake) = &self.output_wake {
            panel.attach_output_wake(wake);
        }
        self.panels.push(panel);

        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == workspace) {
            ws.add_panel(id);
        }
        self.retained_empty_workspaces.remove(&workspace);

        if visible {
            self.focus(id);
        }
        if let Some(layout) = workspace_layout {
            self.apply_workspace_layout(workspace, layout);
        }
        if apply_layout {
            self.resolve_workspace_collisions_after_frame_growth(workspace, previous_frame);
        }

        Ok(id)
    }

    /// Show or hide a panel without stopping its underlying session.
    /// Returns whether the state changed.
    pub fn set_panel_visible(&mut self, id: PanelId, visible: bool) -> bool {
        let Some((workspace_id, was_visible)) = self.panel(id).map(|panel| (panel.workspace_id, panel.visible)) else {
            return false;
        };
        if was_visible == visible {
            return false;
        }
        let previous_frame = self.workspace_frame_rect(workspace_id);
        if let Some(panel) = self.panel_mut(id) {
            panel.visible = visible;
        }
        if visible {
            self.focused = Some(id);
            self.active_workspace = Some(workspace_id);
        } else if self.focused == Some(id) {
            self.focused = self
                .workspace(workspace_id)
                .and_then(|workspace| {
                    workspace
                        .panels
                        .iter()
                        .rev()
                        .copied()
                        .find(|candidate| self.panel(*candidate).is_some_and(|panel| panel.visible))
                })
                .or_else(|| {
                    self.panels
                        .iter()
                        .rev()
                        .find(|panel| panel.visible)
                        .map(|panel| panel.id)
                });
            if let Some(focused) = self.focused {
                self.active_workspace = self.panel_workspace_id(focused);
            }
        }
        self.reflow_workspace_layout(workspace_id);
        if visible {
            self.resolve_workspace_collisions_after_frame_growth(workspace_id, previous_frame);
        }
        true
    }

    /// Browser sessions that ended or failed, including stopped remote
    /// placeholders restored from a previous run. Hidden live browsers and
    /// page navigation errors do not end a session.
    pub fn ended_browser_panels(&self) -> impl Iterator<Item = PanelId> + '_ {
        self.panels
            .iter()
            .filter_map(|panel| panel.browser().filter(|browser| browser.has_ended()).map(|_| panel.id))
    }

    pub fn close_panel(&mut self, id: PanelId) {
        if let Some((signal, guard)) = self.close_panel_returning_teardown_inner(id, true) {
            self.retired_browser_shutdown_signals
                .push(super::shutdown::RetiredBrowserShutdown {
                    signal,
                    _profile_guard: guard,
                });
        }
    }

    /// Keep waiting on a browser teardown the caller stopped observing, so
    /// application exit still joins it.
    pub fn retire_browser_shutdown_signal(&mut self, signal: crate::browser::BrowserShutdownSignal) {
        self.retired_browser_shutdown_signals.push(signal.into());
    }

    /// Close a panel and hand back its browser teardown signal instead of
    /// retiring it, for callers that must report when the session is really
    /// gone. `None` for panels without a browser. The caller polls the
    /// signal and retires it through [`Self::retire_browser_shutdown_signal`]
    /// once it stops observing.
    #[must_use]
    pub fn close_panel_returning_teardown(&mut self, id: PanelId) -> Option<crate::browser::BrowserShutdownSignal> {
        self.close_panel_returning_teardown_inner(id, false)
            .map(|(signal, _)| signal)
    }

    fn close_panel_returning_teardown_inner(
        &mut self,
        id: PanelId,
        track_persistent_signal: bool,
    ) -> Option<(
        crate::browser::BrowserShutdownSignal,
        Option<crate::browser::PersistentProfileShutdownGuard>,
    )> {
        self.hidden_for_disposal.remove(&id);
        self.pending_starts.retain(|pending| pending.id != id);
        let removed_panel = self
            .panels
            .iter()
            .position(|panel| panel.id == id)
            .map(|index| self.panels.remove(index));
        if let Some(panel) = &removed_panel {
            cloud_groups::remove_panel(&mut self.cloud_groups, &panel.local_id);
        }
        let ws_id = removed_panel.as_ref().map(|panel| panel.workspace_id);
        for ws in &mut self.workspaces {
            ws.remove_panel(id);
        }
        if self.focused == Some(id) {
            self.focus_most_recent_panel();
        }

        // Remove workspace if it has no panels left.
        if let Some(ws_id) = ws_id {
            let is_empty = self.workspaces.iter().any(|ws| ws.id == ws_id && ws.panels.is_empty());
            if is_empty
                && !self.retained_empty_workspaces.contains(&ws_id)
                && self
                    .workspace(ws_id)
                    .is_none_or(|workspace| workspace.remote_workspace.is_none())
            {
                if let Some(cwd) = self.workspace(ws_id).and_then(|workspace| workspace.cwd.clone()) {
                    self.push_recent_folder_event(RecentFolderEvent::Closed(cwd));
                }
                self.workspaces.retain(|ws| ws.id != ws_id);
                if self.active_workspace == Some(ws_id) {
                    self.active_workspace = self.workspaces.first().map(|ws| ws.id);
                }
            } else {
                // A workspace kept without panels can still hold clouds in its preset,
                // and they move up into the slots the closed panels leave.
                self.reflow_workspace_layout(ws_id);
            }
        }

        // Send the shutdown request early so the event loop starts tearing
        // down the PTY while the `Terminal::Drop` impl detaches the thread.
        // This avoids blocking the UI thread — the child process is cleaned
        // up asynchronously in the background.
        let mut panel = removed_panel?;
        // The program of a panel whose holder runs it ends with the Close
        // frame: dropping the terminal alone only detaches from the holder.
        if let Some(terminal) = panel.terminal_mut() {
            terminal.close_holder();
        }
        if let Some(browser) = panel.browser_mut() {
            for (signal, guard) in browser.take_retiring_shutdown_signals() {
                self.retired_browser_shutdown_signals
                    .push(super::shutdown::RetiredBrowserShutdown {
                        signal,
                        _profile_guard: guard,
                    });
            }
            return Some(if track_persistent_signal {
                browser.close_permanently_tracked()
            } else {
                (browser.close_permanently(), None)
            });
        }
        if panel.kind.is_agent() {
            panel.request_shutdown();
        }
        None
    }

    pub fn close_panels_in_workspace(&mut self, workspace_id: WorkspaceId) -> Vec<PanelId> {
        let Some(panel_ids) = self.workspace(workspace_id).map(|workspace| workspace.panels.clone()) else {
            return Vec::new();
        };

        self.retained_empty_workspaces.insert(workspace_id);
        for panel_id in panel_ids.iter().copied() {
            self.close_panel(panel_id);
        }

        if self
            .workspace(workspace_id)
            .is_some_and(|workspace| workspace.panels.is_empty())
        {
            self.focused = None;
            self.active_workspace = Some(workspace_id);
        }

        panel_ids
    }

    pub fn remove_workspace(&mut self, id: WorkspaceId) {
        let has_panels = self.workspace(id).is_some_and(|workspace| !workspace.panels.is_empty())
            || self.panels.iter().any(|panel| panel.workspace_id == id);
        if has_panels
            && self
                .workspace(id)
                .is_some_and(|workspace| cloud_groups::contains_workspace(&self.cloud_groups, &workspace.local_id))
        {
            return;
        }
        // Never remove the last workspace.
        if self.workspaces.len() <= 1 {
            return;
        }

        let Some(target_id) = self
            .workspaces
            .iter()
            .find(|ws| {
                ws.id != id
                    && (!has_panels || !cloud_groups::contains_workspace(&self.cloud_groups, &ws.local_id))
                    && self
                        .panels
                        .iter()
                        .filter(|panel| panel.workspace_id == id)
                        .all(|panel| {
                            ws.remote_workspace
                                .as_ref()
                                .is_none_or(|reference| panel.remote_workspace() == Some(reference))
                        })
            })
            .map(|ws| ws.id)
        else {
            return;
        };

        if let Some(index) = self.workspaces.iter().position(|workspace| workspace.id == id) {
            let removed = self.workspaces.remove(index);
            if let Some(cwd) = removed.cwd {
                self.push_recent_folder_event(RecentFolderEvent::Closed(cwd));
            }
            cloud_groups::remove_workspace(&mut self.cloud_groups, &removed.local_id);
            for panel_id in removed.panels {
                self.assign_panel_to_workspace(panel_id, target_id);
            }
        }

        self.retained_empty_workspaces.remove(&id);
        if self.active_workspace == Some(id) {
            self.active_workspace = Some(target_id);
        }
    }

    /// Move a panel to a different workspace, physically relocating it to
    /// the next free tile position in the target workspace.
    pub fn assign_panel_to_workspace(&mut self, panel_id: PanelId, workspace_id: WorkspaceId) {
        if self
            .panel(panel_id)
            .is_some_and(|panel| cloud_groups::contains_panel(&self.cloud_groups, &panel.local_id))
            || self
                .workspace(workspace_id)
                .is_some_and(|workspace| cloud_groups::contains_workspace(&self.cloud_groups, &workspace.local_id))
        {
            return;
        }
        self.reconcile_panel_workspace(panel_id, workspace_id);
    }

    // Persistence repair may restore immutable membership; user moves use the guarded API above.
    pub(crate) fn reconcile_panel_workspace(&mut self, panel_id: PanelId, workspace_id: WorkspaceId) {
        let Some(source_workspace_id) = self.panel_workspace_id(panel_id) else {
            return;
        };
        if source_workspace_id == workspace_id || self.workspace(workspace_id).is_none() {
            return;
        }
        if let Some(reference) = self
            .workspace(workspace_id)
            .and_then(|workspace| workspace.remote_workspace.as_ref())
            && self.panel(panel_id).and_then(Panel::remote_workspace) != Some(reference)
        {
            return;
        }

        let previous_target_frame = self.workspace_frame_rect(workspace_id);
        for ws in &mut self.workspaces {
            ws.remove_panel(panel_id);
        }
        let target_layout = self.workspace_layout_value(workspace_id);

        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            ws.add_panel(panel_id);
        }
        self.retained_empty_workspaces.remove(&workspace_id);
        if let Some(panel) = self.panel_mut(panel_id) {
            panel.workspace_id = workspace_id;
        }

        if let Some(layout) = target_layout {
            self.apply_workspace_layout(workspace_id, layout);
        } else {
            let new_position = self.default_panel_position(workspace_id);
            if let Some(panel) = self.panel_mut(panel_id) {
                panel.move_to(new_position);
            }
        }
        self.resolve_workspace_collisions_after_frame_growth(workspace_id, previous_target_frame);

        self.reflow_workspace_layout(source_workspace_id);
    }

    #[must_use]
    pub fn rename_workspace(&mut self, id: WorkspaceId, name: &str) -> bool {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return false;
        }

        if let Some(workspace) = self.workspaces.iter_mut().find(|workspace| workspace.id == id) {
            trimmed.clone_into(&mut workspace.name);
            return true;
        }

        false
    }

    pub fn set_workspace_place(&mut self, id: WorkspaceId, place: WorkspacePlace) -> bool {
        let Some(workspace) = self.workspace_mut(id) else {
            return false;
        };
        if workspace.place == place {
            return false;
        }
        workspace.place = place;
        true
    }

    /// Managed `tmux` session names (`hz-…`) currently held by any panel on the
    /// board, including panels moved out of the workspace that minted the name.
    #[must_use]
    pub fn managed_tmux_sessions(&self) -> Vec<String> {
        self.panels
            .iter()
            .filter_map(|panel| {
                panel.machine_session().map(str::to_owned).or_else(|| {
                    extract_managed_tmux_session(
                        panel
                            .ssh_connection
                            .as_ref()
                            .and_then(|conn| conn.remote_command.as_deref()),
                    )
                })
            })
            .collect()
    }

    #[must_use]
    pub fn rename_panel(&mut self, id: PanelId, name: &str) -> bool {
        self.panel_mut(id).is_some_and(|panel| panel.rename(name))
    }

    pub fn sync_workspace_metadata(&mut self, config: &Config) {
        for workspace in &mut self.workspaces {
            if let Some(template) = &workspace.template
                && let Some(workspace_config) = config.workspaces.get(template.workspace_index)
            {
                if workspace.name != workspace_config.name {
                    workspace_config.name.clone_into(&mut workspace.name);
                }
                workspace.cwd = workspace_config.cwd.as_deref().map(Config::expand_tilde);
            }
        }
    }

    /// Remove workspaces that have no panels.
    pub fn remove_empty_workspaces(&mut self) {
        let empty_ids: Vec<_> = self
            .workspaces
            .iter()
            .filter(|ws| {
                ws.panels.is_empty()
                    && ws.remote_workspace.is_none()
                    && !self.retained_empty_workspaces.contains(&ws.id)
            })
            .map(|ws| ws.id)
            .collect();
        for ws_id in empty_ids {
            if let Some(cwd) = self.workspace(ws_id).and_then(|workspace| workspace.cwd.clone()) {
                self.push_recent_folder_event(RecentFolderEvent::Closed(cwd));
            }
            self.workspaces.retain(|ws| ws.id != ws_id);
            if self.active_workspace == Some(ws_id) {
                self.active_workspace = self.workspaces.first().map(|ws| ws.id);
            }
        }
        let existing_workspace_ids: Vec<_> = self.workspaces.iter().map(|workspace| workspace.id).collect();
        self.retained_empty_workspaces
            .retain(|ws_id| existing_workspace_ids.contains(ws_id));
    }

    pub fn move_workspace(&mut self, id: WorkspaceId, position: [f32; 2]) -> bool {
        if let Some(workspace) = self.workspace_mut(id) {
            workspace.position = position;
            return true;
        }

        false
    }

    pub fn move_workspace_beside(&mut self, id: WorkspaceId, anchor_id: WorkspaceId, side: WorkspaceDockSide) -> bool {
        let workspace_ids: Vec<_> = self.workspaces.iter().map(|workspace| workspace.id).collect();
        self.move_workspace_beside_in_scope(id, anchor_id, side, &workspace_ids)
    }

    pub fn move_workspace_beside_in_scope(
        &mut self,
        id: WorkspaceId,
        anchor_id: WorkspaceId,
        side: WorkspaceDockSide,
        workspace_ids: &[WorkspaceId],
    ) -> bool {
        if id == anchor_id {
            return false;
        }
        if !workspace_ids.contains(&id) || !workspace_ids.contains(&anchor_id) {
            return false;
        }

        let Some(source_frame) = self.workspace_frame_rect(id) else {
            return false;
        };
        let Some(anchor_frame) = self.workspace_frame_rect(anchor_id) else {
            return false;
        };

        let source_width = source_frame[2] - source_frame[0];
        let source_height = source_frame[3] - source_frame[1];
        let desired_frame_min = match side {
            WorkspaceDockSide::Left => [anchor_frame[0] - source_width - WS_COLLISION_GAP, anchor_frame[1]],
            WorkspaceDockSide::Right => [anchor_frame[2] + WS_COLLISION_GAP, anchor_frame[1]],
            WorkspaceDockSide::Above => [anchor_frame[0], anchor_frame[1] - source_height - WS_COLLISION_GAP],
            WorkspaceDockSide::Below => [anchor_frame[0], anchor_frame[3] + WS_COLLISION_GAP],
        };
        let delta = [
            desired_frame_min[0] - source_frame[0],
            desired_frame_min[1] - source_frame[1],
        ];

        if vec2_eq(delta, [0.0, 0.0]) {
            return false;
        }

        if !self.translate_workspace(id, delta) {
            return false;
        }

        let drag_dir = match side {
            WorkspaceDockSide::Left => [-1.0, 0.0],
            WorkspaceDockSide::Right => [1.0, 0.0],
            WorkspaceDockSide::Above => [0.0, -1.0],
            WorkspaceDockSide::Below => [0.0, 1.0],
        };
        self.push_workspace_colliders_in_direction_in_scope(&[anchor_id, id], drag_dir, workspace_ids);
        true
    }

    /// Moves a workspace to the right of its scope only when its current
    /// frame overlaps another scoped workspace. Existing non-overlapping
    /// freeform layouts are otherwise preserved.
    pub fn separate_workspace_from_overlaps_in_scope(
        &mut self,
        id: WorkspaceId,
        workspace_ids: &[WorkspaceId],
    ) -> bool {
        if !workspace_ids.contains(&id) {
            return false;
        }

        let Some(source_frame) = self.workspace_frame_rect(id) else {
            return false;
        };
        if !workspace_frame_is_valid(source_frame) {
            return false;
        }
        let mut overlaps = false;
        let mut rightmost_frame: Option<[f32; 4]> = None;

        for workspace_id in workspace_ids.iter().copied().filter(|workspace_id| *workspace_id != id) {
            let Some(frame) = self.workspace_frame_rect(workspace_id) else {
                continue;
            };
            if !workspace_frame_is_valid(frame) {
                continue;
            }
            overlaps |= rects_overlap(source_frame, frame);
            if rightmost_frame.is_none_or(|rightmost| frame[2].total_cmp(&rightmost[2]).is_gt()) {
                rightmost_frame = Some(frame);
            }
        }

        if !overlaps {
            return false;
        }

        let Some(anchor_frame) = rightmost_frame else {
            return false;
        };
        let delta = [
            anchor_frame[2] + WS_COLLISION_GAP - source_frame[0],
            anchor_frame[1] - source_frame[1],
        ];
        let translated_frame = [
            source_frame[0] + delta[0],
            source_frame[1] + delta[1],
            source_frame[2] + delta[0],
            source_frame[3] + delta[1],
        ];
        let translated_position_is_finite = |position: [f32; 2]| {
            [position[0] + delta[0], position[1] + delta[1]]
                .iter()
                .all(|component| component.is_finite())
        };
        if !delta.iter().all(|component| component.is_finite())
            || !translated_frame.iter().all(|component| component.is_finite())
            || !self
                .workspace(id)
                .is_some_and(|workspace| translated_position_is_finite(workspace.position))
            || !self
                .panels
                .iter()
                .filter(|panel| panel.workspace_id == id)
                .all(|panel| translated_position_is_finite(panel.layout.position))
        {
            return false;
        }

        self.translate_workspace(id, delta)
    }

    pub fn move_workspace_before(&mut self, id: WorkspaceId, anchor_id: WorkspaceId) -> bool {
        self.reorder_workspace_relative(id, anchor_id, false)
    }

    pub fn move_workspace_after(&mut self, id: WorkspaceId, anchor_id: WorkspaceId) -> bool {
        self.reorder_workspace_relative(id, anchor_id, true)
    }

    pub fn translate_workspace(&mut self, id: WorkspaceId, delta: [f32; 2]) -> bool {
        if delta == [0.0, 0.0] {
            return false;
        }

        let Some(panel_ids) = self.workspace(id).map(|workspace| workspace.panels.clone()) else {
            return false;
        };

        let mut positions_changed = false;
        if let Some(workspace) = self.workspace_mut(id) {
            let translated = [workspace.position[0] + delta[0], workspace.position[1] + delta[1]];
            positions_changed |= translated.map(f32::to_bits) != workspace.position.map(f32::to_bits);
            workspace.position = translated;
        }

        for panel_id in panel_ids {
            if let Some(panel) = self.panel_mut(panel_id) {
                let translated = [panel.layout.position[0] + delta[0], panel.layout.position[1] + delta[1]];
                positions_changed |= translated.map(f32::to_bits) != panel.layout.position.map(f32::to_bits);
                panel.move_to(translated);
            }
        }

        positions_changed
    }

    /// Translate a workspace and push any colliding workspaces further along
    /// the drag direction, cascading through the chain of collisions.
    pub fn translate_workspace_with_push(&mut self, id: WorkspaceId, delta: [f32; 2]) -> bool {
        if !self.translate_workspace(id, delta) {
            return false;
        }
        self.resolve_workspace_collisions(id, delta);
        true
    }

    /// Translate a workspace and push colliding workspaces within an explicit
    /// scope along the same drag direction.
    pub fn translate_workspace_with_push_in_scope(
        &mut self,
        id: WorkspaceId,
        delta: [f32; 2],
        workspace_ids: &[WorkspaceId],
    ) -> bool {
        if !self.translate_workspace(id, delta) {
            return false;
        }
        self.resolve_workspace_collisions_in_scope(id, delta, workspace_ids);
        true
    }

    pub(super) fn create_workspace_record(&mut self, workspace_state: &WorkspaceState) -> WorkspaceId {
        let id = self.create_workspace(&workspace_state.name);
        if let Some(workspace) = self.workspace_mut(id) {
            workspace.local_id.clone_from(&workspace_state.local_id);
            workspace.remote_workspace.clone_from(&workspace_state.remote_workspace);
            workspace.position = workspace_state.position.unwrap_or(workspace.position);
            workspace.cwd = workspace_state.cwd.as_deref().map(Config::expand_tilde);
            workspace.place.clone_from(&workspace_state.place);
            workspace.template.clone_from(&workspace_state.template);
            workspace.layout = workspace_state.layout;
        }
        self.retained_empty_workspaces.remove(&id);
        id
    }

    fn reorder_workspace_relative(&mut self, id: WorkspaceId, anchor_id: WorkspaceId, insert_after: bool) -> bool {
        if id == anchor_id {
            return false;
        }

        let Some(source_index) = self.workspaces.iter().position(|workspace| workspace.id == id) else {
            return false;
        };

        let source_workspace = self.workspaces.remove(source_index);
        let Some(anchor_index) = self.workspaces.iter().position(|workspace| workspace.id == anchor_id) else {
            self.workspaces.insert(source_index, source_workspace);
            return false;
        };

        let insert_index = anchor_index + usize::from(insert_after);
        self.workspaces.insert(insert_index, source_workspace);
        true
    }
}

fn workspace_frame_is_valid(frame: [f32; 4]) -> bool {
    frame.iter().all(|component| component.is_finite()) && frame[2] > frame[0] && frame[3] > frame[1]
}

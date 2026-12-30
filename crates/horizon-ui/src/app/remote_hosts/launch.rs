//! Turning an overlay, sidebar, or MCP machine choice into a panel in the right workspace.
use horizon_core::{
    PanelId, PanelKind, PanelOptions, PlaceWorkspace, RemoteHost, RemoteHostsConfig, SshConnection,
    SshConnectionStatus, WorkspaceId, WorkspaceLayout, WorkspacePlace, browser::manifest::machine::MachinePanelPreset,
};

use crate::app::HorizonApp;
use crate::remote_hosts_overlay::{RemoteConnectMode, RemoteTmuxPreset, WorkspaceChoice};

/// One host the overlay chose, with everything typed into the filter applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct RemoteLaunch {
    pub label: String,
    pub connection: SshConnection,
    pub mode: RemoteConnectMode,
    /// A `:port` from the filter; `None` falls back to the config's per-host
    /// map and then to `remote_hosts.vnc_port`.
    pub vnc_port: Option<u16>,
}

impl RemoteLaunch {
    /// The Device panel target for this host's VNC server, as seen from the host.
    pub(in crate::app) fn vnc_target(&self, remote_hosts: &RemoteHostsConfig) -> String {
        remote_hosts.vnc_target(&self.label, &self.connection.host, self.vnc_port)
    }
}

impl HorizonApp {
    /// Open the host as an SSH terminal or a tunnelled VNC viewer in the
    /// chosen workspace, creating the configured default workspace on first use.
    pub(in crate::app) fn open_remote_host(
        &mut self,
        ctx: &egui::Context,
        launch: RemoteLaunch,
        destination: &WorkspaceChoice,
    ) -> Option<PanelId> {
        let workspace_id = self.resolve_remote_destination(ctx, destination);
        let mode = launch.mode;
        let options = self.remote_panel_options(launch);
        match self.create_panel_with_options(options, workspace_id) {
            Ok(panel_id) => {
                self.reveal_new_panel(ctx, workspace_id, panel_id);
                self.mark_runtime_dirty();
                Some(panel_id)
            }
            Err(error) => {
                tracing::error!(%error, ?mode, "failed to open remote host from the overlay");
                None
            }
        }
    }

    pub(in crate::app) fn open_remote_host_tmux(
        &mut self,
        ctx: &egui::Context,
        host: &RemoteHost,
        preset: RemoteTmuxPreset,
        destination: &WorkspaceChoice,
    ) -> Option<PanelId> {
        let workspace_id = self.resolve_remote_destination(ctx, destination);
        let local_id = self.board.workspace(workspace_id).map(|ws| ws.local_id.clone())?;
        let mut options = self
            .presets
            .iter()
            .find(|configured| configured.kind == preset.panel_kind())
            .map_or_else(
                || PanelOptions {
                    name: Some(format!("{} ({})", preset.label(), host.label)),
                    kind: preset.panel_kind(),
                    command: preset.default_command().map(str::to_owned),
                    ..PanelOptions::default()
                },
                |configured| {
                    let mut options = configured.to_panel_options(&self.template_config.browser);
                    options.name = Some(format!("{} ({})", configured.name, host.label));
                    options
                },
            );
        let taken = self.board.managed_tmux_sessions();
        let taken_refs: Vec<&str> = taken.iter().map(String::as_str).collect();
        let session = horizon_core::next_session(&PlaceWorkspace {
            local_id: &local_id,
            sessions: &taken_refs,
        });
        let workspace_place = self
            .board
            .workspace(workspace_id)
            .map_or(WorkspacePlace::Local, |ws| ws.place.clone());
        if let Err(error) =
            horizon_core::place::apply_host_tmux_for_place(&mut options, host, &session, &workspace_place, None)
        {
            tracing::error!(%error, ?preset, "failed to prepare remote tmux launch");
            return None;
        }
        match self.create_panel_with_options(options, workspace_id) {
            Ok(panel_id) => {
                self.reveal_new_panel(ctx, workspace_id, panel_id);
                self.mark_runtime_dirty();
                Some(panel_id)
            }
            Err(error) => {
                tracing::error!(%error, ?preset, "failed to open remote tmux preset from the overlay");
                None
            }
        }
    }

    pub(in crate::app) fn place_workspace_from_overlay(
        &mut self,
        ctx: &egui::Context,
        label: String,
        destination: &WorkspaceChoice,
    ) -> WorkspaceId {
        let workspace_id = self.resolve_remote_destination(ctx, destination);
        let _ = self.set_workspace_machine_place(workspace_id, label);
        let _ = self.focus_workspace_visible(ctx, workspace_id, false);
        workspace_id
    }

    /// Place `workspace_id` on `machine_name`, preserving any per-workspace
    /// remote folder override already set for that same machine.
    pub(in crate::app) fn set_workspace_machine_place(
        &mut self,
        workspace_id: WorkspaceId,
        machine_name: String,
    ) -> bool {
        let Some(next_place) = self
            .board
            .workspace(workspace_id)
            .map(|workspace| workspace.place.placed_on(machine_name))
        else {
            return false;
        };
        if self.board.set_workspace_place(workspace_id, next_place) {
            self.mark_runtime_dirty();
            true
        } else {
            false
        }
    }

    /// Resolve a local workspace for a machine action, preferring `preferred`,
    /// then the active workspace, then the first local workspace, creating one
    /// when the board has none.
    pub(in crate::app) fn resolve_active_local_workspace(
        &mut self,
        ctx: &egui::Context,
        preferred: Option<WorkspaceId>,
    ) -> WorkspaceId {
        if let Some(id) = preferred
            && self
                .board
                .workspace(id)
                .is_some_and(|workspace| workspace.remote_workspace.is_none())
        {
            return id;
        }
        if let Some(id) = self.board.active_workspace
            && self
                .board
                .workspace(id)
                .is_some_and(|workspace| workspace.remote_workspace.is_none())
        {
            return id;
        }
        if let Some(workspace) = self
            .board
            .workspaces
            .iter()
            .find(|workspace| workspace.remote_workspace.is_none())
        {
            return workspace.id;
        }
        if self.board.workspaces.is_empty() {
            let id = self.ensure_workspace_visible(ctx);
            self.mark_runtime_dirty();
            return id;
        }
        let id = self.create_workspace_visible(ctx, "Workspace 1");
        self.mark_runtime_dirty();
        id
    }

    /// Find an open SSH panel for `machine_name` (and optional `session`),
    /// preferring the focused panel, then a connected panel in `preferred_workspace`,
    /// then any panel in `preferred_workspace`, then any connected panel.
    pub(in crate::app) fn find_open_machine_panel(
        &self,
        machine_name: &str,
        session: Option<&str>,
        preferred_workspace: Option<WorkspaceId>,
    ) -> Option<PanelId> {
        let matching: Vec<_> = self
            .board
            .panels
            .iter()
            .filter(|panel| {
                panel.kind == PanelKind::Ssh
                    && panel
                        .machine()
                        .is_some_and(|machine| machine.eq_ignore_ascii_case(machine_name))
                    && session.is_none_or(|wanted| panel.machine_session() == Some(wanted))
            })
            .collect();

        if let Some(focused) = self.board.focused
            && matching.iter().any(|panel| panel.id == focused)
        {
            return Some(focused);
        }
        if let Some(workspace_id) = preferred_workspace {
            if let Some(panel) = matching.iter().find(|panel| {
                panel.workspace_id == workspace_id && panel.ssh_status() == Some(SshConnectionStatus::Connected)
            }) {
                return Some(panel.id);
            }
            if let Some(panel) = matching.iter().find(|panel| panel.workspace_id == workspace_id) {
                return Some(panel.id);
            }
        }
        matching
            .iter()
            .find(|panel| panel.ssh_status() == Some(SshConnectionStatus::Connected))
            .or_else(|| matching.first())
            .map(|panel| panel.id)
    }

    /// Open a persistent `tmux` SSH panel on `host` in `workspace_id`, optionally
    /// targeting a validated explicit `session` and placing the workspace on `host`.
    ///
    /// # Errors
    ///
    /// Returns an error if the workspace is missing, session/host validation fails,
    /// or panel spawning fails.
    pub(in crate::app) fn open_machine_tmux_panel(
        &mut self,
        ctx: &egui::Context,
        host: &RemoteHost,
        preset: MachinePanelPreset,
        session: Option<&str>,
        workspace_id: WorkspaceId,
        place_workspace: bool,
    ) -> horizon_core::Result<(PanelId, String)> {
        let opened = self.open_machine_tmux_panel_in_folder(ctx, host, preset, session, None, workspace_id)?;
        if place_workspace {
            let _ = self.set_workspace_machine_place(workspace_id, host.label.clone());
        }
        Ok(opened)
    }

    /// Open a persistent `tmux` SSH panel on `host` in `workspace_id`, with an
    /// optional per-launch `folder_override` taking precedence over any
    /// workspace remote folder or machine default folder.
    ///
    /// # Errors
    ///
    /// Returns an error if the workspace is missing, session/host/folder
    /// validation fails, or panel spawning fails.
    pub(in crate::app) fn open_machine_tmux_panel_in_folder(
        &mut self,
        ctx: &egui::Context,
        host: &RemoteHost,
        preset: MachinePanelPreset,
        session: Option<&str>,
        folder_override: Option<&str>,
        workspace_id: WorkspaceId,
    ) -> horizon_core::Result<(PanelId, String)> {
        let local_id = self
            .board
            .workspace(workspace_id)
            .map(|ws| ws.local_id.clone())
            .ok_or_else(|| horizon_core::Error::State("destination workspace no longer exists".into()))?;
        let kind = preset.panel_kind();
        let mut options = self
            .presets
            .iter()
            .find(|configured| configured.kind == kind)
            .map_or_else(
                || PanelOptions {
                    name: Some(preset.label().to_owned()),
                    kind,
                    command: horizon_core::agent_definition(kind).map(|def| def.default_command.to_owned()),
                    ..PanelOptions::default()
                },
                |configured| {
                    let mut options = configured.to_panel_options(&self.template_config.browser);
                    options.name = Some(configured.name.clone());
                    options
                },
            );
        let session_name = if let Some(explicit) = session {
            horizon_core::machines_file::validate_session_name(explicit)?
        } else {
            let taken = self.board.managed_tmux_sessions();
            let taken_refs: Vec<&str> = taken.iter().map(String::as_str).collect();
            horizon_core::next_session(&PlaceWorkspace {
                local_id: &local_id,
                sessions: &taken_refs,
            })
        };
        let workspace_place = self
            .board
            .workspace(workspace_id)
            .map_or(WorkspacePlace::Local, |ws| ws.place.clone());
        horizon_core::place::apply_host_tmux_for_place(
            &mut options,
            host,
            &session_name,
            &workspace_place,
            folder_override,
        )?;
        let panel_id = self.create_panel_with_options(options, workspace_id)?;
        self.reveal_new_panel(ctx, workspace_id, panel_id);
        self.mark_runtime_dirty();
        ctx.request_repaint();
        Ok((panel_id, session_name))
    }

    /// Place the active local workspace (creating one if empty) on `machine_name`.
    pub(in crate::app) fn place_active_workspace_on_machine(&mut self, ctx: &egui::Context, machine_name: String) {
        let workspace_id = self.resolve_active_local_workspace(ctx, None);
        let _ = self.set_workspace_machine_place(workspace_id, machine_name);
        ctx.request_repaint();
    }

    pub(super) fn resolve_remote_destination(
        &mut self,
        ctx: &egui::Context,
        destination: &WorkspaceChoice,
    ) -> WorkspaceId {
        // Only ordinary local workspaces can hold a new panel; a legacy remote
        // workspace would turn it into a restore-failure view.
        if let WorkspaceChoice::Existing(id) = destination
            && self
                .board
                .workspace(*id)
                .is_some_and(|workspace| workspace.remote_workspace.is_none())
        {
            return *id;
        }
        let name = self.template_config.remote_hosts.default_workspace_name().to_string();
        if let Some(workspace) = self
            .board
            .workspaces
            .iter()
            .find(|workspace| workspace.name == name && workspace.remote_workspace.is_none())
        {
            return workspace.id;
        }
        let workspace_id = self.create_workspace_visible(ctx, &name);
        self.board.arrange_workspace(workspace_id, WorkspaceLayout::Grid);
        self.mark_runtime_dirty();
        workspace_id
    }

    fn remote_panel_options(&self, launch: RemoteLaunch) -> PanelOptions {
        let command = match launch.mode {
            RemoteConnectMode::Ssh => None,
            RemoteConnectMode::Vnc => Some(launch.vnc_target(&self.template_config.remote_hosts)),
        };
        PanelOptions {
            name: Some(launch.label),
            kind: match launch.mode {
                RemoteConnectMode::Ssh => PanelKind::Ssh,
                RemoteConnectMode::Vnc => PanelKind::Device,
            },
            command,
            ssh_connection: Some(launch.connection),
            ..PanelOptions::default()
        }
    }
}

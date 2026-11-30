//! Turning an overlay choice into a panel in the right workspace.
use horizon_core::{
    PanelId, PanelKind, PanelOptions, PlaceWorkspace, RemoteHost, RemoteHostsConfig, SshConnection, WorkspaceId,
    WorkspaceLayout, WorkspacePlace,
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
        let taken = self.board.workspace_sessions(workspace_id);
        let taken_refs: Vec<&str> = taken.iter().map(String::as_str).collect();
        let session = horizon_core::next_session(&PlaceWorkspace {
            local_id: &local_id,
            sessions: &taken_refs,
        });
        if let Err(error) = horizon_core::apply_host_tmux_to_options(&mut options, host, &session) {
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
        if self
            .board
            .set_workspace_place(workspace_id, WorkspacePlace::Machine(label))
        {
            self.mark_runtime_dirty();
        }
        let _ = self.focus_workspace_visible(ctx, workspace_id, false);
        workspace_id
    }

    fn resolve_remote_destination(&mut self, ctx: &egui::Context, destination: &WorkspaceChoice) -> WorkspaceId {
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

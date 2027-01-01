//! Home-side execution and away-side forwarding for remote panel and workspace actions
//! (`SYNC-25`, `SYNC-26`).

use std::path::Path;
use std::time::Instant;

use egui::{Context, Vec2};
use horizon_core::browser::backend_from_sync_browser_engine;
use horizon_core::sync::{
    SyncArrangeWorkspaceAction, SyncBoardActionKind, SyncBrowserEngine, SyncClosePanelAction, SyncCloseWorkspaceAction,
    SyncCreatePanelAction, SyncCreateWorkspaceAction, SyncDeviceRole, SyncInputOutcome, SyncMovePanelAction,
    SyncMoveWorkspaceAction, SyncPanelKind, SyncRenamePanelAction, SyncRenameWorkspaceAction, SyncRestartPanelAction,
    SyncSetBrowserEngineAction,
};
use horizon_core::{Config, PanelId, PanelKind, PanelOptions, WORKSPACE_COLORS, WorkspaceId, WorkspaceLayout};

use super::{NOTICE_TTL, UNSUPPORTED_PANEL_KIND};
use crate::app::HorizonApp;
use crate::app::util::clamp_panel_size;
use crate::dir_picker::{DirPicker, DirPickerPurpose, SubscriberFolderLister, SubscriberRepoCloner};

/// The notice of a restart that a view-only device asks for.
const RESTART_NEEDS_FULL_ACCESS: &str =
    "This device can only view. The home restarts a panel for a device with full access.";
/// The notice of a restart that cannot reach the home of the panel now.
const RESTART_NEEDS_HOME: &str = "The home is not connected. Restart the panel when the home is connected again.";
/// The notice of a restart through a hub that does not know the restart action.
const RESTART_NEEDS_NEWER_HUB: &str = "The hub of this home cannot restart a panel. Update Horizon on the hub.";

/// The reason that this device does not send the restart of a mirror panel to
/// its home. An older hub closes the session of a device on an action that it
/// does not know, so the action goes only to a hub that names the capability.
pub(super) fn mirror_restart_refusal(
    full_access: bool,
    home_reachable: bool,
    hub_supports_restart: bool,
) -> Option<&'static str> {
    if !full_access {
        Some(RESTART_NEEDS_FULL_ACCESS)
    } else if !home_reachable {
        Some(RESTART_NEEDS_HOME)
    } else if !hub_supports_restart {
        Some(RESTART_NEEDS_NEWER_HUB)
    } else {
        None
    }
}

impl super::super::SyncController {
    pub(in crate::app) fn home_folder_lister(&self) -> SubscriberFolderLister<'_> {
        SubscriberFolderLister(self.pub_sub.1.as_ref())
    }

    pub(in crate::app) fn home_repo_cloner(&self) -> SubscriberRepoCloner<'_> {
        SubscriberRepoCloner(self.pub_sub.1.as_ref())
    }
}

impl HorizonApp {
    pub(super) fn resolve_create_panel_options(
        &mut self,
        a: &SyncCreatePanelAction,
    ) -> Result<PanelOptions, (SyncInputOutcome, String)> {
        // A Shell in the place of a kind that this home does not know would look like a successful start.
        if matches!(SyncPanelKind::try_from(a.kind), Err(_) | Ok(SyncPanelKind::Unspecified)) {
            return Err((SyncInputOutcome::Refused, UNSUPPORTED_PANEL_KIND.into()));
        }
        let kind = Config::from_sync_panel_kind(a.kind);
        let req_name = a.name.trim();
        let req_cmd = a.command.trim();
        let matched = (!req_name.is_empty())
            .then(|| {
                self.presets
                    .iter()
                    .find(|preset| preset.kind == kind && preset.name.trim() == req_name)
            })
            .flatten();
        let mut options = if let Some(preset) = matched {
            let mut opts = preset.to_panel_options(&self.template_config.browser);
            if !req_cmd.is_empty() && preset.command.as_deref().map(str::trim) != Some(req_cmd) {
                opts.args.clear();
                opts.command = Some(req_cmd.to_string());
            }
            opts
        } else if kind == PanelKind::Ssh {
            return Err((
                SyncInputOutcome::TargetMissing,
                "matching SSH preset not found on home".into(),
            ));
        } else {
            let mut opts = PanelOptions {
                kind,
                args: Config::sync_panel_args_without_preset(kind, req_cmd),
                ssh_connection: None,
                browser_config: (kind == PanelKind::Browser).then(|| self.template_config.browser.clone()),
                ..PanelOptions::default()
            };
            if !req_name.is_empty() {
                opts.name = Some(req_name.to_string());
                opts.name_is_custom = Some(true);
            }
            if !req_cmd.is_empty() {
                opts.command = Some(req_cmd.to_string());
            }
            opts
        };
        if kind == PanelKind::Browser
            && let Some(backend) = backend_from_sync_browser_engine(a.browser_engine)
        {
            if !self.sync.available_browser_engines().contains(&a.browser_engine) {
                return Err((
                    SyncInputOutcome::Refused,
                    format!(
                        "{} browser engine is not available on this home",
                        backend.display_name()
                    ),
                ));
            }
            options
                .browser_config
                .get_or_insert_with(|| self.template_config.browser.clone())
                .backend = backend;
        }
        if !a.cwd.trim().is_empty() {
            let path = Path::new(a.cwd.trim());
            if path.is_dir() {
                options.cwd = Some(path.to_path_buf());
            }
        }
        Ok(options)
    }

    pub(super) fn exec_create_panel(&mut self, ctx: &Context, a: &SyncCreatePanelAction) -> (SyncInputOutcome, String) {
        match self.create_requested_panel(ctx, a) {
            Ok(_) => (SyncInputOutcome::Delivered, String::new()),
            Err(reason) => reason,
        }
    }

    pub(super) fn create_requested_panel(
        &mut self,
        ctx: &Context,
        a: &SyncCreatePanelAction,
    ) -> Result<PanelId, (SyncInputOutcome, String)> {
        let Some(ws_id) = self.resolve_local_home_workspace(&a.workspace_id) else {
            return Err((SyncInputOutcome::TargetMissing, "workspace not found".into()));
        };
        let options = self.resolve_create_panel_options(a)?;
        let browser = options.kind == PanelKind::Browser;
        let panel_id = self.create_panel_with_options(options, ws_id).map_err(|error| {
            if browser {
                (
                    SyncInputOutcome::Refused,
                    "Check the browser settings on the home and try again.".into(),
                )
            } else {
                (SyncInputOutcome::TargetMissing, error.to_string())
            }
        })?;
        self.reveal_new_panel(ctx, ws_id, panel_id);
        Ok(panel_id)
    }

    pub(super) fn exec_set_browser_engine(&mut self, a: &SyncSetBrowserEngineAction) -> (SyncInputOutcome, String) {
        let Some(backend) = backend_from_sync_browser_engine(a.engine) else {
            return (SyncInputOutcome::Refused, "browser engine is required".into());
        };
        if !self.sync.available_browser_engines().contains(&a.engine) {
            return (
                SyncInputOutcome::Refused,
                format!(
                    "{} browser engine is not available on this home",
                    backend.display_name()
                ),
            );
        }
        let Some(pid) = self.resolve_local_home_panel(&a.panel_id) else {
            return (SyncInputOutcome::TargetMissing, "panel not found".into());
        };
        let Some(panel) = self.board.panel_mut(pid) else {
            return (SyncInputOutcome::TargetMissing, "panel not found".into());
        };
        let Some(browser) = panel.browser_mut() else {
            return (SyncInputOutcome::Refused, "panel is not a browser panel".into());
        };
        if browser.is_remote() {
            return (
                SyncInputOutcome::Refused,
                "cannot change engine of a remote browser session".into(),
            );
        }
        if browser.is_remote_host() {
            return (
                SyncInputOutcome::Refused,
                "cannot change engine of a browser-host page".into(),
            );
        }
        if browser.is_sync_mirror() {
            return (
                SyncInputOutcome::Refused,
                "cannot change engine of a mirrored browser panel".into(),
            );
        }
        if browser.teach().is_some() {
            return (
                SyncInputOutcome::Refused,
                "cannot change engine while teach mode is active".into(),
            );
        }
        if browser.is_shared_session() {
            return (
                SyncInputOutcome::Refused,
                "cannot change engine of a shared browser session".into(),
            );
        }
        if !browser.status.is_alive() {
            return (SyncInputOutcome::Refused, "browser panel is not running".into());
        }
        if browser.backend() == backend {
            return (SyncInputOutcome::Delivered, String::new());
        }
        browser.switch_backend(backend);
        if browser.backend() != backend {
            let detail = browser
                .navigation_error
                .clone()
                .unwrap_or_else(|| "could not switch browser engine".into());
            return (SyncInputOutcome::Refused, detail);
        }
        (SyncInputOutcome::Delivered, String::new())
    }

    pub(super) fn exec_create_workspace(
        &mut self,
        ctx: &Context,
        a: &SyncCreateWorkspaceAction,
    ) -> (SyncInputOutcome, String) {
        let _ = self.create_synced_workspace(ctx, a);
        (SyncInputOutcome::Delivered, String::new())
    }

    pub(super) fn create_synced_workspace(&mut self, ctx: &Context, a: &SyncCreateWorkspaceAction) -> Option<String> {
        let name = if a.name.trim().is_empty() {
            format!("Workspace {}", self.board.workspaces.len() + 1)
        } else {
            a.name.trim().to_string()
        };
        let ws_id = self.create_workspace_visible(ctx, &name);
        if let Some(ws) = self.board.workspace_mut(ws_id)
            && a.color_idx > 0
        {
            ws.color_idx = (a.color_idx as usize) % WORKSPACE_COLORS.len();
        }
        if !a.cwd.is_empty() {
            self.board.set_workspace_directory(ws_id, Some(Path::new(&a.cwd)));
            self.flush_recent_folder_events();
        }
        self.board.workspace(ws_id).map(|ws| ws.local_id.clone())
    }

    pub(super) fn exec_close_panel(&mut self, a: &SyncClosePanelAction) -> (SyncInputOutcome, String) {
        let Some(pid) = self.resolve_local_home_panel(&a.panel_id) else {
            return (SyncInputOutcome::TargetMissing, "panel not found".into());
        };
        self.sync.home_fit_leases.remove(&pid);
        self.close_panel(pid);
        self.panel_screen_rects.remove(&pid);
        self.terminal_body_screen_rects.remove(&pid);
        (SyncInputOutcome::Delivered, String::new())
    }

    /// Restarts the program of a home panel for an away device, in the same way
    /// as the Restart or Reconnect command of the panel on the home.
    pub(super) fn exec_restart_panel(&mut self, a: &SyncRestartPanelAction) -> (SyncInputOutcome, String) {
        let Some(pid) = self.resolve_local_home_panel(&a.panel_id) else {
            return (SyncInputOutcome::TargetMissing, "panel not found".into());
        };
        let restartable = self
            .board
            .panel(pid)
            .is_some_and(|panel| panel.kind.is_agent() || panel.kind == PanelKind::Ssh);
        if !restartable {
            return (SyncInputOutcome::Refused, "the panel has no program to restart".into());
        }
        self.queue_panel_restart(pid);
        (SyncInputOutcome::Delivered, String::new())
    }

    pub(super) fn exec_rename_panel(&mut self, a: &SyncRenamePanelAction) -> (SyncInputOutcome, String) {
        let Some(pid) = self.resolve_local_home_panel(&a.panel_id) else {
            return (SyncInputOutcome::TargetMissing, "panel not found".into());
        };
        let _ = self.board.rename_panel(pid, a.name.trim());
        (SyncInputOutcome::Delivered, String::new())
    }

    pub(super) fn exec_move_panel(&mut self, a: &SyncMovePanelAction) -> (SyncInputOutcome, String) {
        let Some(pid) = self.resolve_local_home_panel(&a.panel_id) else {
            return (SyncInputOutcome::TargetMissing, "panel not found".into());
        };
        let target_ws = if a.target_workspace_id.is_empty() {
            None
        } else {
            let Some(ws_id) = self.resolve_local_home_workspace(&a.target_workspace_id) else {
                return (SyncInputOutcome::TargetMissing, "target workspace not found".into());
            };
            Some(ws_id)
        };
        let size = (a.width > 0.0 && a.height > 0.0).then(|| {
            let clamped = clamp_panel_size(Vec2::new(a.width, a.height));
            [clamped.x, clamped.y]
        });
        let position = (a.position_x.is_finite() && a.position_y.is_finite()).then_some([a.position_x, a.position_y]);
        let _ = self.board.apply_remote_move_panel(pid, target_ws, position, size);
        (SyncInputOutcome::Delivered, String::new())
    }

    pub(super) fn exec_close_workspace(&mut self, a: &SyncCloseWorkspaceAction) -> (SyncInputOutcome, String) {
        let Some(ws_id) = self.resolve_local_home_workspace(&a.workspace_id) else {
            return (SyncInputOutcome::TargetMissing, "workspace not found".into());
        };
        if let Some(panel_ids) = self.board.workspace(ws_id).map(|ws| ws.panels.clone()) {
            for pid in panel_ids {
                self.sync.home_fit_leases.remove(&pid);
            }
        }
        self.close_workspace_panels(ws_id);
        let _ = self.board.remove_empty_workspace(ws_id);
        (SyncInputOutcome::Delivered, String::new())
    }

    pub(super) fn exec_rename_workspace(&mut self, a: &SyncRenameWorkspaceAction) -> (SyncInputOutcome, String) {
        let Some(ws_id) = self.resolve_local_home_workspace(&a.workspace_id) else {
            return (SyncInputOutcome::TargetMissing, "workspace not found".into());
        };
        let _ = self.board.rename_workspace(ws_id, a.name.trim());
        (SyncInputOutcome::Delivered, String::new())
    }

    pub(super) fn exec_move_workspace(&mut self, a: &SyncMoveWorkspaceAction) -> (SyncInputOutcome, String) {
        let Some(ws_id) = self.resolve_local_home_workspace(&a.workspace_id) else {
            return (SyncInputOutcome::TargetMissing, "workspace not found".into());
        };
        let Some(cur) = self.board.workspace(ws_id).map(|ws| ws.position) else {
            return (SyncInputOutcome::TargetMissing, "workspace not found".into());
        };
        let delta = [a.position_x - cur[0], a.position_y - cur[1]];
        if delta[0].is_finite() && delta[1].is_finite() {
            let _ = self.board.translate_workspace(ws_id, delta);
        }
        (SyncInputOutcome::Delivered, String::new())
    }

    pub(super) fn exec_arrange_workspace(&mut self, a: &SyncArrangeWorkspaceAction) -> (SyncInputOutcome, String) {
        let Some(ws_id) = self.resolve_local_home_workspace(&a.workspace_id) else {
            return (SyncInputOutcome::TargetMissing, "workspace not found".into());
        };
        let Some(layout) = Config::from_sync_workspace_layout(a.layout) else {
            return (SyncInputOutcome::TargetMissing, "invalid workspace layout".into());
        };
        let _ = self.board.set_workspace_layout_preset(ws_id, layout);
        (SyncInputOutcome::Delivered, String::new())
    }

    /// If `workspace_id` is a synced mirror workspace, forward panel creation to the owning
    /// home node instead of creating a local panel (`SYNC-25`).
    pub(in crate::app) fn try_remote_create_panel(
        &mut self,
        workspace_id: WorkspaceId,
        kind: PanelKind,
        name: &str,
        command: Option<&str>,
    ) -> bool {
        let Some((node_id, remote_ws_id)) = self.sync.remote_workspace_key(workspace_id) else {
            return false;
        };
        let _ = self.send_sync_board_action(
            &node_id,
            SyncBoardActionKind::CreatePanel(SyncCreatePanelAction {
                workspace_id: remote_ws_id,
                kind: Config::to_sync_panel_kind(kind) as i32,
                name: name.to_string(),
                cwd: String::new(),
                command: command.unwrap_or_default().to_string(),
                browser_engine: SyncBrowserEngine::Unspecified as i32,
            }),
        );
        true
    }

    pub(in crate::app) fn try_open_home_workspace_picker(&mut self, ctx: &Context) -> bool {
        let Some(node_id) = self.sync.board_mode.active_remote_node() else {
            return false;
        };
        if self.template_config.sync.effective_device_role() != SyncDeviceRole::Full {
            return false;
        }
        self.dir_picker = Some(DirPicker::new(DirPickerPurpose::HomeWorkspace {
            node_id: node_id.to_owned(),
        }));
        ctx.request_repaint();
        true
    }

    /// Number of workspaces on the board of the home `node_id`; the local workspaces do not count.
    fn home_workspace_count(&self, node_id: &str) -> usize {
        self.board
            .workspaces
            .iter()
            .filter(|ws| {
                self.sync
                    .workspace_owner(ws.id)
                    .is_some_and(|(owner, _)| owner == node_id)
            })
            .count()
    }

    pub(in crate::app) fn create_workspace_on_home(&mut self, node_id: &str, path: Option<&Path>) -> Option<String> {
        if self.sync.board_mode.active_remote_node() != Some(node_id)
            || self.template_config.sync.effective_device_role() != SyncDeviceRole::Full
            || self.sync.pub_sub.1.is_none()
        {
            self.sync.notice = Some((
                "The home board is unavailable for workspace creation.".into(),
                std::time::Instant::now() + super::NOTICE_TTL,
            ));
            return None;
        }
        let name = path.map_or_else(
            || format!("Workspace {}", self.home_workspace_count(node_id) + 1),
            crate::app::session_pickup::folder_name,
        );
        if self.send_sync_board_action(
            node_id,
            SyncBoardActionKind::CreateWorkspace(SyncCreateWorkspaceAction {
                name: name.clone(),
                cwd: path.map_or_else(String::new, |p| p.to_string_lossy().into_owned()),
                color_idx: 0,
            }),
        ) {
            self.queue_new_remote_workspace_reveal(node_id);
            Some(name)
        } else {
            None
        }
    }

    pub(in crate::app) fn try_remote_rename_panel(&mut self, panel_id: PanelId, name: &str) -> bool {
        let Some((node_id, remote_panel_id)) = self.sync.remote_panel_key(panel_id) else {
            return false;
        };
        if self.send_sync_board_action(
            &node_id,
            SyncBoardActionKind::RenamePanel(SyncRenamePanelAction {
                panel_id: remote_panel_id,
                name: name.to_string(),
            }),
        ) {
            let _ = self.board.rename_panel(panel_id, name);
        }
        true
    }

    pub(in crate::app) fn try_remote_move_panel(
        &mut self,
        panel_id: PanelId,
        target_workspace_id: Option<WorkspaceId>,
        pos: [f32; 2],
        size: [f32; 2],
    ) -> bool {
        let Some((node_id, remote_panel_id)) = self.sync.remote_panel_key(panel_id) else {
            return false;
        };
        let target_remote_ws = match target_workspace_id {
            Some(ws_id) => match self.sync.remote_workspace_key(ws_id) {
                Some((target_node, remote_ws)) if target_node == node_id => remote_ws,
                // Never fall through and move a transient mirror panel into a local or foreign workspace.
                _ => return true,
            },
            None => String::new(),
        };
        let _ = self.send_sync_board_action(
            &node_id,
            SyncBoardActionKind::MovePanel(SyncMovePanelAction {
                panel_id: remote_panel_id,
                target_workspace_id: target_remote_ws,
                position_x: pos[0],
                position_y: pos[1],
                width: size[0],
                height: size[1],
            }),
        );
        true
    }

    /// A user close of a mirror panel on a device with full access closes the
    /// panel on its home, so the home and every device keep the same panels and
    /// a home layout has no slot for a panel that one device hid. Returns
    /// `false` when the panel is not a mirror, this device may only view, the
    /// home is offline or the close cannot be queued; the caller then closes
    /// the panel on this device only, so a close control always closes.
    pub(in crate::app) fn close_mirror_panel_on_home_instead(&mut self, panel_id: PanelId) -> bool {
        if self.template_config.sync.device_role() != SyncDeviceRole::Full {
            return false;
        }
        let Some((node_id, remote_panel_id)) = self.sync.remote_panel_key(panel_id) else {
            return false;
        };
        if !self.sync.home_node_reachable(&node_id) {
            return false;
        }
        self.release_sync_panel_fit(panel_id);
        self.send_sync_board_action(
            &node_id,
            SyncBoardActionKind::ClosePanel(SyncClosePanelAction {
                panel_id: remote_panel_id,
            }),
        )
    }

    /// A restart of a mirror panel runs on its home, which owns the program and
    /// its saved conversation. This device never starts a program of its own in
    /// a mirror panel: a restart that cannot reach the home leaves the panel as
    /// it is and tells the person why.
    pub(in crate::app) fn restart_mirror_panel_on_home(&mut self, panel_id: PanelId) {
        let full_access = self.template_config.sync.device_role() == SyncDeviceRole::Full;
        let target = self
            .sync
            .remote_panel_key(panel_id)
            .filter(|(node_id, _)| self.sync.home_node_reachable(node_id));
        let refusal = mirror_restart_refusal(full_access, target.is_some(), self.hub_supports_panel_restart());
        match (refusal, target) {
            (None, Some((node_id, remote_panel_id))) => {
                // A send that fails leaves its own notice.
                let _ = self.send_sync_board_action(
                    &node_id,
                    SyncBoardActionKind::RestartPanel(SyncRestartPanelAction {
                        panel_id: remote_panel_id,
                    }),
                );
            }
            (refusal, _) => {
                let text = refusal.unwrap_or(RESTART_NEEDS_HOME);
                self.sync.notice = Some((text.to_owned(), Instant::now() + NOTICE_TTL));
            }
        }
    }

    fn hub_supports_panel_restart(&self) -> bool {
        self.sync
            .pub_sub
            .1
            .as_ref()
            .is_some_and(horizon_core::sync::SyncSubscriber::hub_supports_panel_restart)
    }

    pub(in crate::app) fn try_remote_close_panel_on_home(&mut self, panel_id: PanelId) -> bool {
        let Some((node_id, remote_panel_id)) = self.sync.remote_panel_key(panel_id) else {
            return false;
        };
        self.release_sync_panel_fit(panel_id);
        let _ = self.send_sync_board_action(
            &node_id,
            SyncBoardActionKind::ClosePanel(SyncClosePanelAction {
                panel_id: remote_panel_id,
            }),
        );
        true
    }

    pub(in crate::app) fn try_remote_rename_workspace(&mut self, workspace_id: WorkspaceId, name: &str) -> bool {
        let Some((node_id, remote_ws_id)) = self.sync.remote_workspace_key(workspace_id) else {
            return false;
        };
        if self.send_sync_board_action(
            &node_id,
            SyncBoardActionKind::RenameWorkspace(SyncRenameWorkspaceAction {
                workspace_id: remote_ws_id,
                name: name.to_string(),
            }),
        ) {
            let _ = self.board.rename_workspace(workspace_id, name);
        }
        true
    }

    pub(in crate::app) fn try_remote_move_workspace(&mut self, workspace_id: WorkspaceId, pos: [f32; 2]) -> bool {
        let Some((node_id, remote_ws_id)) = self.sync.remote_workspace_key(workspace_id) else {
            return false;
        };
        let _ = self.send_sync_board_action(
            &node_id,
            SyncBoardActionKind::MoveWorkspace(SyncMoveWorkspaceAction {
                workspace_id: remote_ws_id,
                position_x: pos[0],
                position_y: pos[1],
            }),
        );
        true
    }

    pub(in crate::app) fn try_remote_close_workspace_on_home(&mut self, workspace_id: WorkspaceId) -> bool {
        let Some((node_id, remote_ws_id)) = self.sync.remote_workspace_key(workspace_id) else {
            return false;
        };
        let _ = self.send_sync_board_action(
            &node_id,
            SyncBoardActionKind::CloseWorkspace(SyncCloseWorkspaceAction {
                workspace_id: remote_ws_id,
            }),
        );
        true
    }

    pub(in crate::app) fn try_remote_arrange_workspace(
        &mut self,
        workspace_id: WorkspaceId,
        layout: Option<WorkspaceLayout>,
    ) -> bool {
        let Some((node_id, remote_ws_id)) = self.sync.remote_workspace_key(workspace_id) else {
            return false;
        };
        if self.template_config.sync.device_role() != SyncDeviceRole::Full {
            return true;
        }
        let _ = self.send_sync_board_action(
            &node_id,
            SyncBoardActionKind::ArrangeWorkspace(SyncArrangeWorkspaceAction {
                workspace_id: remote_ws_id,
                layout: Config::to_sync_workspace_layout(layout) as i32,
            }),
        );
        true
    }
}

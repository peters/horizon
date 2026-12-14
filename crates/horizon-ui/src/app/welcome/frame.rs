//! Dispatching the actions of the first start page.
//!
//! Each tile starts a real capability on `main`:
//! - [`WelcomeTile::Agents`]: off-UI-thread `PATH` check for the first
//!   installed agent preset, falling back to the first Shell preset (or a
//!   default terminal) with a quiet notice when no agent executable is found.
//! - [`WelcomeTile::Folder`]: opens the directory picker to create a
//!   folder-backed workspace.
//! - [`WelcomeTile::Machine`]: opens the Remote Hosts overlay.
//! - [`WelcomeTile::Browser`]: opens a Browser panel in a workspace.

use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::session_pickup::{find_program, preset_program};
use horizon_core::sync::{SyncBoardSummary, SyncDeviceRole};
use horizon_core::{PanelKind, PresetConfig, WorkspaceId};

use super::super::HorizonApp;
use super::super::sync::BoardViewMode;
use super::home_start::{HomeStartStep, browser_start_preset, home_agent_start_preset};
use super::{WelcomeTarget, WelcomeTile, no_agent_program, welcome_page_shows};

const NOTICE_DURATION: Duration = Duration::from_secs(6);

impl HorizonApp {
    /// Draws the first start page while the active board holds no workspace and
    /// no panel (local board, or a live synced home board).
    pub(in crate::app) fn render_welcome_page(&mut self, ctx: &Context) {
        self.render_tiles_page(ctx);
    }

    /// Starts what a tile of the first start page names.
    pub(super) fn start_welcome_tile(&mut self, ctx: &Context, tile: WelcomeTile) {
        let home = match self.welcome_target() {
            Some(WelcomeTarget::Local) => None,
            Some(WelcomeTarget::Home {
                node_id,
                name,
                full_access: true,
            }) => Some((node_id.to_owned(), name.to_owned())),
            _ => return,
        };
        match home {
            None => match tile {
                WelcomeTile::Agents | WelcomeTile::Browser => {
                    // This board is empty. The global list can still contain a hidden home's workspaces.
                    let workspace_id = self.create_workspace_visible(ctx, "Workspace 1");
                    if tile == WelcomeTile::Agents {
                        self.start_agent_tile(ctx, workspace_id);
                    } else {
                        let preset = browser_start_preset(&self.presets);
                        self.add_panel_to_workspace(ctx, workspace_id, preset, None);
                    }
                }
                WelcomeTile::Folder => self.open_new_workspace_dir_picker(ctx),
                WelcomeTile::Machine => self.toggle_remote_hosts_overlay(ctx),
            },
            Some((node_id, name)) => match tile {
                WelcomeTile::Folder => {
                    let _ = self.try_open_home_workspace_picker(ctx);
                }
                WelcomeTile::Agents => {
                    let home_kinds = self.sync.home_agent_kinds(&node_id);
                    let preset = home_agent_start_preset(&self.presets, |kind| {
                        home_kinds.contains(&(horizon_core::Config::to_sync_panel_kind(kind) as i32))
                    });
                    self.start_home_workspace_then_panel(ctx, &node_id, &name, preset);
                }
                WelcomeTile::Browser => {
                    let preset = browser_start_preset(&self.presets);
                    self.start_home_workspace_then_panel(ctx, &node_id, &name, preset);
                }
                WelcomeTile::Machine => {}
            },
        }
    }

    fn start_home_workspace_then_panel(&mut self, ctx: &Context, node_id: &str, home_name: &str, preset: PresetConfig) {
        // One start at a time: a second press would create a second workspace
        // with the same name, and the panel could land in either of them.
        if self.sync.pending_home_start.is_pending() {
            return;
        }
        let Some(workspace_name) = self.create_workspace_on_home(node_id, None) else {
            return;
        };
        self.sync.pending_home_start.enqueue(
            node_id.to_owned(),
            home_name.to_owned(),
            workspace_name,
            preset,
            Instant::now(),
        );
        ctx.request_repaint();
    }

    /// Advances any pending empty-home start (create workspace -> create panel)
    /// against `now` and an optional newly-reconciled board `summary`.
    pub(in crate::app) fn advance_pending_home_start(
        &mut self,
        ctx: &Context,
        now: Instant,
        summary: Option<&SyncBoardSummary>,
    ) {
        match self.sync.pending_home_start.advance(now, summary) {
            HomeStartStep::Waiting => {}
            HomeStartStep::CreatePanel {
                node_id,
                remote_workspace_id,
                preset,
            } => {
                if let Some(ws_id) = self.sync.mirror_workspace_id(&node_id, &remote_workspace_id) {
                    if preset.kind == PanelKind::Shell && self.sync.shown_home_board() == Some(node_id.as_str()) {
                        self.set_welcome_notice(
                            ctx,
                            "No matching agent on this home. Terminal selected. Install an agent there or check Settings → Presets.".into(),
                        );
                    }
                    let _ = self.try_remote_create_panel(ws_id, preset.kind, &preset.name, preset.command.as_deref());
                    ctx.request_repaint();
                }
            }
            HomeStartStep::TimedOut { notice } => {
                self.sync.set_notice(notice, now);
                ctx.request_repaint();
            }
        }
    }

    /// Searches `PATH` on the coordination worker for the first installed agent
    /// preset, in the order of Settings -> Presets, and opens it in a workspace.
    fn start_agent_tile(&mut self, ctx: &Context, workspace_id: WorkspaceId) {
        if self.presets.is_empty() {
            self.set_welcome_notice(ctx, no_agent_program(&[]));
            self.create_default_panel_in_workspace(ctx, workspace_id);
            if let Some(picker) = &mut self.dir_picker {
                picker.explain_terminal_fallback(workspace_id);
            }
            return;
        }
        let presets = self.presets.clone();
        let candidates: Vec<(usize, String)> = presets
            .iter()
            .enumerate()
            .filter(|(_, preset)| preset.kind.is_agent())
            .map(|(index, preset)| (index, preset_program(preset)))
            .filter(|(_, program)| !program.is_empty())
            .collect();
        let mut unique_programs: Vec<String> = Vec::new();
        for (_, program) in &candidates {
            if !unique_programs.contains(program) {
                unique_programs.push(program.clone());
            }
        }
        let opening = ctx.clone();
        let wakeup = ctx.clone();
        self.browser_create_host.io.then(
            move || {
                let installed = candidates
                    .iter()
                    .find(|(_, program)| find_program(program, None).is_some())
                    .map(|(index, _)| *index);
                wakeup.request_repaint();
                installed
            },
            move |app, installed| {
                if app.board.workspace(workspace_id).is_none() || !app.is_workspace_visible_in_board_mode(workspace_id)
                {
                    return;
                }
                let installed = installed.flatten();
                let preset = if let Some(index) = installed {
                    presets.get(index).cloned()
                } else {
                    app.set_welcome_notice(&opening, no_agent_program(&unique_programs));
                    presets.iter().find(|preset| preset.kind == PanelKind::Shell).cloned()
                };
                match preset {
                    Some(preset) => app.add_panel_to_workspace(&opening, workspace_id, preset, None),
                    None => app.create_default_panel_in_workspace(&opening, workspace_id),
                }
                if installed.is_none()
                    && let Some(picker) = &mut app.dir_picker
                {
                    picker.explain_terminal_fallback(workspace_id);
                }
            },
        );
    }

    pub(in crate::app) fn set_welcome_notice(&mut self, ctx: &Context, message: String) {
        self.attention.set_notice(message, Instant::now() + NOTICE_DURATION);
        ctx.request_repaint();
        ctx.request_repaint_after(NOTICE_DURATION);
    }

    /// Target board for the first start page, or `None` when the page should
    /// stay hidden (workspaces or panels visible, overlay active, or home
    /// offline/connecting).
    pub(in crate::app) fn welcome_target(&self) -> Option<WelcomeTarget<'_>> {
        if self.is_awaiting_home() {
            return None;
        }
        let visible_workspaces = self
            .board
            .workspaces
            .iter()
            .filter(|workspace| self.is_workspace_visible_in_board_mode(workspace.id))
            .count();
        let visible_panels = self
            .board
            .panels
            .iter()
            .filter(|panel| self.is_workspace_visible_in_board_mode(panel.workspace_id))
            .count();
        if !welcome_page_shows(visible_workspaces, visible_panels, self.fixed_overlays_visible()) {
            return None;
        }
        match self.board_view_mode() {
            BoardViewMode::Local => Some(WelcomeTarget::Local),
            BoardViewMode::RemoteNode(node_id) => {
                if !self.sync.home_board_is_live(node_id) {
                    return None;
                }
                let name = self.sync.remote_node_display_name_str(node_id);
                let full_access = self.template_config.sync.effective_device_role() == SyncDeviceRole::Full;
                Some(WelcomeTarget::Home {
                    node_id: node_id.as_str(),
                    name,
                    full_access,
                })
            }
        }
    }

    /// Whether the first page shows: no workspace, no panel, no side-panel
    /// overlay covering the canvas, and (for a home board) the home is live.
    pub(in crate::app) fn welcome_page_visible(&self) -> bool {
        self.welcome_target().is_some()
    }
}

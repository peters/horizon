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
use horizon_core::{PanelKind, PanelResume, PresetConfig};

use super::super::HorizonApp;
use super::{WelcomeTile, no_agent_program, welcome_page_shows};

const NOTICE_DURATION: Duration = Duration::from_secs(6);

impl HorizonApp {
    /// Draws the first start page while the board holds no workspace and no
    /// panel.
    pub(in crate::app) fn render_welcome_page(&mut self, ctx: &Context) {
        if !self.welcome_page_visible() {
            return;
        }
        self.render_tiles_page(ctx);
    }

    /// Starts what a tile of the first start page names.
    pub(super) fn start_welcome_tile(&mut self, ctx: &Context, tile: WelcomeTile) {
        match tile {
            WelcomeTile::Agents => self.start_agent_tile(ctx),
            WelcomeTile::Folder => self.open_new_workspace_dir_picker(ctx),
            WelcomeTile::Machine => self.toggle_remote_hosts_overlay(ctx),
            WelcomeTile::Browser => self.start_browser_tile(ctx),
        }
    }

    /// Searches `PATH` on the coordination worker for the first installed agent
    /// preset, in the order of Settings -> Presets, and opens it in a workspace.
    fn start_agent_tile(&mut self, ctx: &Context) {
        if self.presets.is_empty() {
            self.create_panel(ctx);
            return;
        }
        let workspace_id = self.ensure_workspace_visible(ctx);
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
                let preset = if let Some(index) = installed.flatten() {
                    presets.get(index).cloned()
                } else {
                    app.set_welcome_notice(&opening, no_agent_program(&unique_programs));
                    presets.iter().find(|preset| preset.kind == PanelKind::Shell).cloned()
                };
                match preset {
                    Some(preset) => app.add_panel_to_workspace(&opening, workspace_id, preset, None),
                    None => app.create_panel(&opening),
                }
            },
        );
    }

    fn start_browser_tile(&mut self, ctx: &Context) {
        let preset = self
            .presets
            .iter()
            .find(|preset| preset.kind == PanelKind::Browser)
            .cloned()
            .unwrap_or_else(|| PresetConfig {
                name: "Browser".to_owned(),
                alias: None,
                kind: PanelKind::Browser,
                command: None,
                args: Vec::new(),
                resume: PanelResume::Fresh,
                ssh_connection: None,
            });
        let workspace_id = self.ensure_workspace_visible(ctx);
        self.add_panel_to_workspace(ctx, workspace_id, preset, None);
    }

    pub(in crate::app) fn set_welcome_notice(&mut self, ctx: &Context, message: String) {
        self.attention.set_notice(message, Instant::now() + NOTICE_DURATION);
        ctx.request_repaint();
        ctx.request_repaint_after(NOTICE_DURATION);
    }

    /// Whether the first page shows: no workspace, no panel, and no side-panel
    /// overlay covering the canvas.
    pub(in crate::app) fn welcome_page_visible(&self) -> bool {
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
        welcome_page_shows(
            visible_workspaces,
            visible_panels,
            self.fixed_overlays_visible() && self.sync.is_local_board_mode(),
        )
    }
}

//! Home-only UI-thread caller for `stories-v1` actions (`SYNC-230`).
//!
//! Drains UI jobs from [`horizon_core::stories::StoryActionHandle`], opens
//! panels through the shared [`HorizonApp::open_requested_panel_with_options`]
//! path used by `CreatePanelAction`, and reads in-memory loose panel metadata
//! without any disk I/O or blocking waits on the UI thread.

use std::path::PathBuf;

use egui::Context;
use horizon_core::stories::{
    LoosePanelInfo, ResolvedAgentSettings, StoryActionStatus, StoryAgentPreset, StoryUiJob, StoryUiOutcome,
    story_agent_kind,
};
use horizon_core::sync::{SyncBrowserEngine, SyncCreatePanelAction};
use horizon_core::{Config, WorkspaceId};

use crate::app::HorizonApp;

impl HorizonApp {
    /// Publishes the home's current agent presets snapshot to the stories worker
    /// whenever the preset list changed. An unchanged list allocates nothing, because this runs in each frame.
    pub(crate) fn publish_story_presets(&mut self) {
        if let Some(last) = &self.stories.last_presets {
            let mut agents = self.presets.iter().filter(|preset| preset.kind.is_agent());
            if last
                .iter()
                .all(|known| agents.next().is_some_and(|preset| known.is_of(preset)))
                && agents.next().is_none()
            {
                return;
            }
        }
        let current: Vec<StoryAgentPreset> = self.presets.iter().filter_map(StoryAgentPreset::from_preset).collect();
        self.stories.last_presets = Some(current.clone());
        self.stories.action_handle().publish_presets(current);
    }

    /// Polls and executes pending `stories-v1` UI jobs on a Device Sync home.
    pub(in crate::app) fn poll_inbound_story_actions(&mut self, ctx: &Context) -> bool {
        if !self.is_stories_home() || self.startup_receiver.is_some() {
            return false;
        }
        self.publish_story_presets();
        let handle = self.stories.action_handle();
        let jobs = handle.take_ui_jobs();
        if jobs.is_empty() {
            return false;
        }

        let mut changed = false;
        for job in jobs {
            match job {
                StoryUiJob::OpenPanel {
                    job_id,
                    workspace_id,
                    resolved,
                    cwd,
                } => {
                    let result = self.execute_story_open_panel(ctx, &workspace_id, &resolved, cwd);
                    if result.is_ok() {
                        changed = true;
                        self.sync.invalidate_catalog_cursor();
                        self.mark_runtime_dirty();
                    }
                    handle.complete_ui_job(StoryUiOutcome::PanelOpened { job_id, result });
                }
                StoryUiJob::LookupLoosePanel { job_id, panel_id } => {
                    let info = self.lookup_loose_panel_for_story(&panel_id);
                    handle.complete_ui_job(StoryUiOutcome::LoosePanel { job_id, info });
                }
            }
        }
        if changed {
            ctx.request_repaint();
        }
        changed
    }

    fn execute_story_open_panel(
        &mut self,
        ctx: &Context,
        requested_ws_id: &str,
        resolved: &ResolvedAgentSettings,
        cwd: PathBuf,
    ) -> Result<String, (StoryActionStatus, String)> {
        let ws_id = self.pick_story_panel_workspace(requested_ws_id, &cwd)?;
        let ws_local_id = self
            .board
            .workspace(ws_id)
            .map(|ws| ws.local_id.clone())
            .ok_or_else(|| (StoryActionStatus::NotFound, "workspace not found".to_owned()))?;

        let action = SyncCreatePanelAction {
            workspace_id: ws_local_id,
            kind: Config::to_sync_panel_kind(resolved.preset.kind) as i32,
            name: resolved.preset.name.clone(),
            cwd: cwd.to_string_lossy().into_owned(),
            command: resolved.preset.command.clone().unwrap_or_default(),
            browser_engine: SyncBrowserEngine::Unspecified as i32,
        };
        let mut options = self
            .resolve_create_panel_options(&action)
            .map_err(|(_, detail)| (StoryActionStatus::Unavailable, detail))?;
        options.args.clone_from(&resolved.launch_args);
        options.cwd = Some(cwd);

        let panel_id = self
            .open_requested_panel_with_options(ctx, ws_id, options)
            .map_err(|(_, detail)| (StoryActionStatus::Unavailable, detail))?;
        self.board
            .panel(panel_id)
            .map(|panel| panel.local_id.clone())
            .ok_or_else(|| (StoryActionStatus::Unavailable, "created panel missing".to_owned()))
    }

    fn pick_story_panel_workspace(
        &self,
        requested_ws_id: &str,
        cwd: &PathBuf,
    ) -> Result<WorkspaceId, (StoryActionStatus, String)> {
        if !requested_ws_id.trim().is_empty() {
            return self
                .resolve_local_home_workspace(requested_ws_id)
                .ok_or_else(|| (StoryActionStatus::NotFound, "workspace not found".to_owned()));
        }
        if let Some(ws) = self
            .board
            .workspaces
            .iter()
            .find(|ws| !self.sync.is_mirror_workspace(ws.id) && ws.cwd.as_ref() == Some(cwd))
        {
            return Ok(ws.id);
        }
        if let Some(active) = self.board.active_workspace
            && !self.sync.is_mirror_workspace(active)
        {
            return Ok(active);
        }
        self.board
            .workspaces
            .iter()
            .find(|ws| !self.sync.is_mirror_workspace(ws.id))
            .map(|ws| ws.id)
            .ok_or_else(|| (StoryActionStatus::Unavailable, "no home workspace available".to_owned()))
    }

    fn lookup_loose_panel_for_story(&self, panel_local_id: &str) -> Option<LoosePanelInfo> {
        let panel =
            self.board.panels.iter().find(|p| {
                p.local_id == panel_local_id && !p.transient && p.visible && !self.sync.is_mirror_panel(p.id)
            })?;
        let agent = story_agent_kind(panel.kind)?.to_owned();
        let title = panel.display_title().into_owned();
        let why = self.sync.published.agent_why.get(panel_local_id);
        let words = why
            .and_then(|w| {
                let newest = w.newest_ask.trim();
                if newest.is_empty() {
                    let first = w.first_ask.trim();
                    (!first.is_empty()).then(|| first.to_owned())
                } else {
                    Some(newest.to_owned())
                }
            })
            .unwrap_or_else(|| title.clone());
        let session_id = self
            .attention
            .board()
            .session_id(panel_local_id)
            .or_else(|| panel.session_binding.as_ref().map(|b| b.session_id.as_str()))
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        let folder = panel
            .launch_cwd
            .as_ref()
            .or_else(|| self.board.workspace(panel.workspace_id).and_then(|ws| ws.cwd.as_ref()))
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        Some(LoosePanelInfo {
            panel_id: panel.local_id.clone(),
            title,
            words,
            agent,
            session_id,
            folder,
        })
    }
}

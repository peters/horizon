//! Board view mode (`Local` vs synced `RemoteNode`), restart viewport continuity,
//! and dismissed-mirror reopen actions.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use egui::{Context, Rect};
use horizon_core::sync::SyncBoardSummary;
use horizon_core::{CanvasViewState, PanelId, WorkspaceId};

use super::SyncController;
use crate::app::HorizonApp;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::app) enum BoardViewMode {
    #[default]
    Local,
    RemoteNode(String),
}

#[derive(Clone, Debug, Default)]
pub(super) struct RemoteViewSnapshot {
    pub active_workspace_id: Option<String>,
    pub active_workspace_name: Option<String>,
    pub active_panel_id: Option<String>,
    pub camera: Option<CanvasViewState>,
    pub ws_positions_by_name: HashMap<String, [f32; 2]>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct LocalViewSnapshot {
    pub active_workspace: Option<WorkspaceId>,
    pub focused_panel: Option<PanelId>,
    pub camera: CanvasViewState,
}

#[derive(Clone, Debug)]
pub(super) enum PendingRemoteWorkspaceSelect {
    ById {
        node_id: String,
        remote_ws_id: String,
        deadline: Instant,
    },
    NewOnNode {
        node_id: String,
        existing_remote_ids: HashSet<String>,
        deadline: Instant,
    },
}

impl PendingRemoteWorkspaceSelect {
    fn deadline(&self) -> Instant {
        match self {
            Self::ById { deadline, .. } | Self::NewOnNode { deadline, .. } => *deadline,
        }
    }
}

#[derive(Default)]
pub(super) struct BoardModeState {
    pub mode: BoardViewMode,
    pub awaiting_home: Option<String>,
    pub user_chose_local: bool,
    pub local_view: Option<LocalViewSnapshot>,
    pub remote_views: HashMap<String, RemoteViewSnapshot>,
    pub last_remote_node: Option<String>,
    pub pending_remote_restore: Option<String>,
}

impl BoardModeState {
    pub(super) fn is_local(&self) -> bool {
        matches!(self.mode, BoardViewMode::Local) && self.awaiting_home.is_none()
    }

    pub(super) fn active_remote_node(&self) -> Option<&str> {
        match &self.mode {
            BoardViewMode::Local => None,
            BoardViewMode::RemoteNode(node_id) => Some(node_id.as_str()),
        }
    }

    pub(super) fn reset_to_local(&mut self) {
        self.mode = BoardViewMode::Local;
        self.awaiting_home = None;
        self.user_chose_local = false;
        self.last_remote_node = None;
        self.pending_remote_restore = None;
    }

    pub(super) fn await_home(&mut self, home_id: String) {
        self.mode = BoardViewMode::Local;
        self.awaiting_home = Some(home_id);
        self.user_chose_local = false;
        self.last_remote_node = None;
        self.pending_remote_restore = None;
    }

    pub(super) fn remembered_ws_position(&self, node_id: &str, ws_name: &str) -> Option<[f32; 2]> {
        self.remote_views
            .get(node_id)
            .and_then(|snap| snap.ws_positions_by_name.get(ws_name).copied())
    }

    pub(super) fn record_ws_position(&mut self, node_id: &str, ws_name: &str, pos: [f32; 2]) {
        if ws_name.is_empty() {
            return;
        }
        self.remote_views
            .entry(node_id.to_string())
            .or_default()
            .ws_positions_by_name
            .insert(ws_name.to_string(), pos);
    }
}

impl SyncController {
    pub(in crate::app) fn workspace_owner(&self, ws_id: WorkspaceId) -> Option<(&str, &str)> {
        self.ws_owners
            .get(&ws_id)
            .map(|(node_id, remote_ws_id)| (node_id.as_str(), remote_ws_id.as_str()))
    }

    pub(in crate::app) fn is_local_board_mode(&self) -> bool {
        self.board_mode.is_local()
    }

    /// Whether the last board summary came from the home `node_id`, not from
    /// the offline cache. A summary of a device that is not connected shows
    /// each node offline.
    pub(in crate::app) fn home_board_is_live(&self, node_id: &str) -> bool {
        self.cached_summary
            .as_ref()
            .is_some_and(|summary| summary.nodes.iter().any(|node| node.node_id == node_id && node.online))
    }

    /// The node id of the home whose board the main window shows.
    pub(in crate::app) fn shown_home_board(&self) -> Option<&str> {
        self.board_mode.active_remote_node()
    }

    /// Returns `(node_id, display_name, online)` for synced remote nodes (excluding `local_nid`).
    pub(super) fn remote_board_targets(&self, local_nid: &str) -> Vec<(String, String, bool)> {
        let mut by_id: HashMap<String, (String, bool)> = HashMap::new();
        if let Some(sum) = &self.cached_summary {
            for node in &sum.nodes {
                if node.node_id == local_nid {
                    continue;
                }
                let trimmed = node.display_name.trim();
                let name = if trimmed.is_empty() {
                    node.node_id.clone()
                } else {
                    trimmed.to_string()
                };
                by_id.insert(node.node_id.clone(), (name, node.online));
            }
        }
        for (node_id, _) in self.ws_owners.values() {
            if node_id != local_nid {
                by_id.entry(node_id.clone()).or_insert_with(|| (node_id.clone(), false));
            }
        }
        let mut out: Vec<_> = by_id
            .into_iter()
            .map(|(node_id, (name, online))| (node_id, name, online))
            .collect();
        out.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)).then_with(|| a.0.cmp(&b.0)));
        out
    }

    pub(super) fn primary_remote_node(&self, local_nid: &str, sum: &SyncBoardSummary) -> Option<String> {
        let has_ws = |nid: &str| self.ws_owners.values().any(|(owner, _)| owner == nid);
        if let Some(last) = &self.board_mode.last_remote_node
            && last != local_nid
            && (has_ws(last) || sum.nodes.iter().any(|n| n.node_id == *last))
        {
            return Some(last.clone());
        }
        sum.nodes
            .iter()
            .find(|n| n.node_id != local_nid && n.online && has_ws(&n.node_id))
            .or_else(|| sum.nodes.iter().find(|n| n.node_id != local_nid && has_ws(&n.node_id)))
            .or_else(|| sum.nodes.iter().find(|n| n.node_id != local_nid && n.online))
            .map(|n| n.node_id.clone())
    }
}

impl HorizonApp {
    pub(in crate::app) fn board_view_mode(&self) -> &BoardViewMode {
        &self.sync.board_mode.mode
    }

    /// Whether a switch to a saved home waits for that home's first summary.
    pub(in crate::app) fn is_awaiting_home(&self) -> bool {
        self.sync.board_mode.awaiting_home.is_some()
    }

    pub(in crate::app) fn is_workspace_visible_in_board_mode(&self, workspace_id: WorkspaceId) -> bool {
        if self.sync.board_mode.awaiting_home.is_some() {
            return false;
        }
        match &self.sync.board_mode.mode {
            BoardViewMode::Local => self.sync.workspace_owner(workspace_id).is_none(),
            BoardViewMode::RemoteNode(node_id) => self
                .sync
                .workspace_owner(workspace_id)
                .is_some_and(|(owner, _)| owner == node_id),
        }
    }

    pub(in crate::app) fn is_panel_visible_in_board_mode(&self, panel_id: PanelId) -> bool {
        self.board
            .panel(panel_id)
            .is_some_and(|panel| self.is_workspace_visible_in_board_mode(panel.workspace_id))
    }

    pub(in crate::app) fn sync_board_switcher_visible(&self) -> bool {
        let (local_nid, _, _) = self.template_config.sync.effective_identity();
        !self.sync.remote_board_targets(&local_nid).is_empty()
    }

    pub(in crate::app) fn switch_to_local_for_created_workspace(&mut self, ctx: &Context) -> bool {
        if self.sync.is_local_board_mode() {
            return false;
        }
        self.switch_board_view_mode(ctx, BoardViewMode::Local);
        true
    }

    pub(in crate::app) fn capture_current_board_mode_view(&mut self) {
        if self.sync.board_mode.awaiting_home.is_some() {
            return;
        }
        match self.sync.board_mode.mode.clone() {
            BoardViewMode::Local => {
                let active_workspace = self
                    .board
                    .active_workspace
                    .filter(|ws_id| self.is_workspace_visible_in_board_mode(*ws_id));
                let focused_panel = self
                    .board
                    .focused
                    .filter(|panel_id| self.is_panel_visible_in_board_mode(*panel_id));
                self.sync.board_mode.local_view = Some(LocalViewSnapshot {
                    active_workspace,
                    focused_panel,
                    camera: self.canvas_view,
                });
            }
            BoardViewMode::RemoteNode(node_id) => {
                let ws_positions: Vec<(String, [f32; 2])> = self
                    .board
                    .workspaces
                    .iter()
                    .filter(|ws| {
                        self.sync
                            .workspace_owner(ws.id)
                            .is_some_and(|(owner, _)| owner == node_id)
                    })
                    .map(|ws| (ws.name.clone(), ws.position))
                    .collect();
                for (name, pos) in ws_positions {
                    self.sync.board_mode.record_ws_position(&node_id, &name, pos);
                }
                let active_ws_info = self.board.active_workspace.and_then(|ws_id| {
                    let (owner, remote_ws_id) = self.sync.workspace_owner(ws_id)?;
                    if owner != node_id {
                        return None;
                    }
                    let ws = self.board.workspace(ws_id)?;
                    Some((remote_ws_id.to_string(), ws.name.clone()))
                });
                let active_panel_id = self.board.focused.and_then(|pid| {
                    self.sync
                        .panels
                        .iter()
                        .find(|((owner, _), (id, _, _))| owner == &node_id && *id == pid)
                        .map(|((_, remote_pid), _)| remote_pid.clone())
                });
                let snap = self.sync.board_mode.remote_views.entry(node_id).or_default();
                if let Some((remote_ws_id, ws_name)) = active_ws_info {
                    snap.active_workspace_id = Some(remote_ws_id);
                    snap.active_workspace_name = Some(ws_name);
                    snap.camera = Some(self.canvas_view);
                }
                if active_panel_id.is_some() {
                    snap.active_panel_id = active_panel_id;
                }
            }
        }
    }

    pub(in crate::app::sync) fn enter_awaiting_home(&mut self, ctx: &Context, home_id: String) {
        self.dir_picker = None;
        self.pending_preset_pick = None;
        self.sync.board_mode.await_home(home_id);
        self.board.active_workspace = None;
        self.board.focused = None;
        if self
            .fullscreen_panel
            .is_some_and(|panel_id| !self.is_panel_visible_in_board_mode(panel_id))
        {
            self.fullscreen_panel = None;
        }
        self.pan_target = None;
        if let Some(overlay) = &mut self.search_overlay {
            overlay.mark_dirty();
        }
        ctx.request_repaint();
    }

    pub(in crate::app) fn switch_board_view_mode(&mut self, ctx: &Context, next: BoardViewMode) {
        if self.sync.board_mode.mode == next && self.sync.board_mode.awaiting_home.is_none() {
            return;
        }
        self.dir_picker = None;
        self.pending_preset_pick = None;
        self.capture_current_board_mode_view();
        self.remember_shown_board_view(ctx);
        let remote_target = match &next {
            BoardViewMode::Local => None,
            BoardViewMode::RemoteNode(node_id) => Some(node_id.clone()),
        };
        self.sync.board_mode.awaiting_home = None;
        self.sync.board_mode.user_chose_local = remote_target.is_none();
        if let Some(ref node_id) = remote_target {
            self.sync.board_mode.last_remote_node = Some(node_id.clone());
        }
        self.sync.board_mode.mode = next;
        if self
            .fullscreen_panel
            .is_some_and(|panel_id| !self.is_panel_visible_in_board_mode(panel_id))
        {
            self.fullscreen_panel = None;
        }
        self.pan_target = None;
        if let Some(overlay) = &mut self.search_overlay {
            overlay.mark_dirty();
        }
        match remote_target.as_deref() {
            None => self.restore_local_board_view(ctx),
            Some(node_id) => self.restore_remote_board_view(ctx, node_id, true),
        }
        ctx.request_repaint();
    }

    fn restore_local_board_view(&mut self, ctx: &Context) {
        let saved = self.sync.board_mode.local_view;
        let target_ws = saved
            .and_then(|s| s.active_workspace)
            .filter(|ws_id| self.board.workspace(*ws_id).is_some() && self.is_workspace_visible_in_board_mode(*ws_id))
            .or_else(|| {
                self.board
                    .workspaces
                    .iter()
                    .find(|ws| self.is_workspace_visible_in_board_mode(ws.id))
                    .map(|ws| ws.id)
            });
        let target_panel = saved
            .and_then(|s| s.focused_panel)
            .filter(|pid| self.is_panel_visible_in_board_mode(*pid))
            .or_else(|| {
                target_ws
                    .and_then(|ws_id| self.board.workspace(ws_id))
                    .and_then(|ws| ws.panels.first().copied())
            });
        self.board.active_workspace = target_ws;
        self.board.focused = target_panel;
        if let Some(saved) = saved {
            self.canvas_view = saved.camera;
        } else if let Some(ws_id) = target_ws {
            let _ = self.align_initial_view_to_workspace(ctx, ws_id);
        }
        // A home board that showed before the local board was ready left the local restore waiting.
        self.apply_pending_local_view_restore(ctx, self.canvas_view);
    }

    fn restore_remote_board_view(&mut self, ctx: &Context, node_id: &str, restoring_camera: bool) {
        let snap = self.sync.board_mode.remote_views.get(node_id).cloned();
        // A view that this run has for the home wins. Without one, the first
        // board of the home in this run opens on the view of the session file.
        let saved = (restoring_camera && snap.as_ref().and_then(|s| s.camera).is_none())
            .then(|| self.take_saved_home_view(ctx, node_id, self.sync.home_board_is_live(node_id)))
            .flatten();
        let panel_of = |remote_pid: &str| {
            self.sync
                .panels
                .get(&(node_id.to_string(), remote_pid.to_string()))
                .map(|&(pid, _, _)| pid)
                .filter(|pid| self.board.panel(*pid).is_some())
        };
        let saved_panel = saved
            .as_ref()
            .and_then(|s| s.focused_panel.as_deref())
            .and_then(panel_of);
        let target_ws = saved_panel
            .and_then(|pid| self.board.panel_workspace_id(pid))
            .or_else(|| saved.as_ref().and_then(|s| s.workspace))
            .or_else(|| self.resolve_remote_workspace_target(node_id, snap.as_ref()));
        let target_panel = snap
            .as_ref()
            .and_then(|s| s.active_panel_id.as_deref())
            .and_then(panel_of)
            .or(saved_panel)
            .or_else(|| {
                target_ws
                    .and_then(|ws_id| self.board.workspace(ws_id))
                    .and_then(|ws| ws.panels.first().copied())
            });

        self.board.active_workspace = target_ws;
        self.board.focused = target_panel;
        if let Some(saved) = saved {
            self.canvas_view = saved.view;
            return;
        }
        if restoring_camera && let Some(camera) = snap.as_ref().and_then(|s| s.camera) {
            self.canvas_view = camera;
        }
        if let Some(ws_id) = target_ws {
            let needs_frame =
                snap.as_ref().and_then(|s| s.camera).is_none() || !self.workspace_intersects_viewport(ctx, ws_id);
            if needs_frame && self.opening_paired_home() {
                let _ = self.fit_workspace_visible(ctx, ws_id);
            } else if needs_frame {
                let _ = self.align_initial_view_to_workspace(ctx, ws_id);
            }
        }
    }

    fn resolve_remote_workspace_target(&self, node_id: &str, snap: Option<&RemoteViewSnapshot>) -> Option<WorkspaceId> {
        if let Some(remote_ws_id) = snap.and_then(|s| s.active_workspace_id.as_deref())
            && let Some(&ws_id) = self.sync.ws_map.get(&(node_id.to_string(), remote_ws_id.to_string()))
            && self.board.workspace(ws_id).is_some()
        {
            return Some(ws_id);
        }
        if let Some(ws_name) = snap.and_then(|s| s.active_workspace_name.as_deref())
            && let Some(ws) = self.board.workspaces.iter().find(|ws| {
                ws.name == ws_name
                    && self
                        .sync
                        .workspace_owner(ws.id)
                        .is_some_and(|(owner, _)| owner == node_id)
            })
        {
            return Some(ws.id);
        }
        self.board
            .workspaces
            .iter()
            .find(|ws| {
                self.sync
                    .workspace_owner(ws.id)
                    .is_some_and(|(owner, _)| owner == node_id)
            })
            .map(|ws| ws.id)
    }

    pub(in crate::app) fn workspace_intersects_viewport(&self, ctx: &Context, workspace_id: WorkspaceId) -> bool {
        let canvas_rect = self.canvas_rect(ctx);
        if !canvas_rect.is_positive() || !canvas_rect.width().is_finite() || !canvas_rect.height().is_finite() {
            return true;
        }
        let Some((pos, size)) = self.workspace_focus_frame(workspace_id) else {
            return false;
        };
        let screen_min = self.canvas_to_screen(canvas_rect, pos);
        let screen_size = self.canvas_size_to_screen(size);
        Rect::from_min_size(screen_min, screen_size).intersects(canvas_rect)
    }

    /// Selects the last mirrored workspace of `node_id` whose folder is `folder`. The home makes the
    /// workspace of a clone itself, so a second one for the same folder is not necessary.
    pub(in crate::app) fn select_remote_workspace_in_folder(
        &mut self,
        ctx: &Context,
        node_id: &str,
        folder: &std::path::Path,
    ) -> bool {
        if self.sync.board_mode.active_remote_node() != Some(node_id) {
            return false;
        }
        // The mirrored workspace does not hold its folder: read it from the board summary of the home.
        let folder = folder.to_string_lossy();
        let found = self.sync.cached_summary.as_ref().and_then(|summary| {
            summary
                .workspaces
                .iter()
                .filter(|ws| ws.node_id == node_id && ws.cwd == folder)
                .max_by_key(|ws| ws.sort_order)
                .and_then(|ws| {
                    self.sync
                        .ws_map
                        .get(&(ws.node_id.clone(), ws.workspace_id.clone()))
                        .copied()
                })
                .filter(|&ws_id| self.board.workspace(ws_id).is_some())
        });
        let Some(ws_id) = found else {
            return false;
        };
        self.board.active_workspace = Some(ws_id);
        self.board.focused = self.board.workspace(ws_id).and_then(|ws| ws.panels.first().copied());
        self.sync.pending_remote_workspace_select = None;
        if let Some((pos, size)) = self.workspace_focus_frame(ws_id) {
            self.pan_to_canvas_pos_aligned(ctx, pos, size, true);
        }
        self.capture_current_board_mode_view();
        ctx.request_repaint();
        true
    }

    pub(in crate::app) fn select_or_queue_remote_workspace(
        &mut self,
        ctx: &Context,
        node_id: &str,
        remote_ws_id: &str,
    ) {
        if self.sync.board_mode.active_remote_node() != Some(node_id) {
            return;
        }
        let key = (node_id.to_owned(), remote_ws_id.to_owned());
        if let Some(&ws_id) = self.sync.ws_map.get(&key)
            && self.board.workspace(ws_id).is_some()
        {
            self.board.active_workspace = Some(ws_id);
            self.board.focused = self.board.workspace(ws_id).and_then(|ws| ws.panels.first().copied());
            self.sync.pending_remote_workspace_select = None;
            if let Some((pos, size)) = self.workspace_focus_frame(ws_id) {
                self.pan_to_canvas_pos_aligned(ctx, pos, size, true);
            }
            self.capture_current_board_mode_view();
            ctx.request_repaint();
            return;
        }
        self.sync.pending_remote_workspace_select = Some(PendingRemoteWorkspaceSelect::ById {
            node_id: node_id.to_owned(),
            remote_ws_id: remote_ws_id.to_owned(),
            deadline: Instant::now() + Duration::from_secs(15),
        });
    }

    pub(in crate::app) fn queue_new_remote_workspace_reveal(&mut self, node_id: &str) {
        let existing_remote_ids = self
            .sync
            .ws_map
            .keys()
            .filter(|(owner, _)| owner == node_id)
            .map(|(_, remote_id)| remote_id.clone())
            .collect();
        self.sync.pending_remote_workspace_select = Some(PendingRemoteWorkspaceSelect::NewOnNode {
            node_id: node_id.to_owned(),
            existing_remote_ids,
            deadline: Instant::now() + Duration::from_secs(15),
        });
    }

    fn resolve_awaiting_home_node(&self, local_nid: &str, sum: &SyncBoardSummary, awaiting_id: &str) -> Option<String> {
        let online_remotes: Vec<_> = sum
            .nodes
            .iter()
            .filter(|n| n.node_id != local_nid && n.online)
            .collect();
        match online_remotes.as_slice() {
            [] => None,
            [only] => Some(only.node_id.clone()),
            many => {
                let saved_name = self
                    .template_config
                    .sync
                    .homes
                    .iter()
                    .find(|h| h.id == awaiting_id)
                    .map(|h| h.name.trim())
                    .filter(|name| !name.is_empty());
                if let Some(target_name) = saved_name
                    && let Some(matched) = many.iter().find(|n| {
                        let label =
                            horizon_core::sync::sanitize_label(&n.display_name, horizon_core::sync::MAX_LABEL_CHARS);
                        label == target_name || n.display_name.trim() == target_name
                    })
                {
                    return Some(matched.node_id.clone());
                }
                self.sync
                    .primary_remote_node(local_nid, sum)
                    .filter(|nid| many.iter().any(|n| n.node_id == *nid))
                    .or_else(|| Some(many[0].node_id.clone()))
            }
        }
    }

    pub(super) fn sync_board_mode_after_reconcile(&mut self, ctx: &Context, local_nid: &str, sum: &SyncBoardSummary) {
        // Before the early returns: a home start must find its workspace also
        // when the user left the home board while it waited.
        self.advance_pending_home_start(ctx, std::time::Instant::now(), Some(sum));
        if let Some(awaiting_id) = self.sync.board_mode.awaiting_home.clone() {
            if let Some(target_node) = self.resolve_awaiting_home_node(local_nid, sum, &awaiting_id) {
                self.switch_board_view_mode(ctx, BoardViewMode::RemoteNode(target_node));
            }
            return;
        }
        if self.sync.board_mode.is_local() {
            if !self.sync.board_mode.user_chose_local
                && let Some(primary) = self.sync.primary_remote_node(local_nid, sum)
            {
                let has_ws = self.sync.ws_owners.values().any(|(owner, _)| owner == &primary);
                if has_ws {
                    self.switch_board_view_mode(ctx, BoardViewMode::RemoteNode(primary));
                }
            }
            return;
        }

        let Some(node_id) = self.sync.board_mode.active_remote_node().map(str::to_string) else {
            return;
        };
        let has_node_ws = self.sync.ws_owners.values().any(|(owner, _)| owner == &node_id);
        if !has_node_ws {
            self.sync.board_mode.pending_remote_restore = Some(node_id);
            return;
        }
        let needs_restore = self.sync.board_mode.pending_remote_restore.as_deref() == Some(node_id.as_str());
        // Before the check of the selection: the settle can select the
        // workspace of its view, and the fallback below must not replace it.
        if sum.nodes.iter().any(|node| node.node_id == node_id && node.online) {
            self.settle_home_view_restore(ctx, &node_id);
        }
        let active_valid = self.board.active_workspace.is_some_and(|ws_id| {
            self.board.workspace(ws_id).is_some() && self.is_workspace_visible_in_board_mode(ws_id)
        });
        if needs_restore || !active_valid {
            self.sync.board_mode.pending_remote_restore = None;
            self.restore_remote_board_view(ctx, &node_id, false);
        } else if let Some(active_ws) = self.board.active_workspace
            && self
                .board
                .focused
                .is_none_or(|pid| !self.is_panel_visible_in_board_mode(pid))
        {
            self.board.focused = self
                .board
                .workspace(active_ws)
                .and_then(|ws| ws.panels.first().copied());
        }
        if let Some(pending) = self.sync.pending_remote_workspace_select.clone() {
            if Instant::now() > pending.deadline() {
                self.sync.pending_remote_workspace_select = None;
            } else {
                let matched_ws = match pending {
                    PendingRemoteWorkspaceSelect::ById {
                        node_id: target_node,
                        remote_ws_id: target_ws,
                        ..
                    } if target_node == node_id => self
                        .sync
                        .ws_map
                        .get(&(target_node, target_ws))
                        .copied()
                        .filter(|ws_id| self.board.workspace(*ws_id).is_some()),
                    PendingRemoteWorkspaceSelect::NewOnNode {
                        node_id: target_node,
                        existing_remote_ids,
                        ..
                    } if target_node == node_id => sum
                        .workspaces
                        .iter()
                        .rev()
                        .find(|ws| ws.node_id == node_id && !existing_remote_ids.contains(&ws.workspace_id))
                        .and_then(|ws| {
                            self.sync
                                .ws_map
                                .get(&(node_id.clone(), ws.workspace_id.clone()))
                                .copied()
                        })
                        .filter(|ws_id| self.board.workspace(*ws_id).is_some()),
                    _ => None,
                };
                if let Some(ws_id) = matched_ws {
                    self.board.active_workspace = Some(ws_id);
                    self.board.focused = self.board.workspace(ws_id).and_then(|ws| ws.panels.first().copied());
                    self.sync.pending_remote_workspace_select = None;
                    if let Some((pos, size)) = self.workspace_focus_frame(ws_id) {
                        self.pan_to_canvas_pos_aligned(ctx, pos, size, true);
                    }
                }
            }
        }
        self.capture_current_board_mode_view();
    }

    pub(super) fn reopen_dismissed_mirror(&mut self, node_id: &str, panel_id: &str, ctx: &Context) {
        let key = (node_id.to_string(), panel_id.to_string());
        self.sync.dismissed.remove(&key);
        if let Some(sub) = &self.sync.pub_sub.1 {
            let _ = sub.reopen_panel(node_id, panel_id);
        }
        self.reconcile_cached_summary(ctx);
        if self.sync.board_mode.mode != BoardViewMode::RemoteNode(node_id.to_string()) {
            self.switch_board_view_mode(ctx, BoardViewMode::RemoteNode(node_id.to_string()));
        }
        if let Some(&(pid, _, _)) = self.sync.panels.get(&key)
            && self.board.panel(pid).is_some()
        {
            self.board.focus(pid);
            self.reveal_panel_visible(ctx, pid);
        }
        ctx.request_repaint();
    }

    pub(super) fn reopen_all_dismissed_mirrors(&mut self, ctx: &Context) {
        self.sync.dismissed.clear();
        if let Some(sub) = &self.sync.pub_sub.1 {
            let _ = sub.reopen_all_panels();
        }
        self.reconcile_cached_summary(ctx);
        ctx.request_repaint();
    }

    fn reconcile_cached_summary(&mut self, ctx: &Context) {
        let Some(sum) = self.sync.cached_summary.clone() else {
            return;
        };
        let cfg = self.template_config.clone();
        let _ = self.sync.reconcile(&cfg, &sum, &mut self.board, &self.output_wake);
        let (local_nid, _, _) = cfg.sync.effective_identity();
        self.sync_board_mode_after_reconcile(ctx, &local_nid, &sum);
    }

    #[cfg(test)]
    pub(in crate::app) fn sync_notice_text_for_test(&self) -> Option<&str> {
        self.sync.notice.as_ref().map(|(text, _)| text.as_str())
    }

    #[cfg(test)]
    pub(in crate::app) fn reconcile_summary_for_test(
        &mut self,
        ctx: &Context,
        local_nid: &str,
        sum: &SyncBoardSummary,
    ) {
        let cfg = self.template_config.clone();
        let _ = self.sync.reconcile(&cfg, sum, &mut self.board, &self.output_wake);
        self.sync.cached_summary = Some(sum.clone());
        self.sync_board_mode_after_reconcile(ctx, local_nid, sum);
    }
}

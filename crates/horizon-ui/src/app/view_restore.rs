//! Saves the view of each board that the root window shows, and opens a board
//! that comes back on the view that the person left. The selection of that
//! view is `horizon_core::plan_view_restore`; this module collects its inputs
//! and applies its result.

use std::collections::HashMap;

use egui::{Context, Vec2};
use horizon_core::{
    BoardViewsState, CanvasViewState, PendingViewRestore, RuntimeState, SavedBoardView, ViewRestore, WorkspaceFrame,
    WorkspaceId, plan_view_restore,
};

use super::HorizonApp;

#[derive(Default)]
pub(super) struct ViewRestoreState {
    /// The views of the session, with the view of each board that this run left.
    saved: BoardViewsState,
    /// The local board waits for its workspaces, or for the window to show it.
    pending_local: Option<PendingViewRestore>,
    /// Homes whose board already opened on its saved view in this run.
    home_restores: HashMap<String, HomeRestore>,
    /// Size of the canvas area in the last frame that changed the saved state.
    viewport_size: Vec2,
}

/// How far the one-time restore of a home board is.
enum HomeRestore {
    /// The board opened from the offline cache. The first board that the
    /// home sends can differ, so the restore runs one more time on it.
    Cached(PendingViewRestore),
    Done,
}

/// The saved view that a home board opens on.
pub(super) struct SavedHomeView {
    pub view: CanvasViewState,
    pub workspace: Option<WorkspaceId>,
    /// Home id of the panel that had the focus.
    pub focused_panel: Option<String>,
}

impl HorizonApp {
    pub(super) fn arm_view_restore(&mut self, runtime_state: &RuntimeState) {
        let saved = runtime_state.board_views.clone();
        self.view_restore = ViewRestoreState {
            pending_local: saved
                .local
                .clone()
                .map(|local| PendingViewRestore::new(local, self.canvas_view)),
            saved,
            home_restores: HashMap::new(),
            viewport_size: self.view_restore.viewport_size,
        };
    }

    pub(super) fn note_canvas_viewport(&mut self, ctx: &Context) {
        self.view_restore.viewport_size = self.canvas_rect(ctx).size();
    }

    /// Opens the local board on its saved view when the board is on screen.
    /// `view_before` is the view before the startup tidy of this frame, so
    /// that only a pan or a zoom of the person cancels the restore.
    pub(super) fn apply_pending_local_view_restore(&mut self, ctx: &Context, view_before: CanvasViewState) {
        if self.view_restore.pending_local.is_none() || !self.sync.is_local_board_mode() {
            return;
        }
        let Some(pending) = self.view_restore.pending_local.take() else {
            return;
        };
        self.note_canvas_viewport(ctx);
        let (ids, frames) = self.board_workspace_frames(None);
        let active = self
            .board
            .active_workspace
            .and_then(|active| ids.iter().position(|id| *id == active));
        let viewport = self.view_restore.viewport_size;
        let Some(plan) = pending.resolve(view_before, &frames, [viewport.x, viewport.y], active) else {
            return;
        };
        if let ViewRestore::View(view) = plan.restore
            && view != self.canvas_view
        {
            self.canvas_view = view;
            self.pan_target = None;
            self.mark_runtime_dirty();
        }
        // The selection of the session can be a workspace that is gone, or one
        // that is not in view: then the workspace of the restore gets it.
        if let Some(workspace) = plan.workspace.and_then(|index| ids.get(index).copied())
            && self
                .board
                .active_workspace
                .is_none_or(|active| !self.workspace_intersects_viewport(ctx, active))
        {
            self.select_restored_workspace(workspace);
        }
    }

    fn select_restored_workspace(&mut self, workspace: WorkspaceId) {
        self.board.active_workspace = Some(workspace);
        self.board.focused = self
            .board
            .workspace(workspace)
            .and_then(|ws| ws.panels.first().copied());
    }

    /// The saved view of the board of home `node_id`, the first time that
    /// board shows in this run. `live` tells that the home sent this board;
    /// if not, it is the board of the offline cache.
    pub(super) fn take_saved_home_view(&mut self, ctx: &Context, node_id: &str, live: bool) -> Option<SavedHomeView> {
        if self.view_restore.home_restores.contains_key(node_id) {
            return None;
        }
        let (ids, frames) = self.board_workspace_frames(Some(node_id));
        if frames.is_empty() {
            return None;
        }
        self.view_restore
            .home_restores
            .insert(node_id.to_string(), HomeRestore::Done);
        self.note_canvas_viewport(ctx);
        let viewport = self.view_restore.viewport_size;
        let saved = self.view_restore.saved.home(node_id)?;
        let plan = plan_view_restore(saved, &frames, [viewport.x, viewport.y], None);
        let ViewRestore::View(view) = plan.restore else {
            return None;
        };
        if !live {
            let pending = PendingViewRestore::new(saved.clone(), view);
            self.view_restore
                .home_restores
                .insert(node_id.to_string(), HomeRestore::Cached(pending));
        }
        Some(SavedHomeView {
            view,
            workspace: plan.workspace.and_then(|index| ids.get(index).copied()),
            focused_panel: saved.focused_panel.clone(),
        })
    }

    /// Runs the restore of a home board again on the first board that the
    /// home sends, when the board opened from the offline cache. A view that
    /// the person changed in between stays.
    pub(super) fn settle_home_view_restore(&mut self, ctx: &Context, node_id: &str) {
        if !matches!(
            self.view_restore.home_restores.get(node_id),
            Some(HomeRestore::Cached(_))
        ) {
            return;
        }
        let (ids, frames) = self.board_workspace_frames(Some(node_id));
        if frames.is_empty() {
            return;
        }
        let Some(HomeRestore::Cached(pending)) = self
            .view_restore
            .home_restores
            .insert(node_id.to_string(), HomeRestore::Done)
        else {
            return;
        };
        self.note_canvas_viewport(ctx);
        let viewport = self.view_restore.viewport_size;
        let Some(plan) = pending.resolve(self.canvas_view, &frames, [viewport.x, viewport.y], None) else {
            return;
        };
        let ViewRestore::View(view) = plan.restore else {
            return;
        };
        let moved = view != self.canvas_view;
        if moved {
            self.canvas_view = view;
            self.pan_target = None;
            self.mark_runtime_dirty();
        }
        // The selection can be a workspace that the live board does not have,
        // or one that is not in view: then the workspace of the restore gets it.
        if let Some(workspace) = plan.workspace.and_then(|index| ids.get(index).copied())
            && (moved
                || self.board.active_workspace.is_none_or(|active| {
                    !self.is_workspace_visible_in_board_mode(active) || !self.workspace_intersects_viewport(ctx, active)
                }))
        {
            self.select_restored_workspace(workspace);
        }
    }

    /// Keeps the view of the board on screen before another board replaces it.
    pub(super) fn remember_shown_board_view(&mut self, ctx: &Context) {
        self.note_canvas_viewport(ctx);
        self.view_restore.saved = self.board_views_for_save();
    }

    /// The saved views with the view of the board on screen, for the session file.
    pub(super) fn board_views_for_save(&self) -> BoardViewsState {
        let mut views = self.view_restore.saved.clone();
        let viewport = self.view_restore.viewport_size;
        if !(viewport.x > 0.0 && viewport.y > 0.0) {
            return views;
        }
        match self.sync.shown_home_board() {
            Some(node_id) => views.record_home(node_id, self.shown_board_view(Some(node_id))),
            // A local board that still waits for its restore shows a raw view, not the one to keep.
            None if self.sync.is_local_board_mode() && self.view_restore.pending_local.is_none() => {
                views.record_local(self.shown_board_view(None));
            }
            None => {}
        }
        views
    }

    /// The raw view of the local board, for a build that does not read the saved views.
    pub(super) fn local_canvas_view_for_save(&self, views: &BoardViewsState) -> CanvasViewState {
        if self.sync.is_local_board_mode() {
            return self.canvas_view;
        }
        views.local.as_ref().map_or(self.canvas_view, |local| local.view)
    }

    fn shown_board_view(&self, home: Option<&str>) -> SavedBoardView {
        let (_, frames) = self.board_workspace_frames(home);
        let focused_panel = self.board.focused.and_then(|panel_id| match home {
            None => self
                .board
                .panel(panel_id)
                .filter(|panel| !self.sync.is_mirror_panel(panel_id) && !panel.transient)
                .map(|panel| panel.local_id.clone()),
            Some(node_id) => self
                .sync
                .remote_panel_key(panel_id)
                .filter(|(owner, _)| owner == node_id)
                .map(|(_, remote_panel_id)| remote_panel_id),
        });
        let viewport = self.view_restore.viewport_size;
        SavedBoardView::capture(self.canvas_view, [viewport.x, viewport.y], frames, focused_panel)
    }

    /// The frames of the workspaces of the local board, or of the board of
    /// `home`, that the root window can show.
    fn board_workspace_frames(&self, home: Option<&str>) -> (Vec<WorkspaceId>, Vec<WorkspaceFrame>) {
        let bounds = self.board.workspace_bounds_map();
        self.board
            .workspaces
            .iter()
            .filter(|workspace| !self.detached_workspaces.contains_key(&workspace.local_id))
            .filter_map(|workspace| {
                let id = match (home, self.sync.workspace_owner(workspace.id)) {
                    (None, None) => workspace.local_id.clone(),
                    (Some(node_id), Some((owner, remote_workspace_id))) if owner == node_id => {
                        remote_workspace_id.to_string()
                    }
                    _ => return None,
                };
                let (pos, size) = super::view::workspace_frame(bounds.get(&workspace.id).copied(), workspace.position);
                Some((
                    workspace.id,
                    WorkspaceFrame {
                        id,
                        name: workspace.name.clone(),
                        min: [pos.x, pos.y],
                        max: [pos.x + size.x, pos.y + size.y],
                    },
                ))
            })
            .unzip()
    }
}

#[cfg(test)]
mod tests;

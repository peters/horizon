use egui::{Context, Pos2, Vec2};
use horizon_core::WorkspaceAlignment;

use super::super::{HorizonApp, WS_BG_PAD};
use super::attached_workspace_ids;

/// Which workspaces a tidy pass arranges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum TidyScope {
    /// Local workspaces only: a session load does not change the layout of a home.
    Local,
    /// The board selected in the main window.
    ActiveBoard,
}

impl HorizonApp {
    pub(in crate::app) fn frame_tidied_workspace(&mut self, ctx: &Context, position: Pos2, size: Vec2) {
        // Center a short frame. On a small display keep the workspace title in view at the current zoom.
        let visible_height = (self.canvas_rect(ctx).height() - 2.0 * WS_BG_PAD).max(0.0) / self.canvas_view.zoom;
        self.pan_to_canvas_pos_aligned(ctx, position, Vec2::new(size.x, size.y.min(visible_height)), true);
    }

    /// Arrange every workspace in the main window with its layout preset (Grid
    /// for one whose panels were placed by hand) and align the workspaces in a
    /// row in sidebar order. A mirror workspace is arranged by its home, so the
    /// home and every device keep the same layout.
    pub(in crate::app) fn tidy_attached_workspaces(
        &mut self,
        ctx: &Context,
        scope: TidyScope,
    ) -> Option<WorkspaceAlignment> {
        let local_view = self.sync.is_local_board_mode();
        if scope == TidyScope::ActiveBoard && !local_view {
            let attached = self.workspace_collision_scope(None);
            self.tidy_remote_workspaces(ctx, &attached);
            return None;
        }
        let mut attached = attached_workspace_ids(&self.board, &self.detached_workspaces);
        attached.retain(|id| !self.sync.is_mirror_workspace(*id));
        let tidy = self.board.tidy_workspaces(&attached, &attached);
        if tidy.changed {
            self.mark_runtime_dirty();
        }
        if !local_view {
            return None;
        }
        if let Some(alignment) = tidy.alignment
            && let Some((min, max)) = self.board.workspace_bounds(alignment.leftmost_workspace)
        {
            self.focus_workspace_bounds(ctx, min, max, true);
        }
        ctx.request_repaint();
        tidy.alignment
    }
}

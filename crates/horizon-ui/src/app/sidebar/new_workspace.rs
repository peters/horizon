//! Creating an empty local workspace from the sidebar or canvas.
use egui::Context;

use super::super::HorizonApp;

impl HorizonApp {
    /// Creates an empty workspace at `canvas_pos` or where new workspaces go.
    pub(in crate::app) fn create_new_workspace(&mut self, ctx: &Context, canvas_pos: Option<[f32; 2]>) {
        let name = format!("Workspace {}", self.board.workspaces.len() + 1);
        if self.try_remote_create_workspace(&name) {
            return;
        }
        match canvas_pos {
            Some(position) => {
                let _ = self.create_workspace_at_visible(ctx, &name, position);
            }
            None => {
                let _ = self.create_workspace_visible(ctx, &name);
            }
        }
        self.mark_runtime_dirty();
    }
}

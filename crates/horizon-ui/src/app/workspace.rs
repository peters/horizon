mod close;
mod paint;
mod render;
mod toolbar;

use std::collections::HashMap;

use egui::{Color32, Context, Pos2, Rect, Vec2};
use horizon_core::{Workspace, WorkspaceDockSide, WorkspaceId, WorkspaceLayout, WorkspacePlace};

use crate::theme;

use super::util::{OverlayExclusion, workspace_label_width};
use super::{HorizonApp, RenameEditAction, WS_BG_PAD, WS_LABEL_HEIGHT, WS_TITLE_HEIGHT};

use self::render::{WorkspaceRenderScope, render_workspace_visual};
use self::toolbar::workspace_layout_toolbar_rect;
pub(super) use close::close_empty_workspace_menu_item;

pub(super) struct WorkspaceLayoutCapabilities {
    pub can_arrange: bool,
    pub can_detach: bool,
    /// The workspace holds nothing, and the board keeps another one, so a person may remove it.
    pub can_remove_empty: bool,
}

struct WorkspaceVisual {
    id: WorkspaceId,
    name: String,
    place: WorkspacePlace,
    color: Color32,
    canvas_rect: Rect,
    screen_rect: Rect,
    label_canvas_rect: Rect,
    toolbar_canvas_rect: Rect,
    toolbar_screen_rect: Rect,
    is_active: bool,
    is_empty: bool,
    label_hidden: bool,
    panel_count: usize,
    layout: Option<WorkspaceLayout>,
    capabilities: WorkspaceLayoutCapabilities,
    is_remote_mirror: bool,
    can_close_on_home: bool,
    /// The cast button shows as on: a cast of this workspace runs or its picker is open.
    #[cfg(target_os = "linux")]
    casting: bool,
}

struct WorkspaceInteraction {
    activate_workspace: bool,
    drag_delta: Vec2,
    drag_stopped: bool,
    start_rename: bool,
    rename_action: RenameEditAction,
    context_menu_open: bool,
    action: Option<WorkspaceAction>,
}

enum WorkspaceAction {
    Focus,
    Fit,
    ClearLayout,
    ArrangeLayout(WorkspaceLayout),
    SetPlace(WorkspacePlace),
    CloseEmpty,
    CloseAllPanels,
    CloseOnHome,
    Detach,
    #[cfg(target_os = "linux")]
    Cast,
}

const WORKSPACE_LAYOUT_BUTTON_HEIGHT: f32 = 24.0;
const WORKSPACE_LAYOUT_BUTTON_SPACING: f32 = 4.0;
const WORKSPACE_LAYOUT_DEFAULT_BUTTON_WIDTH: f32 = 60.0;
const WORKSPACE_LAYOUT_TOOLBAR_MARGIN_X: i8 = 6;
const WORKSPACE_LAYOUT_TOOLBAR_MARGIN_Y: i8 = 5;
const WORKSPACE_LAYOUT_TOOLBAR_OFFSET_X: f32 = 10.0;
const WORKSPACE_DOCK_SNAP_DISTANCE: f32 = 72.0;

#[derive(Clone, Copy)]
struct WorkspaceDockTarget {
    dragged_workspace_id: WorkspaceId,
    workspace_id: WorkspaceId,
    side: WorkspaceDockSide,
}

impl HorizonApp {
    pub(super) fn workspace_layout_capabilities(&self, workspace: &Workspace) -> WorkspaceLayoutCapabilities {
        WorkspaceLayoutCapabilities {
            can_arrange: self.workspace_can_arrange_panels(workspace.id),
            can_detach: self.workspace_can_detach(workspace.id),
            can_remove_empty: self.workspace_after_empty_close(workspace).is_some(),
        }
    }

    pub(super) fn workspace_can_arrange_panels(&self, id: WorkspaceId) -> bool {
        if self.sync.is_mirror_workspace(id) {
            return self.template_config.sync.device_role() == horizon_core::sync::SyncDeviceRole::Full;
        }
        self.board.workspace_accepts_panel_layout(id)
    }

    #[profiling::function]
    pub(super) fn render_workspace_backgrounds(
        &mut self,
        ctx: &Context,
        workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
        overlay_zones: &OverlayExclusion,
    ) {
        let show_layout_toolbar = true;
        self.render_workspace_backgrounds_in_rect(
            ctx,
            workspace_bounds,
            overlay_zones,
            self.canvas_rect(ctx),
            None,
            show_layout_toolbar,
        );
    }

    #[profiling::function]
    pub(super) fn render_detached_workspace_backgrounds(
        &mut self,
        ctx: &Context,
        workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
        canvas_rect: Rect,
        workspace_id: WorkspaceId,
    ) {
        self.render_workspace_backgrounds_in_rect(
            ctx,
            workspace_bounds,
            &OverlayExclusion::new(Vec::new()),
            canvas_rect,
            Some(workspace_id),
            false,
        );
    }

    #[profiling::function]
    fn render_workspace_backgrounds_in_rect(
        &mut self,
        ctx: &Context,
        workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
        overlay_zones: &OverlayExclusion,
        canvas_rect: Rect,
        visible_detached_workspace: Option<WorkspaceId>,
        show_layout_toolbar: bool,
    ) {
        let canvas_transform = super::view::canvas_scene_transform(canvas_rect, self.canvas_view);
        let canvas_clip_rect = canvas_transform.inverse() * canvas_rect;
        let visuals = self.workspace_visuals(canvas_rect, workspace_bounds, overlay_zones, visible_detached_workspace);
        let workspace_collision_ids = self.workspace_collision_scope(visible_detached_workspace);

        self.workspace_screen_rects.clear();
        let mut pending_workspace_moves = Vec::new();
        let mut focus_workspace = None;
        let mut start_rename_workspace = None;
        let mut rename_action = RenameEditAction::None;
        let mut clear_workspace_layout = None;
        let mut arrange_workspace = None;
        let mut set_workspace_place = None;
        let mut close_empty_workspace = None;
        let mut close_workspace_panels = None;
        let mut close_workspace_on_home = None;
        let mut moved_remote_workspaces = Vec::new();
        let mut focus_workspace_view = None;
        let mut fit_workspace_view = None;
        let mut dock_workspace = None;
        let mut context_menu_open = false;

        for workspace in &visuals {
            self.workspace_screen_rects.push((workspace.id, workspace.screen_rect));

            let is_renaming = self.renaming_workspace == Some(workspace.id);
            let scope = WorkspaceRenderScope {
                catalog: &self.remote_hosts_catalog,
                overlay_zones,
                show_layout_toolbar,
                canvas_transform,
                canvas_clip_rect,
            };
            let interaction = if is_renaming {
                render_workspace_visual(ctx, workspace, Some(&mut self.rename_buffer), &scope)
            } else {
                render_workspace_visual(ctx, workspace, None, &scope)
            };
            context_menu_open |= interaction.context_menu_open;

            if interaction.activate_workspace {
                focus_workspace = Some(workspace.id);
            }
            if interaction.drag_delta != Vec2::ZERO {
                pending_workspace_moves.push((workspace.id, interaction.drag_delta));
            }
            if interaction.drag_stopped {
                dock_workspace = workspace_dock_target(
                    workspace.id,
                    workspace.screen_rect.translate(interaction.drag_delta),
                    &visuals,
                );
                if workspace.is_remote_mirror {
                    moved_remote_workspaces.push(workspace.id);
                }
            }
            if interaction.start_rename {
                start_rename_workspace = Some((workspace.id, workspace.name.clone()));
            }
            if interaction.rename_action != RenameEditAction::None {
                rename_action = interaction.rename_action;
            }
            match interaction.action {
                Some(WorkspaceAction::Focus) => {
                    focus_workspace_view = Some(workspace.id);
                }
                Some(WorkspaceAction::Fit) => {
                    fit_workspace_view = Some(workspace.id);
                }
                Some(WorkspaceAction::ClearLayout) => {
                    focus_workspace = Some(workspace.id);
                    clear_workspace_layout = Some(workspace.id);
                }
                Some(WorkspaceAction::ArrangeLayout(layout)) => {
                    focus_workspace = Some(workspace.id);
                    arrange_workspace = Some((workspace.id, layout));
                }
                Some(WorkspaceAction::SetPlace(place)) => {
                    focus_workspace = Some(workspace.id);
                    set_workspace_place = Some((workspace.id, place));
                }
                Some(WorkspaceAction::Detach) => {
                    focus_workspace = Some(workspace.id);
                    self.detach_workspace(workspace.id);
                }
                #[cfg(target_os = "linux")]
                Some(WorkspaceAction::Cast) => {
                    focus_workspace = Some(workspace.id);
                    self.toggle_workspace_cast_picker(workspace.id, ctx);
                }
                Some(WorkspaceAction::CloseEmpty) => close_empty_workspace = Some(workspace.id),
                Some(WorkspaceAction::CloseAllPanels) => {
                    focus_workspace = Some(workspace.id);
                    close_workspace_panels = Some(workspace.id);
                }
                Some(WorkspaceAction::CloseOnHome) => {
                    close_workspace_on_home = Some(workspace.id);
                }
                None => {}
            }
        }

        if let Some((workspace_id, current_name)) = start_rename_workspace {
            self.clear_panel_rename();
            self.renaming_workspace = Some(workspace_id);
            self.rename_buffer = current_name;
        }

        match rename_action {
            RenameEditAction::Commit => {
                if let Some(workspace_id) = self.renaming_workspace {
                    let name = self.rename_buffer.trim().to_string();
                    if !name.is_empty()
                        && !self.try_remote_rename_workspace(workspace_id, &name)
                        && self.board.rename_workspace(workspace_id, &name)
                    {
                        self.mark_runtime_dirty();
                    }
                    self.clear_workspace_rename();
                }
            }
            RenameEditAction::Cancel => self.clear_workspace_rename(),
            RenameEditAction::None => {}
        }

        if let Some(workspace_id) = focus_workspace {
            self.board.focus_workspace(workspace_id);
        }
        // Focus/fit for the workspace shown in a detached window must target
        // that window's canvas rect; the visible-canvas helpers reject
        // detached workspaces because they only pan the main canvas.
        if let Some(workspace_id) = focus_workspace_view {
            if visible_detached_workspace == Some(workspace_id) {
                let _ = self.focus_workspace_in_rect(workspace_id, canvas_rect);
            } else {
                let _ = self.focus_workspace_visible(ctx, workspace_id, false);
            }
        }
        if let Some(workspace_id) = fit_workspace_view {
            if visible_detached_workspace == Some(workspace_id) {
                let _ = self.fit_workspace_in_rect(workspace_id, canvas_rect);
            } else {
                let _ = self.fit_workspace_visible(ctx, workspace_id);
            }
        }
        if let Some(workspace_id) = clear_workspace_layout
            && !self.try_remote_arrange_workspace(workspace_id, None)
            && self.board.clear_workspace_layout(workspace_id)
        {
            self.mark_runtime_dirty();
        }
        if context_menu_open {
            self.maybe_start_remote_hosts_refresh(ctx);
        }
        if let Some((workspace_id, layout)) = arrange_workspace
            && !self.try_remote_arrange_workspace(workspace_id, Some(layout))
        {
            self.board.arrange_workspace(workspace_id, layout);
            self.mark_runtime_dirty();
        }
        if let Some((workspace_id, place)) = set_workspace_place
            && self.board.set_workspace_place(workspace_id, place)
        {
            self.mark_runtime_dirty();
        }
        if let Some(workspace_id) = close_empty_workspace {
            self.close_empty_workspace(ctx, workspace_id);
        }
        if let Some(workspace_id) = close_workspace_panels {
            self.close_workspace_panels(workspace_id);
        }
        if let Some(workspace_id) = close_workspace_on_home {
            let _ = self.try_remote_close_workspace_on_home(workspace_id);
        }

        if !self.canvas_pan_input_claimed {
            for (workspace_id, delta) in pending_workspace_moves {
                if dock_workspace.is_some_and(|target| target.dragged_workspace_id == workspace_id) {
                    continue;
                }
                let _ = self.board.translate_workspace_with_push_in_scope(
                    workspace_id,
                    [delta.x, delta.y],
                    &workspace_collision_ids,
                );
                self.mark_runtime_dirty();
            }
            if let Some(target) = dock_workspace
                && self.board.move_workspace_beside_in_scope(
                    target.dragged_workspace_id,
                    target.workspace_id,
                    target.side,
                    &workspace_collision_ids,
                )
            {
                self.mark_runtime_dirty();
            }
            for workspace_id in moved_remote_workspaces {
                if let Some(pos) = self.board.workspace(workspace_id).map(|ws| ws.position) {
                    let _ = self.try_remote_move_workspace(workspace_id, pos);
                }
            }
        }
    }

    #[profiling::function]
    fn workspace_visuals(
        &self,
        canvas_rect: Rect,
        workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
        overlay_zones: &OverlayExclusion,
        visible_detached_workspace: Option<WorkspaceId>,
    ) -> Vec<WorkspaceVisual> {
        self.board
            .workspaces
            .iter()
            .filter_map(|workspace| {
                if visible_detached_workspace != Some(workspace.id)
                    && (self.workspace_is_detached(workspace.id)
                        || !self.is_workspace_visible_in_board_mode(workspace.id))
                {
                    return None;
                }

                let color = theme::workspace_accent(workspace.color_idx);
                let is_active = self.board.active_workspace == Some(workspace.id);
                let (workspace_canvas_rect, screen_rect, is_empty) =
                    if let Some((min, max)) = workspace_bounds.get(&workspace.id).copied() {
                        let top_left = Pos2::new(min[0] - WS_BG_PAD, min[1] - WS_BG_PAD - WS_TITLE_HEIGHT);
                        let bottom_right = Pos2::new(max[0] + WS_BG_PAD, max[1] + WS_BG_PAD);
                        let canvas_rect_local = Rect::from_min_max(top_left, bottom_right);
                        let screen_rect = Rect::from_min_size(
                            self.canvas_to_screen(canvas_rect, canvas_rect_local.min),
                            self.canvas_size_to_screen(canvas_rect_local.size()),
                        )
                        .intersect(canvas_rect);
                        (canvas_rect_local, screen_rect, false)
                    } else {
                        let canvas_rect_local = Rect::from_min_size(
                            Pos2::new(workspace.position[0], workspace.position[1]),
                            Self::empty_workspace_size(),
                        );
                        let screen_rect = Rect::from_min_size(
                            self.canvas_to_screen(canvas_rect, canvas_rect_local.min),
                            self.canvas_size_to_screen(canvas_rect_local.size()),
                        )
                        .intersect(canvas_rect);
                        (canvas_rect_local, screen_rect, true)
                    };

                // Cull off-screen workspaces to avoid painting backgrounds and
                // labels for workspaces the user cannot see.
                if !screen_rect.is_positive() || !canvas_rect.intersects(screen_rect) {
                    return None;
                }

                let place_badge = workspace.place.badge_label();
                let label_canvas_rect = Rect::from_min_size(
                    workspace_canvas_rect.min + Vec2::new(14.0, 12.0),
                    Vec2::new(
                        workspace_label_width(&workspace.name, place_badge.as_deref()),
                        WS_LABEL_HEIGHT,
                    ),
                );
                let label_screen_rect = Rect::from_min_size(
                    self.canvas_to_screen(canvas_rect, label_canvas_rect.min),
                    self.canvas_size_to_screen(label_canvas_rect.size()),
                );
                let toolbar_canvas_rect = workspace_layout_toolbar_rect(label_canvas_rect);
                let toolbar_screen_rect = Rect::from_min_size(
                    self.canvas_to_screen(canvas_rect, toolbar_canvas_rect.min),
                    self.canvas_size_to_screen(toolbar_canvas_rect.size()),
                );
                Some(WorkspaceVisual {
                    id: workspace.id,
                    name: workspace.name.clone(),
                    place: workspace.place.clone(),
                    color,
                    canvas_rect: workspace_canvas_rect,
                    screen_rect,
                    label_canvas_rect,
                    toolbar_canvas_rect,
                    toolbar_screen_rect,
                    is_active,
                    is_empty,
                    label_hidden: overlay_zones.intersects(label_screen_rect),
                    panel_count: workspace.panels.len(),
                    layout: workspace.layout,
                    capabilities: self.workspace_layout_capabilities(workspace),
                    is_remote_mirror: self.sync.is_mirror_workspace(workspace.id),
                    can_close_on_home: self.sync.is_mirror_workspace(workspace.id)
                        && self.template_config.sync.device_role() == horizon_core::sync::SyncDeviceRole::Full,
                    #[cfg(target_os = "linux")]
                    casting: self.workspace_cast_highlighted(workspace.id),
                })
            })
            .collect()
    }
}

fn workspace_dock_target(
    dragged_workspace_id: WorkspaceId,
    dragged_screen_rect: Rect,
    visuals: &[WorkspaceVisual],
) -> Option<WorkspaceDockTarget> {
    visuals
        .iter()
        .filter(|workspace| workspace.id != dragged_workspace_id)
        .filter_map(|workspace| {
            workspace_dock_side(dragged_screen_rect, workspace.screen_rect).map(|side| {
                let delta = dragged_screen_rect.center() - workspace.screen_rect.center();
                (
                    WorkspaceDockTarget {
                        dragged_workspace_id,
                        workspace_id: workspace.id,
                        side,
                    },
                    delta.length_sq(),
                )
            })
        })
        .min_by(|left, right| left.1.total_cmp(&right.1))
        .map(|(target, _)| target)
}

fn workspace_dock_side(dragged_rect: Rect, target_rect: Rect) -> Option<WorkspaceDockSide> {
    if !target_rect
        .expand(WORKSPACE_DOCK_SNAP_DISTANCE)
        .intersects(dragged_rect)
    {
        return None;
    }

    let delta = dragged_rect.center() - target_rect.center();
    if delta.x.abs() >= delta.y.abs() {
        Some(if delta.x <= 0.0 {
            WorkspaceDockSide::Left
        } else {
            WorkspaceDockSide::Right
        })
    } else {
        Some(if delta.y <= 0.0 {
            WorkspaceDockSide::Above
        } else {
            WorkspaceDockSide::Below
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{WorkspaceVisual, toolbar::should_show_workspace_layout_toolbar};
    use egui::{Color32, Pos2, Rect, Vec2};
    use horizon_core::WorkspaceId;

    fn workspace_visual(panel_count: usize) -> WorkspaceVisual {
        let rect = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(120.0, 64.0));
        WorkspaceVisual {
            id: WorkspaceId(1),
            name: "Alpha".to_string(),
            place: horizon_core::WorkspacePlace::Local,
            color: Color32::WHITE,
            canvas_rect: rect,
            screen_rect: rect,
            label_canvas_rect: rect,
            toolbar_canvas_rect: rect,
            toolbar_screen_rect: rect,
            is_active: false,
            is_empty: panel_count == 0,
            label_hidden: false,
            panel_count,
            layout: None,
            capabilities: super::WorkspaceLayoutCapabilities {
                can_arrange: true,
                can_detach: true,
                can_remove_empty: false,
            },
            is_remote_mirror: false,
            can_close_on_home: false,
            #[cfg(target_os = "linux")]
            casting: false,
        }
    }

    #[test]
    fn layout_toolbar_stays_hidden_for_empty_workspaces() {
        assert!(!should_show_workspace_layout_toolbar(&workspace_visual(0)));
    }

    #[test]
    fn layout_toolbar_stays_visible_for_single_panel_workspaces() {
        assert!(should_show_workspace_layout_toolbar(&workspace_visual(1)));
    }

    #[test]
    fn layout_toolbar_stays_for_a_workspace_of_only_hidden_panels() {
        // Hidden panels give a workspace no bounds, so it looks empty.
        let mut hidden_only = workspace_visual(2);
        hidden_only.is_empty = true;
        assert!(should_show_workspace_layout_toolbar(&hidden_only));
    }
}

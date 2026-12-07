use std::cmp::Ordering;
use std::collections::HashMap;

use egui::containers::panel::PanelState;
use egui::{Context, Id, Pos2, Rect, Vec2};
use horizon_core::{PanelId, WorkspaceId};

use crate::app::detached_viewports::detached_canvas_rect;
use crate::app::minimap::{minimap_area_id, minimap_fit_size, minimap_fits, minimap_room};
use crate::app::settings::{SETTINGS_BAR_HEIGHT, SETTINGS_BAR_ID, settings_panel_default_width};
use crate::app::util::{OverlayExclusion, viewport_local_rect};
use crate::app::{HorizonApp, MINIMAP_MARGIN, MINIMAP_PAD, SIDEBAR_WIDTH, TOOLBAR_HEIGHT};

pub(super) fn panel_focus_target_at_pointer_press(
    panel_order: &[PanelId],
    panel_rects: &HashMap<PanelId, Rect>,
    focused_panel: Option<PanelId>,
    pointer_pos: Pos2,
) -> Option<PanelId> {
    if focused_panel.is_some_and(|panel_id| {
        panel_rects
            .get(&panel_id)
            .is_some_and(|rect| rect.contains(pointer_pos))
    }) {
        return focused_panel;
    }

    panel_order
        .iter()
        .rev()
        .copied()
        .find(|panel_id| panel_rects.get(panel_id).is_some_and(|rect| rect.contains(pointer_pos)))
}

impl HorizonApp {
    pub(in crate::app) fn leftmost_workspace_id(&self) -> Option<WorkspaceId> {
        self.board
            .workspaces
            .iter()
            .filter(|workspace| {
                !self.workspace_is_detached(workspace.id) && self.is_workspace_visible_in_board_mode(workspace.id)
            })
            .min_by(|left, right| {
                left.position[0]
                    .partial_cmp(&right.position[0])
                    .unwrap_or(Ordering::Equal)
            })
            .map(|workspace| workspace.id)
    }

    pub(in crate::app) fn canvas_rect(&self, ctx: &Context) -> Rect {
        let viewport = viewport_local_rect(ctx);
        let settings_panel_rect = self.settings_panel_rect_for_layout(viewport);
        let settings_bar_rect = self.settings_bar_rect(ctx, viewport);
        let sidebar_width = if self.sidebar_visible { SIDEBAR_WIDTH } else { 0.0 };
        canvas_rect_for_layout(viewport, sidebar_width, settings_panel_rect, settings_bar_rect)
    }

    pub(in crate::app) fn fixed_overlays_visible(&self) -> bool {
        self.settings.is_none()
    }

    fn settings_panel_rect_for_layout(&self, viewport: Rect) -> Option<Rect> {
        // The rectangle that the panel took this frame comes from the panel
        // itself: a rect that egui remembered of the panel is not that rect,
        // because egui moves the left edge of a panel whose content overflows.
        let taken = self.settings.as_ref().and_then(|editor| editor.panel_rect);
        estimated_settings_panel_rect(viewport, self.settings.is_some(), taken)
    }

    fn settings_bar_rect(&self, ctx: &Context, viewport: Rect) -> Option<Rect> {
        estimated_settings_bar_rect(
            viewport,
            self.settings.is_some(),
            PanelState::load(ctx, Id::unique(SETTINGS_BAR_ID)).map(|state| state.outer_rect),
        )
    }

    /// Screen-space rectangles occupied by fixed overlay widgets. Compute this
    /// once per frame and pass to rendering code that positions canvas-space
    /// elements (e.g. workspace labels) so they stay clear.
    pub(in crate::app) fn overlay_exclusion_zones(&self, ctx: &Context) -> OverlayExclusion {
        self.overlay_exclusion_zones_for(ctx, None)
    }

    /// The same rectangles for the viewport actually being handled. A detached
    /// window paints only its own workspace minimap, so the root window's
    /// sidebar, settings and banners must not claim a gesture there, and its
    /// minimap is painted even when no workspace is attached.
    pub(in crate::app) fn overlay_exclusion_zones_for(
        &self,
        ctx: &Context,
        detached_workspace: Option<WorkspaceId>,
    ) -> OverlayExclusion {
        let root = detached_workspace.is_none();
        let viewport = viewport_local_rect(ctx);
        let mut zones: Vec<_> = self.preset_picker_rect(ctx).into_iter().collect();
        let sidebar_width = if root && self.sidebar_visible {
            SIDEBAR_WIDTH
        } else {
            0.0
        };

        if sidebar_width > 0.0 {
            zones.push(Rect::from_min_max(
                Pos2::new(viewport.min.x, viewport.min.y + TOOLBAR_HEIGHT),
                Pos2::new(viewport.min.x + sidebar_width, viewport.max.y),
            ));
        }

        if root {
            if let Some(rect) = self.settings_panel_rect_for_layout(viewport) {
                zones.push(rect);
            }
            if let Some(rect) = self.settings_bar_rect(ctx, viewport) {
                zones.push(rect);
            }
        }

        if let Some(rect) = self.minimap_overlay_rect_for(ctx, detached_workspace) {
            zones.push(rect);
        }

        if root && let Some(rect) = self.work_resume_overlay_rect(ctx) {
            zones.push(rect);
        }

        #[cfg(target_os = "linux")]
        if root {
            zones.extend(self.cast_control_screen_rects(ctx));
        }

        OverlayExclusion::new(zones)
    }

    #[cfg(test)]
    pub(in crate::app) fn minimap_overlay_rect(&self, ctx: &Context) -> Option<Rect> {
        self.minimap_overlay_rect_for(ctx, None)
    }

    fn minimap_overlay_rect_for(&self, ctx: &Context, detached_workspace: Option<WorkspaceId>) -> Option<Rect> {
        if !self.fixed_overlays_visible()
            || !self.minimap_visible
            || (detached_workspace.is_none() && !self.any_attached_workspace())
        {
            return None;
        }
        let viewport = viewport_local_rect(ctx);
        let overlays = &self.template_config.overlays;
        let configured = Vec2::new(overlays.minimap_width, overlays.minimap_height);
        let (canvas, area_id) = if let Some(id) = detached_workspace {
            (
                detached_canvas_rect(ctx),
                minimap_area_id(Some(&self.board.workspace(id)?.local_id)),
            )
        } else {
            (self.canvas_rect(ctx), minimap_area_id(None))
        };
        if !minimap_fits(canvas, minimap_fit_size(configured)) {
            return None;
        }
        let corner = viewport.max - Vec2::splat(MINIMAP_MARGIN);
        let painted = ctx.memory(|memory| {
            let layer = egui::LayerId::new(egui::Order::Foreground, area_id);
            memory.area_rect(area_id).filter(|_| memory.areas().is_visible(&layer))
        });
        if let Some(rect) = painted
            && rect.max.distance(corner) <= ctx.pixels_per_point().recip()
        {
            return Some(rect);
        }
        // Before the first paint at this window size, reserve the largest possible map.
        let size = minimap_room(canvas, configured) + Vec2::splat(MINIMAP_PAD * 2.0);
        Some(Rect::from_min_size(corner - size, size))
    }

    pub(in crate::app) fn root_panel_focused(&self) -> bool {
        self.board.focused.is_some_and(|panel_id| {
            self.board
                .panel(panel_id)
                .is_some_and(|panel| !self.workspace_is_detached(panel.workspace_id))
        })
    }

    pub(in crate::app) fn take_root_panel_focus(&mut self) -> Option<PanelId> {
        if self.root_panel_focused() {
            self.board.focused.take()
        } else {
            None
        }
    }

    pub(in crate::app) fn sync_panel_focus_from_pointer_press(&mut self, ctx: &Context) {
        let Some(pointer_pos) = ctx.input(|input| {
            input.events.iter().rev().find_map(|event| match event {
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    ..
                } => Some(*pos),
                _ => None,
            })
        }) else {
            return;
        };

        let viewport = viewport_local_rect(ctx);
        if self
            .settings_panel_rect_for_layout(viewport)
            .is_some_and(|rect| rect.contains(pointer_pos))
        {
            // Clicking back into Settings moves keyboard ownership off any
            // focused root canvas panel so Escape and shortcuts apply to Settings.
            if self.root_panel_focused() {
                self.board.focused = None;
                ctx.memory_mut(|memory| {
                    if let Some(id) = memory.focused() {
                        memory.surrender_focus(id);
                    }
                });
            }
            return;
        }

        if self.overlay_exclusion_zones(ctx).contains(pointer_pos) {
            return;
        }

        let panel_geometry = self.visible_panel_geometry_for_canvas_view(self.canvas_rect(ctx), None);
        let panel_order: Vec<_> = panel_geometry.iter().map(|(panel_id, _)| *panel_id).collect();
        let panel_rects: HashMap<_, _> = panel_geometry
            .into_iter()
            .map(|(panel_id, geometry)| (panel_id, geometry.screen_rect))
            .collect();

        if let Some(panel_id) =
            panel_focus_target_at_pointer_press(&panel_order, &panel_rects, self.board.focused, pointer_pos)
        {
            self.board.focus(panel_id);
        }
    }
}

pub(super) fn canvas_rect_for_layout(
    viewport: Rect,
    sidebar_width: f32,
    settings_panel_rect: Option<Rect>,
    settings_bar_rect: Option<Rect>,
) -> Rect {
    let left = viewport.min.x + sidebar_width;
    let right = settings_panel_rect.map_or(viewport.max.x, |rect| rect.min.x);
    let bottom = settings_bar_rect.map_or(viewport.max.y, |rect| rect.min.y);

    Rect::from_min_max(
        Pos2::new(left, viewport.min.y + TOOLBAR_HEIGHT),
        Pos2::new(right, bottom),
    )
}

pub(super) fn estimated_settings_panel_rect(
    viewport: Rect,
    settings_open: bool,
    remembered_rect: Option<Rect>,
) -> Option<Rect> {
    if !settings_open {
        return None;
    }

    remembered_rect.or_else(|| {
        let width = settings_panel_default_width(viewport.width());
        Some(Rect::from_min_max(
            Pos2::new(viewport.max.x - width, viewport.min.y + TOOLBAR_HEIGHT),
            Pos2::new(viewport.max.x, viewport.max.y - SETTINGS_BAR_HEIGHT),
        ))
    })
}

pub(super) fn estimated_settings_bar_rect(
    viewport: Rect,
    settings_open: bool,
    remembered_rect: Option<Rect>,
) -> Option<Rect> {
    if !settings_open {
        return None;
    }

    remembered_rect.or_else(|| {
        Some(Rect::from_min_max(
            Pos2::new(viewport.min.x, viewport.max.y - SETTINGS_BAR_HEIGHT),
            viewport.max,
        ))
    })
}

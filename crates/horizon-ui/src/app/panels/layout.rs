use egui::{Id, Pos2, Rect, Vec2};
use horizon_core::{Panel, PanelId, WorkspaceId};

use super::super::{HorizonApp, PANEL_PADDING, PANEL_TITLEBAR_HEIGHT};

#[derive(Clone, Copy)]
pub(in crate::app) struct PanelScreenGeometry {
    pub(in crate::app) screen_rect: Rect,
    pub(in crate::app) terminal_body_screen_rect: Option<Rect>,
    /// Body where a panel can own zoom input. Fixed browsers forward modifier
    /// wheels to the page; their native pinches stay with the canvas.
    pub(in crate::app) zoom_body: Option<Rect>,
}

/// The salt of the egui layer a panel is painted in.
pub(in crate::app) fn panel_layer_salt(panel_id: PanelId) -> Id {
    Id::unique(("panel", panel_id.0))
}

/// Vertical chrome insets that shrink a panel's inner body below the titlebar
/// and above the bottom edge.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::app) struct PanelBodyInsets {
    pub(in crate::app) goal_height: f32,
    pub(in crate::app) prompt_bar_height: f32,
}

impl PanelBodyInsets {
    pub(in crate::app) const ZERO: Self = Self {
        goal_height: 0.0,
        prompt_bar_height: 0.0,
    };

    pub(in crate::app) const fn new(goal_height: f32, prompt_bar_height: f32) -> Self {
        Self {
            goal_height,
            prompt_bar_height,
        }
    }
}

pub(super) struct PanelContentLayout {
    pub(super) goal_bar: Option<Rect>,
    pub(super) body: Rect,
    pub(super) prompt_bar: Option<Rect>,
}

pub(super) fn panel_content_layout(content_rect: Rect, insets: PanelBodyInsets) -> PanelContentLayout {
    let goal_bar = (insets.goal_height > 0.0).then(|| {
        Rect::from_min_max(
            content_rect.min,
            Pos2::new(
                content_rect.max.x,
                (content_rect.min.y + insets.goal_height).min(content_rect.max.y),
            ),
        )
    });
    let prompt_bar = (insets.prompt_bar_height > 0.0).then(|| {
        let top = (content_rect.max.y - insets.prompt_bar_height).max(content_rect.min.y + insets.goal_height);
        Rect::from_min_max(Pos2::new(content_rect.min.x, top), content_rect.max)
    });
    let body_top = content_rect.min.y + insets.goal_height + PANEL_PADDING;
    let body_bottom = (content_rect.max.y - insets.prompt_bar_height - PANEL_PADDING).max(body_top);
    let body = Rect::from_min_max(
        Pos2::new(content_rect.min.x + PANEL_PADDING, body_top),
        Pos2::new(content_rect.max.x - PANEL_PADDING, body_bottom),
    );
    PanelContentLayout {
        goal_bar,
        body,
        prompt_bar,
    }
}

pub(in crate::app) fn panel_body_size_for_panel_size(panel_size: Vec2, insets: PanelBodyInsets) -> Vec2 {
    PanelFrame::with_insets(Rect::from_min_size(Pos2::ZERO, panel_size), insets)
        .body
        .size()
}

pub(super) struct PanelFrame {
    pub(super) panel: Rect,
    pub(super) titlebar: Rect,
    pub(super) goal_bar: Option<Rect>,
    pub(super) body: Rect,
    pub(super) prompt_bar: Option<Rect>,
    pub(super) close: Rect,
}

impl PanelFrame {
    pub(in crate::app::panels) fn with_insets(panel_rect: Rect, insets: PanelBodyInsets) -> Self {
        let titlebar = Rect::from_min_max(
            panel_rect.min,
            Pos2::new(panel_rect.max.x, panel_rect.min.y + PANEL_TITLEBAR_HEIGHT),
        );
        let content_rect = Rect::from_min_max(Pos2::new(panel_rect.min.x, titlebar.max.y), panel_rect.max);
        let layout = panel_content_layout(content_rect, insets);
        let close = Rect::from_center_size(
            Pos2::new(panel_rect.max.x - 18.0, panel_rect.min.y + PANEL_TITLEBAR_HEIGHT * 0.5),
            Vec2::splat(16.0),
        );

        Self {
            panel: panel_rect,
            titlebar,
            goal_bar: layout.goal_bar,
            body: layout.body,
            prompt_bar: layout.prompt_bar,
            close,
        }
    }
}

pub(super) fn clip_screen_rect_to_canvas(raw_rect: Rect, canvas_rect: Rect) -> Option<Rect> {
    let clipped = raw_rect.intersect(canvas_rect);
    (clipped.is_positive()
        && clipped.min.x.is_finite()
        && clipped.min.y.is_finite()
        && clipped.max.x.is_finite()
        && clipped.max.y.is_finite())
    .then_some(clipped)
}

pub(super) trait CanvasClippedArea {
    fn clip_to_canvas(self, canvas_layer_clip: Rect) -> Self;
}

impl CanvasClippedArea for egui::Area {
    fn clip_to_canvas(self, canvas_layer_clip: Rect) -> Self {
        // Keep the explicit clip for hit-testing without forcing the panel's
        // freely positioned canvas coordinates inside that rectangle.
        self.constrain_to(canvas_layer_clip).constrain(false)
    }
}

impl HorizonApp {
    pub(in crate::app) fn panel_body_insets(&self, panel: &Panel) -> PanelBodyInsets {
        PanelBodyInsets::new(self.panel_goal_height(panel), self.panel_prompt_bar_height(panel.id))
    }

    pub(in crate::app) fn panel_body_insets_for_id(&self, panel_id: PanelId) -> PanelBodyInsets {
        let goal_height = self
            .board
            .panel(panel_id)
            .map_or(0.0, |panel| self.panel_goal_height(panel));
        PanelBodyInsets::new(goal_height, self.panel_prompt_bar_height(panel_id))
    }

    pub(in crate::app) fn visible_panel_geometry_for_canvas_view(
        &self,
        canvas_rect: Rect,
        visible_workspace: Option<WorkspaceId>,
    ) -> Vec<(PanelId, PanelScreenGeometry)> {
        self.board
            .panels
            .iter()
            .filter(|panel| panel.visible)
            .filter(|panel| match visible_workspace {
                Some(workspace_id) => panel.workspace_id == workspace_id,
                None => {
                    !self.workspace_is_detached(panel.workspace_id)
                        && self.is_workspace_visible_in_board_mode(panel.workspace_id)
                }
            })
            .filter_map(|panel| {
                self.panel_screen_geometry(panel, canvas_rect)
                    .map(|geometry| (panel.id, geometry))
            })
            .collect()
    }

    pub(in crate::app) fn panel_screen_geometry(
        &self,
        panel: &Panel,
        canvas_rect: Rect,
    ) -> Option<PanelScreenGeometry> {
        let canvas_position = self.arranged_panel_position(
            panel.id,
            panel.workspace_id,
            Pos2::new(panel.layout.position[0], panel.layout.position[1]),
        );
        let canvas_size = Vec2::new(panel.layout.size[0], panel.layout.size[1]);
        let screen_rect = clip_screen_rect_to_canvas(
            Rect::from_min_size(
                self.canvas_to_screen(canvas_rect, canvas_position),
                self.canvas_size_to_screen(canvas_size),
            ),
            canvas_rect,
        )?;
        let body_screen_rect = || {
            let panel_rect = Rect::from_min_size(canvas_position, canvas_size);
            let body_rect = PanelFrame::with_insets(panel_rect, self.panel_body_insets(panel)).body;
            clip_screen_rect_to_canvas(
                Rect::from_min_size(
                    self.canvas_to_screen(canvas_rect, body_rect.min),
                    self.canvas_size_to_screen(body_rect.size()),
                ),
                canvas_rect,
            )
        };
        let terminal_body_screen_rect = panel.terminal().is_some().then(body_screen_rect).flatten();
        // Content, not kind: a device panel that failed to spawn shows a
        // terminal transcript and zooms nothing.
        let zoom_body = (panel.browser().is_some() || panel.device().is_some())
            .then(body_screen_rect)
            .flatten();

        Some(PanelScreenGeometry {
            screen_rect,
            terminal_body_screen_rect,
            zoom_body,
        })
    }
}

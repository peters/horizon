use egui::{Id, Pos2, Rect, Vec2};
use horizon_core::{Panel, PanelChromeHeights, PanelId, PanelView, WorkspaceId, active_question};

use super::super::panel_chrome::{PanelHead, panel_shows_view_tabs};
use super::super::{HorizonApp, PANEL_MIN_SIZE, PANEL_PADDING};
use super::brief_chrome::REPLY_PROMPT_BAR_HEIGHT;
use super::conversation_body::current_conversation_input;

#[derive(Clone, Copy)]
pub(in crate::app) struct PanelScreenGeometry {
    pub(super) insets: PanelBodyInsets,
    pub(super) chrome_boost: f32,
    pub(in crate::app) screen_rect: Rect,
    #[cfg(target_os = "linux")]
    pub(in crate::app) unclipped_screen_rect: Rect,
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

/// Inset from the panel outer edge so docked head bands stay inside the 1 px
/// panel outline.
pub(super) const PANEL_BAND_OUTLINE_INSET: f32 = 1.0;

/// Top y-coordinate of a full-width band docked flush below the panel head
/// (and any goal row above `body_rect`).
#[must_use]
pub(super) fn panel_head_band_top(body_rect: Rect) -> f32 {
    body_rect.min.y - PANEL_PADDING
}

/// Full-width docked band rect inside the 1 px panel outline, starting at
/// `top_y` with height `height` clamped to `max_y`.
#[must_use]
pub(super) fn panel_head_band_rect(body_rect: Rect, top_y: f32, height: f32, max_y: f32) -> Rect {
    let left = body_rect.min.x - PANEL_PADDING + PANEL_BAND_OUTLINE_INSET;
    let right = (body_rect.max.x + PANEL_PADDING - PANEL_BAND_OUTLINE_INSET).max(left);
    let bottom = (top_y + height).min(max_y).max(top_y);
    Rect::from_min_max(Pos2::new(left, top_y), Pos2::new(right, bottom))
}

/// Horizontal content bounds `(left_x, right_x)` inside a docked head band,
/// aligned with the panel head's own `pad_x` (tab word left edge and Details
/// tool right edge).
#[must_use]
pub(super) fn panel_head_band_content_x(body_rect: Rect) -> (f32, f32) {
    let panel_left = body_rect.min.x - PANEL_PADDING;
    let panel_right = body_rect.max.x + PANEL_PADDING;
    let pad_x = PanelHead::pad_x_for_width(panel_right - panel_left);
    let left = panel_left + pad_x;
    (left, (panel_right - pad_x).max(left))
}

pub(in crate::app) fn panel_body_size_for_panel_size(
    panel_size: Vec2,
    has_row2: bool,
    insets: PanelBodyInsets,
    boost: f32,
) -> Vec2 {
    horizon_core::panel_body_size(
        panel_size.into(),
        has_row2,
        insets.goal_height,
        insets.prompt_bar_height,
        boost,
    )
    .into()
}

pub(super) struct PanelFrame {
    pub(super) panel: Rect,
    pub(super) head: PanelHead,
    pub(super) titlebar: Rect,
    pub(super) goal_bar: Option<Rect>,
    pub(super) body: Rect,
    pub(super) prompt_bar: Option<Rect>,
    pub(super) close: Rect,
}

impl PanelFrame {
    #[cfg(test)]
    pub(in crate::app::panels) fn with_insets(panel_rect: Rect, has_row2: bool, insets: PanelBodyInsets) -> Self {
        Self::with_insets_and_boost(panel_rect, has_row2, insets, 1.0)
    }

    pub(in crate::app::panels) fn with_insets_and_boost(
        panel_rect: Rect,
        has_row2: bool,
        insets: PanelBodyInsets,
        boost: f32,
    ) -> Self {
        let boost = horizon_core::sanitize_chrome_boost(boost);
        let head = PanelHead::for_rect_with_boost(panel_rect, has_row2, boost);
        let scaled_insets = PanelBodyInsets::new(insets.goal_height * boost, insets.prompt_bar_height * boost);
        let content_rect = Rect::from_min_max(Pos2::new(panel_rect.min.x, head.head_rect.max.y), panel_rect.max);
        let layout = panel_content_layout(content_rect, scaled_insets);

        Self {
            panel: panel_rect,
            head,
            titlebar: head.head_rect,
            goal_bar: layout.goal_bar,
            body: layout.body,
            prompt_bar: layout.prompt_bar,
            close: head.close_rect,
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
    pub(in crate::app) fn panel_chrome_boost(&self) -> f32 {
        horizon_core::panel_chrome_boost(self.canvas_view.zoom, self.template_config.features.zoom_text_boost)
    }

    fn canvas_chrome_boost(&self, panel: &Panel, insets: PanelBodyInsets) -> f32 {
        let boost = self.panel_chrome_boost();
        if boost <= 1.0
            || insets.prompt_bar_height != REPLY_PROMPT_BAR_HEIGHT
            || !self.panel_has_row2(panel)
            || panel.effective_view(true) != PanelView::Conversation
            || panel.sync_placeholder().is_some()
            || !self.sync.is_mirror_input_blocked(panel.id)
        {
            return boost;
        }

        // Leave the same room as an unboosted minimum panel for the question.
        // Reply keeps its text and control sizes inside the available row.
        let base = PanelChromeHeights::new(true, insets.goal_height, insets.prompt_bar_height, 1.0);
        let spare = (panel.layout.size[1] - PANEL_MIN_SIZE[1]).max(0.0);
        let limit = 1.0 + spare / (base.head + base.goal + base.prompt_bar);
        if limit >= boost {
            return boost;
        }
        let input = current_conversation_input(panel, &self.sync, panel.id);
        if active_question(input.document.as_deref()).is_some() {
            limit
        } else {
            boost
        }
    }

    pub(in crate::app) fn panel_has_row2(&self, panel: &Panel) -> bool {
        panel_shows_view_tabs(panel.kind, self.template_config.features.conversation_view)
    }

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
        let unclipped_screen_rect = Rect::from_min_size(
            self.canvas_to_screen(canvas_rect, canvas_position),
            self.canvas_size_to_screen(canvas_size),
        );
        let screen_rect = clip_screen_rect_to_canvas(unclipped_screen_rect, canvas_rect)?;
        let insets = self.panel_body_insets(panel);
        let chrome_boost = self.canvas_chrome_boost(panel, insets);
        let body_screen_rect = || {
            let panel_rect = Rect::from_min_size(canvas_position, canvas_size);
            let body_rect =
                PanelFrame::with_insets_and_boost(panel_rect, self.panel_has_row2(panel), insets, chrome_boost).body;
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
            insets,
            chrome_boost,
            screen_rect,
            #[cfg(target_os = "linux")]
            unclipped_screen_rect,
            terminal_body_screen_rect,
            zoom_body,
        })
    }
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect, Vec2};

    use super::{PanelBodyInsets, PanelFrame};
    use crate::app::panel_chrome::{PanelHead, ROW1_HEIGHT, ROW2_HEIGHT};

    #[test]
    fn panel_frame_rects_match_one_row_and_two_row_heads() {
        let panel = Rect::from_min_size(Pos2::new(20.0, 30.0), Vec2::new(600.0, 420.0));
        let one_row = PanelFrame::with_insets(panel, false, PanelBodyInsets::ZERO);
        let two_row = PanelFrame::with_insets(panel, true, PanelBodyInsets::ZERO);

        assert!((one_row.titlebar.height() - ROW1_HEIGHT).abs() <= f32::EPSILON);
        assert!((two_row.titlebar.height() - (ROW1_HEIGHT + ROW2_HEIGHT)).abs() <= f32::EPSILON);
        assert!(one_row.head.row2.is_none());
        assert!(two_row.head.row2.is_some());
        assert!(one_row.head.row1.contains_rect(one_row.close));
        assert!(two_row.head.row1.contains_rect(two_row.close));
        assert!((one_row.body.height() - two_row.body.height() - ROW2_HEIGHT).abs() <= f32::EPSILON);
        assert!((two_row.body.min.y - one_row.body.min.y - ROW2_HEIGHT).abs() <= f32::EPSILON);
        assert!((one_row.titlebar.height() - PanelHead::height_for(false)).abs() <= f32::EPSILON);
        assert!((two_row.titlebar.height() - PanelHead::height_for(true)).abs() <= f32::EPSILON);
    }
}

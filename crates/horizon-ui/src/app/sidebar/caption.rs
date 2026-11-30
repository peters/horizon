//! The caption of a sidebar group: uppercase tracked name, cached monospace
//! count, and vector icon controls aligned at the right edge.

use std::collections::BTreeMap;

use egui::{Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, WidgetInfo, pos2};

use crate::theme;

use super::text;

/// The height of a caption.
pub(in crate::app) const HEIGHT: f32 = 22.0;
/// The gap above a group.
pub(in crate::app) const GROUP_GAP: f32 = 14.0;
/// The gap from a caption to the first row of its group.
pub(in crate::app) const ROW_GAP: f32 = 6.0;
const LEFT_INSET: f32 = 16.0;
const COUNT_GAP: f32 = 8.0;
const SIZE: f32 = 10.0;
const SPACING: f32 = 1.1;
const CONTROL_SIDE: f32 = 22.0;
const CONTROL_RADIUS: u8 = 7;
const CONTROL_INSET: f32 = 12.0;
const CONTROL_GAP: f32 = 4.0;
const GLYPH_STROKE: f32 = 1.5;
const PLUS_LINE: f32 = 9.0;
const FIT_SIDE: f32 = 10.0;
const FIT_ARM: f32 = 3.0;

pub(in crate::app) const WORKSPACES: &str = "WORKSPACES";
pub(in crate::app) const MACHINES: &str = "MACHINES";
pub(super) const NEW_HOVER: &str = "New workspace";
pub(super) const FIT_HOVER: &str = "Fit active workspace";

/// The vector glyph of a caption icon control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Glyph {
    Plus,
    Fit,
}

/// One icon control in a sidebar group caption.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Control<'a> {
    pub(super) glyph: Glyph,
    /// Accessible name and primary label.
    pub(super) words: &'static str,
    /// Tooltip shown on hover (may include a keyboard shortcut).
    pub(super) hover: &'a str,
    pub(super) enabled: bool,
}

impl<'a> Control<'a> {
    pub(super) const fn new(glyph: Glyph, words: &'static str, hover: &'a str, enabled: bool) -> Self {
        Self {
            glyph,
            words,
            hover,
            enabled,
        }
    }
}

/// Action requested by clicking a caption icon control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Press {
    Plus,
    Fit,
}

impl Glyph {
    const fn press(self) -> Press {
        match self {
            Self::Plus => Press::Plus,
            Self::Fit => Press::Fit,
        }
    }
}

/// Cached count strings for sidebar captions, rebuilt only when a count changes.
#[derive(Default)]
pub(in crate::app) struct Counts {
    held: BTreeMap<&'static str, (usize, String)>,
}

impl Counts {
    pub(in crate::app) fn text(&mut self, group: &'static str, value: usize) -> &str {
        let held = self.held.entry(group).or_insert_with(|| (value, value.to_string()));
        if held.0 != value {
            *held = (value, value.to_string());
        }
        &held.1
    }
}

/// Draws a sidebar group caption with top and bottom rhythm gaps.
pub(super) fn group(ui: &mut egui::Ui, caption: &str, count: Option<&str>, controls: &[Control<'_>]) -> Option<Press> {
    ui.add_space(GROUP_GAP);
    let press = render(ui, caption, count, controls);
    ui.add_space(ROW_GAP);
    press
}

/// Draws one caption row of height [`HEIGHT`], with its count and right-aligned
/// vector icon controls (first control is rightmost).
pub(super) fn render(ui: &mut egui::Ui, caption: &str, count: Option<&str>, controls: &[Control<'_>]) -> Option<Press> {
    let row = ui.allocate_space(Vec2::new(ui.available_width(), HEIGHT)).1;
    let painter = ui.painter();
    let left = row.min.x + LEFT_INSET;
    let right = row.max.x
        - CONTROL_INSET
        - CONTROL_SIDE * usize_to_f32(controls.len())
        - CONTROL_GAP * usize_to_f32(controls.len().saturating_sub(1));
    let name = text::spaced(
        ui,
        caption,
        SIZE,
        text::SEMIBOLD,
        theme::FG_DIM(),
        SPACING,
        (right - left).max(1.0),
    );
    let name_height = name.size().y;
    let name_rect = Rect::from_min_size(pos2(left, row.center().y - name_height / 2.0), name.size());
    painter.galley(name_rect.min, name, theme::FG_DIM());
    if let Some(count) = count {
        let galley = text::mono(ui, count, SIZE, theme::FG_DIM());
        let count_left = name_rect.max.x + COUNT_GAP;
        ui.painter().galley(
            pos2(count_left, row.center().y - galley.size().y / 2.0),
            galley,
            theme::FG_DIM(),
        );
    }

    let mut pressed = None;
    let mut control_right = row.max.x - CONTROL_INSET;
    for control in controls {
        let rect = Rect::from_min_size(
            pos2(control_right - CONTROL_SIDE, row.center().y - CONTROL_SIDE / 2.0),
            Vec2::splat(CONTROL_SIDE),
        );
        if let Some(press) = render_control(ui, rect, caption, *control) {
            pressed = Some(press);
        }
        control_right = rect.min.x - CONTROL_GAP;
    }
    pressed
}

fn render_control(ui: &mut egui::Ui, rect: Rect, caption: &str, control: Control<'_>) -> Option<Press> {
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("sidebar_caption_control", caption, control.words)),
        Sense::click(),
    );
    let hovered = control.enabled && response.hovered();
    let color = match (control.enabled, hovered) {
        (true, true) => theme::FG(),
        (true, false) => theme::FG_SOFT(),
        (false, _) => theme::FG_DIM(),
    };
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(rect, CONTROL_RADIUS, theme::PANEL_BG_ALT());
        painter.rect_stroke(
            rect,
            CONTROL_RADIUS,
            Stroke::new(1.0_f32, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );
    }
    paint_glyph(painter, rect.center(), control.glyph, color);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, control.enabled, control.words));
    let response = response.on_hover_text(control.hover);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    (control.enabled && response.clicked()).then(|| control.glyph.press())
}

fn paint_glyph(painter: &egui::Painter, center: Pos2, glyph: Glyph, color: egui::Color32) {
    let stroke = Stroke::new(GLYPH_STROKE, color);
    match glyph {
        Glyph::Plus => {
            let half = PLUS_LINE / 2.0;
            painter.line_segment(
                [pos2(center.x - half, center.y), pos2(center.x + half, center.y)],
                stroke,
            );
            painter.line_segment(
                [pos2(center.x, center.y - half), pos2(center.x, center.y + half)],
                stroke,
            );
        }
        Glyph::Fit => {
            let half = FIT_SIDE / 2.0;
            let (left, right) = (center.x - half, center.x + half);
            let (top, bottom) = (center.y - half, center.y + half);
            for (corner, across, down) in [
                (pos2(left, top), 1.0_f32, 1.0_f32),
                (pos2(right, top), -1.0_f32, 1.0_f32),
                (pos2(left, bottom), 1.0_f32, -1.0_f32),
                (pos2(right, bottom), -1.0_f32, -1.0_f32),
            ] {
                painter.line_segment([corner, pos2(corner.x + across * FIT_ARM, corner.y)], stroke);
                painter.line_segment([corner, pos2(corner.x, corner.y + down * FIT_ARM)], stroke);
            }
        }
    }
}

fn usize_to_f32(value: usize) -> f32 {
    f32::from(u16::try_from(value).unwrap_or(u16::MAX))
}

#[cfg(test)]
pub(super) fn control_rect(width: f32, row_top: f32, index: usize) -> Rect {
    let mut right = width - CONTROL_INSET;
    for _ in 0..index {
        right -= CONTROL_SIDE + CONTROL_GAP;
    }
    Rect::from_min_size(
        pos2(right - CONTROL_SIDE, row_top + (HEIGHT - CONTROL_SIDE) / 2.0),
        Vec2::splat(CONTROL_SIDE),
    )
}

#[cfg(test)]
mod tests {
    use super::{Control, Counts, FIT_HOVER, Glyph, NEW_HOVER, Press, WORKSPACES, control_rect};

    #[test]
    fn a_count_is_built_again_only_when_it_changes() {
        let mut counts = Counts::default();
        assert_eq!(counts.text(WORKSPACES, 2), "2");
        assert_eq!(counts.text(WORKSPACES, 2), "2");
        assert_eq!(counts.text(WORKSPACES, 3), "3");
        assert_eq!(counts.held.len(), 1);
    }

    #[test]
    fn caption_places_icon_controls_at_right_edge() {
        let fit = control_rect(210.0, 0.0, 0);
        assert!((fit.max.x - 198.0).abs() < f32::EPSILON);
        assert!((fit.width() - 22.0).abs() < f32::EPSILON);
        let plus = control_rect(210.0, 0.0, 1);
        assert!((fit.min.x - plus.max.x - 4.0).abs() < f32::EPSILON);
        assert!((plus.min.x - 150.0).abs() < f32::EPSILON, "{plus:?}");
    }

    #[test]
    fn control_labels_and_press_mapping_match_design() {
        assert_eq!(
            Control::new(Glyph::Plus, NEW_HOVER, NEW_HOVER, true).words,
            "New workspace"
        );
        assert!(!Control::new(Glyph::Fit, FIT_HOVER, FIT_HOVER, false).enabled);
        assert_eq!(Glyph::Plus.press(), Press::Plus);
        assert_eq!(Glyph::Fit.press(), Press::Fit);
    }
}

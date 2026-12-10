use egui::{Pos2, Rect, Vec2};

pub(super) const SCROLLBAR_WIDTH: f32 = 12.0;
pub(super) const SCROLLBAR_GAP: f32 = 8.0;
/// Padding of the scrollbar response around its painted track.
pub(super) const SCROLLBAR_HIT_PADDING: f32 = 2.0;
const SCROLLBAR_EDGE_INSET: f32 = 4.0;
const SCROLLBAR_MIN_TRACK_HEIGHT: f32 = 24.0;

#[derive(Clone, Copy)]
pub(crate) struct TerminalViewportSize {
    pub(crate) rows: u16,
    pub(crate) cols: u16,
    pub(crate) cell_width: u16,
    pub(crate) cell_height: u16,
}

#[derive(Clone, Copy)]
pub(super) struct TerminalLayout {
    pub(super) outer: Rect,
    pub(super) body: Rect,
    pub(super) scrollbar: Rect,
}

pub(super) struct TerminalInteraction {
    pub(super) layout: TerminalLayout,
    pub(super) body: egui::Response,
    pub(super) scrollbar: egui::Response,
}

impl TerminalInteraction {
    /// Clip-aware hit target for pointer events.
    ///
    /// `layout.body` is the full terminal grid and can extend under fixed
    /// overlays such as the settings YAML panel. Widget `interact_rect` is
    /// already intersected with the canvas clip.
    pub(super) fn body_hit_rect(&self) -> Rect {
        self.body.interact_rect
    }

    pub(super) fn scrollbar_hit_rect(&self) -> Rect {
        self.scrollbar.interact_rect
    }
}

/// `scrollbar_bottom_clearance` is the height, in canvas points, that the
/// scrollbar keeps free at the bottom of `available`, so another control can own
/// that corner.
pub(super) fn terminal_layout(available: Vec2, cell: Vec2, scrollbar_bottom_clearance: f32) -> TerminalLayout {
    let body_size = Vec2::new(
        (available.x - SCROLLBAR_WIDTH - SCROLLBAR_GAP).max(cell.x),
        available.y.max(cell.y),
    );
    let outer = Rect::from_min_size(
        Pos2::ZERO,
        Vec2::new(body_size.x + SCROLLBAR_WIDTH + SCROLLBAR_GAP, body_size.y),
    );
    let body = Rect::from_min_size(outer.min, body_size);
    let bottom_inset = scrollbar_bottom_inset(outer.height(), scrollbar_bottom_clearance);
    let scrollbar_height = (outer.height() - SCROLLBAR_EDGE_INSET - bottom_inset).max(0.0);
    let scrollbar = Rect::from_min_size(
        Pos2::new(body.max.x + SCROLLBAR_GAP, outer.min.y + SCROLLBAR_EDGE_INSET),
        Vec2::new(SCROLLBAR_WIDTH, scrollbar_height),
    );

    TerminalLayout { outer, body, scrollbar }
}

/// The scrollbar's bottom inset, including the response padding, so its whole
/// hit target stays `scrollbar_bottom_clearance` above the bottom edge. A panel
/// too short for that keeps a minimum track and gives the clearance up instead.
fn scrollbar_bottom_inset(outer_height: f32, scrollbar_bottom_clearance: f32) -> f32 {
    let wanted = (scrollbar_bottom_clearance + SCROLLBAR_HIT_PADDING).max(SCROLLBAR_EDGE_INSET);
    let largest = outer_height - SCROLLBAR_EDGE_INSET - SCROLLBAR_MIN_TRACK_HEIGHT;
    wanted.min(largest.max(SCROLLBAR_EDGE_INSET))
}

pub(crate) fn terminal_viewport_size(available: Vec2, char_width: f32, line_height: f32) -> TerminalViewportSize {
    // Only the body size decides the rows and columns, and no clearance moves it.
    let layout = terminal_layout(available, Vec2::new(char_width, line_height), 0.0);

    TerminalViewportSize {
        rows: quantize_dimension(layout.body.height() / line_height).max(1),
        cols: quantize_dimension(layout.body.width() / char_width).max(2),
        cell_width: quantize_dimension(char_width),
        cell_height: quantize_dimension(line_height),
    }
}

pub(super) fn mirror_body_size(available: Vec2) -> Vec2 {
    Vec2::new(
        (available.x - SCROLLBAR_WIDTH - SCROLLBAR_GAP).max(1.0),
        available.y.max(1.0),
    )
}

pub(super) fn terminal_interaction(
    ui: &mut egui::Ui,
    layout: TerminalLayout,
    panel_id: u64,
    interactive: bool,
) -> TerminalInteraction {
    let (allocated_rect, _) = ui.allocate_exact_size(layout.outer.size(), egui::Sense::hover());
    let layout = TerminalLayout {
        outer: allocated_rect,
        body: layout.body.translate(allocated_rect.min.to_vec2()),
        scrollbar: layout.scrollbar.translate(allocated_rect.min.to_vec2()),
    };
    let body_sense = if interactive {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::hover()
    };
    let scrollbar_sense = if interactive {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::hover()
    };
    let body = ui.interact(
        layout.body,
        ui.make_persistent_id(("terminal_body", panel_id)),
        body_sense,
    );
    let scrollbar = ui.interact(
        layout.scrollbar.expand2(Vec2::new(2.0, 2.0)),
        ui.make_persistent_id(("terminal_scrollbar", panel_id)),
        scrollbar_sense,
    );

    TerminalInteraction {
        layout,
        body,
        scrollbar,
    }
}

pub(super) fn quantize_dimension(value: f32) -> u16 {
    let clamped = if value.is_finite() {
        value.floor().clamp(1.0, f32::from(u16::MAX))
    } else {
        1.0
    };

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        clamped as u16
    }
}

pub(super) fn quantize_visible_rows(value: usize) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

pub(super) fn usize_to_f32(value: usize) -> f32 {
    f32::from(u16::try_from(value).unwrap_or(u16::MAX))
}

pub(super) fn f32_to_usize(value: f32) -> usize {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        value as usize
    }
}

#[cfg(test)]
mod tests {
    use super::{
        SCROLLBAR_GAP, SCROLLBAR_HIT_PADDING, SCROLLBAR_MIN_TRACK_HEIGHT, SCROLLBAR_WIDTH, quantize_dimension,
        terminal_layout,
    };
    use egui::Vec2;

    #[test]
    fn terminal_layout_reserves_space_for_scrollbar() {
        let layout = terminal_layout(Vec2::new(400.0, 240.0), Vec2::new(8.0, 16.0), 0.0);

        assert!((layout.body.width() - (400.0 - SCROLLBAR_WIDTH - SCROLLBAR_GAP)).abs() <= f32::EPSILON);
        assert!((layout.outer.width() - 400.0).abs() <= f32::EPSILON);
        assert!(layout.scrollbar.left() >= layout.body.right() + SCROLLBAR_GAP);
    }

    #[test]
    fn scrollbar_bottom_clearance_lifts_the_whole_hit_target() {
        let available = Vec2::new(400.0, 240.0);
        let clearance = 24.0;
        let layout = terminal_layout(available, Vec2::new(8.0, 16.0), clearance);

        let hit_bottom = layout.scrollbar.max.y + SCROLLBAR_HIT_PADDING;
        assert!((hit_bottom - (available.y - clearance)).abs() <= f32::EPSILON);
        assert!(
            (layout.scrollbar.min.y - 4.0).abs() <= f32::EPSILON,
            "the top inset is unchanged"
        );

        let without_clearance = terminal_layout(available, Vec2::new(8.0, 16.0), 0.0);
        assert!(without_clearance.scrollbar.height() > layout.scrollbar.height());
    }

    #[test]
    fn a_short_panel_keeps_a_usable_track_instead_of_the_clearance() {
        let layout = terminal_layout(Vec2::new(400.0, 40.0), Vec2::new(8.0, 16.0), 120.0);

        assert!(layout.scrollbar.height() >= SCROLLBAR_MIN_TRACK_HEIGHT);
        assert!(layout.scrollbar.max.y <= layout.outer.max.y);
    }

    #[test]
    fn quantize_dimension_handles_non_finite_values() {
        assert_eq!(quantize_dimension(f32::NAN), 1);
        assert_eq!(quantize_dimension(f32::INFINITY), 1);
        assert_eq!(quantize_dimension(f32::from(u16::MAX) + 100.0), u16::MAX);
        assert_eq!(quantize_dimension(7.9), 7);
    }
}

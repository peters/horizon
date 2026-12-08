use egui::{Align, Button, CornerRadius, Layout, Margin, Rect, Stroke, StrokeKind, Vec2};

use crate::theme;

use super::github::WorkspaceSection;
use super::modal::PickerEmptyState;
use super::rows::SECTION_STATUS_HEIGHT;

pub(super) const PICKER_WIDTH: f32 = 520.0;
pub(super) const WORKSPACE_PICKER_WIDTH: f32 = 620.0;
pub(super) const PICKER_MAX_HEIGHT: f32 = 460.0;
pub(super) const INPUT_HEIGHT: f32 = 44.0;
pub(super) const ROW_HEIGHT: f32 = 34.0;
pub(super) const SECTION_HEADER_HEIGHT: f32 = 24.0;
pub(super) const MAX_VISIBLE_ROWS: usize = 12;

pub(super) struct PickerLayout {
    pub(super) screen: Rect,
    pub(super) card: Rect,
    pub(super) inner: Rect,
    pub(super) footer_height: f32,
}

pub(super) fn render_empty_state(ui: &mut egui::Ui, empty_state: &PickerEmptyState<'_>, results_empty: bool) {
    if !results_empty {
        return;
    }

    ui.add_space(16.0);
    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new(empty_state.message)
                .color(empty_state.color)
                .size(12.0),
        );
    });
}

pub(super) fn render_footer(ui: &mut egui::Ui, footer_action_label: Option<&str>, has_results: bool) -> bool {
    let mut footer_action = false;
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.horizontal(|ui| {
            keyboard_hint(ui, "enter", "select");
            if has_results {
                keyboard_hint(ui, "tab", "complete");
            }
            keyboard_hint(ui, "esc", "cancel");
            if let Some(label) = footer_action_label {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(Button::new(egui::RichText::new(label).size(11.5).color(theme::FG_DIM())).frame(false))
                        .clicked()
                    {
                        footer_action = true;
                    }
                });
            }
        });
    });
    footer_action
}

pub(super) fn picker_layout(screen_rect: Rect, desired_width: f32) -> PickerLayout {
    let footer_height = 36.0;
    let max_results_height = usize_to_f32(MAX_VISIBLE_ROWS) * ROW_HEIGHT;
    let card_height = (INPUT_HEIGHT + 16.0 + max_results_height + footer_height + 44.0).min(PICKER_MAX_HEIGHT);
    let width = desired_width.min((screen_rect.width() - 24.0).max(200.0));
    let height = card_height.min((screen_rect.height() - 24.0).max(200.0));
    let card_min = screen_rect.min
        + Vec2::new(
            (screen_rect.width() - width) * 0.5,
            (screen_rect.height() - height) * 0.35,
        );
    let card = Rect::from_min_size(card_min, Vec2::new(width, height));

    PickerLayout {
        screen: screen_rect,
        inner: card.shrink2(Vec2::new(20.0, 16.0)),
        card,
        footer_height,
    }
}

pub(super) fn paint_picker_card(ui: &egui::Ui, card_rect: Rect) {
    let painter = ui.painter();
    painter.rect_filled(card_rect, CornerRadius::same(20), theme::PANEL_BG());
    painter.rect_stroke(
        card_rect,
        CornerRadius::same(20),
        Stroke::new(1.5_f32, theme::alpha(theme::ACCENT(), 80)),
        StrokeKind::Outside,
    );
    painter.rect_stroke(
        card_rect.expand(2.0),
        CornerRadius::same(22),
        Stroke::new(2.0_f32, theme::alpha(theme::ACCENT(), 25)),
        StrokeKind::Outside,
    );
}

pub(super) fn keyboard_hint(ui: &mut egui::Ui, key: &str, desc: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        egui::Frame::default()
            .fill(theme::BG_ELEVATED())
            .corner_radius(4)
            .inner_margin(Margin::symmetric(5, 2))
            .stroke(Stroke::new(1.0_f32, theme::alpha(theme::BORDER_SUBTLE(), 160)))
            .show(ui, |ui| {
                ui.label(egui::RichText::new(key).monospace().size(10.0).color(theme::FG()));
            });
        ui.label(egui::RichText::new(desc).size(10.5).color(theme::FG_DIM()));
        ui.add_space(8.0);
    });
}

pub fn split_path_display(display: &str) -> (String, String) {
    if let Some(last_slash) = display.rfind('/') {
        (
            display[..=last_slash].to_string(),
            display[last_slash + 1..].to_string(),
        )
    } else {
        (String::new(), display.to_string())
    }
}

pub(super) fn sectioned_scroll_offset(
    sections: &[WorkspaceSection],
    target_index: usize,
    spacing: f32,
    current_offset: f32,
    viewport_height: f32,
) -> f32 {
    if target_index == 0 {
        return 0.0;
    }
    let mut y = 0.0_f32;
    let mut flat_index = 0;
    for section in sections {
        let section_label_top = if section.label.is_some() {
            if y > 0.0 {
                y += spacing;
            }
            let header_top = y;
            y += SECTION_HEADER_HEIGHT;
            Some(header_top)
        } else {
            None
        };
        if section.status_line.is_some() {
            if y > 0.0 {
                y += spacing;
            }
            y += SECTION_STATUS_HEIGHT;
        }
        for (row_in_section, _) in section.rows.iter().enumerate() {
            if y > 0.0 {
                y += spacing;
            }
            let row_top = y;
            let row_bottom = row_top + ROW_HEIGHT;
            if flat_index == target_index {
                if row_top < current_offset {
                    return if row_in_section == 0 {
                        section_label_top.unwrap_or(row_top)
                    } else {
                        row_top
                    };
                }
                if row_bottom > current_offset + viewport_height {
                    return (row_bottom - viewport_height).max(0.0);
                }
                return current_offset;
            }
            y = row_bottom;
            flat_index += 1;
        }
    }
    current_offset
}

/// Snap the visible scroll viewport height to the bottom of the last complete
/// row that fits within `max_available`, so no row is cut in half by the
/// footer and no dangling section header appears alone at the bottom.
pub(super) fn snap_sectioned_scroll_height(sections: &[WorkspaceSection], max_available: f32, spacing: f32) -> f32 {
    let mut y = 0.0_f32;
    let mut snapped = 0.0_f32;
    for section in sections {
        if section.label.is_some() {
            if y > 0.0 {
                y += spacing;
            }
            y += SECTION_HEADER_HEIGHT;
        }
        if section.status_line.is_some() {
            if y > 0.0 {
                y += spacing;
            }
            let status_bottom = y + SECTION_STATUS_HEIGHT;
            if status_bottom <= max_available {
                y = status_bottom;
                snapped = status_bottom;
            } else {
                return if snapped > 0.0 {
                    snapped
                } else {
                    max_available.max(ROW_HEIGHT)
                };
            }
        }
        for _ in &section.rows {
            if y > 0.0 {
                y += spacing;
            }
            let row_bottom = y + ROW_HEIGHT;
            if row_bottom <= max_available {
                y = row_bottom;
                snapped = row_bottom;
            } else {
                return if snapped > 0.0 {
                    snapped
                } else {
                    max_available.max(ROW_HEIGHT)
                };
            }
        }
    }
    if snapped > 0.0 {
        snapped
    } else {
        max_available.max(ROW_HEIGHT)
    }
}

pub(super) fn usize_to_f32(v: usize) -> f32 {
    let clamped = u16::try_from(v).unwrap_or(u16::MAX);
    f32::from(clamped)
}

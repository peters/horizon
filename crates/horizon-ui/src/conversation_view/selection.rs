//! Use the same coordinates for a drag and the visible part of each text label.

use std::sync::Arc;

use egui::layers::ShapeIdx;
use egui::text_selection::LabelSelectionState;
use egui::{Galley, Label, Response, Role, Stroke, Ui, WidgetInfo, WidgetText};

pub(super) fn paint_label(ui: &mut Ui, galley: &Arc<Galley>, selectable: bool) -> Response {
    let label = Label::new(WidgetText::Galley(Arc::clone(galley))).selectable(selectable);
    if !selectable || galley.elided || !ui.input(|i| i.pointer.primary_down() || i.pointer.primary_released()) {
        return ui.add(label);
    }
    let layer = ui.layer_id();
    let Some(to_screen) = ui.ctx().layer_transform_to_global(layer) else {
        return ui.add(label);
    };

    // Allocate before changing the clip so hits stay inside the scroll area.
    let (pos, galley, response) = label.layout_in_ui(ui);
    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), galley.text()));
    if !ui.is_rect_visible(response.rect) {
        return response;
    }

    let color = ui.visuals().text_color();
    let underline = if response.has_focus() || response.highlighted() {
        Stroke::new(1.0, color)
    } else {
        Stroke::NONE
    };
    let paint = |ui: &Ui| LabelSelectionState::label_text_selection(ui, &response, pos, galley, color, underline);
    if response.contains_pointer() {
        paint(ui);
        return response;
    }

    // For labels away from the pointer, egui 0.38 compares screen-space text and
    // pointer positions with the local clip. Its selection call also paints the
    // text, so restore the local clip on just those shapes before layer mapping.
    let clip = ui.clip_rect();
    let first = ui
        .ctx()
        .graphics(|layers| layers.get(layer).map_or(0, |list| list.next_idx().0));
    ui.set_clip_rect(to_screen * clip);
    paint(ui);
    ui.set_clip_rect(clip);
    ui.ctx().graphics_mut(|layers| {
        let list = layers.entry(layer);
        for index in first..list.next_idx().0 {
            list.mutate_shape(ShapeIdx(index), |shape| shape.clip_rect = clip);
        }
    });
    response
}

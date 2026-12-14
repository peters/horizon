//! Read-only pending items from the live tail, independent of the draft and scrollback.

use egui::emath::GuiRounding;
use egui::scroll_area::ScrollSource;
use egui::{Align, FontId, Id, Label, Layout, Rect, RichText, ScrollArea, Ui, UiBuilder, pos2};
use horizon_conversation::ConversationDocument;
use horizon_core::sync::{RemoteConversationSnapshot, RemoteConversationStatus};

use super::{ViewColumns, composer_inner_horizontal_bounds};
use crate::theme;

pub(super) fn live_previews<'a>(
    tail: &'a ConversationDocument,
    live: bool,
    mirrored: bool,
    remote: Option<&RemoteConversationSnapshot>,
    epoch: u64,
) -> &'a [String] {
    if !live || !tail.has_conversation_form || tail.queued_previews.is_empty() {
        return &[];
    }
    if mirrored
        && !remote.is_some_and(|snapshot| {
            !snapshot.needs_resync
                && snapshot.stream_epoch == epoch
                && matches!(&snapshot.status, RemoteConversationStatus::Document(doc)
                if std::ptr::eq(doc.as_ref(), tail))
        })
    {
        return &[];
    }
    &tail.queued_previews
}

pub(super) fn show(
    ui: &mut Ui,
    id: Id,
    area: Rect,
    columns: &ViewColumns,
    previews: &[String],
    interactive: bool,
) -> Rect {
    let Some(first) = previews.first() else {
        if ui.data(|data| data.get_temp::<f32>(id)).is_some() {
            ui.data_mut(|data| data.remove::<f32>(id));
        }
        return area;
    };
    let (left, right) = composer_inner_horizontal_bounds(area, columns);
    let zoom = columns.layout.zoom;
    let header = (28.0 * zoom).round_ui();
    let capacity = (area.height() * 0.5 - header).max(0.0).round_ui();
    if area.height() < header || area.width() < 30.0 {
        return area;
    }

    let rows = ui.data(|data| data.get_temp::<f32>(id));
    let height = header + rows.unwrap_or_default().min(capacity);
    let top = (area.bottom() - height).round_ui();
    let rect = Rect::from_min_max(pos2(left, top), pos2(right, area.bottom())).intersect(area);
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    if !interactive {
        child.disable();
    }
    child.painter().rect_filled(rect, 5.0, theme::PANEL_BG_ALT());
    child.spacing_mut().item_spacing.y = 0.0;
    let mut summary = egui::text::LayoutJob::default();
    let font = FontId::proportional(13.0 * zoom);
    let arrow = if rows.is_some() { "▾" } else { "▸" };
    summary.append(
        &format!("  {arrow}  {} queued", previews.len()),
        0.0,
        egui::TextFormat::simple(font.clone(), theme::FG()),
    );
    if rows.is_none() {
        summary.append(first, 9.0 * zoom, egui::TextFormat::simple(font, theme::FG_SOFT()));
    }
    let response = child.add_sized(
        [rect.width(), header],
        egui::Button::new((summary, egui::Atom::grow())).truncate().frame(false),
    );
    if interactive && response.clicked() {
        if rows.is_some() {
            ui.data_mut(|data| data.remove::<f32>(id));
        } else {
            ui.data_mut(|data| data.insert_temp(id, capacity));
        }
        ui.ctx().request_repaint();
    } else if let Some(previous) = rows
        && capacity > 0.0
    {
        let measured = show_rows(&mut child, id, previews, interactive, columns.layout.body_size);
        if (previous - measured).abs() > 0.5 {
            ui.data_mut(|data| data.insert_temp(id, measured));
            ui.ctx().request_repaint();
        }
    }
    Rect::from_min_max(area.min, pos2(area.right(), top))
}

fn show_rows(ui: &mut Ui, id: Id, lines: &[String], interactive: bool, size: f32) -> f32 {
    let source = if interactive {
        ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL
    } else {
        ScrollSource::NONE
    };
    ScrollArea::vertical()
        .id_salt(("pending_rows", id))
        .scroll_source(source)
        .max_height(ui.available_height())
        .min_scrolled_height(0.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = (size * 0.35).round_ui();
            for (index, line) in lines.iter().enumerate() {
                ui.horizontal_top(|ui| {
                    let marker = RichText::new(format!("  {}.", index + 1))
                        .size(size)
                        .color(theme::FG_SOFT());
                    ui.add(Label::new(marker).selectable(false));
                    ui.add(
                        Label::new(RichText::new(line).size(size).color(theme::FG()))
                            .wrap()
                            .selectable(false),
                    );
                });
            }
            ui.add_space(size * 0.5);
        })
        .content_size
        .y
}

#[cfg(test)]
mod tests;

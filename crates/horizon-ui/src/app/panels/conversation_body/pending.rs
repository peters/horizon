//! Read-only pending items from the live tail, independent of the draft and scrollback.

use egui::emath::GuiRounding;
use egui::scroll_area::ScrollSource;
use egui::{Align, FontId, Id, Label, Layout, Rect, RichText, ScrollArea, Ui, UiBuilder, pos2};
use horizon_conversation::ConversationDocument;
use horizon_core::sync::{RemoteConversationSnapshot, RemoteConversationStatus};

use super::{ViewColumns, composer_inner_horizontal_bounds};
use crate::conversation_composer::delivery::SendingNotice;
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

fn row_height(columns: &ViewColumns) -> f32 {
    (28.0 * columns.layout.zoom).round_ui()
}

pub(super) fn sending_fits(area: Rect, spare_height: f32, columns: &ViewColumns) -> bool {
    let height = row_height(columns);
    // Allow one more row for the transcript's top and bottom padding.
    area.height() >= 3.0 * height && area.width() >= 30.0 && spare_height >= 2.0 * height
}

pub(super) fn sending_status(notice: &SendingNotice) -> String {
    let status = if notice.count > 1 {
        format!("{} ({})", notice.label, notice.count)
    } else {
        notice.label.to_owned()
    };
    match notice.files {
        0 => status,
        1 => format!("{status} · 1 file"),
        count => format!("{status} · {count} files"),
    }
}

pub(super) fn sending_hint(notice: &SendingNotice) -> String {
    let mut hint = sending_status(notice);
    let text = &notice.text;
    if !text.trim().is_empty() {
        hint.push_str(" · ");
        hint.push_str(text.trim());
    }
    hint
}

/// Keep in-flight text distinct from the queue the program itself reports.
pub(super) fn show_sending(ui: &mut Ui, area: Rect, columns: &ViewColumns, notice: &SendingNotice) {
    let zoom = columns.layout.zoom;
    let height = row_height(columns);
    let (left, right) = composer_inner_horizontal_bounds(area, columns);
    let top = (area.bottom() - height).round_ui();
    let rect = Rect::from_min_max(pos2(left, top), pos2(right, area.bottom())).intersect(area);
    let clip = rect.intersect(ui.clip_rect());
    let mut row = ui.new_child(
        UiBuilder::new()
            .id_salt("sending_message")
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.set_clip_rect(clip);
    row.painter()
        .rect_filled(rect.shrink(zoom), 7.0 * zoom, theme::PANEL_BG_ALT());
    let mut summary = egui::text::LayoutJob::default();
    let font = FontId::proportional(13.0 * zoom);
    let status = sending_status(notice);
    summary.append(&status, 0.0, egui::TextFormat::simple(font.clone(), theme::ACCENT()));
    let text = &notice.text;
    if !text.trim().is_empty() {
        summary.append(" · ", 0.0, egui::TextFormat::simple(font.clone(), theme::FG_SOFT()));
        summary.append(text.trim(), 0.0, egui::TextFormat::simple(font, theme::FG()));
    }
    row.add_space(8.0 * zoom);
    row.add(Label::new(summary).truncate().selectable(false));
}

#[cfg(test)]
pub(super) fn show(
    ui: &mut Ui,
    id: Id,
    area: Rect,
    columns: &ViewColumns,
    previews: &[String],
    interactive: bool,
) -> Rect {
    show_with_remove(ui, id, area, columns, previews, interactive, None, &mut None)
}

#[expect(
    clippy::too_many_arguments,
    reason = "pending strip needs UI, persistent ID, area, column metrics, preview slice, interactivity, and optional local queue removal state"
)]
pub(super) fn show_with_remove(
    ui: &mut Ui,
    id: Id,
    area: Rect,
    columns: &ViewColumns,
    previews: &[String],
    interactive: bool,
    removable_from: Option<usize>,
    removed_queue_index: &mut Option<usize>,
) -> Rect {
    let Some(first) = previews.first() else {
        if ui.data(|data| data.get_temp::<f32>(id)).is_some() {
            ui.data_mut(|data| data.remove::<f32>(id));
        }
        return area;
    };
    let (left, right) = composer_inner_horizontal_bounds(area, columns);
    let zoom = columns.layout.zoom;
    let header = row_height(columns);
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
        let measured = show_rows(
            &mut child,
            id,
            previews,
            interactive,
            columns.layout.body_size,
            removable_from,
            removed_queue_index,
        );
        if (previous - measured).abs() > 0.5 {
            ui.data_mut(|data| data.insert_temp(id, measured));
            ui.ctx().request_repaint();
        }
    }
    Rect::from_min_max(area.min, pos2(area.right(), top))
}

fn show_rows(
    ui: &mut Ui,
    id: Id,
    lines: &[String],
    interactive: bool,
    size: f32,
    removable_from: Option<usize>,
    removed_queue_index: &mut Option<usize>,
) -> f32 {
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
                let queue_idx = removable_from.and_then(|start| index.checked_sub(start));
                ui.horizontal_top(|ui| {
                    let marker = RichText::new(format!("  {}.", index + 1))
                        .size(size)
                        .color(theme::FG_SOFT());
                    ui.add(Label::new(marker).selectable(false));
                    let remove_width = if interactive && queue_idx.is_some() {
                        size * 2.0
                    } else {
                        0.0
                    };
                    let text_width = (ui.available_width() - remove_width).max(16.0);
                    ui.allocate_ui_with_layout(egui::vec2(text_width, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.add(
                            Label::new(RichText::new(line).size(size).color(theme::FG()))
                                .wrap()
                                .selectable(false),
                        );
                    });
                    if let Some(q_idx) = queue_idx
                        && interactive
                    {
                        let btn = egui::Button::new(RichText::new("×").size(size).color(theme::FG_SOFT())).frame(false);
                        if ui.add(btn).on_hover_text("Remove queued message").clicked() {
                            *removed_queue_index = Some(q_idx);
                        }
                    }
                });
            }
            ui.add_space(size * 0.5);
        })
        .content_size
        .y
}

#[cfg(test)]
mod tests;

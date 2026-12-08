//! Per-kind row renderers and section headers for the "New workspace" picker.
//!
//! Each [`PickerRow`] variant has its own focused render function so later
//! lanes can add repository and clone rows without rewriting existing renderers.

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use horizon_core::recent_folders::PickerRow;

use crate::theme;

pub(super) const SECTION_HEADER_HEIGHT: f32 = 24.0;
pub(super) const ROW_HEIGHT: f32 = 34.0;

const ICON_SIZE: f32 = 14.0;
const ICON_LEFT_PAD: f32 = 10.0;
const NAME_LEFT_PAD: f32 = 32.0;
const COLUMN_GAP: f32 = 10.0;
const RIGHT_PAD: f32 = 10.0;

pub(super) fn render_section_header(ui: &mut egui::Ui, width: f32, title: &str) {
    let rect = ui.allocate_space(Vec2::new(width, SECTION_HEADER_HEIGHT)).1;
    let mut job = LayoutJob::default();
    job.append(
        title,
        0.0,
        TextFormat {
            font_id: FontId::proportional(11.0),
            color: theme::FG_DIM(),
            ..Default::default()
        },
    );
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let pos = Pos2::new(rect.min.x + 6.0, rect.center().y - galley.size().y * 0.5 + 1.0);
    ui.painter_at(rect).galley(pos, galley, theme::FG_DIM());
}

pub(super) fn render_picker_row(
    ui: &mut egui::Ui,
    width: f32,
    row_index: usize,
    row: &PickerRow,
    is_selected: bool,
) -> bool {
    match row {
        PickerRow::Recent {
            name,
            display_path,
            meta,
            is_open,
            ..
        } => render_recent_row(ui, width, row_index, name, display_path, meta, *is_open, is_selected),
        PickerRow::Checkout {
            name,
            display_path,
            meta,
            ..
        } => render_checkout_row(ui, width, row_index, name, display_path, meta, is_selected),
        PickerRow::Folder {
            name,
            display_path,
            is_project,
            ..
        } => render_folder_row(ui, width, row_index, name, display_path, *is_project, is_selected),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "row renderer receives preformatted recent fields without extra allocations"
)]
fn render_recent_row(
    ui: &mut egui::Ui,
    width: f32,
    row_index: usize,
    name: &str,
    display_path: &str,
    meta: &str,
    is_open: bool,
    is_selected: bool,
) -> bool {
    let (row_rect, clicked) = allocate_interactive_row(ui, width, row_index, is_selected);
    let center_y = row_rect.center().y;
    let icon_rect = Rect::from_center_size(
        Pos2::new(row_rect.min.x + ICON_LEFT_PAD + ICON_SIZE * 0.5, center_y),
        Vec2::splat(ICON_SIZE),
    );
    let icon_color = if is_selected {
        theme::FG()
    } else if is_open {
        theme::ACCENT()
    } else {
        theme::FG_SOFT()
    };
    paint_clock_icon(&ui.painter_at(row_rect), icon_rect, icon_color);

    let meta_color = if is_selected || is_open {
        theme::FG_SOFT()
    } else {
        theme::FG_DIM()
    };
    let meta_galley = single_line_galley(ui, meta, FontId::proportional(11.5), meta_color, width * 0.42);
    let meta_width = meta_galley.size().x;
    let meta_x = (row_rect.max.x - RIGHT_PAD - meta_width).max(row_rect.min.x + NAME_LEFT_PAD);

    let name_color = theme::FG();
    let available_for_name_and_path = (meta_x - (row_rect.min.x + NAME_LEFT_PAD) - COLUMN_GAP).max(40.0);
    let max_name_width = (available_for_name_and_path * 0.44).clamp(60.0, 200.0);
    let name_galley = single_line_galley(ui, name, FontId::proportional(13.0), name_color, max_name_width);
    let name_x = row_rect.min.x + NAME_LEFT_PAD;
    let path_x = name_x + name_galley.size().x + COLUMN_GAP;
    let available_path_width = (meta_x - path_x - COLUMN_GAP).max(0.0);

    let painter = ui.painter_at(row_rect);
    paint_galley_vcenter(&painter, name_x, center_y, name_galley, name_color);
    if available_path_width > 16.0 {
        let path_color = if is_selected { theme::FG_SOFT() } else { theme::FG_DIM() };
        let path_galley = single_line_galley(
            ui,
            display_path,
            FontId::monospace(11.5),
            path_color,
            available_path_width,
        );
        paint_galley_vcenter(&painter, path_x, center_y, path_galley, path_color);
    }
    paint_galley_vcenter(&painter, meta_x, center_y, meta_galley, meta_color);

    clicked
}

fn render_checkout_row(
    ui: &mut egui::Ui,
    width: f32,
    row_index: usize,
    name: &str,
    display_path: &str,
    meta: &str,
    is_selected: bool,
) -> bool {
    let (row_rect, clicked) = allocate_interactive_row(ui, width, row_index, is_selected);
    let center_y = row_rect.center().y;
    let icon_rect = Rect::from_center_size(
        Pos2::new(row_rect.min.x + ICON_LEFT_PAD + ICON_SIZE * 0.5, center_y),
        Vec2::splat(ICON_SIZE),
    );
    let icon_color = if is_selected { theme::FG() } else { theme::ACCENT() };
    paint_repo_icon(&ui.painter_at(row_rect), icon_rect, icon_color);

    let meta_color = if is_selected { theme::FG_SOFT() } else { theme::FG_DIM() };
    let meta_galley =
        (!meta.is_empty()).then(|| single_line_galley(ui, meta, FontId::proportional(11.5), meta_color, width * 0.44));
    let right_edge = match &meta_galley {
        Some(galley) => (row_rect.max.x - RIGHT_PAD - galley.size().x).max(row_rect.min.x + NAME_LEFT_PAD),
        None => row_rect.max.x - RIGHT_PAD,
    };

    let name_color = theme::FG();
    let available_for_name_and_path = (right_edge - (row_rect.min.x + NAME_LEFT_PAD) - COLUMN_GAP).max(40.0);
    let max_name_width = (available_for_name_and_path * 0.44).clamp(60.0, 200.0);
    let name_galley = single_line_galley(ui, name, FontId::proportional(13.0), name_color, max_name_width);
    let name_x = row_rect.min.x + NAME_LEFT_PAD;
    let path_x = name_x + name_galley.size().x + COLUMN_GAP;
    let path_right_gap = if meta_galley.is_some() { COLUMN_GAP } else { 0.0 };
    let available_path_width = (right_edge - path_x - path_right_gap).max(0.0);

    let painter = ui.painter_at(row_rect);
    paint_galley_vcenter(&painter, name_x, center_y, name_galley, name_color);
    if available_path_width > 16.0 {
        let path_color = if is_selected { theme::FG_SOFT() } else { theme::FG_DIM() };
        let path_galley = single_line_galley(
            ui,
            display_path,
            FontId::monospace(11.5),
            path_color,
            available_path_width,
        );
        paint_galley_vcenter(&painter, path_x, center_y, path_galley, path_color);
    }
    if let Some(galley) = meta_galley {
        paint_galley_vcenter(&painter, right_edge, center_y, galley, meta_color);
    }

    clicked
}

fn render_folder_row(
    ui: &mut egui::Ui,
    width: f32,
    row_index: usize,
    name: &str,
    display_path: &str,
    is_project: bool,
    is_selected: bool,
) -> bool {
    let (row_rect, clicked) = allocate_interactive_row(ui, width, row_index, is_selected);
    let center_y = row_rect.center().y;
    let icon_rect = Rect::from_center_size(
        Pos2::new(row_rect.min.x + ICON_LEFT_PAD + ICON_SIZE * 0.5, center_y),
        Vec2::splat(ICON_SIZE),
    );
    let icon_color = if is_selected {
        theme::FG()
    } else if is_project {
        theme::ACCENT()
    } else {
        theme::FG_DIM()
    };
    paint_folder_icon(&ui.painter_at(row_rect), icon_rect, icon_color);

    let name_color = if is_selected { theme::FG() } else { theme::FG_SOFT() };
    let available = (row_rect.max.x - RIGHT_PAD - (row_rect.min.x + NAME_LEFT_PAD)).max(40.0);
    let max_name_width = (available * 0.42).clamp(60.0, 200.0);
    let name_galley = single_line_galley(ui, name, FontId::proportional(13.0), name_color, max_name_width);
    let name_x = row_rect.min.x + NAME_LEFT_PAD;
    let path_x = name_x + name_galley.size().x + COLUMN_GAP;
    let available_path_width = (row_rect.max.x - RIGHT_PAD - path_x).max(0.0);

    let painter = ui.painter_at(row_rect);
    paint_galley_vcenter(&painter, name_x, center_y, name_galley, name_color);
    if available_path_width > 16.0 {
        let path_color = if is_selected { theme::FG_SOFT() } else { theme::FG_DIM() };
        let path_galley = single_line_galley(
            ui,
            display_path,
            FontId::monospace(11.5),
            path_color,
            available_path_width,
        );
        paint_galley_vcenter(&painter, path_x, center_y, path_galley, path_color);
    }

    clicked
}

fn allocate_interactive_row(ui: &mut egui::Ui, width: f32, row_index: usize, is_selected: bool) -> (Rect, bool) {
    let row_rect = ui.allocate_space(Vec2::new(width, ROW_HEIGHT)).1;
    if is_selected {
        ui.painter_at(row_rect).rect_filled(
            row_rect,
            CornerRadius::same(8),
            theme::alpha(theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.28), 200),
        );
    } else {
        let hovered = ui
            .interact(
                row_rect,
                ui.make_persistent_id(("wsp_row_hover", row_index)),
                Sense::hover(),
            )
            .hovered();
        if hovered {
            ui.painter_at(row_rect).rect_filled(
                row_rect,
                CornerRadius::same(8),
                theme::alpha(theme::PANEL_BG_ALT(), 160),
            );
        }
    }
    let clicked = ui
        .interact(
            row_rect,
            ui.make_persistent_id(("wsp_row_click", row_index)),
            Sense::CLICK,
        )
        .clicked();
    (row_rect, clicked)
}

fn single_line_galley(
    ui: &mut egui::Ui,
    text: &str,
    font_id: FontId,
    color: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::single_section(
        text.to_string(),
        TextFormat {
            font_id,
            color,
            ..Default::default()
        },
    );
    job.wrap = TextWrapping {
        max_width: max_width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

fn paint_galley_vcenter(
    painter: &egui::Painter,
    x: f32,
    center_y: f32,
    galley: std::sync::Arc<egui::Galley>,
    fallback_color: Color32,
) {
    let pos = Pos2::new(x, center_y - galley.size().y * 0.5);
    painter.galley(pos, galley, fallback_color);
}

fn paint_clock_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let center = rect.center();
    let radius = rect.width().min(rect.height()) * 0.44;
    painter.circle_stroke(center, radius, Stroke::new(1.3, color));
    painter.line_segment(
        [center, Pos2::new(center.x, center.y - radius * 0.55)],
        Stroke::new(1.3, color),
    );
    painter.line_segment(
        [center, Pos2::new(center.x + radius * 0.45, center.y + radius * 0.15)],
        Stroke::new(1.3, color),
    );
}

fn paint_repo_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.25, color);
    let node_r = 1.8;
    let top = Pos2::new(rect.min.x + 4.0, rect.min.y + 3.0);
    let bottom = Pos2::new(rect.min.x + 4.0, rect.max.y - 3.0);
    let branch = Pos2::new(rect.max.x - 3.5, rect.min.y + 4.5);
    let join = Pos2::new(rect.min.x + 4.0, rect.max.y - 5.2);

    painter.line_segment(
        [Pos2::new(top.x, top.y + node_r), Pos2::new(bottom.x, bottom.y - node_r)],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(branch.x, branch.y + node_r),
            Pos2::new(branch.x, join.y - 0.8),
        ],
        stroke,
    );
    painter.line_segment([Pos2::new(branch.x, join.y - 0.8), join], stroke);
    painter.circle_stroke(top, node_r, stroke);
    painter.circle_stroke(bottom, node_r, stroke);
    painter.circle_stroke(branch, node_r, stroke);
}

fn paint_folder_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let body = Rect::from_min_max(
        Pos2::new(rect.min.x + 1.0, rect.min.y + 4.0),
        Pos2::new(rect.max.x - 1.0, rect.max.y - 1.0),
    );
    painter.rect_filled(body, 2.0, theme::alpha(color, 36));
    painter.rect_stroke(body, 2.0, Stroke::new(1.2, color), StrokeKind::Inside);

    let tab = Rect::from_min_max(
        Pos2::new(rect.min.x + 1.0, rect.min.y + 1.5),
        Pos2::new(rect.min.x + rect.width() * 0.48, rect.min.y + 4.8),
    );
    painter.rect_filled(
        tab,
        CornerRadius {
            nw: 2,
            ne: 2,
            sw: 0,
            se: 0,
        },
        theme::alpha(color, 180),
    );
}

pub(super) fn render_workspace_footer(ui: &mut egui::Ui, has_results: bool) -> bool {
    let mut empty_workspace_clicked = false;
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        ui.horizontal(|ui| {
            super::chrome::keyboard_hint(ui, "↑↓", "select");
            super::chrome::keyboard_hint(ui, "↵", "open");
            if has_results {
                super::chrome::keyboard_hint(ui, "tab", "complete");
            }
            super::chrome::keyboard_hint(ui, "ctrl+↵", "empty");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("Empty workspace")
                                .size(11.5)
                                .color(theme::FG_SOFT()),
                        )
                        .frame(false)
                        .sense(Sense::CLICK),
                    )
                    .clicked()
                {
                    empty_workspace_clicked = true;
                }
            });
        });
    });
    empty_workspace_clicked
}

use egui::{
    Align, Color32, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect, Response, RichText, Role, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo,
};

use crate::theme;

pub(super) const GRID_MIN_COL_WIDTH: f32 = 460.0;
pub(super) const GRID_GAP: f32 = 16.0;
pub(super) const GRID_MAX_WIDTH: f32 = 1680.0;
const CARD_RADIUS: u8 = 12;
const ROW_MIN_TEXT_WIDTH: f32 = 240.0;
const ROW_GAP: f32 = 24.0;
const SWITCH_SIZE: Vec2 = Vec2::new(40.0, 24.0);
const SWITCH_RADIUS: f32 = 12.0;
const SWITCH_KNOB_RADIUS: f32 = 9.0;

pub(super) struct SegmentOption<T> {
    pub(super) value: T,
    pub(super) label: &'static str,
    pub(super) disabled_reason: Option<&'static str>,
}

/// Number of equal-width columns of at least 460 pt that fit in `available_width`.
#[must_use]
pub(super) fn grid_columns(available_width: f32) -> usize {
    let width = available_width.clamp(0.0, GRID_MAX_WIDTH);
    let mut cols = 1_usize;
    let mut needed = GRID_MIN_COL_WIDTH;
    while needed + GRID_GAP + GRID_MIN_COL_WIDTH <= width {
        cols += 1;
        needed += GRID_GAP + GRID_MIN_COL_WIDTH;
    }
    cols
}

/// Render `count` cards in a single-pass responsive column layout (16 pt gap, min 460 pt column, max 1680 pt total).
/// Card `index` is stacked in column `index % cols` so short cards do not leave vertical holes underneath.
pub(super) fn cards_grid(ui: &mut Ui, count: usize, mut draw_card: impl FnMut(&mut Ui, usize)) {
    let grid_width = ui.available_width().clamp(1.0, GRID_MAX_WIDTH);
    let cols = grid_columns(grid_width);

    if cols <= 1 {
        ui.allocate_ui_with_layout(Vec2::new(grid_width, 0.0), Layout::top_down(Align::LEFT), |ui| {
            ui.set_width(grid_width);
            for index in 0..count {
                if index > 0 {
                    ui.add_space(GRID_GAP);
                }
                draw_card(ui, index);
            }
        });
        return;
    }

    let cols_f32 = f32::from(u16::try_from(cols).unwrap_or(1));
    let gaps_f32 = f32::from(u16::try_from(cols.saturating_sub(1)).unwrap_or(0));
    let col_width = ((grid_width - GRID_GAP * gaps_f32) / cols_f32).max(1.0);

    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = GRID_GAP;
        for col in 0..cols {
            ui.allocate_ui_with_layout(Vec2::new(col_width, 0.0), Layout::top_down(Align::LEFT), |ui| {
                ui.set_width(col_width);
                let mut first = true;
                for index in (col..count).step_by(cols) {
                    if !first {
                        ui.add_space(GRID_GAP);
                    }
                    first = false;
                    draw_card(ui, index);
                }
            });
        }
    });
}

/// Scope passed into [`card`] to render setting rows with dividers between them.
pub(super) struct CardScope {
    rows: usize,
    pad_x: i8,
    pad_y: i8,
}

impl CardScope {
    fn new(compact: bool) -> Self {
        Self {
            rows: 0,
            pad_x: if compact { 14 } else { 18 },
            pad_y: if compact { 12 } else { 14 },
        }
    }

    fn divider_if_needed(&mut self, ui: &mut Ui) {
        if self.rows > 0 {
            let width = ui.available_width();
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
            ui.painter().line_segment(
                [Pos2::new(rect.min.x, rect.min.y), Pos2::new(rect.max.x, rect.min.y)],
                Stroke::new(1.0, theme::BORDER_SUBTLE()),
            );
        }
        self.rows += 1;
    }

    /// Render a standard setting row with title + wrapped description on the left
    /// and the control flush against the right inner edge (or stacked underneath
    /// when the text would get less than 240 pt).
    pub(super) fn setting_row(
        &mut self,
        ui: &mut Ui,
        name: &str,
        description: &str,
        extra_note: Option<&str>,
        control_width_hint: f32,
        control: impl FnOnce(&mut Ui),
    ) {
        self.divider_if_needed(ui);
        let pad_x = self.pad_x;
        let pad_y = self.pad_y;

        Frame::NONE
            .inner_margin(Margin::symmetric(pad_x, pad_y))
            .show(ui, |ui| {
                let inner_width = ui.available_width().max(1.0);
                ui.set_min_width(inner_width);
                ui.set_max_width(inner_width);

                let mem_id = ui.scope_id().with(("setting_row_ctrl_w", name));
                let stored_w = ui.ctx().data(|d| d.get_temp::<f32>(mem_id));
                let ctrl_w = stored_w.unwrap_or(control_width_hint);
                let fits_inline = inner_width >= ROW_MIN_TEXT_WIDTH + ctrl_w + ROW_GAP;

                if fits_inline {
                    let text_width = (inner_width - ctrl_w - ROW_GAP).max(ROW_MIN_TEXT_WIDTH);
                    let row_response = ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.allocate_ui_with_layout(Vec2::new(text_width, 0.0), Layout::top_down(Align::LEFT), |ui| {
                            ui.set_width(text_width);
                            render_row_copy(ui, name, description, extra_note);
                        });
                        ui.add_space(ROW_GAP);
                        let ctrl_resp = Frame::NONE.show(ui, |ui| {
                            ui.with_layout(Layout::left_to_right(Align::Center), control);
                        });
                        ctrl_resp.response.rect.width()
                    });
                    let measured_w = row_response.inner;
                    if stored_w.is_none_or(|prev| (measured_w - prev).abs() > 0.5) {
                        ui.ctx().data_mut(|d| d.insert_temp(mem_id, measured_w));
                        ui.ctx().request_repaint();
                    }
                } else {
                    render_row_copy(ui, name, description, extra_note);
                    ui.add_space(10.0);
                    let ctrl_resp = Frame::NONE.show(ui, |ui| {
                        ui.set_max_width(inner_width);
                        ui.with_layout(Layout::left_to_right(Align::Center).with_main_wrap(true), control);
                    });
                    let measured_w = ctrl_resp.response.rect.width();
                    // Only refine the remembered width when the control fits on a single line
                    // inside the card, so a wrapped narrow control never locks itself small.
                    if ctrl_resp.response.rect.height() <= 44.0
                        && measured_w < inner_width - 1.0
                        && stored_w.is_none_or(|prev| (measured_w - prev).abs() > 0.5)
                    {
                        ui.ctx().data_mut(|d| d.insert_temp(mem_id, measured_w));
                        if inner_width >= ROW_MIN_TEXT_WIDTH + measured_w + ROW_GAP {
                            ui.ctx().request_repaint();
                        }
                    }
                }
            });
    }

    /// Render a custom body block inside the card with standard padding and divider.
    pub(super) fn body_row(&mut self, ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
        self.divider_if_needed(ui);
        Frame::NONE
            .inner_margin(Margin::symmetric(self.pad_x, self.pad_y))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                content(ui);
            });
    }

    /// Render a compact body block (9 pt vertical padding) inside the card with a divider.
    pub(super) fn compact_row(&mut self, ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
        self.divider_if_needed(ui);
        Frame::NONE
            .inner_margin(Margin::symmetric(self.pad_x, 9))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                content(ui);
            });
    }

    /// Render a wrapped secondary note row inside the card with standard padding and divider.
    pub(super) fn note_row(&mut self, ui: &mut Ui, text: &str) {
        self.body_row(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(theme::FG_SOFT())).wrap());
        });
    }
}

fn render_row_copy(ui: &mut Ui, name: &str, description: &str, extra_note: Option<&str>) {
    ui.add(egui::Label::new(RichText::new(name).size(13.0).color(theme::FG()).strong()).wrap());
    if !description.is_empty() {
        ui.add_space(2.0);
        ui.add(egui::Label::new(RichText::new(description).size(12.0).color(theme::FG_SOFT())).wrap());
    }
    if let Some(note) = extra_note {
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(note).size(12.0).color(theme::FG_SOFT())).wrap());
    }
}

/// Render a settings card with uppercase 11 pt heading and optional right-aligned header slot.
pub(super) fn card(
    ui: &mut Ui,
    heading: &str,
    right_action: Option<&mut dyn FnMut(&mut Ui)>,
    body: impl FnOnce(&mut Ui, &mut CardScope),
) {
    let compact = ui.available_width() < 420.0;
    let pad_x: i8 = if compact { 14 } else { 18 };
    let pad_top: i8 = if compact { 12 } else { 14 };

    Frame::NONE
        .fill(theme::PANEL_BG())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;

            Frame::NONE
                .inner_margin(Margin {
                    left: pad_x,
                    right: pad_x,
                    top: pad_top,
                    bottom: 0,
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        // `FG_DIM` on `PANEL_BG` is below 4.5:1 in both themes, so use `FG_SOFT`.
                        ui.label(
                            RichText::new(heading)
                                .size(11.0)
                                .color(theme::FG_SOFT())
                                .strong()
                                .extra_letter_spacing(0.6),
                        );
                        if let Some(action) = right_action {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                action(ui);
                            });
                        }
                    });
                });

            let mut scope = CardScope::new(compact);
            body(ui, &mut scope);
        });
}

/// 40 x 24 toggle switch with keyboard focus, Space/Enter toggle, and checkbox accessibility.
pub(super) fn toggle_switch(ui: &mut Ui, value: &mut bool, label: &str) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(SWITCH_SIZE, Sense::click());
    if response.clicked() {
        *value = !*value;
        response.mark_changed();
    }
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), *value, label));

    if ui.is_rect_visible(rect) {
        let on = *value;
        let (track_fill, track_stroke, knob_fill) = if on {
            (theme::ACCENT(), theme::ACCENT(), theme::BG())
        } else {
            (theme::PANEL_BG_ALT(), theme::BORDER_STRONG(), theme::FG_SOFT())
        };

        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(12),
            track_fill,
            Stroke::new(1.0, track_stroke),
            StrokeKind::Inside,
        );

        let knob_x = if on {
            rect.max.x - SWITCH_RADIUS
        } else {
            rect.min.x + SWITCH_RADIUS
        };
        painter.circle_filled(Pos2::new(knob_x, rect.center().y), SWITCH_KNOB_RADIUS, knob_fill);

        if response.has_focus() {
            painter.rect_stroke(
                rect.expand(2.0),
                CornerRadius::same(14),
                Stroke::new(2.0, theme::ACCENT()),
                StrokeKind::Outside,
            );
        }
    }

    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Segmented radio choice inside a `BG` track with optional disabled options and hover reasons.
pub(super) fn segmented_choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    id_salt: &str,
    selected: &mut T,
    options: &[SegmentOption<T>],
) -> bool {
    let mut changed = false;
    let allow_wrap = ui.layout().main_wrap();
    ui.push_id(id_salt, |ui| {
        Frame::NONE
            .fill(theme::BG())
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
            .corner_radius(CornerRadius::same(9))
            .inner_margin(Margin::same(2))
            .show(ui, |ui| {
                let draw_options = |ui: &mut Ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
                    for option in options {
                        let is_selected = *selected == option.value;
                        let enabled = option.disabled_reason.is_none();

                        let mut text = RichText::new(option.label).size(12.5).color(if is_selected {
                            theme::FG()
                        } else {
                            theme::FG_SOFT()
                        });
                        if is_selected {
                            text = text.strong();
                        }

                        let (fill, stroke) = if is_selected {
                            (theme::PANEL_BG_ALT(), Stroke::new(1.0, theme::BORDER_STRONG()))
                        } else {
                            (Color32::TRANSPARENT, Stroke::NONE)
                        };

                        let button = egui::Button::new(text)
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(CornerRadius::same(7))
                            .min_size(Vec2::new(0.0, 28.0));

                        let response = ui.add_enabled(enabled, button);
                        response.widget_info(|| {
                            WidgetInfo::selected(Role::RadioButton, enabled, is_selected, option.label)
                        });
                        if let Some(reason) = option.disabled_reason {
                            response.on_disabled_hover_text(reason);
                        } else if response.clicked() && !is_selected {
                            *selected = option.value;
                            changed = true;
                        }
                    }
                };
                if allow_wrap {
                    ui.horizontal_wrapped(draw_options);
                } else {
                    ui.horizontal(draw_options);
                }
            });
    });
    changed
}

/// Small pill tag (e.g., Valid / Invalid / Not editable in card headings).
/// Allocates an exact rect so it aligns cleanly in both left-to-right and right-to-left layouts.
pub(super) fn status_tag(ui: &mut Ui, label: &str, color: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(11.0), color);
    let pad = Vec2::new(8.0, 2.0);
    let size = galley.size() + pad * 2.0;
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            CornerRadius::same(255),
            Color32::TRANSPARENT,
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );
        ui.painter().galley(rect.min + pad, galley, color);
    }
}

/// 32 x 32 close button with a painted 14 x 14 X mark.
pub(super) fn close_button(ui: &mut Ui) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Close settings"));

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let stroke_color = if hovered {
            theme::BORDER_STRONG()
        } else {
            theme::BORDER_SUBTLE()
        };
        let icon_color = if hovered { theme::FG() } else { theme::FG_SOFT() };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(8),
            theme::PANEL_BG_ALT(),
            Stroke::new(1.0, stroke_color),
            StrokeKind::Inside,
        );
        let half = 5.0;
        let center = rect.center();
        let icon_stroke = Stroke::new(1.8, icon_color);
        painter.line_segment(
            [
                Pos2::new(center.x - half, center.y - half),
                Pos2::new(center.x + half, center.y + half),
            ],
            icon_stroke,
        );
        painter.line_segment(
            [
                Pos2::new(center.x + half, center.y - half),
                Pos2::new(center.x - half, center.y + half),
            ],
            icon_stroke,
        );
        if response.has_focus() {
            painter.rect_stroke(
                rect.expand(2.0),
                CornerRadius::same(10),
                Stroke::new(2.0, theme::ACCENT()),
                StrokeKind::Outside,
            );
        }
    }

    response
        .on_hover_text("Close settings")
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Render a styled search well (32 pt high, `BG` fill, radius 8) with a hint label.
pub(super) fn search_field(ui: &mut Ui, query: &mut String, id: egui::Id) -> Response {
    let width = ui.available_width().max(1.0);
    text_well_inner(
        ui,
        id,
        query,
        TextWellOptions {
            hint: "Search settings",
            width,
            monospace: false,
            invalid: false,
            char_limit: None,
        },
        theme::FG_SOFT(),
    )
}

/// Secondary action button matching the settings design (32 pt high, `PANEL_BG_ALT`, radius 8).
pub(super) fn secondary_button(ui: &mut Ui, label: &str) -> Response {
    secondary_button_enabled(ui, label, true)
}

/// Secondary action button with explicit enabled state (32 pt high, `PANEL_BG_ALT`, radius 8).
pub(super) fn secondary_button_enabled(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    let button = egui::Button::new(RichText::new(label).size(13.0).color(theme::FG()))
        .fill(theme::PANEL_BG_ALT())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 32.0));
    let response = ui.add_enabled(enabled, button);
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Primary action button (32 pt high, solid `ACCENT` fill with `BG` label, radius 8).
pub(super) fn primary_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    let button = egui::Button::new(RichText::new(label).size(13.0).color(theme::BG()).strong())
        .fill(theme::ACCENT())
        .stroke(Stroke::new(1.0, theme::ACCENT()))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 32.0));
    let response = ui.add_enabled(enabled, button);
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Destructive text button (32 pt high, `PANEL_BG_ALT` fill, `PALETTE_RED` text, radius 8).
pub(super) fn danger_button(ui: &mut Ui, label: &str) -> Response {
    danger_button_enabled(ui, label, true)
}

/// Destructive text button with explicit enabled state (32 pt high, `PANEL_BG_ALT` fill, `PALETTE_RED` text, radius 8).
pub(super) fn danger_button_enabled(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    let button = egui::Button::new(RichText::new(label).size(13.0).color(theme::PALETTE_RED()))
        .fill(theme::PANEL_BG_ALT())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 32.0));
    let response = ui.add_enabled(enabled, button);
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Monospace 12 pt editable key-binding chip (`BG` fill, 1 px `BORDER_SUBTLE`, radius 7, hover/focus `ACCENT`).
pub(super) fn key_chip_input(
    ui: &mut Ui,
    id: egui::Id,
    value: &mut String,
    is_valid: bool,
    hint: Option<&str>,
    width: f32,
) -> Response {
    let width = width.max(60.0);
    let (rect, well) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::CLICK);
    let _ = well.clone().on_hover_cursor(egui::CursorIcon::Text);
    let focused = ui.memory(|memory| memory.has_focus(id));
    let hovered = ui
        .input(|input| input.pointer.hover_pos())
        .is_some_and(|pos| rect.contains(pos));

    let stroke_color = if !is_valid {
        theme::PALETTE_RED()
    } else if focused || hovered {
        theme::ACCENT()
    } else {
        theme::BORDER_SUBTLE()
    };
    let text_color = if is_valid { theme::FG() } else { theme::PALETTE_RED() };

    ui.painter().rect(
        rect,
        CornerRadius::same(7),
        theme::BG(),
        Stroke::new(1.0, stroke_color),
        StrokeKind::Inside,
    );

    let text_rect = Rect::from_min_max(
        Pos2::new(rect.min.x + 10.0, rect.min.y + 2.0),
        Pos2::new(rect.max.x - 10.0, rect.max.y - 2.0),
    );
    let mut editor = ui.new_child(
        UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::left_to_right(Align::Center))
            .id_salt(id.with("editor")),
    );
    let mut text_edit = egui::TextEdit::singleline(value)
        .id(id)
        .frame(Frame::NONE)
        .desired_width(text_rect.width())
        .min_size(text_rect.size())
        .font(FontId::monospace(12.0))
        .text_color(text_color)
        .align(egui::Align2::CENTER_CENTER)
        .margin(Margin::ZERO);
    if let Some(hint) = hint {
        text_edit = text_edit.hint_text(RichText::new(hint).color(theme::FG_DIM()));
    }
    let response = editor.add(text_edit);
    if well.clicked() {
        response.request_focus();
    }
    response
}

/// Options for [`text_well`].
#[derive(Clone, Copy)]
pub(super) struct TextWellOptions<'a> {
    pub(super) hint: &'a str,
    pub(super) width: f32,
    pub(super) monospace: bool,
    pub(super) invalid: bool,
    pub(super) char_limit: Option<usize>,
}

/// Styled 32 pt single-line input well (`BG` fill, 1 px border, radius 8).
pub(super) fn text_well(ui: &mut Ui, id: egui::Id, value: &mut String, options: TextWellOptions<'_>) -> Response {
    text_well_inner(ui, id, value, options, theme::FG_DIM())
}

fn text_well_inner(
    ui: &mut Ui,
    id: egui::Id,
    value: &mut String,
    options: TextWellOptions<'_>,
    hint_color: Color32,
) -> Response {
    let width = options.width.max(60.0);
    let (rect, well) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::CLICK);
    let _ = well.clone().on_hover_cursor(egui::CursorIcon::Text);
    let focused = ui.memory(|memory| memory.has_focus(id));
    let hovered = ui
        .input(|input| input.pointer.hover_pos())
        .is_some_and(|pos| rect.contains(pos));

    let stroke_color = if options.invalid {
        theme::PALETTE_RED()
    } else if focused {
        theme::alpha(theme::ACCENT(), 200)
    } else if hovered {
        theme::BORDER_STRONG()
    } else {
        theme::BORDER_SUBTLE()
    };
    let text_color = if options.invalid {
        theme::PALETTE_RED()
    } else {
        theme::FG()
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(8),
        theme::BG(),
        Stroke::new(1.0, stroke_color),
        StrokeKind::Inside,
    );

    let text_rect = Rect::from_min_max(
        Pos2::new(rect.min.x + 10.0, rect.min.y + 2.0),
        Pos2::new(rect.max.x - 10.0, rect.max.y - 2.0),
    );
    let mut editor = ui.new_child(
        UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::left_to_right(Align::Center))
            .id_salt(id.with("editor")),
    );
    editor.visuals_mut().weak_text_color = Some(hint_color);
    let font = if options.monospace {
        FontId::monospace(12.0)
    } else {
        FontId::proportional(13.0)
    };
    let mut edit = egui::TextEdit::singleline(value)
        .id(id)
        .frame(Frame::NONE)
        .desired_width(text_rect.width())
        .min_size(text_rect.size())
        .font(font)
        .text_color(text_color)
        .align(egui::Align2::LEFT_CENTER)
        .margin(Margin::ZERO)
        .hint_text(RichText::new(options.hint).size(if options.monospace { 12.0 } else { 13.0 }));
    if let Some(limit) = options.char_limit {
        edit = edit.char_limit(limit);
    }
    let response = editor.add(edit);
    if well.clicked() {
        response.request_focus();
    }
    response
}

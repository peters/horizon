//! Conversation text size tool in row 2 of the panel head and its stop menu.

use egui::{
    Color32, CornerRadius, CursorIcon, FontId, Frame, Key, Modifiers, Painter, Popup, PopupAnchor, PopupCloseBehavior,
    Pos2, Rect, Role, Sense, Stroke, Style, Ui, Vec2, WidgetInfo, pos2,
};
use horizon_core::{ConversationTextSize, PanelId};

use crate::conversation_view::style::{AUTO_BODY_MAX, AUTO_BODY_MIN, muted_text, text_layout};
use crate::theme;

use super::tool::{TOOL_FONT_SIZE, TOOL_PAD_X, head_tool_hover_fill, paint_head_tool_chrome};

const CHEVRON_GAP: f32 = 5.0;
const CHEVRON_WIDTH: f32 = 8.0;
const CHEVRON_HEIGHT: f32 = 4.0;
const MENU_WIDTH: f32 = 232.0;
const MENU_MIN_OUTER_WIDTH: f32 = 120.0;
const MENU_PANEL_MARGIN: f32 = 4.0;
const MENU_ROW_HEIGHT: f32 = 28.0;
const MENU_CHECK_WIDTH: f32 = 16.0;
const MENU_CHECK_GAP: f32 = 6.0;
const MENU_ROW_PAD_X: f32 = 8.0;
const MENU_SIZE_FONT_SIZE: f32 = 11.5;
const MENU_HELP_FONT_SIZE: f32 = 11.5;
const MENU_HELP_TEXT: &str =
    "Auto follows the width of the panel. A percent scales that size. Each panel remembers its own.";
const COMPACT_GLYPH: &str = "Aa";

/// Cached measured label widths for the eight [`ConversationTextSize`] stops,
/// invalidated when the theme or display scale changes.
///
/// Galleys are shaped via `painter.layout_no_wrap` on paint so this cache never
/// holds stale font-atlas UVs across frames.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::app) struct TextSizeLabelWidthCache {
    theme: Option<theme::ResolvedTheme>,
    pixels_per_point_bits: u32,
    boost_bits: u32,
    stop_widths: [f32; ConversationTextSize::STOPS.len()],
}

impl TextSizeLabelWidthCache {
    pub(in crate::app) fn invalidate(&mut self) {
        self.theme = None;
        self.pixels_per_point_bits = 0;
        self.boost_bits = 0;
        self.stop_widths = [0.0; ConversationTextSize::STOPS.len()];
    }

    fn sync_context(&mut self, painter: &Painter, boost: f32) {
        let current = theme::current_theme();
        let ppp_bits = painter.ctx().pixels_per_point().to_bits();
        let boost_bits = boost.to_bits();
        if self.theme != Some(current) || self.pixels_per_point_bits != ppp_bits || self.boost_bits != boost_bits {
            self.invalidate();
            self.theme = Some(current);
            self.pixels_per_point_bits = ppp_bits;
            self.boost_bits = boost_bits;
        }
    }

    /// Full canvas-point width of the wide Text size tool (label + chevron + padding).
    pub(in crate::app) fn tool_width(&mut self, painter: &Painter, size: ConversationTextSize, boost: f32) -> f32 {
        let boost = horizon_core::sanitize_chrome_boost(boost);
        self.sync_context(painter, boost);
        let index = stop_index(size);
        let mut label_w = self.stop_widths[index];
        if label_w <= 0.0 {
            let font = FontId::proportional(TOOL_FONT_SIZE * boost);
            let galley = painter.layout_no_wrap(text_size_label(size).to_owned(), font, theme::FG());
            label_w = galley.size().x.ceil();
            self.stop_widths[index] = label_w;
        }
        (TOOL_PAD_X + CHEVRON_GAP + CHEVRON_WIDTH + TOOL_PAD_X) * boost + label_w
    }
}

/// Precomputed body-size labels for an open Text size menu so opening the menu
/// computes `text_layout` once instead of every frame.
#[derive(Clone, Debug)]
pub(in crate::app) struct OpenTextSizeMenu {
    panel_id: PanelId,
    view_width_bits: u32,
    stop_size_labels: [String; ConversationTextSize::STOPS.len()],
}

impl OpenTextSizeMenu {
    fn for_view(panel_id: PanelId, view_width: f32) -> Self {
        let stop_size_labels = std::array::from_fn(|index| {
            let percent = ConversationTextSize::STOPS[index];
            let size = ConversationTextSize::from_percent(percent);
            if size.is_auto() {
                format_auto_range()
            } else {
                let body = text_layout(view_width, size.factor()).body_size;
                format_points(body)
            }
        });
        Self {
            panel_id,
            view_width_bits: view_width.to_bits(),
            stop_size_labels,
        }
    }

    fn matches(&self, panel_id: PanelId, view_width: f32) -> bool {
        self.panel_id == panel_id && self.view_width_bits == view_width.to_bits()
    }
}

/// Outcome of rendering the Text size head tool and its optional stop menu.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::app) struct TextSizeToolOutcome {
    pub selected: Option<ConversationTextSize>,
    pub has_focus: bool,
    pub escape_consumed: bool,
}

/// Inputs for rendering the Text size head tool and its stop menu.
#[derive(Clone, Copy)]
pub(in crate::app) struct TextSizeToolInput {
    pub panel_id: PanelId,
    pub rect: Rect,
    pub panel_rect: Rect,
    pub view_width: f32,
    pub show_word: bool,
    pub current: ConversationTextSize,
    pub boost: f32,
    pub interactive: bool,
}

/// Short label shown in the head tool and in the stop menu.
#[must_use]
pub(in crate::app) const fn text_size_label(size: ConversationTextSize) -> &'static str {
    match size.percent() {
        80 => "80 %",
        90 => "90 %",
        110 => "110 %",
        125 => "125 %",
        150 => "150 %",
        175 => "175 %",
        200 => "200 %",
        _ => "Auto",
    }
}

fn stop_index(size: ConversationTextSize) -> usize {
    match size.percent() {
        80 => 0,
        90 => 1,
        110 => 3,
        125 => 4,
        150 => 5,
        175 => 6,
        200 => 7,
        _ => 2,
    }
}

fn format_points(points: f32) -> String {
    let half_steps = (points * 2.0).round();
    if (half_steps % 2.0).abs() < f32::EPSILON {
        #[allow(clippy::cast_possible_truncation)]
        let whole = (half_steps * 0.5).round() as i32;
        format!("{whole} pt")
    } else {
        format!("{:.1} pt", half_steps * 0.5)
    }
}

fn format_auto_range() -> String {
    #[allow(clippy::cast_possible_truncation)]
    let min_pt = AUTO_BODY_MIN.round() as i32;
    #[allow(clippy::cast_possible_truncation)]
    let max_pt = AUTO_BODY_MAX.round() as i32;
    format!("{min_pt} to {max_pt} pt")
}

/// Renders the Text size tool in row 2 of the panel head and, when open, its
/// eight-stop menu below the tool.
pub(in crate::app) fn show_text_size_tool(
    ui: &mut Ui,
    input: TextSizeToolInput,
    open_menu: &mut Option<OpenTextSizeMenu>,
) -> TextSizeToolOutcome {
    let button_id = ui.make_persistent_id(("panel_text_size_tool", input.panel_id.0));
    let menu_id = ui.make_persistent_id(("panel_text_size_menu", input.panel_id.0));
    let response = ui.interact(
        input.rect,
        button_id,
        if input.interactive {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let was_open = Popup::is_id_open(ui.ctx(), menu_id);
    let mut escape_consumed = false;
    if was_open && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        Popup::close_id(ui.ctx(), menu_id);
        escape_consumed = true;
    }

    let is_open_for_paint = !escape_consumed && (was_open ^ (input.interactive && response.clicked()));
    response.widget_info(|| WidgetInfo::labeled(Role::Button, input.interactive, "Text size"));
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_expanded(is_open_for_paint));

    let has_focus = input.interactive && response.has_focus();
    let hovered = input.interactive && response.hovered();
    let active_text = !input.current.is_auto() || hovered || is_open_for_paint || has_focus;
    let label_color = if active_text { theme::FG() } else { theme::FG_SOFT() };
    let chevron_color = if hovered || is_open_for_paint || has_focus {
        theme::FG_SOFT()
    } else {
        theme::FG_DIM()
    };
    let bg_fill = (hovered || is_open_for_paint).then(head_tool_hover_fill);

    paint_text_size_button(
        &ui.painter_at(input.rect),
        input.rect,
        text_size_label(input.current),
        TextSizeButtonStyle {
            show_word: input.show_word,
            bg_fill,
            focused: has_focus,
            label_color,
            chevron_color,
            boost: input.boost,
        },
    );
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let response = if !is_open_for_paint && hovered {
        response.on_hover_text("Text size")
    } else {
        response
    };

    let mut selected = None;
    if !escape_consumed && (was_open || (input.interactive && response.clicked())) {
        let needs_rebuild = !open_menu
            .as_ref()
            .is_some_and(|existing| existing.matches(input.panel_id, input.view_width));
        if needs_rebuild {
            *open_menu = Some(OpenTextSizeMenu::for_view(input.panel_id, input.view_width));
        }
        if let Some(menu_cache) = open_menu.as_ref() {
            selected = show_text_size_menu(ui, &response, menu_id, input, &menu_cache.stop_size_labels);
        }
        if !Popup::is_id_open(ui.ctx(), menu_id) && open_menu.as_ref().is_some_and(|m| m.panel_id == input.panel_id) {
            *open_menu = None;
        }
    } else if open_menu.as_ref().is_some_and(|m| m.panel_id == input.panel_id) {
        *open_menu = None;
    }

    TextSizeToolOutcome {
        selected,
        has_focus,
        escape_consumed,
    }
}

#[derive(Clone, Copy)]
struct TextSizeButtonStyle {
    show_word: bool,
    bg_fill: Option<Color32>,
    focused: bool,
    label_color: Color32,
    chevron_color: Color32,
    boost: f32,
}

fn paint_text_size_button(painter: &Painter, rect: Rect, label: &str, style: TextSizeButtonStyle) {
    let boost = style.boost;
    paint_head_tool_chrome(painter, rect, boost, style.bg_fill, style.focused);

    let font = FontId::proportional(TOOL_FONT_SIZE * boost);
    if style.show_word {
        let galley = painter.layout_no_wrap(label.to_owned(), font, style.label_color);
        let text_pos = pos2(rect.min.x + TOOL_PAD_X * boost, rect.center().y - galley.size().y * 0.5);
        painter.galley(text_pos, galley, Color32::TRANSPARENT);

        let cx = rect.max.x - (TOOL_PAD_X + CHEVRON_WIDTH * 0.5) * boost;
        let cy = rect.center().y + 0.5 * boost;
        paint_down_chevron(painter, pos2(cx, cy), style.chevron_color, boost);
    } else {
        let galley = painter.layout_no_wrap(COMPACT_GLYPH.to_owned(), font, style.label_color);
        let text_pos = pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, Color32::TRANSPARENT);
    }
}

fn paint_down_chevron(painter: &Painter, center: egui::Pos2, color: Color32, boost: f32) {
    let half_w = (CHEVRON_WIDTH * 0.5 - 0.5) * boost;
    let half_h = CHEVRON_HEIGHT * 0.5 * boost;
    let left = pos2(center.x - half_w, center.y - half_h);
    let mid = pos2(center.x, center.y + half_h);
    let right = pos2(center.x + half_w, center.y - half_h);
    let stroke = Stroke::new(1.4 * boost, color);
    painter.line_segment([left, mid], stroke);
    painter.line_segment([mid, right], stroke);
}

fn paint_check_mark(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    let p1 = pos2(rect.min.x + 2.5, rect.center().y + 0.5);
    let p2 = pos2(rect.min.x + 6.0, rect.center().y + 4.0);
    let p3 = pos2(rect.min.x + 12.5, rect.center().y - 3.5);
    painter.line_segment([p1, p2], stroke);
    painter.line_segment([p2, p3], stroke);
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TextSizeMenuGeometry {
    outer_width: f32,
    content_width: f32,
    pos: Pos2,
}

fn text_size_menu_frame(style: &Style) -> Frame {
    Frame::popup(style)
}

fn text_size_menu_geometry(tool_rect: Rect, panel_rect: Rect, frame: &Frame) -> TextSizeMenuGeometry {
    let frame_extra_x = frame.total_margin().sum().x;
    let max_panel_width = (panel_rect.width() - MENU_PANEL_MARGIN * 2.0).max(MENU_MIN_OUTER_WIDTH);
    let outer_width = MENU_WIDTH.min(max_panel_width);
    let content_width = (outer_width - frame_extra_x).max(1.0);
    let min_x = panel_rect.min.x + MENU_PANEL_MARGIN;
    let max_x = (panel_rect.max.x - MENU_PANEL_MARGIN - outer_width).max(min_x);
    let menu_x = (tool_rect.max.x - outer_width).clamp(min_x, max_x);
    let menu_y = tool_rect.max.y + MENU_PANEL_MARGIN;
    TextSizeMenuGeometry {
        outer_width,
        content_width,
        pos: pos2(menu_x, menu_y),
    }
}

fn show_text_size_menu(
    ui: &mut Ui,
    button_response: &egui::Response,
    menu_id: egui::Id,
    input: TextSizeToolInput,
    stop_size_labels: &[String; ConversationTextSize::STOPS.len()],
) -> Option<ConversationTextSize> {
    let to_global = ui.ctx().layer_transform_to_global(ui.layer_id());
    let tool_screen = to_global.map_or(input.rect, |t| t * input.rect);
    let panel_screen = to_global.map_or(input.panel_rect, |t| t * input.panel_rect);

    let frame = text_size_menu_frame(ui.style());
    let geometry = text_size_menu_geometry(tool_screen, panel_screen, &frame);
    let content_width = geometry.content_width;

    let mut chosen = None;
    let popup = Popup::menu(button_response)
        .id(menu_id)
        .frame(frame)
        .anchor(PopupAnchor::Position(geometry.pos))
        .width(geometry.outer_width)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside);

    popup.show(|ui| {
        ui.set_width(content_width);
        ui.spacing_mut().item_spacing.y = 2.0;

        for (index, &percent) in ConversationTextSize::STOPS.iter().enumerate() {
            let stop = ConversationTextSize::from_percent(percent);
            let is_current = stop == input.current;
            let (row_rect, row_resp) =
                ui.allocate_exact_size(Vec2::new(content_width, MENU_ROW_HEIGHT), Sense::click());
            let hovered = row_resp.hovered();
            if is_current {
                ui.painter().rect_filled(
                    row_rect,
                    CornerRadius::same(5),
                    theme::blend(theme::BG_ELEVATED(), theme::ACCENT(), 0.16),
                );
            } else if hovered {
                ui.painter().rect_filled(
                    row_rect,
                    CornerRadius::same(5),
                    theme::blend(theme::BG_ELEVATED(), theme::FG(), 0.08),
                );
            }
            if hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }

            let check_rect = Rect::from_min_size(
                pos2(row_rect.min.x + MENU_ROW_PAD_X, row_rect.min.y),
                Vec2::new(MENU_CHECK_WIDTH, row_rect.height()),
            );
            if is_current {
                paint_check_mark(ui.painter(), check_rect, theme::ACCENT());
            }

            let label_galley = ui.painter().layout_no_wrap(
                text_size_label(stop).to_owned(),
                FontId::proportional(TOOL_FONT_SIZE),
                theme::FG(),
            );
            let label_pos = pos2(
                check_rect.max.x + MENU_CHECK_GAP,
                row_rect.center().y - label_galley.size().y * 0.5,
            );
            ui.painter().galley(label_pos, label_galley, Color32::TRANSPARENT);

            let size_galley = ui.painter().layout_no_wrap(
                stop_size_labels[index].clone(),
                FontId::monospace(MENU_SIZE_FONT_SIZE),
                theme::FG_DIM(),
            );
            let size_pos = pos2(
                row_rect.max.x - MENU_ROW_PAD_X - size_galley.size().x,
                row_rect.center().y - size_galley.size().y * 0.5,
            );
            ui.painter().galley(size_pos, size_galley, Color32::TRANSPARENT);

            if row_resp.clicked() {
                chosen = Some(stop);
                ui.close();
            }
        }

        ui.add_space(4.0);
        let (sep_rect, _) = ui.allocate_exact_size(Vec2::new(content_width, 1.0), Sense::hover());
        ui.painter().rect_filled(sep_rect, 0.0, theme::BORDER_SUBTLE());
        ui.add_space(4.0);

        let help_color = muted_text(theme::current_theme());
        let help_wrap = (content_width - MENU_ROW_PAD_X * 2.0).max(80.0);
        let help_galley = ui.painter().layout(
            MENU_HELP_TEXT.to_owned(),
            FontId::proportional(MENU_HELP_FONT_SIZE),
            help_color,
            help_wrap,
        );
        let (help_rect, _) =
            ui.allocate_exact_size(Vec2::new(content_width, help_galley.size().y + 4.0), Sense::hover());
        ui.painter().galley(
            pos2(help_rect.min.x + MENU_ROW_PAD_X, help_rect.min.y + 2.0),
            help_galley,
            Color32::TRANSPARENT,
        );
    });

    chosen
}

#[cfg(test)]
mod tests {
    use egui::{CentralPanel, Context, Popup, RawInput, Rect, Vec2, pos2};
    use horizon_core::{ConversationTextSize, PanelId};

    use super::{
        MENU_PANEL_MARGIN, MENU_WIDTH, OpenTextSizeMenu, TextSizeToolInput, format_auto_range, format_points,
        show_text_size_tool, text_size_label, text_size_menu_frame, text_size_menu_geometry,
    };

    #[test]
    fn stop_labels_at_936_pt_match_design_table() {
        let menu = OpenTextSizeMenu::for_view(PanelId(1), 936.0);
        let expected = [
            "14.5 pt",
            "16 pt",
            "15 to 18 pt",
            "20 pt",
            "22.5 pt",
            "27 pt",
            "31.5 pt",
            "36 pt",
        ];
        assert_eq!(menu.stop_size_labels, expected);
    }

    #[test]
    fn button_labels_use_auto_for_100_and_percent_for_others() {
        let labels: Vec<&str> = ConversationTextSize::STOPS
            .iter()
            .map(|&p| text_size_label(ConversationTextSize::from_percent(p)))
            .collect();
        assert_eq!(
            labels,
            vec!["80 %", "90 %", "Auto", "110 %", "125 %", "150 %", "175 %", "200 %"]
        );
        assert_eq!(format_auto_range(), "15 to 18 pt");
        assert_eq!(format_points(18.0), "18 pt");
        assert_eq!(format_points(22.5), "22.5 pt");
    }

    fn render_open_menu_outer_rect(panel_rect: Rect, tool_rect: Rect) -> Rect {
        let ctx = Context::default();
        let mut open_menu = None;
        let panel_id = PanelId(42);
        let raw_input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1400.0, 1000.0))),
            ..Default::default()
        };

        let mut menu_id = None;
        let mut run_frame = |open_now: bool| {
            let mut popup_rect = None;
            let mut output = ctx.run_ui(raw_input.clone(), |ui| {
                CentralPanel::default().show(ui, |ui| {
                    let id = ui.make_persistent_id(("panel_text_size_menu", panel_id.0));
                    menu_id = Some(id);
                    if open_now {
                        Popup::open_id(ui.ctx(), id);
                    }
                    let _ = show_text_size_tool(
                        ui,
                        TextSizeToolInput {
                            panel_id,
                            rect: tool_rect,
                            panel_rect,
                            view_width: panel_rect.width() - 16.0,
                            show_word: panel_rect.width() >= 420.0,
                            current: ConversationTextSize::AUTO,
                            boost: 1.0,
                            interactive: true,
                        },
                        &mut open_menu,
                    );
                    popup_rect = ui.ctx().memory(|m| m.area_rect(id));
                });
            });
            output.textures_delta.clear();
            popup_rect
        };

        // Pass 1 opens the popup (sizing pass); pass 2 settles the final outer rect.
        let _ = run_frame(true);
        let rect = run_frame(false);
        rect.expect("open text size menu should have a painted area rect")
    }

    #[test]
    fn menu_outer_rect_is_232_pt_right_aligned_and_clamped_with_4_pt_margin() {
        // 1. Standard 952 pt panel: tool right edge at 1062, plenty of room on left.
        let panel_rect = Rect::from_min_size(pos2(269.0, 119.0), Vec2::new(952.0, 960.0));
        let tool_rect = Rect::from_min_max(pos2(1006.0, 168.0), pos2(1062.0, 192.0));

        let expected_min_x = tool_rect.max.x - MENU_WIDTH;
        let expected_max_x = tool_rect.max.x;
        let expected_min_y = tool_rect.max.y + MENU_PANEL_MARGIN;

        let style = egui::Style::default();
        let frame = text_size_menu_frame(&style);
        let geom = text_size_menu_geometry(tool_rect, panel_rect, &frame);
        let geom_outer_max_x = geom.pos.x + geom.content_width + frame.total_margin().sum().x;
        assert!((geom.pos.x - expected_min_x).abs() < 0.01);
        assert!((geom_outer_max_x - expected_max_x).abs() < 0.01);
        assert!((geom.pos.y - expected_min_y).abs() < 0.01);

        let actual_rect = render_open_menu_outer_rect(panel_rect, tool_rect);
        assert!(
            (actual_rect.width() - MENU_WIDTH).abs() <= 0.5,
            "outer menu width should be {MENU_WIDTH} pt, got {}",
            actual_rect.width()
        );
        assert!(
            (actual_rect.min.x - expected_min_x).abs() <= 0.5,
            "outer menu min.x should be {expected_min_x}, got {}",
            actual_rect.min.x
        );
        assert!(
            (actual_rect.max.x - expected_max_x).abs() <= 0.5,
            "outer menu max.x should match tool max.x {expected_max_x}, got {}",
            actual_rect.max.x
        );
        assert!(
            (actual_rect.min.y - expected_min_y).abs() <= 0.5,
            "outer menu min.y should be {expected_min_y}, got {}",
            actual_rect.min.y
        );

        // 2. Tool near left edge of panel: 4 pt left margin must hold.
        let narrow_panel = Rect::from_min_size(pos2(100.0, 100.0), Vec2::new(380.0, 600.0));
        let left_tool = Rect::from_min_max(pos2(180.0, 148.0), pos2(204.0, 172.0));
        let expected_left_min_x = narrow_panel.min.x + MENU_PANEL_MARGIN;
        let expected_left_max_x = expected_left_min_x + MENU_WIDTH;
        let left_actual = render_open_menu_outer_rect(narrow_panel, left_tool);
        assert!(
            (left_actual.width() - MENU_WIDTH).abs() <= 0.5,
            "clamped outer menu width should be {MENU_WIDTH} pt, got {}",
            left_actual.width()
        );
        assert!(
            (left_actual.min.x - expected_left_min_x).abs() <= 0.5,
            "left-clamped menu min.x should be {expected_left_min_x} (4 pt margin), got {}",
            left_actual.min.x
        );
        assert!(
            (left_actual.max.x - expected_left_max_x).abs() <= 0.5,
            "left-clamped menu max.x should be {expected_left_max_x}, got {}",
            left_actual.max.x
        );

        // 3. Tool near right edge of panel: 4 pt right margin must hold.
        let right_tool = Rect::from_min_max(pos2(455.0, 148.0), pos2(479.0, 172.0));
        let expected_right_max_x = narrow_panel.max.x - MENU_PANEL_MARGIN;
        let expected_right_min_x = expected_right_max_x - MENU_WIDTH;
        let right_actual = render_open_menu_outer_rect(narrow_panel, right_tool);
        assert!(
            (right_actual.width() - MENU_WIDTH).abs() <= 0.5,
            "right-clamped outer menu width should be {MENU_WIDTH} pt, got {}",
            right_actual.width()
        );
        assert!(
            (right_actual.max.x - expected_right_max_x).abs() <= 0.5,
            "right-clamped menu max.x should be {expected_right_max_x} (4 pt margin), got {}",
            right_actual.max.x
        );
        assert!(
            (right_actual.min.x - expected_right_min_x).abs() <= 0.5,
            "right-clamped menu min.x should be {expected_right_min_x}, got {}",
            right_actual.min.x
        );
    }
}

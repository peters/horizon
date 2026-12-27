//! Painting helpers for the conversation composer widget.
//!
//! Geometry, radii, spacing, and color recipes follow Horizon's theme tokens
//! (`crate::theme`) and design guidelines.

use egui::{
    Align, Color32, CornerRadius, FontId, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};
use horizon_conversation::{AgentState, ComposerAction};
use horizon_core::{AgentProcessLife, ModelChipState};

use super::clear_button::{ClearButton, ClearButtonForm, GAP, RowSpace, label_width, paint_clear_button};
use super::model_picker::{ModelChipPaintOptions, paint_model_chip, parse_fallback_chip};
use super::tray_line::{compact_count_width, show_tray_count};
use crate::theme;

pub(super) const COMPOSER_RADIUS: u8 = 14;
pub(super) const COMPOSER_MARGIN: Margin = Margin {
    left: 14,
    right: 10,
    top: 10,
    bottom: 8,
};
pub(super) const SECTION_GAP: f32 = 8.0;

/// The text of the composer field for one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldText {
    pub size: f32,
    pub line_height: f32,
}

impl FieldText {
    pub const DEFAULT: Self = Self {
        size: 14.0,
        line_height: 21.0,
    };

    #[must_use]
    pub fn for_body_size(body_size: f32, pixels_per_point: f32) -> Self {
        let size = if body_size.is_finite() && body_size >= 8.0 {
            body_size
        } else {
            Self::DEFAULT.size
        };
        let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
            pixels_per_point
        } else {
            1.0
        };
        let line_height = (1.5 * size * ppp).round() / ppp;
        Self { size, line_height }
    }

    /// Colour of the draft. The measure of the draft uses it too, so that
    /// epaint finds the lines that the field shaped.
    #[must_use]
    pub fn color(enabled: bool) -> Color32 {
        if enabled { theme::FG() } else { theme::FG_DIM() }
    }
}

impl Default for FieldText {
    fn default() -> Self {
        Self::DEFAULT
    }
}

pub(super) const TILE_SIZE: f32 = 56.0;
pub(super) const TILE_RADIUS: u8 = 10;
pub(super) const TILE_GAP: f32 = 8.0;
pub(super) const CTRL_SIZE: f32 = 28.0;
const CTRL_RADIUS: u8 = 8;
const SEND_WIDTH: f32 = 34.0;
const SEND_RADIUS: u8 = 10;
const HINT_MIN_WIDTH: f32 = 560.0;
/// Model shows the start of its text at this width.
const MODEL_MIN_WIDTH: f32 = 48.0;

pub(super) fn paint_option_indicator(
    painter: &egui::Painter,
    center: Pos2,
    scale: f32,
    selected: bool,
    multi_select: bool,
    selected_color: Color32,
) {
    if multi_select {
        let box_rect = Rect::from_center_size(center, vec2(13.0 * scale, 13.0 * scale));
        if selected {
            painter.rect_filled(box_rect, CornerRadius::same(3), selected_color);
            let check = Stroke::new(1.6 * scale, theme::BG());
            painter.line_segment(
                [
                    pos2(box_rect.left() + 3.0 * scale, box_rect.center().y + 0.5 * scale),
                    pos2(box_rect.center().x - 0.5 * scale, box_rect.bottom() - 3.0 * scale),
                ],
                check,
            );
            painter.line_segment(
                [
                    pos2(box_rect.center().x - 0.5 * scale, box_rect.bottom() - 3.0 * scale),
                    pos2(box_rect.right() - 2.5 * scale, box_rect.top() + 3.0 * scale),
                ],
                check,
            );
        } else {
            painter.rect_stroke(
                box_rect,
                CornerRadius::same(3),
                Stroke::new(1.5, theme::FG_DIM()),
                StrokeKind::Inside,
            );
        }
    } else if selected {
        painter.circle_stroke(center, 4.5 * scale, Stroke::new(4.0 * scale, selected_color));
    } else {
        painter.circle_stroke(center, 5.75 * scale, Stroke::new(1.5, theme::FG_DIM()));
    }
}

/// Inputs for painting the bottom control row.
pub(super) struct ActionRowProps<'a> {
    pub(super) agent_state: AgentState,
    pub(super) refuses_while_working: bool,
    /// Stop shows beside Send: the agent works behind the card of waiting questions.
    pub(super) stop_behind_card: bool,
    pub(super) process_life: AgentProcessLife,
    pub(super) has_draft: bool,
    pub(super) draft_button: super::unsent::DraftButton,
    pub(super) can_submit: bool,
    pub(super) submit_notice: Option<&'static str>,
    pub(super) enabled: bool,
    pub(super) slash_enabled: bool,
    pub(super) model_label: Option<&'a str>,
    pub(super) model_chip: Option<&'a ModelChipState>,
    pub(super) model_supported: bool,
    pub(super) model_enabled: bool,
    pub(super) model_muted: bool,
    pub(super) model_disabled_reason: Option<&'a str>,
    pub(super) hint: Option<&'a str>,
    pub(super) delivery: Option<&'a str>,
    /// Number of attachments to show in place of the hint text. Zero when
    /// the tray shows them.
    pub(super) attachment_count: usize,
    pub(super) clear: Option<ClearButton>,
}

/// Outcome of painting the bottom control row.
pub(super) struct ActionRowResult {
    pub(super) attach_clicked: bool,
    pub(super) send_clicked: bool,
    pub(super) swap: Option<super::unsent::Direction>,
    pub(super) send_pressed: bool,
    pub(super) stop_clicked: bool,
    pub(super) stop_pressed: bool,
    pub(super) model_clicked: bool,
    pub(super) stop_visible: bool,
    pub(super) row_rect: Rect,
    pub(super) primary_button_rect: Option<Rect>,
    pub(super) send_button_rect: Option<Rect>,
    pub(super) model_chip_rect: Option<Rect>,
    pub(super) slash_button_rect: Option<Rect>,
    /// Click and rectangle of the number of attachments, when it shows.
    pub(super) tray_count: Option<(bool, Rect)>,
    /// Click and rectangle of **Clear context**, when it shows.
    pub(super) clear: Option<(bool, Rect)>,
}

/// Render the bottom control row inside the composer frame.
pub(super) fn show_action_row(
    ui: &mut Ui,
    props: &ActionRowProps<'_>,
    actions: &mut Vec<ComposerAction>,
    insert_slash: &mut bool,
) -> ActionRowResult {
    let row_width = ui.available_width();
    let mut attach_clicked = false;
    let mut send_clicked = false;
    let mut swap = None;
    let mut send_pressed = false;
    let mut stop_clicked = false;
    let mut stop_pressed = false;
    let mut model_clicked = false;
    let mut stop_visible = false;
    let mut primary_button_rect = None;
    let mut send_button_rect = None;
    let mut model_chip_rect = None;
    let mut slash_button_rect = None;
    let mut tray_count = None;
    let mut clear = None;
    let row_resp = ui.horizontal(|ui| {
        let count_width = compact_count_width(ui, props.attachment_count);
        let saved = props.draft_button;
        let (reserved_right, clear_form) =
            reserve_right_buttons(ui, props, row_width, count_width + saved.minimum_width());

        // In the shortest panel the count and two primary buttons share 188 points.
        // Split the space beside Model equally among Attach, Commands and Swap.
        let icon_width = saved.icon_width(row_width - reserved_right - count_width - CTRL_SIZE);
        (attach_clicked, _) =
            paint_icon_button(ui, "Attach file", props.enabled, icon_width, |painter, rect, color| {
                paint_plus_icon(painter, rect.center(), 4.5, color);
            });

        let (slash_hit, slash_rect) = command_button(ui, props.slash_enabled, icon_width);
        slash_button_rect = Some(slash_rect);
        *insert_slash |= slash_hit;

        let narrow = count_width > 0.0 || saved.minimum_width() > 0.0;
        let chip_width = (ui.available_width() - reserved_right - count_width - saved.reserved_width())
            .max(if narrow { CTRL_SIZE } else { MODEL_MIN_WIDTH });
        if let Some((clicked, rect)) = show_action_row_model_chip(ui, props, chip_width) {
            model_chip_rect = Some(rect);
            model_clicked = clicked;
        }

        let gap = if count_width > 0.0 {
            ui.spacing().item_spacing.x
        } else {
            0.0
        };
        swap = saved
            .show(ui, ui.available_width() - reserved_right - count_width - gap)
            .then_some(super::unsent::Direction::Next);
        // The number of attachments takes the place of the hint text.
        tray_count = show_tray_count(
            ui,
            props.attachment_count,
            ui.available_width() - reserved_right,
            props.enabled,
        );
        if tray_count.is_none() {
            paint_action_row_hint(ui, row_width, reserved_right, props);
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let working = props.agent_state == AgentState::Working;
            if working || props.stop_behind_card {
                stop_visible = true;
                if props.has_draft || props.stop_behind_card {
                    let (clicked, pressed, rect) = paint_send_button(ui, props, working && props.refuses_while_working);
                    send_button_rect = Some(rect);
                    send_pressed = pressed;
                    if clicked {
                        send_clicked = true;
                    }
                }
                let (clicked, pressed, rect) = paint_stop_button(ui, props.enabled);
                primary_button_rect = Some(rect);
                stop_pressed = pressed;
                if clicked {
                    stop_clicked = true;
                    actions.push(ComposerAction::Interrupt);
                }
            } else {
                let (clicked, pressed, rect) = paint_send_button(ui, props, false);
                primary_button_rect = Some(rect);
                send_button_rect = Some(rect);
                send_pressed = pressed;
                if clicked {
                    send_clicked = true;
                }
            }
            clear = props
                .clear
                .and_then(|button| paint_clear_button(ui, button, clear_form));
        });
    });
    ActionRowResult {
        attach_clicked,
        send_clicked,
        swap,
        send_pressed,
        stop_clicked,
        stop_pressed,
        model_clicked,
        stop_visible,
        row_rect: row_resp.response.rect,
        primary_button_rect,
        send_button_rect,
        model_chip_rect,
        slash_button_rect,
        tray_count,
        clear,
    }
}

fn command_button(ui: &mut Ui, enabled: bool, width: f32) -> (bool, Rect) {
    paint_icon_button(ui, "Commands", enabled, width, |painter, rect, color| {
        let galley = painter.layout_no_wrap("/".to_owned(), FontId::monospace(13.0), color);
        painter.galley(
            pos2(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            color,
        );
    })
}

/// The width of the controls at the right end of the row, and the form of **Clear context** there.
fn reserve_right_buttons(
    ui: &mut Ui,
    props: &ActionRowProps<'_>,
    row_width: f32,
    count_width: f32,
) -> (f32, ClearButtonForm) {
    let buttons = if props.stop_behind_card || (props.agent_state == AgentState::Working && props.has_draft) {
        2.0
    } else {
        1.0
    };
    // Keep one square each for Attach, Commands and Model. Leave room
    // for the count before the right-to-left group places its buttons.
    let extra = if props.attachment_count > 0 && props.draft_button.minimum_width() > 0.0 {
        1.0
    } else {
        0.0
    };
    let model_width = if count_width > 0.0 { CTRL_SIZE } else { MODEL_MIN_WIDTH };
    let form = props.clear.map_or(ClearButtonForm::Hidden, |_| {
        let space = RowSpace {
            row_width,
            count_width,
            primary_width: buttons * SEND_WIDTH,
            model_width,
            gaps: 3.0 + buttons + extra,
        };
        ClearButtonForm::choose(label_width(ui), space)
    });
    let shown = if form == ClearButtonForm::Hidden { 0.0 } else { 1.0 };
    let spare = row_width - 2.0 * CTRL_SIZE - model_width - count_width - buttons * SEND_WIDTH - form.width();
    let gap = if count_width > 0.0 || form == ClearButtonForm::Icon {
        (spare / (3.0 + buttons + extra)).floor().clamp(0.0, GAP)
    } else {
        GAP
    };
    ui.spacing_mut().item_spacing.x = gap;
    let reserved = buttons * SEND_WIDTH + form.width() + (buttons + 1.0 + shown) * gap;
    (reserved, form)
}

fn paint_action_row_hint(ui: &mut Ui, row_width: f32, reserved_right: f32, props: &ActionRowProps<'_>) {
    let working_draft = props.agent_state == AgentState::Working && props.has_draft;
    if row_width < HINT_MIN_WIDTH && !working_draft && props.submit_notice.is_none() && props.delivery.is_none() {
        return;
    }
    let Some(hint) = props.delivery.or(props.hint) else {
        return;
    };
    let color = if props.delivery.is_some() {
        theme::ACCENT()
    } else {
        theme::FG_DIM()
    };
    let hint_galley = ui
        .painter()
        .layout_no_wrap(hint.to_owned(), FontId::proportional(11.5), color);
    if ui.available_width() - reserved_right < hint_galley.size().x + 8.0 {
        return;
    }
    ui.add_space(4.0);
    let (rect, _) = ui.allocate_exact_size(vec2(hint_galley.size().x, CTRL_SIZE), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().galley(
            pos2(rect.left(), rect.center().y - hint_galley.size().y * 0.5),
            hint_galley,
            color,
        );
    }
}

fn show_action_row_model_chip(ui: &mut Ui, props: &ActionRowProps<'_>, max_width: f32) -> Option<(bool, Rect)> {
    let fallback_chip = props
        .model_label
        .filter(|label| !label.is_empty())
        .map(parse_fallback_chip);
    let chip_display = props.model_chip.or(fallback_chip.as_ref());
    if chip_display.is_none() && !props.model_supported {
        return None;
    }
    Some(paint_model_chip(
        ui,
        &ModelChipPaintOptions {
            chip: chip_display,
            clickable: props.model_supported,
            enabled: props.model_enabled,
            muted: props.model_muted,
            disabled_reason: props.model_disabled_reason,
            max_width,
        },
    ))
}

fn paint_icon_button(
    ui: &mut Ui,
    tooltip: &str,
    enabled: bool,
    width: f32,
    draw_icon: impl FnOnce(&egui::Painter, Rect, Color32),
) -> (bool, Rect) {
    let response = quiet_button(ui, enabled, width, draw_icon);
    let rect = response.rect;
    let clicked = enabled && response.clicked();
    response.on_hover_text(tooltip);
    (clicked, rect)
}

/// A button of the row that does not take the eye. A button that is off still shows its tooltip.
pub(super) fn quiet_button(
    ui: &mut Ui,
    enabled: bool,
    width: f32,
    draw: impl FnOnce(&egui::Painter, Rect, Color32),
) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, CTRL_SIZE), sense);
    if ui.is_rect_visible(rect) {
        let fill = if enabled && response.hovered() {
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.06)
        } else {
            theme::PANEL_BG_ALT()
        };
        let color = if enabled { theme::FG_SOFT() } else { theme::FG_DIM() };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(CTRL_RADIUS),
            fill,
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );
        draw(painter, rect, color);
    }
    response
}

/// Sense of a control that acts on release, whatever the press duration.
fn press_sense() -> Sense {
    Sense::click()
}

/// The primary button was released on the control after a press on it. A
/// release off the control cancels the press.
///
/// egui reports a click only for a press shorter than its click duration, and
/// it drops the pressed control when that time is over. The control keeps its
/// own held flag from the press to the release, so a long press acts too.
fn released_on(ui: &Ui, response: &egui::Response, button: &'static str) -> bool {
    let held_id = response.id.with(button);
    let frame = ui.ctx().cumulative_frame_nr();
    let (pressed, down, released) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_down(),
            i.pointer.primary_released(),
        )
    });
    if !down && (!released || pressed) {
        // Keyboard activation or a complete click within a single frame.
        return response.clicked();
    }
    // A disabled or absent control misses the release. Only an uninterrupted
    // press on the same active button can carry through to this frame.
    let was_held = ui.data_mut(|data| {
        let continued = !pressed
            && data
                .get_temp::<u64>(held_id)
                .is_some_and(|last| frame.abs_diff(last) <= 1);
        if down && (continued || (pressed && response.is_pointer_button_down_on())) {
            data.insert_temp(held_id, frame);
        } else if continued {
            data.remove::<u64>(held_id);
        }
        continued
    });
    // `contains_pointer` reads the pointer in the layer of the control, which
    // the canvas moves and scales.
    was_held && released && response.contains_pointer()
}

fn paint_send_button(ui: &mut Ui, props: &ActionRowProps<'_>, agent_working: bool) -> (bool, bool, Rect) {
    let active = props.enabled && props.can_submit;
    let sense = if active { press_sense() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(SEND_WIDTH, CTRL_SIZE), sense);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if active {
            let fill = if response.hovered() {
                theme::blend(theme::ACCENT(), theme::FG(), 0.12)
            } else {
                theme::ACCENT()
            };
            painter.rect_filled(rect, CornerRadius::same(SEND_RADIUS), fill);
            paint_up_arrow(painter, rect.center(), theme::BG());
        } else {
            painter.rect(
                rect,
                CornerRadius::same(SEND_RADIUS),
                theme::PANEL_BG_ALT(),
                Stroke::new(1.0, theme::BORDER_SUBTLE()),
                StrokeKind::Inside,
            );
            paint_up_arrow(painter, rect.center(), theme::FG_DIM());
        }
    }
    let clicked = active && released_on(ui, &response, "send");
    // Explain a blocked press without arming a click if the field becomes ready before release.
    let blocked_press = (agent_working || props.submit_notice.is_some())
        && props.enabled
        && response.contains_pointer()
        && ui.input(|i| i.pointer.primary_pressed());
    let pressed = blocked_press || (active && (response.is_pointer_button_down_on() || clicked));
    let tooltip = props
        .submit_notice
        .unwrap_or_else(|| super::input::send_button_tooltip(active, props.enabled, props.process_life, agent_working));
    let response = if active {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    response.on_hover_text(tooltip);
    (clicked, pressed, rect)
}

fn paint_stop_button(ui: &mut Ui, enabled: bool) -> (bool, bool, Rect) {
    let sense = if enabled { press_sense() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(SEND_WIDTH, CTRL_SIZE), sense);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if enabled {
            let fill = if response.hovered() {
                theme::blend(theme::PALETTE_RED(), theme::FG(), 0.12)
            } else {
                theme::PALETTE_RED()
            };
            painter.rect_filled(rect, CornerRadius::same(SEND_RADIUS), fill);
            let square = Rect::from_center_size(rect.center(), vec2(9.0, 9.0));
            painter.rect_filled(square, CornerRadius::same(2), theme::BG());
        } else {
            painter.rect(
                rect,
                CornerRadius::same(SEND_RADIUS),
                theme::PANEL_BG_ALT(),
                Stroke::new(1.0, theme::BORDER_SUBTLE()),
                StrokeKind::Inside,
            );
            let square = Rect::from_center_size(rect.center(), vec2(9.0, 9.0));
            painter.rect_filled(square, CornerRadius::same(2), theme::FG_DIM());
        }
    }
    let clicked = enabled && released_on(ui, &response, "stop");
    let pressed = enabled && (response.is_pointer_button_down_on() || clicked);
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    response.on_hover_text("Stop (Esc)");
    (clicked, pressed, rect)
}

fn paint_plus_icon(painter: &egui::Painter, center: Pos2, half: f32, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    painter.line_segment(
        [pos2(center.x - half, center.y), pos2(center.x + half, center.y)],
        stroke,
    );
    painter.line_segment(
        [pos2(center.x, center.y - half), pos2(center.x, center.y + half)],
        stroke,
    );
}

pub(super) fn paint_cross_icon(painter: &egui::Painter, center: Pos2, half: f32, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    painter.line_segment(
        [
            pos2(center.x - half, center.y - half),
            pos2(center.x + half, center.y + half),
        ],
        stroke,
    );
    painter.line_segment(
        [
            pos2(center.x + half, center.y - half),
            pos2(center.x - half, center.y + half),
        ],
        stroke,
    );
}

fn paint_up_arrow(painter: &egui::Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.7, color);
    painter.line_segment([pos2(center.x, center.y + 4.5), pos2(center.x, center.y - 4.5)], stroke);
    painter.line_segment(
        [pos2(center.x - 3.5, center.y - 1.0), pos2(center.x, center.y - 4.5)],
        stroke,
    );
    painter.line_segment(
        [pos2(center.x, center.y - 4.5), pos2(center.x + 3.5, center.y - 1.0)],
        stroke,
    );
}

/// Return the outer border stroke for the composer container.
pub(super) fn composer_border_stroke(focused: bool, enabled: bool, file_drop_hovered: bool) -> Stroke {
    if file_drop_hovered && enabled {
        Stroke::new(1.5, theme::ACCENT())
    } else if focused && enabled {
        Stroke::new(1.0, theme::alpha(theme::ACCENT(), 199))
    } else {
        Stroke::new(1.0, theme::BORDER_SUBTLE())
    }
}

/// Build the composer container [`egui::Frame`] with shared margins, corner
/// radius, fill, and border stroke.
pub(super) fn composer_container_frame(focused: bool, enabled: bool, file_drop_hovered: bool) -> egui::Frame {
    egui::Frame::new()
        .fill(composer_fill_color(enabled, file_drop_hovered))
        .stroke(composer_border_stroke(focused, enabled, file_drop_hovered))
        .corner_radius(CornerRadius::same(COMPOSER_RADIUS))
        .inner_margin(COMPOSER_MARGIN)
}

/// Total margin sum `(horizontal, vertical)` (`inner_margin + stroke + outer_margin`)
/// of the composer container frame for layout calculation. Stroke thickness
/// depends only on `(enabled, file_drop_hovered)`, never on focus.
pub(super) fn composer_frame_total_margin_sum(enabled: bool, file_drop_hovered: bool) -> egui::Vec2 {
    composer_container_frame(false, enabled, file_drop_hovered)
        .total_margin()
        .sum()
}

/// Return the background fill color for the composer container.
pub(super) fn composer_fill_color(enabled: bool, file_drop_hovered: bool) -> Color32 {
    if file_drop_hovered && enabled {
        theme::blend(theme::BG(), theme::ACCENT(), 0.06)
    } else {
        theme::BG()
    }
}

/// User action clicked on the stashed stopped-prompt banner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StoppedDraftBannerAction {
    None,
    Swap,
    Dismiss,
}

/// Render the quiet one-line recovery banner shown when Stop restored a prompt
/// while the composer already held another draft (Case d), or after the person
/// swapped their own unsent draft into the stash.
pub(super) fn show_stopped_draft_banner(
    ui: &mut Ui,
    enabled: bool,
    is_swapped_draft: bool,
) -> StoppedDraftBannerAction {
    let mut action = StoppedDraftBannerAction::None;
    let label = if is_swapped_draft {
        "Draft kept aside"
    } else {
        "Stopped prompt kept aside"
    };
    let dismiss_tooltip = if is_swapped_draft {
        "Move draft to prompt history"
    } else {
        "Dismiss banner (prompt remains in history)"
    };
    egui::Frame::new()
        .fill(theme::BG_ELEVATED())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(RichText::new(label).size(12.0).color(theme::FG_SOFT()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let dismiss_btn =
                        egui::Button::new(RichText::new("Dismiss").size(11.5).color(theme::FG_DIM())).frame(false);
                    if ui
                        .add_enabled(enabled, dismiss_btn)
                        .on_hover_text(dismiss_tooltip)
                        .clicked()
                    {
                        action = StoppedDraftBannerAction::Dismiss;
                    }
                    let swap_btn =
                        egui::Button::new(RichText::new("Swap into draft").size(11.5).color(theme::ACCENT()))
                            .frame(false);
                    if ui.add_enabled(enabled, swap_btn).clicked() {
                        action = StoppedDraftBannerAction::Swap;
                    }
                });
            });
        });
    action
}

/// Convenience helper for converting a pixel size to `Vec2` in tests and layouts.
#[cfg(test)]
pub(super) const fn tile_size() -> egui::Vec2 {
    vec2(TILE_SIZE, TILE_SIZE)
}

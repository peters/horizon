//! Painting helpers for the conversation composer widget.
//!
//! Geometry, radii, spacing, and color recipes follow Horizon's theme tokens
//! (`crate::theme`) and design guidelines.

use egui::{
    Align, Color32, CornerRadius, FontId, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};
use horizon_conversation::{AgentState, ComposerAction, ComposerAttachment, Question};
use horizon_core::{AgentProcessLife, CardNoticeTone, ModelChipState};

use super::model_picker::{ModelChipPaintOptions, paint_model_chip, parse_fallback_chip};
use crate::theme;
use crate::typeface::{Weight, format as typeface_format};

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
}

impl Default for FieldText {
    fn default() -> Self {
        Self::DEFAULT
    }
}

pub(super) const TILE_SIZE: f32 = 56.0;
const TILE_RADIUS: u8 = 10;
pub(super) const TILE_GAP: f32 = 8.0;
pub(super) const CTRL_SIZE: f32 = 28.0;
const CTRL_RADIUS: u8 = 8;
const SEND_WIDTH: f32 = 34.0;
const SEND_RADIUS: u8 = 10;
const HINT_MIN_WIDTH: f32 = 560.0;

const QUESTION_RADIUS: u8 = 12;
const QUESTION_OPT_HEIGHT: f32 = 32.0;
const QUESTION_OPT_RADIUS: u8 = 8;

/// Render the question answer card above the composer when the agent is asking.
pub(super) fn show_question_card(
    ui: &mut Ui,
    question: &Question,
    enabled: bool,
    card_notice: Option<(&str, CardNoticeTone)>,
    actions: &mut Vec<ComposerAction>,
) {
    let frame = egui::Frame::new()
        .fill(theme::BG_ELEVATED())
        .stroke(Stroke::new(1.0, theme::BORDER_STRONG()))
        .corner_radius(CornerRadius::same(QUESTION_RADIUS))
        .inner_margin(Margin::same(12));

    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 8.0;

        if !question.tabs.is_empty() {
            show_question_tabs(ui, question, enabled, actions);
        }

        let title_job = egui::text::LayoutJob::single_section(
            question.title.clone(),
            typeface_format(&FontId::proportional(13.5), theme::FG(), Weight::Bold),
        );
        ui.label(title_job);

        if let Some(prompt) = &question.prompt
            && !prompt.is_empty()
        {
            ui.label(RichText::new(prompt).size(12.5).color(theme::FG_SOFT()));
        }

        for item in &question.review {
            ui.label(
                RichText::new(format!("{}: {}", item.question, item.answer))
                    .size(12.0)
                    .color(theme::FG_SOFT()),
            );
        }

        for (index, option) in question.options.iter().enumerate() {
            if show_question_option(
                ui,
                index,
                &option.label,
                option.description.as_deref(),
                option.selected,
                question.multi_select,
                enabled,
            ) {
                actions.push(ComposerAction::AnswerQuestion { option: index });
            }
        }

        if question.options.is_empty() {
            if show_question_action_button(ui, "Open terminal view", false, true) {
                actions.push(ComposerAction::SwitchToTerminal);
            }
        } else if question.multi_select {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if show_question_action_button(ui, "Submit", true, enabled) {
                    actions.push(ComposerAction::SubmitQuestion);
                }
                if show_question_action_button(ui, "Skip", false, enabled) {
                    actions.push(ComposerAction::SkipQuestion);
                }
            });
        }

        if let Some((notice_text, tone)) = card_notice {
            let notice_color = match tone {
                CardNoticeTone::Subtle => theme::FG_DIM(),
                CardNoticeTone::Body => theme::FG_SOFT(),
                CardNoticeTone::Warning => theme::PALETTE_YELLOW(),
            };
            ui.label(RichText::new(notice_text).size(11.5).color(notice_color));
        }
    });
}

fn show_question_tabs(ui: &mut Ui, question: &Question, enabled: bool, actions: &mut Vec<ComposerAction>) {
    let Some(active) = question.active_tab else {
        let tab_line = question
            .tabs
            .iter()
            .map(|tab| {
                if tab.answered {
                    format!("[x] {}", tab.title)
                } else {
                    format!("[ ] {}", tab.title)
                }
            })
            .collect::<Vec<_>>()
            .join("  ·  ");
        ui.label(RichText::new(tab_line).size(11.5).color(theme::FG_DIM()));
        return;
    };

    let can_switch = enabled && question.tabs.len() > 1;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        for (idx, tab) in question.tabs.iter().enumerate() {
            let label = if tab.answered {
                format!("[x] {}", tab.title)
            } else {
                format!("[ ] {}", tab.title)
            };
            let is_active = active == idx;
            let clickable = can_switch && !is_active;
            if show_question_tab_chip(ui, &label, is_active, clickable) {
                actions.push(ComposerAction::SwitchQuestionTab { tab: idx });
            }
        }
        if !question.review.is_empty() || active == question.tabs.len() {
            let is_active = active == question.tabs.len();
            let _ = show_question_tab_chip(ui, "Submit", is_active, false);
        }
    });
}

fn show_question_tab_chip(ui: &mut Ui, label: &str, active: bool, clickable: bool) -> bool {
    let (fg, weight) = if active {
        (theme::FG(), Weight::Semibold)
    } else if clickable {
        (theme::FG_SOFT(), Weight::Regular)
    } else {
        (theme::FG_DIM(), Weight::Regular)
    };
    let job = egui::text::LayoutJob::single_section(
        label.to_owned(),
        typeface_format(&FontId::proportional(11.5), fg, weight),
    );
    let galley = ui.painter().layout_job(job);
    let width = galley.size().x + 14.0;
    let height = 22.0;
    let sense = if clickable { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
    let response = if clickable {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    if ui.is_rect_visible(rect) {
        let (fill, border) = if active {
            (
                theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.18),
                theme::ACCENT(),
            )
        } else if clickable && response.hovered() {
            (
                theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.06),
                theme::BORDER_STRONG(),
            )
        } else {
            (theme::PANEL_BG_ALT(), theme::BORDER_SUBTLE())
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(6),
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        painter.galley(
            pos2(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            fg,
        );
    }
    clickable && response.clicked()
}

fn show_question_action_button(ui: &mut Ui, label: &str, primary: bool, enabled: bool) -> bool {
    let fg = if !enabled {
        theme::FG_DIM()
    } else if primary {
        theme::BG()
    } else {
        theme::FG()
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(12.5), fg);
    let width = galley.size().x + 24.0;
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, CTRL_SIZE), sense);
    if ui.is_rect_visible(rect) {
        let (fill, border) = if primary && enabled {
            let base = if response.hovered() {
                theme::blend(theme::ACCENT(), theme::FG(), 0.12)
            } else {
                theme::ACCENT()
            };
            (base, base)
        } else {
            let base = if enabled && response.hovered() {
                theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.06)
            } else {
                theme::PANEL_BG_ALT()
            };
            (base, theme::BORDER_STRONG())
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(10),
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        painter.galley(
            pos2(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            fg,
        );
    }
    enabled && response.clicked()
}

fn show_question_option(
    ui: &mut Ui,
    index: usize,
    label: &str,
    description: Option<&str>,
    selected: bool,
    multi_select: bool,
    enabled: bool,
) -> bool {
    let width = ui.available_width();
    let has_desc = description.is_some_and(|d| !d.is_empty());
    let row_height = if has_desc {
        QUESTION_OPT_HEIGHT + 16.0
    } else {
        QUESTION_OPT_HEIGHT
    };
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, row_height),
        if enabled { Sense::click() } else { Sense::hover() },
    );

    if ui.is_rect_visible(rect) {
        let fill = if selected {
            theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.14)
        } else if enabled && response.hovered() {
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.06)
        } else {
            theme::PANEL_BG_ALT()
        };
        let border = if selected {
            theme::ACCENT()
        } else {
            theme::BORDER_SUBTLE()
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(QUESTION_OPT_RADIUS),
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );

        let indicator_center = pos2(rect.left() + 16.5, rect.center().y);
        paint_option_indicator(painter, indicator_center, selected, multi_select);

        let text_color = if enabled { theme::FG() } else { theme::FG_DIM() };
        let galley = painter.layout_no_wrap(label.to_owned(), FontId::proportional(12.5), text_color);
        if let Some(desc) = description.filter(|d| !d.is_empty()) {
            let desc_galley = painter.layout_no_wrap(desc.to_owned(), FontId::proportional(11.0), theme::FG_SOFT());
            let total_h = galley.size().y + 1.0 + desc_galley.size().y;
            let top_y = rect.center().y - total_h * 0.5;
            painter.galley(pos2(rect.left() + 32.0, top_y), galley.clone(), text_color);
            painter.galley(
                pos2(rect.left() + 32.0, top_y + galley.size().y + 1.0),
                desc_galley,
                theme::FG_SOFT(),
            );
        } else {
            let text_pos = pos2(rect.left() + 32.0, rect.center().y - galley.size().y * 0.5);
            painter.galley(text_pos, galley, text_color);
        }

        if index < 9 {
            let key_text = (index + 1).to_string();
            let key_galley = painter.layout_no_wrap(key_text, FontId::monospace(10.0), theme::FG_SOFT());
            let chip_w = key_galley.size().x + 10.0;
            let chip_h = 18.0;
            let chip_rect = Rect::from_min_size(
                pos2(rect.right() - chip_w - 10.0, rect.center().y - chip_h * 0.5),
                vec2(chip_w, chip_h),
            );
            painter.rect(
                chip_rect,
                CornerRadius::same(4),
                theme::BG_ELEVATED(),
                Stroke::new(1.0, theme::BORDER_SUBTLE()),
                StrokeKind::Inside,
            );
            painter.galley(
                pos2(
                    chip_rect.center().x - key_galley.size().x * 0.5,
                    chip_rect.center().y - key_galley.size().y * 0.5,
                ),
                key_galley,
                theme::FG_SOFT(),
            );
        }
    }

    enabled && response.clicked()
}

fn paint_option_indicator(painter: &egui::Painter, center: Pos2, selected: bool, multi_select: bool) {
    if multi_select {
        let box_rect = Rect::from_center_size(center, vec2(13.0, 13.0));
        if selected {
            painter.rect_filled(box_rect, CornerRadius::same(3), theme::ACCENT());
            let check = Stroke::new(1.6, theme::BG());
            painter.line_segment(
                [
                    pos2(box_rect.left() + 3.0, box_rect.center().y + 0.5),
                    pos2(box_rect.center().x - 0.5, box_rect.bottom() - 3.0),
                ],
                check,
            );
            painter.line_segment(
                [
                    pos2(box_rect.center().x - 0.5, box_rect.bottom() - 3.0),
                    pos2(box_rect.right() - 2.5, box_rect.top() + 3.0),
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
        painter.circle_stroke(center, 4.5, Stroke::new(4.0, theme::ACCENT()));
    } else {
        painter.circle_stroke(center, 5.75, Stroke::new(1.5, theme::FG_DIM()));
    }
}

/// Render the staged attachment tiles tray in fixed-column rows matching
/// [`super::focus_height::attachment_tray_layout`].
pub(super) fn show_attachment_tiles(
    ui: &mut Ui,
    attachments: &[ComposerAttachment],
    columns: usize,
    enabled: bool,
    actions: &mut Vec<ComposerAction>,
) {
    if attachments.is_empty() {
        return;
    }

    let cols = columns.max(1);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(TILE_GAP, TILE_GAP);
        for (row_idx, row) in attachments.chunks(cols).enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(TILE_GAP, TILE_GAP);
                for (col_idx, item) in row.iter().enumerate() {
                    let index = row_idx * cols + col_idx;
                    if show_attachment_tile(ui, index, item, enabled) {
                        actions.push(ComposerAction::RemoveAttachment { index });
                    }
                }
            });
        }
    });
}

fn show_attachment_tile(ui: &mut Ui, index: usize, item: &ComposerAttachment, enabled: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(TILE_SIZE, TILE_SIZE), Sense::hover());
    let mut removed = false;

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if item.is_image {
            theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.18)
        } else {
            theme::PANEL_BG_ALT()
        };
        painter.rect(
            rect,
            CornerRadius::same(TILE_RADIUS),
            fill,
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );

        if item.is_image {
            paint_image_placeholder(painter, rect);
        } else {
            paint_file_tile_label(painter, rect, &item.name);
        }

        if let Some(percent) = item.upload_percent {
            let track = Rect::from_min_max(
                pos2(rect.left() + 5.0, rect.bottom() - 8.0),
                pos2(rect.right() - 5.0, rect.bottom() - 5.0),
            );
            painter.rect_filled(track, CornerRadius::same(2), Color32::from_black_alpha(90));
            let frac = f32::from(percent.min(100)) / 100.0;
            let fill_rect = Rect::from_min_size(track.min, vec2(track.width() * frac, track.height()));
            painter.rect_filled(fill_rect, CornerRadius::same(2), theme::ACCENT());
        } else if enabled {
            let rm_rect = Rect::from_min_size(pos2(rect.right() - 18.0, rect.top() + 3.0), vec2(15.0, 15.0));
            let rm_resp = ui.interact(rm_rect, ui.scope_id().with(("rm", index, &item.name)), Sense::click());
            let bg = if rm_resp.hovered() {
                Color32::from_black_alpha(190)
            } else {
                Color32::from_black_alpha(140)
            };
            painter.circle_filled(rm_rect.center(), 7.5, bg);
            paint_cross_icon(painter, rm_rect.center(), 3.2, Color32::WHITE);
            if rm_resp.clicked() {
                removed = true;
            }
            rm_resp.on_hover_text("Remove attachment");
        }
    }

    response.on_hover_text(&item.name);
    removed
}

fn paint_image_placeholder(painter: &egui::Painter, rect: Rect) {
    let center = rect.center();
    let stroke = Stroke::new(1.4, theme::FG_SOFT());
    let frame = Rect::from_center_size(center, vec2(22.0, 18.0));
    painter.rect_stroke(frame, CornerRadius::same(3), stroke, StrokeKind::Inside);
    painter.circle_filled(pos2(frame.left() + 6.5, frame.top() + 5.5), 2.0, theme::FG_SOFT());
    painter.line_segment(
        [
            pos2(frame.left() + 3.0, frame.bottom() - 3.0),
            pos2(frame.center().x - 1.0, frame.center().y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            pos2(frame.center().x - 1.0, frame.center().y),
            pos2(frame.right() - 3.0, frame.bottom() - 3.0),
        ],
        stroke,
    );
}

fn paint_file_tile_label(painter: &egui::Painter, rect: Rect, name: &str) {
    let ext = name
        .rsplit('.')
        .next()
        .filter(|e| *e != name && e.len() <= 4)
        .unwrap_or("FILE")
        .to_ascii_uppercase();
    let galley = painter.layout_no_wrap(ext, FontId::proportional(9.5), theme::FG_SOFT());
    painter.galley(
        pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        theme::FG_SOFT(),
    );
}

/// Inputs for painting the bottom control row.
pub(super) struct ActionRowProps<'a> {
    pub(super) agent_state: AgentState,
    pub(super) process_life: AgentProcessLife,
    pub(super) has_draft: bool,
    pub(super) can_submit: bool,
    pub(super) enabled: bool,
    pub(super) slash_enabled: bool,
    pub(super) model_label: Option<&'a str>,
    pub(super) model_chip: Option<&'a ModelChipState>,
    pub(super) model_supported: bool,
    pub(super) model_enabled: bool,
    pub(super) model_muted: bool,
    pub(super) hint: Option<&'a str>,
}

/// Outcome of painting the bottom control row.
pub(super) struct ActionRowResult {
    pub(super) attach_clicked: bool,
    pub(super) send_clicked: bool,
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
    let mut send_pressed = false;
    let mut stop_clicked = false;
    let mut stop_pressed = false;
    let mut model_clicked = false;
    let mut stop_visible = false;
    let mut primary_button_rect = None;
    let mut send_button_rect = None;
    let mut model_chip_rect = None;
    let mut slash_button_rect = None;
    let row_resp = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;

        let (attach_hit, _) = paint_icon_square_button(ui, "Attach file", props.enabled, |painter, rect, color| {
            paint_plus_icon(painter, rect.center(), 4.5, color);
        });
        if attach_hit {
            attach_clicked = true;
        }

        let (slash_hit, slash_rect) =
            paint_icon_square_button(ui, "Commands", props.slash_enabled, |painter, rect, color| {
                let galley = painter.layout_no_wrap("/".to_owned(), FontId::monospace(13.0), color);
                painter.galley(
                    pos2(
                        rect.center().x - galley.size().x * 0.5,
                        rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    color,
                );
            });
        slash_button_rect = Some(slash_rect);
        if slash_hit {
            *insert_slash = true;
        }

        if let Some((clicked, rect)) = show_action_row_model_chip(ui, props) {
            model_chip_rect = Some(rect);
            if clicked {
                model_clicked = true;
            }
        }

        paint_action_row_hint(ui, row_width, props);

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if props.agent_state == AgentState::Working {
                stop_visible = true;
                if props.has_draft {
                    let (clicked, pressed, rect) =
                        paint_send_button(ui, props.enabled, props.process_life, props.can_submit, true);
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
                let (clicked, pressed, rect) =
                    paint_send_button(ui, props.enabled, props.process_life, props.can_submit, false);
                primary_button_rect = Some(rect);
                send_button_rect = Some(rect);
                send_pressed = pressed;
                if clicked {
                    send_clicked = true;
                }
            }
        });
    });
    ActionRowResult {
        attach_clicked,
        send_clicked,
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
    }
}

fn paint_action_row_hint(ui: &mut Ui, row_width: f32, props: &ActionRowProps<'_>) {
    if row_width < HINT_MIN_WIDTH {
        return;
    }
    let Some(hint) = props.hint else {
        return;
    };
    let reserved_right = if props.agent_state == AgentState::Working && props.has_draft {
        SEND_WIDTH * 2.0 + 18.0
    } else {
        SEND_WIDTH + 12.0
    };
    let hint_galley = ui
        .painter()
        .layout_no_wrap(hint.to_owned(), FontId::proportional(11.5), theme::FG_DIM());
    if ui.available_width() - reserved_right < hint_galley.size().x + 8.0 {
        return;
    }
    ui.add_space(4.0);
    let (rect, _) = ui.allocate_exact_size(vec2(hint_galley.size().x, CTRL_SIZE), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().galley(
            pos2(rect.left(), rect.center().y - hint_galley.size().y * 0.5),
            hint_galley,
            theme::FG_DIM(),
        );
    }
}

fn show_action_row_model_chip(ui: &mut Ui, props: &ActionRowProps<'_>) -> Option<(bool, Rect)> {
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
            reserve_two_right_buttons: props.agent_state == AgentState::Working && props.has_draft,
        },
    ))
}

fn paint_icon_square_button(
    ui: &mut Ui,
    tooltip: &str,
    enabled: bool,
    draw_icon: impl FnOnce(&egui::Painter, Rect, Color32),
) -> (bool, Rect) {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(CTRL_SIZE, CTRL_SIZE), sense);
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
        draw_icon(painter, rect, color);
    }
    let clicked = enabled && response.clicked();
    response.on_hover_text(tooltip);
    (clicked, rect)
}

fn paint_send_button(
    ui: &mut Ui,
    enabled: bool,
    process_life: AgentProcessLife,
    can_submit: bool,
    agent_working: bool,
) -> (bool, bool, Rect) {
    let active = enabled && can_submit;
    let sense = if active { Sense::click() } else { Sense::hover() };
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
    let clicked = active && response.clicked();
    let pressed = active && (response.is_pointer_button_down_on() || clicked);
    let tooltip = if active {
        "Send"
    } else if !enabled {
        match process_life {
            AgentProcessLife::NotStarted => "Starting the agent",
            AgentProcessLife::Ended => "This agent ended",
            AgentProcessLife::Alive => "Send",
        }
    } else if agent_working {
        "Agent is working; press Stop or wait to send"
    } else {
        "Type a message or attach a file to send"
    };
    let response = if active {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    response.on_hover_text(tooltip);
    (clicked, pressed, rect)
}

fn paint_stop_button(ui: &mut Ui, enabled: bool) -> (bool, bool, Rect) {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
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
    let clicked = enabled && response.clicked();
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

fn paint_cross_icon(painter: &egui::Painter, center: Pos2, half: f32, color: Color32) {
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
    let frame = egui::Frame::new()
        .fill(theme::BG_ELEVATED())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 6));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new(label).size(12.0).color(theme::FG_SOFT()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let dismiss_resp = ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(RichText::new("Dismiss").size(11.5).color(theme::FG_DIM())).frame(false),
                    )
                    .on_hover_text(dismiss_tooltip);
                if dismiss_resp.clicked() {
                    action = StoppedDraftBannerAction::Dismiss;
                }
                if ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(RichText::new("Swap into draft").size(11.5).color(theme::ACCENT()))
                            .frame(false),
                    )
                    .clicked()
                {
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

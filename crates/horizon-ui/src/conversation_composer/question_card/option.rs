//! One answer option of the question card.
//!
//! The option has three columns: the selection mark, the text, and the key
//! badge. The label and the description wrap inside the text column, and the
//! option grows with them, so no text goes below the badge or out of the card.

use std::sync::Arc;

use egui::text::LayoutJob;
use egui::{Color32, CornerRadius, FontId, Galley, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use super::super::card_space::ChoiceRect;
use super::super::card_text::{card_scale, card_size};
use super::super::choice_confirm::answers_choice;
use super::super::paint::paint_option_indicator;
use crate::theme;
use crate::typeface::{Weight, format as typeface_format};

const OPTION_MIN_HEIGHT: f32 = 32.0;
const OPTION_RADIUS: u8 = 8;
const OPTION_PAD_Y: f32 = 8.0;
const MARK_CENTER_X: f32 = 16.5;
const TEXT_LEFT: f32 = 32.0;
const TEXT_MIN_WIDTH: f32 = 24.0;
const LABEL_DESCRIPTION_GAP: f32 = 1.0;
const BADGE_PAD_X: f32 = 10.0;
const BADGE_HEIGHT: f32 = 18.0;
const BADGE_RIGHT_MARGIN: f32 = 10.0;
/// The space between the text column and the key badge.
const BADGE_GAP: f32 = 8.0;
const BADGE_COUNT: usize = 9;

struct OptionLayout {
    label: Arc<Galley>,
    description: Option<Arc<Galley>>,
    badge: Option<Arc<Galley>>,
    height: f32,
}

impl OptionLayout {
    fn text_height(&self) -> f32 {
        self.label.size().y
            + self
                .description
                .as_ref()
                .map_or(0.0, |galley| LABEL_DESCRIPTION_GAP + galley.size().y)
    }

    fn first_line_height(&self) -> f32 {
        self.label.rows.first().map_or(self.label.size().y, |row| row.height())
    }
}

fn wrapped(ui: &Ui, text: &str, size: f32, color: Color32, max_width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(
        text.to_owned(),
        typeface_format(&FontId::proportional(size), color, Weight::Regular),
    );
    job.wrap.max_width = max_width;
    ui.painter().layout_job(job)
}

fn layout_option(
    ui: &Ui,
    index: usize,
    label: &str,
    description: Option<&str>,
    (text_color, soft_color): (Color32, Color32),
    width: f32,
) -> OptionLayout {
    let badge = (index < BADGE_COUNT).then(|| {
        ui.painter().layout_no_wrap(
            (index + 1).to_string(),
            FontId::monospace(card_size(ui, 10.0)),
            soft_color,
        )
    });
    // The badge column is reserved in each option, also in an option without
    // a badge, so that the text columns of all options have the same width.
    let badge_width = badge.as_ref().map_or_else(
        || {
            ui.painter()
                .layout_no_wrap("0".to_owned(), FontId::monospace(card_size(ui, 10.0)), soft_color)
                .size()
                .x
        },
        |galley| galley.size().x,
    ) + card_size(ui, BADGE_PAD_X);
    let text_width =
        (width - card_size(ui, TEXT_LEFT) - BADGE_GAP - badge_width - BADGE_RIGHT_MARGIN).max(TEXT_MIN_WIDTH);
    let label = wrapped(ui, label, card_size(ui, 12.5), text_color, text_width);
    let description = description
        .filter(|text| !text.is_empty())
        .map(|text| wrapped(ui, text, card_size(ui, 11.0), soft_color, text_width));
    let mut layout = OptionLayout {
        label,
        description,
        badge,
        height: 0.0,
    };
    layout.height = (layout.text_height() + 2.0 * OPTION_PAD_Y).max(card_size(ui, OPTION_MIN_HEIGHT));
    layout
}

/// The state of one question option.
#[derive(Clone, Copy)]
pub(super) struct OptionLook {
    pub(super) selected: bool,
    pub(super) multi_select: bool,
    pub(super) enabled: bool,
    /// The option waits for the second press of its key, or has the terminal
    /// cursor of a multi-select question.
    pub(super) marked: bool,
}

pub(super) fn show_question_option(
    ui: &mut Ui,
    index: usize,
    label: &str,
    description: Option<&str>,
    look: OptionLook,
) -> (bool, ChoiceRect) {
    let OptionLook {
        selected,
        multi_select,
        enabled,
        marked,
    } = look;
    let width = ui.available_width();
    let (text_color, soft_color, selected_color) = if enabled {
        (theme::FG(), theme::FG_SOFT(), theme::ACCENT())
    } else {
        (theme::FG_DIM(), theme::FG_DIM(), theme::FG_DIM())
    };
    let layout = layout_option(ui, index, label, description, (text_color, soft_color), width);
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, layout.height),
        if enabled { Sense::click() } else { Sense::hover() },
    );

    let scale = card_scale(ui);
    let text_left = rect.left() + scale * TEXT_LEFT;
    let text_top = rect.center().y - layout.text_height() * 0.5;
    let origin = pos2(text_left, text_top);
    let choice = ChoiceRect::measured(rect, origin, &layout.label);
    if ui.is_rect_visible(rect) {
        let base = if selected && enabled {
            theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.14)
        } else {
            theme::PANEL_BG_ALT()
        };
        // A marked option has the look of an option under the pointer. A
        // ticked option shows it too: the next key can remove its tick.
        let fill = if enabled && (response.hovered() || marked) {
            theme::blend(base, theme::FG(), 0.06)
        } else {
            base
        };
        let border = match (selected, enabled) {
            (true, true) => theme::ACCENT(),
            (true, false) => theme::BORDER_STRONG(),
            (false, _) => theme::BORDER_SUBTLE(),
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(OPTION_RADIUS),
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );

        // The mark and the badge stay level with the first label line.
        let first_line_center = text_top + layout.first_line_height() * 0.5;
        paint_option_indicator(
            painter,
            pos2(rect.left() + scale * MARK_CENTER_X, first_line_center),
            scale,
            selected,
            multi_select,
            selected_color,
        );

        let label_height = layout.label.size().y;
        painter.galley(origin, layout.label, text_color);
        if let Some(description) = layout.description {
            painter.galley(
                pos2(text_left, text_top + label_height + LABEL_DESCRIPTION_GAP),
                description,
                soft_color,
            );
        }

        if let Some(badge) = layout.badge {
            let badge_size = vec2(badge.size().x + scale * BADGE_PAD_X, scale * BADGE_HEIGHT);
            let badge_rect = Rect::from_center_size(
                pos2(
                    rect.right() - BADGE_RIGHT_MARGIN - badge_size.x * 0.5,
                    first_line_center,
                ),
                badge_size,
            );
            painter.rect(
                badge_rect,
                CornerRadius::same(4),
                theme::BG_ELEVATED(),
                Stroke::new(1.0, theme::BORDER_SUBTLE()),
                StrokeKind::Inside,
            );
            painter.galley(badge_rect.center() - badge.size() * 0.5, badge, soft_color);
        }
    }

    (enabled && answers_choice(&response), choice)
}

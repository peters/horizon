//! The button **Clear context** in the action row (CONV-335): its form for the width of the row, and its paint.

use egui::{FontId, Painter, Rect, Response, Role, Stroke, Ui, WidgetInfo, pos2, vec2};

use super::clear_context::CLEAR_CONTEXT;
use super::paint::{CTRL_SIZE, quiet_button};
use crate::theme;

const LABEL_SIZE: f32 = 12.0;
const LABEL_PADDING: f32 = 10.0;
/// The label shows only when Model keeps this width.
const MODEL_WIDTH_BESIDE_LABEL: f32 = 160.0;
const EFFECT_TOOLTIP: &str = "The agent forgets this conversation. You can still read it here.";

/// The button for one frame. No value: the agent has no clear command that Horizon knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ClearButton {
    pub(super) enabled: bool,
    /// Why the button is off.
    pub(super) reason: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ClearButtonForm {
    Label(f32),
    Icon,
    /// The row has room only for the other controls.
    Hidden,
}

/// The widths of the other controls in the row.
#[derive(Clone, Copy, Debug)]
pub(super) struct RowSpace {
    pub(super) row_width: f32,
    /// The number of attachments and the smallest form of Swap.
    pub(super) count_width: f32,
    /// Send, Stop or both.
    pub(super) primary_width: f32,
    /// The smallest width of Model.
    pub(super) model_width: f32,
    /// The number of gaps between all controls, this button included.
    pub(super) gaps: f32,
}

/// The gap between two controls, and its smallest size in a narrow row.
pub(super) const GAP: f32 = 6.0;
const LEAST_GAP: f32 = 2.0;

impl ClearButtonForm {
    /// The form comes from the widths only. The text of the hint has no effect, so the button does not change its
    /// form while the person types.
    pub(super) fn choose(label_width: f32, space: RowSpace) -> Self {
        // Attach and Commands are squares.
        let free = space.row_width - space.count_width - space.primary_width - 2.0 * CTRL_SIZE;
        if free - MODEL_WIDTH_BESIDE_LABEL - space.gaps * GAP >= label_width {
            Self::Label(label_width)
        } else if free - space.model_width - space.gaps * LEAST_GAP >= CTRL_SIZE {
            Self::Icon
        } else {
            Self::Hidden
        }
    }

    pub(super) const fn width(self) -> f32 {
        match self {
            Self::Label(width) => width,
            Self::Icon => CTRL_SIZE,
            Self::Hidden => 0.0,
        }
    }
}

pub(super) fn label_width(ui: &Ui) -> f32 {
    let galley = ui.painter().layout_no_wrap(
        CLEAR_CONTEXT.to_owned(),
        FontId::proportional(LABEL_SIZE),
        theme::FG_SOFT(),
    );
    (galley.size().x + 2.0 * LABEL_PADDING).ceil()
}

/// Paint the button. Returns the click and the rectangle.
pub(super) fn paint_clear_button(ui: &mut Ui, button: ClearButton, form: ClearButtonForm) -> Option<(bool, Rect)> {
    let is_icon = match form {
        ClearButtonForm::Hidden => return None,
        ClearButtonForm::Icon => true,
        ClearButtonForm::Label(_) => false,
    };
    let response: Response = quiet_button(ui, button.enabled, form.width(), |painter, rect, color| {
        if is_icon {
            paint_eraser(painter, rect, color);
        } else {
            let galley = painter.layout_no_wrap(CLEAR_CONTEXT.to_owned(), FontId::proportional(LABEL_SIZE), color);
            painter.galley(rect.center() - galley.size() * 0.5, galley, color);
        }
    });
    response.widget_info(|| WidgetInfo::labeled(Role::Button, button.enabled, CLEAR_CONTEXT));
    let rect = response.rect;
    let clicked = button.enabled && response.clicked();
    let tooltip = match button.reason {
        Some(reason) => reason,
        None if is_icon => CLEAR_CONTEXT,
        None => EFFECT_TOOLTIP,
    };
    response.on_hover_text(tooltip);
    Some((clicked, rect))
}

/// An eraser on a line.
fn paint_eraser(painter: &Painter, rect: Rect, color: egui::Color32) {
    let stroke = Stroke::new(1.4, color);
    let center = rect.center() + vec2(0.0, -1.0);
    let along = vec2(3.6, -3.6);
    let across = vec2(2.5, 2.5);
    let corners = [
        center + along - across,
        center + along + across,
        center - along + across,
        center - along - across,
    ];
    for index in 0..corners.len() {
        painter.line_segment([corners[index], corners[(index + 1) % corners.len()]], stroke);
    }
    let split = center - along * 0.15;
    painter.line_segment([split - across, split + across], stroke);
    let base = center.y + 7.0;
    painter.line_segment([pos2(center.x - 4.0, base), pos2(center.x + 6.0, base)], stroke);
}

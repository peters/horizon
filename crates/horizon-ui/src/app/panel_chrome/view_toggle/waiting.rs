//! "2 not sent yet" beside the tabs while the terminal covers the messages that wait for the agent (CONV-356).

use egui::{CursorIcon, FontId, Rect, Sense, Ui, pos2, vec2};
use horizon_core::PanelId;

use super::{FALLBACK_REASON_GAP, ViewToggleRects};
use crate::theme;

const FONT_SIZE: f32 = 12.5;

/// The messages of a panel that did not go to its agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::app) struct UnsentCount {
    pub(in crate::app) messages: usize,
    /// A Stop kept each of them, so none goes out by itself.
    pub(in crate::app) all_kept: bool,
}

/// Returns the right edge of the text, and whether the person clicked it.
pub(super) fn show(
    ui: &Ui,
    panel_id: PanelId,
    rects: ViewToggleRects,
    max_x: f32,
    unsent: UnsentCount,
    interactive: bool,
) -> (f32, bool) {
    let left = rects.right_edge() + FALLBACK_REASON_GAP * rects.boost;
    let count = unsent.messages;
    if count == 0 {
        return (rects.right_edge(), false);
    }
    let font = FontId::proportional(FONT_SIZE * rects.boost);
    let painter = ui.painter();
    let short = format!("{count} not sent");
    let long = if unsent.all_kept {
        short.clone()
    } else {
        format!("{short} yet")
    };
    let galley = [long.clone(), short, count.to_string()]
        .into_iter()
        .map(|text| painter.layout_no_wrap(text, font.clone(), theme::PALETTE_YELLOW()))
        .find(|galley| left + galley.size().x <= max_x);
    let Some(galley) = galley else {
        return (rects.right_edge(), false);
    };
    let word = rects.terminal_word;
    let text_min = pos2(left, word.center().y - galley.size().y * 0.5);
    let rect = Rect::from_min_size(pos2(left, word.top()), vec2(galley.size().x, word.height()));
    painter.galley(text_min, galley, theme::PALETTE_YELLOW());
    let sense = if interactive { Sense::click() } else { Sense::hover() };
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("panel_waiting_messages", panel_id.0)),
        sense,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, interactive, &long));
    let clicked = interactive && response.clicked();
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("Show the messages in Conversation");
    (rect.right(), clicked)
}

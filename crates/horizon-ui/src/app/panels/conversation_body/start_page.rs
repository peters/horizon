//! The text of the empty Conversation page, before the first message of an agent.

use egui::{FontId, Rect, Ui, Vec2, pos2};
use horizon_conversation::ConversationDocument;
use horizon_core::{Panel, PanelAgentState, agent_definition};

use super::ViewColumns;
use crate::theme;

const TITLE: &str = "No messages";
const TITLE_SIZE: f32 = 15.0;
const HINT_SIZE: f32 = 12.5;
const LINE_GAP: f32 = 6.0;
const MARGIN: f32 = 8.0;

/// Paint the page in the area of the list. A document with a conversation form paints nothing here.
pub(super) fn show(
    ui: &Ui,
    area: Rect,
    columns: &ViewColumns,
    panel: &Panel,
    document: &ConversationDocument,
    agent_state: PanelAgentState,
) {
    if document.has_conversation_form || !document.blocks.is_empty() {
        return;
    }
    let zoom = columns.layout.zoom;
    let room = area.shrink(MARGIN * zoom);
    if !room.is_positive() {
        return;
    }
    let painter = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
    let line = |text: String, size: f32, color| painter.layout_no_wrap(text, FontId::proportional(size * zoom), color);
    let title = line(TITLE.to_owned(), TITLE_SIZE, theme::FG_SOFT());
    if !fits(room, title.size()) {
        return;
    }
    let hint = agent_definition(panel.kind)
        .filter(|_| agent_state == PanelAgentState::WaitingForInput)
        .map(|agent| {
            line(
                format!("Send a message to {}.", agent.display_name),
                HINT_SIZE,
                theme::FG_DIM(),
            )
        })
        .filter(|hint| {
            let height = title.size().y + LINE_GAP * zoom + hint.size().y;
            fits(room, Vec2::new(hint.size().x, height))
        });
    let below = hint.as_ref().map_or(0.0, |hint| LINE_GAP * zoom + hint.size().y);
    let top = room.center().y - f32::midpoint(title.size().y, below);
    let left = |width: f32| room.center().x - width * 0.5;
    let hint_top = top + title.size().y + LINE_GAP * zoom;
    painter.galley(pos2(left(title.size().x), top), title, theme::FG_SOFT());
    if let Some(hint) = hint {
        painter.galley(pos2(left(hint.size().x), hint_top), hint, theme::FG_DIM());
    }
}

fn fits(room: Rect, size: Vec2) -> bool {
    size.x <= room.width() && size.y <= room.height()
}

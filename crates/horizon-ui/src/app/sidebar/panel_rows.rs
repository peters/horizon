//! The panel rows under a workspace: a tree guide from the workspace tile, the
//! kind label, the panel's title, its attention state word, and a status dot or
//! the close button while the row is hovered or focused.

use egui::{Rect, Stroke, Vec2, pos2};
use horizon_core::Attention;
use horizon_core::agent_work::AgentBrief;

use crate::app::panels::panel_kind_icon;
use crate::theme;

use super::rows::{self, TILE_INSET, TILE_SIDE};
use super::state_marks;
use super::text;
use super::{SidebarPanelEntry, WorkspaceSidebarEntry};

pub(super) const PANEL_ROW_HEIGHT: f32 = 30.0;
const CLOSE_SIDE: f32 = 20.0;
const STATE_WIDTH: f32 = 120.0;
const STATE_GAP: f32 = 6.0;
const STATE_SIZE: f32 = 9.5;
const STATE_SHARE: f32 = 0.5;

/// The close button of a panel row, at the right of its card.
pub(super) fn close_rect(row: Rect) -> Rect {
    let card = rows::card(row);
    Rect::from_center_size(pos2(card.max.x - 13.0, row.center().y), Vec2::splat(CLOSE_SIDE))
}

/// The pointer and list state of a panel row.
#[derive(Clone, Copy)]
pub(super) struct PanelRowState {
    pub hovered: bool,
    /// `Some(hovered)` while the close button shows.
    pub close: Option<bool>,
    /// The last row ends the tree guide.
    pub last: bool,
}

fn title_and_state(right: f32, title_left: f32, state_width: f32) -> Option<(f32, f32, f32)> {
    if state_width <= 0.0 {
        return None;
    }
    let room = (right - title_left).max(0.0);
    let width = state_width.min(room * STATE_SHARE);
    let state_left = right - width;
    Some(((state_left - STATE_GAP).max(title_left), state_left, width))
}

/// Secondary text shown on the sidebar panel row: `"Needs you"` while waiting,
/// `now` while working (or in the background), `result` when done, otherwise
/// the generic attention state word. Idle panels show no state text.
pub(super) fn secondary_text(panel: &SidebarPanelEntry) -> Option<&str> {
    match panel.attention {
        Attention::Idle => None,
        Attention::NeedsYou => panel.attention.word(),
        Attention::Done => panel
            .brief
            .as_ref()
            .map(|brief| brief.result.as_str())
            .filter(|text| !text.is_empty())
            .or_else(|| panel.attention.word()),
        Attention::Working | Attention::Background => panel
            .brief
            .as_ref()
            .map(|brief| brief.now.as_str())
            .filter(|text| !text.is_empty())
            .or_else(|| panel.attention.word()),
    }
}

fn secondary_text_color(panel: &SidebarPanelEntry, state_style: state_marks::StateStyle) -> egui::Color32 {
    if matches!(panel.attention, Attention::Working | Attention::Background)
        && panel.brief.as_ref().is_some_and(|brief| !brief.now.is_empty())
    {
        text::secondary()
    } else {
        state_style.word_color
    }
}

/// Plain-text `Goal` / `Now` / `Result` lines for hover tooltips.
pub(in crate::app) fn format_brief_tooltip(brief: &AgentBrief) -> Option<String> {
    let mut lines = Vec::new();
    if !brief.goal.is_empty() {
        lines.push(format!("Goal: {}", brief.goal));
    }
    if !brief.now.is_empty() {
        lines.push(format!("Now: {}", brief.now));
    }
    if !brief.result.is_empty() {
        lines.push(format!("Result: {}", brief.result));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Hover tooltip for a sidebar panel row combining the full title (when cut or
/// replaced), the attention sentence, and any `Goal` / `Now` / `Result` lines.
pub(super) fn panel_row_tooltip(panel: &SidebarPanelEntry, show_full_title: bool) -> Option<String> {
    let mut parts = Vec::new();
    if show_full_title && !panel.title.is_empty() {
        parts.push(panel.title.clone());
    }
    if panel.attention.word().is_some() {
        parts.push(panel.attention.sentence().to_owned());
    }
    if let Some(brief) = panel.brief.as_ref().and_then(format_brief_tooltip) {
        parts.push(brief);
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// Paints a panel row. Returns whether the title was cut to fit.
pub(super) fn paint_panel_row(
    ui: &egui::Ui,
    row: Rect,
    workspace: &WorkspaceSidebarEntry,
    panel: &SidebarPanelEntry,
    label: &str,
    state: PanelRowState,
) -> bool {
    let PanelRowState { hovered, close, last } = state;
    let painter = ui.painter();
    let card = rows::card(row);
    let center_y = row.center().y;

    let guide_x = card.min.x + TILE_INSET + TILE_SIDE / 2.0;
    let guide = Stroke::new(1.0_f32, theme::alpha(theme::BORDER_STRONG(), 200));
    let bottom = if last { center_y } else { row.max.y };
    painter.line_segment([pos2(guide_x, row.min.y), pos2(guide_x, bottom)], guide);
    painter.line_segment([pos2(guide_x, center_y), pos2(guide_x + 9.0, center_y)], guide);
    let left = guide_x + 13.0;

    let highlight = Rect::from_min_max(pos2(left - 6.0, row.min.y + 1.0), pos2(card.max.x, row.max.y - 1.0));
    if panel.is_focused {
        painter.rect_filled(highlight, 8, theme::blend(theme::PANEL_BG_ALT(), workspace.color, 0.20));
    } else if panel.attention == Attention::NeedsYou {
        painter.rect_filled(highlight, 8, state_marks::needs_you_card_fill(hovered));
    } else if hovered {
        painter.rect_filled(highlight, 8, theme::alpha(theme::PANEL_BG_ALT(), 170));
    }

    let (icon, icon_color) = panel_kind_icon(panel.kind, workspace.color, true);
    let icon = text::mono(ui, icon, 9.5, icon_color);
    let title_left = left + icon.size().x.max(18.0) + 6.0;
    painter.galley(pos2(left, center_y - icon.size().y / 2.0), icon, icon_color);

    let color = if panel.is_focused {
        theme::FG()
    } else {
        theme::FG_SOFT()
    };
    let state_style = state_marks::style(panel.attention);
    let word = secondary_text(panel);
    let word_color = secondary_text_color(panel, state_style);
    let state_width = word.map_or(0.0, |text_word| {
        text::line(ui, text_word, STATE_SIZE, text::REGULAR, word_color, STATE_WIDTH)
            .size()
            .x
    });
    let right_limit = card.max.x - 26.0;
    let state_room = title_and_state(right_limit, title_left, state_width);
    let title_right = state_room.map_or(right_limit, |room| room.0);
    let title = text::line(ui, label, 12.5, text::MEDIUM, color, title_right - title_left);
    let title_elided = title.elided;
    painter.galley(pos2(title_left, center_y - title.size().y / 2.0), title, color);

    if let (Some(text_word), Some((_, state_left, room))) = (word, state_room) {
        let galley = text::line(ui, text_word, STATE_SIZE, text::REGULAR, word_color, room);
        painter.galley(pos2(state_left, center_y - galley.size().y / 2.0), galley, word_color);
    }

    let close_button = close_rect(row);
    if let Some(close_hovered) = close {
        paint_close(ui, close_button, close_hovered);
    } else if panel.attention != Attention::Idle || panel.kind.is_agent() {
        state_marks::paint_mark(ui, close_button.center(), state_marks::PANEL_MARK_BOX, panel.attention);
    }
    title_elided
}

pub(super) fn paint_close(ui: &egui::Ui, rect: Rect, highlighted: bool) {
    let color = if highlighted { theme::FG() } else { theme::FG_DIM() };
    if highlighted {
        ui.painter().circle_filled(
            rect.center(),
            CLOSE_SIDE / 2.0 - 1.0,
            theme::alpha(theme::BORDER_STRONG(), 160),
        );
    }
    let cross = text::line(ui, "×", 15.0, text::REGULAR, color, CLOSE_SIDE);
    ui.painter().galley(rect.center() - cross.size() / 2.0, cross, color);
}

#[cfg(test)]
mod tests {
    use horizon_core::agent_work::AgentBrief;
    use horizon_core::{Attention, PanelId, PanelKind};

    use super::{panel_row_tooltip, secondary_text};
    use crate::app::sidebar::SidebarPanelEntry;

    fn entry(attention: Attention, brief: Option<AgentBrief>) -> SidebarPanelEntry {
        SidebarPanelEntry {
            id: PanelId(1),
            title: "Claude".into(),
            label: "Claude".into(),
            kind: PanelKind::Claude,
            is_focused: false,
            attention,
            brief,
        }
    }

    #[test]
    fn secondary_text_picks_needs_you_now_result_or_none() {
        let waiting = entry(
            Attention::NeedsYou,
            Some(AgentBrief {
                goal: "Fix sync reconnect".into(),
                now: "Bash horizon home migrate".into(),
                result: String::new(),
            }),
        );
        assert_eq!(secondary_text(&waiting), Some("Needs you"));

        let working = entry(
            Attention::Working,
            Some(AgentBrief {
                goal: "Add brief".into(),
                now: "Edit catalog.rs".into(),
                result: String::new(),
            }),
        );
        assert_eq!(secondary_text(&working), Some("Edit catalog.rs"));

        let background = entry(
            Attention::Background,
            Some(AgentBrief {
                goal: "Add brief".into(),
                now: "Tests 212/340".into(),
                result: String::new(),
            }),
        );
        assert_eq!(secondary_text(&background), Some("Tests 212/340"));

        let done = entry(
            Attention::Done,
            Some(AgentBrief {
                goal: "Add brief".into(),
                now: "Edit catalog.rs".into(),
                result: "All checks passed.".into(),
            }),
        );
        assert_eq!(secondary_text(&done), Some("All checks passed."));

        let done_without_result = entry(
            Attention::Done,
            Some(AgentBrief {
                goal: "Add brief".into(),
                now: "Edit catalog.rs".into(),
                result: String::new(),
            }),
        );
        assert_eq!(secondary_text(&done_without_result), Attention::Done.word());

        let idle_with_brief = entry(
            Attention::Idle,
            Some(AgentBrief {
                goal: "Add brief".into(),
                now: "Edit catalog.rs".into(),
                result: "PR ready".into(),
            }),
        );
        assert_eq!(secondary_text(&idle_with_brief), None);

        let fallback = entry(Attention::Working, None);
        assert_eq!(secondary_text(&fallback), Attention::Working.word());
    }

    #[test]
    fn tooltip_includes_goal_now_and_result_lines() {
        let row = entry(
            Attention::Working,
            Some(AgentBrief {
                goal: "Add brief".into(),
                now: "Edit catalog.rs".into(),
                result: String::new(),
            }),
        );
        let tip = panel_row_tooltip(&row, false).expect("tooltip");
        assert!(tip.contains("Goal: Add brief"));
        assert!(tip.contains("Now: Edit catalog.rs"));
        assert!(!tip.contains("Result:"));
    }
}

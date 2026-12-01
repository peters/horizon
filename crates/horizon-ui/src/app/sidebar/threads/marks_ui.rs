//! Group header dots, collapsible `RESOLVED` header chevron, hover-only quick
//! actions, and right-click context menu for pinning and resolving threads.

use egui::{
    Button, Color32, CursorIcon, Order, Painter, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, Vec2,
    WidgetInfo, pos2,
};
use horizon_core::thread_list::{ThreadMark, ThreadRow};
use horizon_core::{Attention, ThreadGroupKind};

use crate::theme;

use super::super::caption::Counts;
use super::super::text;
use super::{
    GROUP_COUNT_GAP, GROUP_DOT_GAP, GROUP_DOT_SIDE, GROUP_FONT, GROUP_HEADER_HEIGHT, GROUP_LEFT_INSET,
    GROUP_LETTER_SPACING, RIGHT_INSET,
};

const CHEVRON_SIDE: f32 = 18.0;
const CHEVRON_HALF: f32 = 2.5;
const ACTION_SIDE: f32 = 17.0;
const ACTION_GAP: f32 = 2.0;
pub(super) const HOVER_ACTIONS_RESERVE: f32 = ACTION_SIDE * 2.0 + ACTION_GAP + 4.0;

#[derive(Clone, Debug)]
pub(super) struct ThreadMarkAction {
    pub row: ThreadRow,
    pub next_mark: Option<ThreadMark>,
}

/// Renders one group header row; returns `true` when `RESOLVED` was clicked to
/// toggle `resolved_expanded`.
pub(super) fn render_group_header(
    ui: &mut egui::Ui,
    kind: ThreadGroupKind,
    count: usize,
    resolved_expanded: bool,
    counts: &mut Counts,
) -> bool {
    let row = ui
        .allocate_space(Vec2::new(ui.available_width(), GROUP_HEADER_HEIGHT))
        .1;
    let collapsible = kind == ThreadGroupKind::Resolved;
    let response = collapsible.then(|| {
        let resp = ui.interact(
            row,
            ui.make_persistent_id("sidebar_threads_resolved_header"),
            Sense::click(),
        );
        let words = if resolved_expanded {
            "Hide resolved threads"
        } else {
            "Show resolved threads"
        };
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, words));
        resp
    });

    if ui.is_rect_visible(row) {
        let hovered = response.as_ref().is_some_and(Response::hovered);
        let focused = response.as_ref().is_some_and(Response::has_focus);
        let label_color = if hovered || focused {
            theme::FG_SOFT()
        } else {
            theme::FG_DIM()
        };
        let painter = ui.painter();
        if focused {
            painter.rect_stroke(
                row.shrink2(Vec2::new(8.0, 0.0)),
                5,
                Stroke::new(1.0_f32, theme::ACCENT()),
                StrokeKind::Inside,
            );
        }
        let dot_center = pos2(row.min.x + GROUP_LEFT_INSET + GROUP_DOT_SIDE * 0.5, row.center().y);
        paint_group_dot(painter, dot_center, kind);

        let right_pad = if collapsible { CHEVRON_SIDE + 24.0 } else { 24.0 };
        let name_left = row.min.x + GROUP_LEFT_INSET + GROUP_DOT_SIDE + GROUP_DOT_GAP;
        let max_name_width = (row.max.x - RIGHT_INSET - name_left - right_pad).max(1.0);
        let name_galley = text::spaced(
            ui,
            kind.caption(),
            GROUP_FONT,
            text::SEMIBOLD,
            label_color,
            GROUP_LETTER_SPACING,
            max_name_width,
        );
        let name_pos = pos2(name_left, row.center().y - name_galley.size().y * 0.5);
        let name_right = name_pos.x + name_galley.size().x;
        painter.galley(name_pos, name_galley, label_color);

        let count_str = counts.text(kind.caption(), count);
        let count_galley = text::mono(ui, count_str, GROUP_FONT, label_color);
        painter.galley(
            pos2(
                name_right + GROUP_COUNT_GAP,
                row.center().y - count_galley.size().y * 0.5,
            ),
            count_galley,
            label_color,
        );

        if collapsible {
            let chevron_color = if hovered || focused {
                theme::FG()
            } else {
                theme::FG_DIM()
            };
            let chevron_center = pos2(row.max.x - 14.0 - CHEVRON_SIDE * 0.5, row.center().y);
            paint_chevron(painter, chevron_center, resolved_expanded, chevron_color);
            if hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
        }
    }

    response.is_some_and(|resp| clicked_here(ui, &resp, row))
}

fn clicked_here(ui: &egui::Ui, response: &Response, rect: Rect) -> bool {
    if response.clicked() {
        return true;
    }
    if !ui.rect_contains_pointer(rect) {
        return false;
    }
    ui.input(|input| {
        let mut pressed = false;
        let mut released = false;
        for event in &input.events {
            if let egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: down,
                ..
            } = event
                && rect.contains(*pos)
            {
                if *down {
                    pressed = true;
                } else {
                    released = true;
                }
            }
        }
        pressed && released
    })
}

fn paint_group_dot(painter: &Painter, center: Pos2, kind: ThreadGroupKind) {
    let radius = GROUP_DOT_SIDE * 0.5;
    let _ = match kind {
        ThreadGroupKind::Pinned => painter.circle_filled(center, radius, theme::FG_SOFT()),
        ThreadGroupKind::NeedsYou => painter.circle_filled(center, radius, theme::PALETTE_YELLOW()),
        ThreadGroupKind::ReadyForReview => painter.circle_filled(center, radius, theme::ACCENT()),
        ThreadGroupKind::Working => painter.circle_filled(center, radius, theme::PALETTE_GREEN()),
        ThreadGroupKind::Idle => painter.circle_stroke(center, radius - 0.6, Stroke::new(1.2_f32, theme::FG_SOFT())),
        ThreadGroupKind::NotOpen => {
            painter.circle_stroke(center, radius - 0.6, Stroke::new(1.2_f32, theme::BORDER_STRONG()))
        }
        ThreadGroupKind::Resolved => painter.circle_stroke(center, radius - 0.6, Stroke::new(1.2_f32, theme::FG_DIM())),
    };
}

fn paint_chevron(painter: &Painter, center: Pos2, open: bool, color: Color32) {
    let stroke = Stroke::new(1.5_f32, color);
    if open {
        painter.line_segment(
            [
                pos2(center.x - CHEVRON_HALF, center.y - 1.2),
                pos2(center.x, center.y + 1.8),
            ],
            stroke,
        );
        painter.line_segment(
            [
                pos2(center.x, center.y + 1.8),
                pos2(center.x + CHEVRON_HALF, center.y - 1.2),
            ],
            stroke,
        );
    } else {
        painter.line_segment(
            [
                pos2(center.x - 1.5, center.y - CHEVRON_HALF),
                pos2(center.x + 1.5, center.y),
            ],
            stroke,
        );
        painter.line_segment(
            [
                pos2(center.x + 1.5, center.y),
                pos2(center.x - 1.5, center.y + CHEVRON_HALF),
            ],
            stroke,
        );
    }
}

/// Paints a small corner attention dot on a `Pinned` or `Resolved` open tile so
/// its underlying turn state remains visible outside its state group.
pub(super) fn paint_marked_tile_attention(painter: &Painter, tile: Rect, row: &ThreadRow) {
    if row.mark.is_none() {
        return;
    }
    let Some(panel) = row.open_panel() else {
        return;
    };
    let dot_color = match panel.attention {
        Attention::NeedsYou => Some(theme::PALETTE_YELLOW()),
        Attention::Done => Some(theme::ACCENT()),
        Attention::Working | Attention::Background => Some(theme::PALETTE_GREEN()),
        Attention::Idle => None,
    };
    if let Some(color) = dot_color {
        let center = pos2(tile.max.x - 2.0, tile.min.y + 2.0);
        painter.circle_filled(center, 4.4, theme::BG_ELEVATED());
        painter.circle_filled(center, 3.0, color);
    }
}

/// Renders hover-only Pin and Resolve icon buttons at the top-right of `card`
/// ONLY when the pointer is inside `card`. Non-hovered rows perform zero work.
pub(super) fn render_hover_mark_buttons(
    ui: &mut egui::Ui,
    card: Rect,
    row: &ThreadRow,
    group_idx: usize,
    row_idx: usize,
) -> (Option<ThreadMarkAction>, bool) {
    let top_y = card.min.y + 5.0;
    let resolve_rect = Rect::from_min_size(
        pos2(card.max.x - RIGHT_INSET - ACTION_SIDE, top_y),
        Vec2::splat(ACTION_SIDE),
    );
    let pin_rect = Rect::from_min_size(
        pos2(resolve_rect.min.x - ACTION_GAP - ACTION_SIDE, top_y),
        Vec2::splat(ACTION_SIDE),
    );

    let is_pinned = row.mark == Some(ThreadMark::Pinned);
    let is_resolved = row.mark == Some(ThreadMark::Resolved);
    let pin_label = if is_pinned { "Unpin thread" } else { "Pin thread" };
    let resolve_label = if is_resolved {
        "Reopen thread"
    } else {
        "Mark as resolved"
    };

    let pin_resp = ui.interact(
        pin_rect,
        ui.make_persistent_id(("sidebar_thread_pin", group_idx, row_idx)),
        Sense::click(),
    );
    pin_resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, pin_label));

    let resolve_resp = ui.interact(
        resolve_rect,
        ui.make_persistent_id(("sidebar_thread_resolve", group_idx, row_idx)),
        Sense::click(),
    );
    resolve_resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, resolve_label));

    paint_action_icon(ui.painter(), pin_rect, is_pinned, pin_resp.hovered(), true);
    paint_action_icon(ui.painter(), resolve_rect, is_resolved, resolve_resp.hovered(), false);

    if pin_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        pin_resp.clone().on_hover_text(pin_label);
    } else if resolve_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        resolve_resp.clone().on_hover_text(resolve_label);
    }

    let action = if clicked_here(ui, &pin_resp, pin_rect) {
        Some(ThreadMarkAction {
            row: row.clone(),
            next_mark: (!is_pinned).then_some(ThreadMark::Pinned),
        })
    } else if clicked_here(ui, &resolve_resp, resolve_rect) {
        Some(ThreadMarkAction {
            row: row.clone(),
            next_mark: (!is_resolved).then_some(ThreadMark::Resolved),
        })
    } else {
        None
    };
    let over_controls = action.is_some()
        || pin_resp.hovered()
        || pin_resp.is_pointer_button_down_on()
        || resolve_resp.hovered()
        || resolve_resp.is_pointer_button_down_on();
    (action, over_controls)
}

fn paint_action_icon(painter: &Painter, rect: Rect, active: bool, hovered: bool, is_pin: bool) {
    if hovered {
        painter.rect_filled(rect, 5, theme::alpha(theme::BORDER_STRONG(), 150));
    }
    let color = if active {
        theme::ACCENT()
    } else if hovered {
        theme::FG()
    } else {
        theme::FG_DIM()
    };
    let c = rect.center();
    let stroke = Stroke::new(1.35_f32, color);
    if is_pin {
        let w = 3.2_f32;
        let top = c.y - 4.4;
        let bot = c.y + 4.4;
        painter.line_segment([pos2(c.x - w, top), pos2(c.x + w, top)], stroke);
        painter.line_segment([pos2(c.x - w, top), pos2(c.x - w, bot)], stroke);
        painter.line_segment([pos2(c.x + w, top), pos2(c.x + w, bot)], stroke);
        painter.line_segment([pos2(c.x - w, bot), pos2(c.x, c.y + 1.6)], stroke);
        painter.line_segment([pos2(c.x + w, bot), pos2(c.x, c.y + 1.6)], stroke);
    } else {
        painter.line_segment([pos2(c.x - 4.0, c.y + 0.3), pos2(c.x - 1.1, c.y + 3.2)], stroke);
        painter.line_segment([pos2(c.x - 1.1, c.y + 3.2), pos2(c.x + 4.3, c.y - 2.8)], stroke);
    }
}

/// Attaches a right-click context menu for pinning/unpinning and resolving/reopening `row`.
pub(super) fn show_thread_context_menu(response: &Response, row: &ThreadRow) -> Option<ThreadMarkAction> {
    let popup = egui::Popup::context_menu(response)
        .kind(egui::PopupKind::Tooltip)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let popup_layer = egui::LayerId::new(Order::Tooltip, popup.get_id());
    let mut chosen = None;
    let shown = popup.show(|ui| {
        ui.set_min_width(152.0);
        let is_pinned = row.mark == Some(ThreadMark::Pinned);
        let is_resolved = row.mark == Some(ThreadMark::Resolved);
        let pin_text = if is_pinned { "Unpin thread" } else { "Pin thread" };
        let resolve_text = if is_resolved {
            "Reopen thread"
        } else {
            "Mark as resolved"
        };
        if ui
            .add(Button::new(RichText::new(pin_text).size(12.0).color(theme::FG_SOFT())).frame(false))
            .clicked()
        {
            chosen = Some(ThreadMarkAction {
                row: row.clone(),
                next_mark: (!is_pinned).then_some(ThreadMark::Pinned),
            });
            ui.close();
        }
        if ui
            .add(Button::new(RichText::new(resolve_text).size(12.0).color(theme::FG_SOFT())).frame(false))
            .clicked()
        {
            chosen = Some(ThreadMarkAction {
                row: row.clone(),
                next_mark: (!is_resolved).then_some(ThreadMark::Resolved),
            });
            ui.close();
        }
    });
    if shown.is_some() {
        response
            .ctx
            .memory_mut(|memory| memory.areas_mut().set_sublayer(response.layer_id, popup_layer));
    }
    chosen
}

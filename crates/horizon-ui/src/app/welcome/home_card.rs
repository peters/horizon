//! Full-width start card below the four welcome tiles for turning this computer
//! into a Device Sync home (or opening its live home status).

use std::sync::Arc;

use egui::{
    Color32, CornerRadius, CursorIcon, FontId, Galley, Painter, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo,
};

use crate::theme;
use crate::typeface::Weight;

use super::{
    ACTION_FONT, ACTION_LINE_HEIGHT, CHEVRON, CHEVRON_GAP, FOCUS_RING, SENTENCE_FONT, TILE_OUTLINE, TITLE_FONT,
    action_colour, heading_job, tile_title_job,
};

/// Title of the start card.
pub(in crate::app) const HOME_CARD_TITLE: &str = "Use this computer as a home";
/// Hint under the title of the start card.
pub(in crate::app) const HOME_CARD_HINT: &str = "Access your local workspaces from your phone or another computer.";
/// Trailing action label when local home mode is not active.
pub(in crate::app) const HOME_CARD_ACTION_START: &str = "Start home";
/// Trailing action label when local home mode is already active.
pub(in crate::app) const HOME_CARD_ACTION_OPEN: &str = "Open home status";
/// Corner radius of the home start card, distinct from tiles (16) and rows (10).
pub(super) const HOME_CARD_RADIUS: u8 = 12;

const CARD_PAD_X: f32 = 18.0;
const CARD_PAD_Y: f32 = 14.0;
const BADGE_SIZE: f32 = 38.0;
/// Distinct from tile drawing bands (10) so drawing geometry tests stay exact.
const BADGE_RADIUS: u8 = 9;
const BADGE_GAP: f32 = 14.0;
const TEXT_GAP: f32 = 4.0;
const ACTION_GAP: f32 = 16.0;
const STACKED_ACTION_GAP: f32 = 10.0;
const STACKED_MIN_TEXT_WIDTH: f32 = 220.0;

struct HomeCardLayout {
    title: Arc<Galley>,
    hint: Arc<Galley>,
    action: Arc<Galley>,
    stacked: bool,
    height: f32,
}

/// Trailing action text for the current local home state.
#[must_use]
pub(super) const fn action_label(home_active: bool) -> &'static str {
    if home_active {
        HOME_CARD_ACTION_OPEN
    } else {
        HOME_CARD_ACTION_START
    }
}

/// Accessible label heard by screen readers for the home start card.
#[must_use]
pub(super) fn spoken(home_active: bool) -> String {
    format!("{HOME_CARD_TITLE}. {HOME_CARD_HINT} {}.", action_label(home_active))
}

/// Measures the wrapped height of the home start card at `width`.
#[must_use]
pub(super) fn measure_height(painter: &Painter, width: f32, home_active: bool) -> f32 {
    layout_card(painter, width, home_active).height
}

fn layout_card(painter: &Painter, width: f32, home_active: bool) -> HomeCardLayout {
    let colour = action_colour();
    let action = painter.layout_job(heading_job(
        action_label(home_active),
        ACTION_FONT,
        colour,
        Weight::Semibold,
    ));
    let action_total_w = action.size().x + CHEVRON_GAP + CHEVRON;
    let inner_w = (width - 2.0 * CARD_PAD_X).max(1.0);
    let side_text_w = inner_w - BADGE_SIZE - BADGE_GAP - ACTION_GAP - action_total_w;
    let stacked = side_text_w < STACKED_MIN_TEXT_WIDTH;
    let text_w = if stacked {
        (inner_w - BADGE_SIZE - BADGE_GAP).max(1.0)
    } else {
        side_text_w
    };

    let title = painter.layout_job(tile_title_job(
        HOME_CARD_TITLE,
        &FontId::proportional(TITLE_FONT),
        theme::FG(),
        text_w,
        Weight::Bold,
    ));
    let hint = painter.layout(
        HOME_CARD_HINT.to_owned(),
        FontId::proportional(SENTENCE_FONT),
        theme::FG_SOFT(),
        text_w,
    );
    let text_block_h = title.size().y + TEXT_GAP + hint.size().y;
    let inner_h = if stacked {
        (text_block_h + STACKED_ACTION_GAP + action.size().y).max(BADGE_SIZE)
    } else {
        text_block_h.max(BADGE_SIZE).max(action.size().y)
    };
    HomeCardLayout {
        title,
        hint,
        action,
        stacked,
        height: inner_h + 2.0 * CARD_PAD_Y,
    }
}

/// Paints the full-width home start card and reports whether it was activated.
pub(super) fn paint_home_card(ui: &mut Ui, rect: Rect, home_active: bool) -> bool {
    let response = ui.interact(rect, ui.make_persistent_id("welcome_home_card"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, spoken(home_active)));
    let hovered = response.hovered();
    let focused = response.has_focus();
    if response.gained_focus() {
        response.scroll_to_me(Some(egui::Align::Center));
    }
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let painter = ui.painter();
    let radius = CornerRadius::same(HOME_CARD_RADIUS);
    let fill = if hovered {
        theme::blend(theme::PANEL_BG(), theme::ACCENT(), 0.06)
    } else {
        theme::PANEL_BG()
    };
    painter.rect_filled(rect, radius, fill);
    let outline = if hovered || focused {
        theme::ACCENT()
    } else {
        theme::BORDER_SUBTLE()
    };
    painter.rect_stroke(rect, radius, Stroke::new(TILE_OUTLINE, outline), StrokeKind::Inside);
    if focused {
        painter.rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(HOME_CARD_RADIUS + 2),
            Stroke::new(FOCUS_RING, theme::FG()),
            StrokeKind::Outside,
        );
    }

    let inner = Rect::from_min_max(
        Pos2::new(rect.min.x + CARD_PAD_X, rect.min.y + CARD_PAD_Y),
        Pos2::new(rect.max.x - CARD_PAD_X, rect.max.y - CARD_PAD_Y),
    );
    let layout = layout_card(painter, rect.width(), home_active);
    let badge_top = if layout.stacked {
        inner.min.y
    } else {
        inner.center().y - BADGE_SIZE * 0.5
    };
    let badge = Rect::from_min_size(Pos2::new(inner.min.x, badge_top), Vec2::splat(BADGE_SIZE));
    paint_home_badge(painter, badge);

    let text_x = badge.max.x + BADGE_GAP;
    let text_block_h = layout.title.size().y + TEXT_GAP + layout.hint.size().y;
    let text_top = if layout.stacked {
        inner.min.y
    } else {
        inner.center().y - text_block_h * 0.5
    };
    let title_h = layout.title.size().y;
    painter.galley(Pos2::new(text_x, text_top), layout.title, theme::FG());
    painter.galley(
        Pos2::new(text_x, text_top + title_h + TEXT_GAP),
        layout.hint,
        theme::FG_SOFT(),
    );

    let colour = action_colour();
    let action_w = layout.action.size().x;
    let action_h = layout.action.size().y;
    let (action_x, action_y) = if layout.stacked {
        (text_x, text_top + text_block_h + STACKED_ACTION_GAP)
    } else {
        let total_w = action_w + CHEVRON_GAP + CHEVRON;
        (inner.max.x - total_w, inner.center().y - action_h * 0.5)
    };
    painter.galley(Pos2::new(action_x, action_y), layout.action, colour);
    paint_chevron(painter, action_x + action_w + CHEVRON_GAP, action_y, colour);
    response.clicked()
}

fn paint_home_badge(painter: &Painter, badge: Rect) {
    let radius = CornerRadius::same(BADGE_RADIUS);
    painter.rect_filled(
        badge,
        radius,
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.16),
    );
    painter.rect_stroke(
        badge,
        radius,
        Stroke::new(1.0, theme::alpha(theme::ACCENT(), 85)),
        StrokeKind::Inside,
    );
    let c = badge.center();
    let st = Stroke::new(1.5, theme::ACCENT());
    let top = Pos2::new(c.x, c.y - 6.5);
    painter.line_segment([Pos2::new(c.x - 7.5, c.y - 0.5), top], st);
    painter.line_segment([top, Pos2::new(c.x + 7.5, c.y - 0.5)], st);
    let wall_min = Pos2::new(c.x - 5.2, c.y - 1.0);
    let wall_max = Pos2::new(c.x + 5.2, c.y + 6.5);
    painter.line_segment([wall_min, Pos2::new(wall_min.x, wall_max.y)], st);
    painter.line_segment([Pos2::new(wall_max.x, wall_min.y), wall_max], st);
    painter.line_segment([Pos2::new(wall_min.x, wall_max.y), wall_max], st);
    let door = Rect::from_min_max(Pos2::new(c.x - 1.8, c.y + 1.8), Pos2::new(c.x + 1.8, wall_max.y));
    painter.rect_stroke(door, CornerRadius::same(1), st, StrokeKind::Inside);
}

fn paint_chevron(painter: &Painter, left: f32, top: f32, colour: Color32) {
    let center = top + ACTION_FONT * ACTION_LINE_HEIGHT * 0.5;
    let ink = Stroke::new(1.6, colour);
    painter.line_segment(
        [Pos2::new(left, center - CHEVRON), Pos2::new(left + CHEVRON, center)],
        ink,
    );
    painter.line_segment(
        [Pos2::new(left + CHEVRON, center), Pos2::new(left, center + CHEVRON)],
        ink,
    );
}

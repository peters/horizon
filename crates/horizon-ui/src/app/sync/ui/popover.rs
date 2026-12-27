//! Device Sync popover route selection, guided frame chrome, and view dispatcher.

mod advanced;
mod board_rows;
mod choose_role;
mod connect_home;
mod connected_away;
mod home;
mod widgets;

pub(in crate::app::sync) use self::home::qr::PairingQrCache;
#[cfg(test)]
pub(in crate::app::sync) use self::home::qr::{MIN_PAIRING_QR_PX, qr_display_px};
pub(in crate::app::sync) use self::widgets::elevated_card_frame;

use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Key, Layout, Margin, Order, Painter,
    Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use horizon_core::SyncMode;
pub(in crate::app::sync) use horizon_core::sync::friendly_away_error;

#[cfg(test)]
use super::SyncStatusInput;
use super::toolbar::chip_anchor_id;
use super::{SyncVisualState, sync_state_color};
use crate::app::{HorizonApp, TOOLBAR_HEIGHT, util};
use crate::theme;

pub(in crate::app::sync) const POPOVER_WIDTH: f32 = 352.0;
pub(in crate::app::sync) const GUIDED_POPOVER_WIDTH: f32 = 400.0;
pub(in crate::app::sync) const GUIDED_INNER_MARGIN: i8 = 18;
pub(in crate::app::sync) const GUIDED_CONTENT_WIDTH: f32 = GUIDED_POPOVER_WIDTH - (GUIDED_INNER_MARGIN as f32 * 2.0);

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::app::sync) enum SyncPopoverView {
    #[default]
    Auto,
    ChooseRole,
    Home,
    ConnectHome,
    ConnectedAway,
    Advanced,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app::sync) enum SyncPopoverRoute {
    ChooseRole,
    Home,
    ConnectHome,
    ConnectedAway,
    Advanced,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::app::sync) struct SyncPopoverRouteInput {
    pub guided_setup: bool,
    pub requested: SyncPopoverView,
    pub home_mode_active: bool,
    pub has_saved_homes: bool,
    pub away_connected: bool,
    pub legacy_hub_configured: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app::sync) enum DeviceGlyphKind {
    Server,
    Desktop,
    Laptop,
}

impl DeviceGlyphKind {
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if lower.contains("macbook") || lower.contains("laptop") || lower.contains("notebook") || lower.contains("air")
        {
            Self::Laptop
        } else if lower.contains("desktop")
            || lower.contains("workstation")
            || lower.contains("studio")
            || lower.contains("imac")
        {
            Self::Desktop
        } else {
            Self::Server
        }
    }
}

#[must_use]
pub(in crate::app::sync) const fn resolve_popover_route(input: SyncPopoverRouteInput) -> SyncPopoverRoute {
    if !input.guided_setup {
        return SyncPopoverRoute::Advanced;
    }
    match input.requested {
        SyncPopoverView::ChooseRole if input.home_mode_active => SyncPopoverRoute::Home,
        SyncPopoverView::ChooseRole => SyncPopoverRoute::ChooseRole,
        SyncPopoverView::Home => SyncPopoverRoute::Home,
        SyncPopoverView::ConnectHome => SyncPopoverRoute::ConnectHome,
        SyncPopoverView::ConnectedAway => SyncPopoverRoute::ConnectedAway,
        SyncPopoverView::Advanced => SyncPopoverRoute::Advanced,
        SyncPopoverView::Auto => {
            if input.home_mode_active {
                SyncPopoverRoute::Home
            } else if input.has_saved_homes || (input.away_connected && !input.legacy_hub_configured) {
                SyncPopoverRoute::ConnectedAway
            } else if input.legacy_hub_configured {
                SyncPopoverRoute::Advanced
            } else {
                SyncPopoverRoute::ChooseRole
            }
        }
    }
}

#[cfg(test)]
pub(in crate::app::sync) fn popover_sync_status(input: SyncStatusInput<'_>) -> (SyncVisualState, &'static str) {
    if input.busy {
        (SyncVisualState::Connecting, "Connecting…")
    } else if input.configured && input.error.is_some() {
        (SyncVisualState::Error, "Error")
    } else if input.online {
        (SyncVisualState::Online, "Connected")
    } else {
        (SyncVisualState::Offline, "Offline")
    }
}

pub(super) fn show_sync_popover(app: &mut HorizonApp, ctx: &Context) {
    if !app.sync.flags[3] {
        return;
    }
    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        close_guided_popover(app);
        return;
    }
    let route = resolve_popover_route(app.sync_popover_route_input());
    if !matches!(route, SyncPopoverRoute::ConnectHome | SyncPopoverRoute::ConnectedAway) {
        app.sync.away.stop_popover_polls();
    }
    match route {
        SyncPopoverRoute::ChooseRole => choose_role::show_choose_role_popover(app, ctx),
        SyncPopoverRoute::Home => home::show_home_popover(app, ctx),
        SyncPopoverRoute::ConnectHome => connect_home::show_connect_home_popover(app, ctx),
        SyncPopoverRoute::ConnectedAway => connected_away::show_connected_away_popover(app, ctx),
        SyncPopoverRoute::Advanced => advanced::show_advanced_sync_popover(app, ctx),
    }
}

/// The left edge of a popover of `width`. Its right edge stands below the right edge
/// of the toolbar chip, and it stays in the window.
pub(in crate::app::sync) fn popover_anchor_x(ctx: &Context, width: f32) -> f32 {
    let vp = util::viewport_local_rect(ctx);
    let limit = vp.max.x - 14.0;
    let right = ctx
        .data(|data| data.get_temp::<f32>(chip_anchor_id()))
        .map_or(limit, |chip_right| chip_right.min(limit));
    (right - width).max(vp.min.x + 12.0)
}

pub(in crate::app::sync) fn close_guided_popover(app: &mut HorizonApp) {
    app.sync.flags[3] = false;
    app.sync.draft.popover_view = SyncPopoverView::Auto;
    app.sync.home.set_confirm_stop(false);
    app.sync.away.stop_popover_polls();
}

pub(in crate::app::sync) fn show_guided_popover_frame(ctx: &Context, add_contents: impl FnOnce(&mut Ui)) -> Rect {
    let vp = util::viewport_local_rect(ctx);
    let anchor = Pos2::new(
        popover_anchor_x(ctx, GUIDED_POPOVER_WIDTH),
        vp.min.y + TOOLBAR_HEIGHT + 8.0,
    );
    let area = egui::Area::new(Id::unique("sync_popover_area"))
        .order(Order::Tooltip)
        .fixed_pos(anchor)
        .show(ctx, |ui| {
            let inner = Frame::new()
                .fill(theme::PANEL_BG())
                .corner_radius(CornerRadius::same(14))
                .stroke(Stroke::new(1.0, theme::alpha(theme::ACCENT(), 60)))
                .inner_margin(Margin::same(GUIDED_INNER_MARGIN))
                .show(ui, |ui| {
                    ui.set_width(GUIDED_CONTENT_WIDTH);
                    ui.spacing_mut().item_spacing.y = 10.0;
                    add_contents(ui);
                });
            ui.painter().rect_stroke(
                inner.response.rect.expand(1.5),
                CornerRadius::same(15),
                Stroke::new(1.5, theme::alpha(theme::ACCENT(), 18)),
                StrokeKind::Outside,
            );
            inner.response.rect
        });
    area.inner
}

pub(in crate::app::sync) fn render_guided_header(
    app: &mut HorizonApp,
    ui: &mut Ui,
    pill_text: &str,
    pill_state: SyncVisualState,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Device Sync").size(15.0).strong().color(theme::FG()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (close_rect, close_resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
            let close_resp = close_resp.on_hover_cursor(CursorIcon::PointingHand);
            close_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Close"));
            let x_col = if close_resp.hovered() {
                theme::FG()
            } else {
                theme::FG_DIM()
            };
            let c = close_rect.center();
            let d = 4.5;
            ui.painter().line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                Stroke::new(1.4, x_col),
            );
            ui.painter().line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                Stroke::new(1.4, x_col),
            );
            if close_resp.clicked() {
                close_guided_popover(app);
            }
            ui.add_space(4.0);
            paint_status_dot_pill(ui, pill_text, pill_state);
        });
    });
}

pub(in crate::app::sync) fn paint_status_dot_pill(ui: &mut Ui, text: &str, state: SyncVisualState) {
    let font = FontId::proportional(11.0);
    let (fill, stroke_col, dot_col, text_col) = if state == SyncVisualState::Offline {
        (
            theme::PANEL_BG_ALT(),
            theme::BORDER_SUBTLE(),
            theme::FG_DIM(),
            theme::FG_SOFT(),
        )
    } else {
        let c = sync_state_color(state);
        (theme::alpha(c, 28), theme::alpha(c, 95), c, c)
    };
    let text_w = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), text_col)
        .size()
        .x;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(text_w + 26.0, 22.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(11), fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(11),
        Stroke::new(1.0, stroke_col),
        StrokeKind::Inside,
    );
    p.circle_filled(Pos2::new(rect.min.x + 10.0, rect.center().y), 3.0, dot_col);
    p.text(
        Pos2::new(rect.min.x + 17.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        text_col,
    );
}

pub(in crate::app::sync) fn paint_device_badge(
    painter: &Painter,
    badge_rect: Rect,
    selected: bool,
    kind: DeviceGlyphKind,
) {
    let fill = if selected {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.20)
    } else {
        theme::BG_ELEVATED()
    };
    let stroke_col = if selected {
        theme::alpha(theme::ACCENT(), 90)
    } else {
        theme::BORDER_SUBTLE()
    };
    let icon_col: Color32 = if selected { theme::ACCENT() } else { theme::FG_SOFT() };
    painter.rect_filled(badge_rect, CornerRadius::same(8), fill);
    painter.rect_stroke(
        badge_rect,
        CornerRadius::same(8),
        Stroke::new(1.0, stroke_col),
        StrokeKind::Inside,
    );
    let c = badge_rect.center();
    let st = Stroke::new(1.3, icon_col);
    match kind {
        DeviceGlyphKind::Server => {
            let top = Rect::from_center_size(Pos2::new(c.x, c.y - 3.5), Vec2::new(14.0, 5.5));
            let bot = Rect::from_center_size(Pos2::new(c.x, c.y + 3.5), Vec2::new(14.0, 5.5));
            painter.rect_stroke(top, CornerRadius::same(1), st, StrokeKind::Inside);
            painter.rect_stroke(bot, CornerRadius::same(1), st, StrokeKind::Inside);
            painter.circle_filled(Pos2::new(top.min.x + 3.0, top.center().y), 1.0, icon_col);
            painter.circle_filled(Pos2::new(bot.min.x + 3.0, bot.center().y), 1.0, icon_col);
        }
        DeviceGlyphKind::Desktop => {
            let scr = Rect::from_center_size(Pos2::new(c.x, c.y - 1.5), Vec2::new(14.0, 9.5));
            painter.rect_stroke(scr, CornerRadius::same(1), st, StrokeKind::Inside);
            painter.line_segment([Pos2::new(c.x, scr.max.y), Pos2::new(c.x, c.y + 6.0)], st);
            painter.line_segment([Pos2::new(c.x - 4.0, c.y + 6.0), Pos2::new(c.x + 4.0, c.y + 6.0)], st);
        }
        DeviceGlyphKind::Laptop => {
            let scr = Rect::from_center_size(Pos2::new(c.x, c.y - 1.2), Vec2::new(13.0, 8.5));
            painter.rect_stroke(scr, CornerRadius::same(1), st, StrokeKind::Inside);
            painter.line_segment([Pos2::new(c.x - 8.5, c.y + 5.2), Pos2::new(c.x + 8.5, c.y + 5.2)], st);
        }
    }
}

pub(in crate::app::sync) fn paint_radio_indicator(painter: &Painter, center: Pos2, selected: bool) {
    if selected {
        painter.circle_filled(center, 8.0, theme::ACCENT());
        painter.circle_filled(center, 3.0, theme::BG());
    } else {
        painter.circle_stroke(center, 8.0, Stroke::new(1.3, theme::BORDER_STRONG()));
    }
}

impl HorizonApp {
    /// Keep the existing location, role and settings until the person makes a choice.
    pub(in crate::app) fn open_welcome_location(&mut self, ctx: &Context) {
        self.initialize_away_controls();
        if self.sync.flags[3] {
            return;
        }
        self.sync.draft.popover_view = SyncPopoverView::Auto;
        let route = resolve_popover_route(self.sync_popover_route_input());
        if route == SyncPopoverRoute::ChooseRole {
            self.open_connect_home_view(SyncPopoverView::ChooseRole);
        } else {
            self.sync.flags[3] = true;
        }
        ctx.request_repaint();
    }

    #[cfg(test)]
    pub(in crate::app) fn welcome_connect_form_is_open(&self) -> bool {
        self.sync.flags[3] && resolve_popover_route(self.sync_popover_route_input()) == SyncPopoverRoute::ConnectHome
    }

    pub(in crate::app::sync) fn sync_popover_route_input(&self) -> SyncPopoverRouteInput {
        let sc = &self.template_config.sync;
        let requested =
            if self.sync.draft.popover_view == SyncPopoverView::Auto && self.sync.away.pending_pair.is_some() {
                SyncPopoverView::ConnectHome
            } else {
                self.sync.draft.popover_view
            };
        let legacy_runtime = sc.mode == SyncMode::Off
            && (self.sync.flags[0] || self.sync.pub_sub.0.is_some() || self.sync.pub_sub.1.is_some());
        SyncPopoverRouteInput {
            guided_setup: sc.effective_guided_setup(),
            requested,
            home_mode_active: self.sync.is_home_mode_active(&self.template_config),
            has_saved_homes: !sc.homes.is_empty(),
            away_connected: sc.mode == SyncMode::Away && (sc.active_home().is_some() || self.sync.is_online()),
            legacy_hub_configured: sc.is_advanced_hub_configured() || legacy_runtime,
        }
    }
}

#[must_use]
pub(in crate::app::sync) fn format_relative_last_used(last_used_ms: u64, now_ms: u64) -> String {
    if last_used_ms == 0 {
        return String::from("never");
    }
    let mins = now_ms.saturating_sub(last_used_ms) / 60_000;
    if mins == 0 {
        return String::from("just now");
    }
    if mins < 60 {
        return if mins == 1 {
            String::from("1 minute ago")
        } else {
            format!("{mins} minutes ago")
        };
    }
    let hours = mins / 60;
    if hours < 24 {
        return if hours == 1 {
            String::from("1 hour ago")
        } else {
            format!("{hours} hours ago")
        };
    }
    let days = hours / 24;
    if days == 1 {
        String::from("1 day ago")
    } else {
        format!("{days} days ago")
    }
}

#[must_use]
pub(in crate::app::sync) fn format_paired_date(paired_at_ms: u64, now_ms: u64) -> String {
    if paired_at_ms == 0 {
        return String::from("recently");
    }
    let (paired_days, now_days) = (paired_at_ms / 86_400_000, now_ms / 86_400_000);
    if now_days == paired_days {
        return String::from("today");
    }
    if now_days == paired_days.saturating_add(1) {
        return String::from("yesterday");
    }
    let z = i64::try_from(paired_days).unwrap_or(0) + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

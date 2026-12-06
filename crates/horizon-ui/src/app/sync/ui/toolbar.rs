//! Toolbar **Sync** control button, `<Home> | Local` board switcher, and slot reservation.

use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
};

#[cfg(test)]
use super::SyncStatusInput;
use horizon_core::sync::HubLatencyEvent;

use super::latency::{latency_label, paint_reading};
use super::state::{MAX_TOOLBAR_SYNC_WIDTH, MIN_TOOLBAR_SYNC_WIDTH, SyncControlState, toolbar_sync_width_for_text};
use super::{SyncDraft, SyncPopoverView, SyncVisualState, sync_state_color};
use crate::app::root_chrome::{ROOT_TOOLBAR_BUTTON_GAP, ROOT_TOOLBAR_BUTTON_HEIGHT, RootToolbarLayout};
use crate::app::sync::board_mode::BoardViewMode;
use crate::app::{HorizonApp, TOOLBAR_HEIGHT};
use crate::theme;

pub(in crate::app) const ROOT_TOOLBAR_BOARD_SWITCH_WIDTH: f32 = 152.0;
const CLUSTER_GAP: f32 = 12.0;
const BRAND_COMPACT_WIDTH: f32 = 72.0;
const SEARCH_MIN_WIDTH: f32 = 180.0;
const SEARCH_MAX_WIDTH: f32 = 420.0;
const LATENCY_WIDTH: f32 = 65.0;

pub(in crate::app) struct ToolbarSyncSlots {
    pub(in crate::app) sync_rect: Rect,
    pub(in crate::app) board_switch_rect: Option<Rect>,
}

#[cfg(test)]
pub(in crate::app::sync) fn toolbar_sync_presentation(input: SyncStatusInput<'_>) -> (SyncVisualState, String) {
    if input.busy {
        (SyncVisualState::Connecting, "Sync…".into())
    } else if input.configured && input.error.is_some() {
        (SyncVisualState::Error, "Sync · Error".into())
    } else if input.online {
        let label = if input.live_nodes > 0 {
            format!("Sync · {}", input.live_nodes)
        } else {
            "Sync · Live".into()
        };
        (SyncVisualState::Online, label)
    } else if input.has_rows {
        (SyncVisualState::Offline, "Sync · Off".into())
    } else {
        (SyncVisualState::Offline, "Sync".into())
    }
}

pub(in crate::app) fn reserve_toolbar_sync_slots_with_width(
    viewport: Rect,
    layout: &mut RootToolbarLayout,
    show_board_switch: bool,
    sync_width: f32,
) -> ToolbarSyncSlots {
    let clamped_sync_width = sync_width.clamp(MIN_TOOLBAR_SYNC_WIDTH, MAX_TOOLBAR_SYNC_WIDTH);
    let sync_left = layout.actions_rect.min.x - ROOT_TOOLBAR_BUTTON_GAP - clamped_sync_width;
    let size = Vec2::new(clamped_sync_width, ROOT_TOOLBAR_BUTTON_HEIGHT);
    let sync_rect = Rect::from_min_size(Pos2::new(sync_left, layout.actions_rect.min.y), size);
    let board_switch_rect = show_board_switch.then(|| {
        let switch_left = sync_rect.min.x - ROOT_TOOLBAR_BUTTON_GAP - ROOT_TOOLBAR_BOARD_SWITCH_WIDTH;
        Rect::from_min_size(
            Pos2::new(switch_left, layout.actions_rect.min.y),
            Vec2::new(ROOT_TOOLBAR_BOARD_SWITCH_WIDTH, ROOT_TOOLBAR_BUTTON_HEIGHT),
        )
    });
    let right_cluster_min_x = board_switch_rect.map_or(sync_rect.min.x, |rect| rect.min.x);
    let (mut left_b, right_b) = (layout.brand_rect.max.x + CLUSTER_GAP, right_cluster_min_x - CLUSTER_GAP);
    if right_b - left_b < SEARCH_MIN_WIDTH && layout.show_tagline {
        layout.show_tagline = false;
        layout.brand_rect.max.x = layout.brand_rect.min.x + BRAND_COMPACT_WIDTH;
        left_b = layout.brand_rect.max.x + CLUSTER_GAP;
    }
    let avail = (right_b - left_b).max(0.0);
    let width = avail.min(SEARCH_MAX_WIDTH);
    let center = Pos2::new(left_b + avail * 0.5, viewport.min.y + TOOLBAR_HEIGHT * 0.5);
    layout.search_rect = Rect::from_center_size(center, Vec2::new(width, TOOLBAR_HEIGHT - 14.0));
    ToolbarSyncSlots {
        sync_rect,
        board_switch_rect,
    }
}

pub(super) fn show_sync_toolbar_control(app: &mut HorizonApp, ui: &mut Ui, slots: &ToolbarSyncSlots) {
    if let Some(switch_rect) = slots.board_switch_rect {
        app.render_toolbar_board_switcher(ui, switch_rect);
    }
    app.render_toolbar_sync_item(ui, slots.sync_rect);
}

impl HorizonApp {
    pub(in crate::app) fn sync_toolbar_visible(&self) -> bool {
        self.template_config.sync.effective_enabled() || self.sync.has_active_runtime() || self.sync.flags[3]
    }

    pub(in crate::app) fn sync_toolbar_width(&self, ctx: &Context) -> f32 {
        let (control_state, _) = self.sync_control_state();
        let (label, event) = self.sync_toolbar_reading(&control_state);
        let latency_width = if event.is_some() { LATENCY_WIDTH } else { 0.0 };
        let text_w = ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(label, FontId::proportional(11.5), Color32::WHITE)
                .size()
                .x
        });
        toolbar_sync_width_for_text(text_w + latency_width)
    }

    fn sync_toolbar_reading(&self, state: &SyncControlState) -> (String, Option<HubLatencyEvent>) {
        if let Some(sub) = &self.sync.pub_sub.1 {
            match state {
                SyncControlState::ConnectedHome { home_name } => {
                    let event = sub
                        .hub_latency()
                        .current(std::time::Instant::now())
                        .unwrap_or(HubLatencyEvent::Connected);
                    return (home_name.clone(), Some(event));
                }
                SyncControlState::Unreachable { home_name } | SyncControlState::HomeOffline { home_name }
                    if sub.hub_latency().current(std::time::Instant::now()) == Some(HubLatencyEvent::Disconnected) =>
                {
                    return (home_name.clone(), Some(HubLatencyEvent::Disconnected));
                }
                _ => {}
            }
        }
        (state.toolbar_label(), None)
    }

    pub(in crate::app) fn render_toolbar_sync_item(&mut self, ui: &mut Ui, rect: Rect) {
        let (control_state, _) = self.sync_control_state();
        let state = control_state.visual_state();
        let (label, event) = self.sync_toolbar_reading(&control_state);
        let latency = event.map(|e| latency_label(Some(e), "…"));

        let resp = ui.interact(rect, Id::unique("toolbar_sync_btn"), Sense::click());
        let mut response = resp.on_hover_cursor(CursorIcon::PointingHand);
        if state == SyncVisualState::Error {
            response = response.on_hover_text(control_state.popover_text());
        } else if latency.is_some() {
            response = response.on_hover_text("Open Device Sync to see hub latency and missed pings.");
        }
        response.widget_info(|| {
            let spoken = match &latency {
                Some((value, _)) => format!("Device Sync: {label}, hub latency {value}"),
                None => format!("Device Sync: {label}"),
            };
            egui::WidgetInfo::labeled(egui::Role::Button, true, spoken)
        });
        let active = self.sync.flags[3];
        let fill = if active {
            theme::alpha(theme::ACCENT(), 40)
        } else if response.hovered() || response.has_focus() {
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.08)
        } else {
            theme::PANEL_BG_ALT()
        };
        let b_base = if active {
            theme::ACCENT()
        } else if state == SyncVisualState::Error {
            theme::PALETTE_RED()
        } else {
            theme::BORDER_SUBTLE()
        };
        let stroke = Stroke::new(1.0, theme::alpha(b_base, 210));
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(10), fill);
        p.rect_stroke(rect, CornerRadius::same(10), stroke, StrokeKind::Inside);
        let dot = Pos2::new(rect.min.x + 12.0, rect.center().y);
        match event {
            Some(HubLatencyEvent::Missed) => {
                p.circle_stroke(dot, 3.5, Stroke::new(1.5, theme::PALETTE_YELLOW()));
            }
            Some(HubLatencyEvent::Disconnected) => {
                let stroke = Stroke::new(1.3, theme::PALETTE_RED());
                p.circle_stroke(dot, 3.5, stroke);
                p.line_segment([dot + Vec2::new(-2.5, 2.5), dot + Vec2::new(2.5, -2.5)], stroke);
            }
            _ => {
                p.circle_filled(dot, 3.5, sync_state_color(state));
            }
        }
        let fg = [theme::FG_SOFT(), theme::ACCENT()][usize::from(active)];
        let text_left = rect.min.x + 21.0;
        let text_right = if let Some((value, color)) = &latency {
            let boundary = rect.right() - LATENCY_WIDTH;
            p.vline(
                boundary,
                (rect.center().y - 6.0)..=(rect.center().y + 6.0),
                Stroke::new(1.0, theme::BORDER_SUBTLE()),
            );
            paint_reading(p, Pos2::new(rect.right() - 8.0, rect.center().y), value, *color, 11.5);
            boundary
        } else {
            rect.right()
        };
        let max_w = (text_right - text_left - 8.0).max(12.0);
        let mut job = egui::text::LayoutJob::single_section(
            label,
            egui::TextFormat {
                font_id: FontId::proportional(11.5),
                color: fg,
                ..Default::default()
            },
        );
        job.wrap = egui::text::TextWrapping {
            max_width: max_w,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('\u{2026}'),
        };
        let clipped = ui.painter_at(rect);
        let galley = clipped.layout_job(job);
        clipped.galley(
            Pos2::new(text_left, rect.center().y - galley.size().y * 0.5),
            galley,
            fg,
        );
        if response.clicked() {
            self.sync.flags[3] = !active;
            if !active && !self.sync.flags[4] {
                self.sync.draft = SyncDraft::from_config(&self.template_config);
            } else {
                self.sync.draft.popover_view = SyncPopoverView::Auto;
            }
            if active {
                self.sync.away.stop_popover_polls();
            }
        }
    }

    pub(in crate::app) fn render_toolbar_board_switcher(&mut self, ui: &mut Ui, rect: Rect) {
        let (local_nid, _, _) = self.template_config.sync.effective_identity();
        let targets = self.sync.remote_board_targets(&local_nid);
        if targets.is_empty() {
            return;
        }
        let active_remote_idx = match self.board_view_mode() {
            BoardViewMode::RemoteNode(nid) => targets.iter().position(|(id, _, _)| id == nid).unwrap_or(0),
            BoardViewMode::Local => self
                .sync
                .board_mode
                .last_remote_node
                .as_deref()
                .and_then(|last| targets.iter().position(|(id, _, _)| id == last))
                .unwrap_or(0),
        };
        let (ref remote_id, ref remote_name, remote_online) = targets[active_remote_idx];
        let is_local = self.sync.is_local_board_mode();
        let split_x = rect.min.x + rect.width() * 0.62;
        let home_rect = Rect::from_min_max(rect.min, Pos2::new(split_x, rect.max.y));
        let local_rect = Rect::from_min_max(Pos2::new(split_x, rect.min.y), rect.max);

        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(10), theme::PANEL_BG_ALT());
        painter.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0, theme::alpha(theme::BORDER_SUBTLE(), 210)),
            StrokeKind::Inside,
        );

        let home_resp = ui
            .interact(home_rect, Id::unique("toolbar_board_switch_home"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let home_spoken = format!("Show {remote_name} board");
        home_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, home_spoken.clone()));
        let local_resp = ui
            .interact(local_rect, Id::unique("toolbar_board_switch_local"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        local_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Show Local board"));

        paint_board_switch_segment(
            ui,
            home_rect,
            remote_name,
            Some(remote_online),
            !is_local,
            home_resp.hovered() || home_resp.has_focus(),
        );
        paint_board_switch_segment(
            ui,
            local_rect,
            "Local",
            None,
            is_local,
            local_resp.hovered() || local_resp.has_focus(),
        );

        let ctx = ui.ctx().clone();
        if home_resp.clicked() {
            let next_id = if !is_local && targets.len() > 1 {
                targets[(active_remote_idx + 1) % targets.len()].0.clone()
            } else {
                remote_id.clone()
            };
            self.switch_board_view_mode(&ctx, BoardViewMode::RemoteNode(next_id));
        } else if local_resp.clicked() {
            self.switch_board_view_mode(&ctx, BoardViewMode::Local);
        }
    }
}

fn paint_board_switch_segment(ui: &Ui, rect: Rect, label: &str, online_dot: Option<bool>, active: bool, hovered: bool) {
    let inner = rect.shrink(2.0);
    let painter = ui.painter();
    if active {
        painter.rect_filled(inner, CornerRadius::same(8), theme::alpha(theme::ACCENT(), 44));
        painter.rect_stroke(
            inner,
            CornerRadius::same(8),
            Stroke::new(1.0, theme::alpha(theme::ACCENT(), 180)),
            StrokeKind::Inside,
        );
    } else if hovered {
        painter.rect_filled(
            inner,
            CornerRadius::same(8),
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.08),
        );
    }
    let fg = if active { theme::ACCENT() } else { theme::FG_SOFT() };
    let font = FontId::proportional(11.0);
    let clipped = ui.painter_at(inner);
    if let Some(online) = online_dot {
        let dot_color = if online {
            theme::PALETTE_GREEN()
        } else {
            theme::FG_DIM()
        };
        clipped.circle_filled(Pos2::new(inner.min.x + 8.0, inner.center().y), 3.0, dot_color);
        let text_left = inner.min.x + 15.0;
        let max_w = (inner.max.x - text_left - 4.0).max(8.0);
        let mut job = egui::text::LayoutJob::single_section(
            label.to_string(),
            egui::TextFormat {
                font_id: font,
                color: fg,
                ..Default::default()
            },
        );
        job.wrap = egui::text::TextWrapping {
            max_width: max_w,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('\u{2026}'),
        };
        let galley = clipped.layout_job(job);
        clipped.galley(
            Pos2::new(text_left, inner.center().y - galley.size().y * 0.5),
            galley,
            fg,
        );
    } else {
        clipped.text(inner.center(), Align2::CENTER_CENTER, label, font, fg);
    }
}

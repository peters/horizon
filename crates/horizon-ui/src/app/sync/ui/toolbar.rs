//! Toolbar slot and interaction of the Device Sync chip.

use std::time::Duration;

use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use horizon_core::sync::{HubLatencyEvent, LinkMeasurements, ProfileName, SimulatedLinkRequest, SimulatedLinkStatus};

#[cfg(test)]
use super::SyncStatusInput;
use super::chip::{ChipGlyph, ChipTone, SyncChip, SyncChipInput, sync_chip};
use super::health;
use super::state::{
    MAX_TOOLBAR_SYNC_WIDTH, MIN_TOOLBAR_SYNC_WIDTH, SyncControlState, TOOLBAR_SYNC_CHROME_PAD,
    toolbar_sync_width_for_text,
};
use super::{SyncDraft, SyncPopoverView, SyncVisualState};
use crate::app::root_chrome::{ROOT_TOOLBAR_BUTTON_GAP, ROOT_TOOLBAR_BUTTON_HEIGHT, RootToolbarLayout};
use crate::app::sync::away_ctrl::now_unix_ms;
use crate::app::sync::pending_restart::RESTART_REDRAW;
use crate::app::{HorizonApp, TOOLBAR_HEIGHT};
use crate::theme;

const CLUSTER_GAP: f32 = 12.0;
const SEARCH_MIN_WIDTH: f32 = 180.0;
const SEARCH_MAX_WIDTH: f32 = 420.0;
const SIM_BADGE_FONT: f32 = 11.5;
const SIM_BADGE_PAD_X: f32 = 10.0;
const SIM_BADGE_DOT_W: f32 = 12.0;

/// How often the UI redraws while a simulated network link is active, so the
/// remaining-minutes badge stays current without unnecessary per-frame work.
pub(in crate::app) const SIMULATED_LINK_REDRAW: Duration = Duration::from_secs(1);

/// Formats the remaining duration of a simulated link as a compact label such as `42 min` or `<1 min`.
#[must_use]
pub(in crate::app) fn format_simulated_link_remaining(remaining: Duration) -> String {
    let secs = remaining.as_secs();
    if secs < 60 {
        "<1 min".to_owned()
    } else {
        format!("{} min", secs.div_ceil(60))
    }
}

/// Formats the toolbar warning badge label for an active simulated link.
#[must_use]
pub(in crate::app) fn simulated_link_badge_text(status: SimulatedLinkStatus) -> String {
    let rem = format_simulated_link_remaining(status.remaining);
    if let Some(sched) = status.schedule {
        format!(
            "Simulated: {} ({}/{}) {rem}",
            status.label(),
            sched.step,
            sched.total_steps
        )
    } else {
        format!("Simulated: {} {rem}", status.label())
    }
}

pub(in crate::app) struct ToolbarSyncSlots {
    pub(in crate::app) sync_rect: Rect,
    pub(in crate::app) sim_badge_rect: Option<Rect>,
}

/// The right edge of the chip in the last frame, for the popover that opens below it.
pub(in crate::app::sync) fn chip_anchor_id() -> Id {
    Id::unique("sync_toolbar_chip_right_edge")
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

#[cfg(test)]
pub(in crate::app) fn reserve_toolbar_sync_slots_with_width(
    viewport: Rect,
    layout: &mut RootToolbarLayout,
    sync_width: f32,
) -> ToolbarSyncSlots {
    reserve_toolbar_sync_slots_with_sim(viewport, layout, sync_width, None)
}

pub(in crate::app) fn reserve_toolbar_sync_slots_with_sim(
    viewport: Rect,
    layout: &mut RootToolbarLayout,
    sync_width: f32,
    sim_width: Option<f32>,
) -> ToolbarSyncSlots {
    let clamped_sync_width = sync_width.clamp(MIN_TOOLBAR_SYNC_WIDTH, MAX_TOOLBAR_SYNC_WIDTH);
    let sync_left = layout.actions_rect.min.x - ROOT_TOOLBAR_BUTTON_GAP - clamped_sync_width;
    let size = Vec2::new(clamped_sync_width, ROOT_TOOLBAR_BUTTON_HEIGHT);
    let sync_rect = Rect::from_min_size(Pos2::new(sync_left, layout.actions_rect.min.y), size);
    let sim_badge_rect = sim_width.map(|width| {
        let clamped_w = width.clamp(120.0, 290.0);
        let left = sync_rect.min.x - ROOT_TOOLBAR_BUTTON_GAP - clamped_w;
        Rect::from_min_size(
            Pos2::new(left, layout.actions_rect.min.y),
            Vec2::new(clamped_w, ROOT_TOOLBAR_BUTTON_HEIGHT),
        )
    });
    let rightmost_left = sim_badge_rect.map_or(sync_rect.min.x, |rect| rect.min.x);
    let right_b = rightmost_left - CLUSTER_GAP;
    let mut left_b = layout.brand_rect.max.x + CLUSTER_GAP;
    while right_b - left_b < SEARCH_MIN_WIDTH && layout.hide_next_brand_part() {
        left_b = layout.brand_rect.max.x + CLUSTER_GAP;
    }
    let avail = (right_b - left_b).max(0.0);
    let width = avail.min(SEARCH_MAX_WIDTH);
    let center = Pos2::new(left_b + avail * 0.5, viewport.min.y + TOOLBAR_HEIGHT * 0.5);
    layout.search_rect = Rect::from_center_size(center, Vec2::new(width, TOOLBAR_HEIGHT - 14.0));
    ToolbarSyncSlots {
        sync_rect,
        sim_badge_rect,
    }
}

pub(super) fn show_sync_toolbar_control(app: &mut HorizonApp, ui: &mut Ui, slots: &ToolbarSyncSlots) {
    if let Some(badge_rect) = slots.sim_badge_rect {
        app.render_toolbar_sim_badge(ui, badge_rect);
    }
    app.render_toolbar_sync_item(ui, slots.sync_rect);
}

impl HorizonApp {
    pub(in crate::app) fn has_away_sync_connection(&self) -> bool {
        self.sync.pub_sub.1.is_some()
    }

    pub(in crate::app) fn away_simulated_link(&self) -> Option<SimulatedLinkStatus> {
        self.sync
            .pub_sub
            .1
            .as_ref()
            .and_then(horizon_core::sync::SyncSubscriber::simulated_link)
    }

    pub(in crate::app) fn away_simulated_link_report(&self) -> Option<(SimulatedLinkStatus, LinkMeasurements)> {
        self.sync
            .pub_sub
            .1
            .as_ref()
            .and_then(horizon_core::sync::SyncSubscriber::simulated_link_report)
    }

    pub(in crate::app) fn start_simulated_link(
        &self,
        profile: ProfileName,
        duration: Duration,
    ) -> Option<SimulatedLinkStatus> {
        let sub = self.sync.pub_sub.1.as_ref()?;
        sub.set_simulated_link(Some(SimulatedLinkRequest::new(profile).with_duration(duration)));
        sub.simulated_link()
    }

    pub(in crate::app) fn start_simulated_link_request(
        &self,
        request: SimulatedLinkRequest,
    ) -> Option<(SimulatedLinkStatus, LinkMeasurements)> {
        let sub = self.sync.pub_sub.1.as_ref()?;
        sub.set_simulated_link(Some(request));
        sub.simulated_link_report()
    }

    pub(in crate::app) fn reset_simulated_link_measurements(&self) -> Option<(SimulatedLinkStatus, LinkMeasurements)> {
        self.sync
            .pub_sub
            .1
            .as_ref()
            .and_then(horizon_core::sync::SyncSubscriber::reset_simulated_link_measurements)
    }

    pub(in crate::app) fn stop_simulated_link(&self) -> bool {
        let Some(sub) = self.sync.pub_sub.1.as_ref() else {
            return false;
        };
        sub.set_simulated_link(None);
        true
    }

    pub(in crate::app) fn stop_simulated_link_with_measurements(&self) -> Option<LinkMeasurements> {
        self.sync
            .pub_sub
            .1
            .as_ref()
            .and_then(horizon_core::sync::SyncSubscriber::stop_simulated_link)
    }

    pub(in crate::app) fn sync_sim_badge_width(&self, ctx: &Context) -> Option<f32> {
        let status = self.away_simulated_link()?;
        let label = simulated_link_badge_text(status);
        let text_w = ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(label, FontId::proportional(SIM_BADGE_FONT), Color32::WHITE)
                .size()
                .x
        });
        Some((SIM_BADGE_PAD_X * 2.0 + SIM_BADGE_DOT_W + text_w).ceil())
    }

    fn render_toolbar_sim_badge(&mut self, ui: &mut Ui, rect: Rect) {
        let Some(status) = self.away_simulated_link() else {
            return;
        };
        ui.ctx().request_repaint_after(SIMULATED_LINK_REDRAW);
        let label = simulated_link_badge_text(status);
        let resp = ui
            .interact(rect, Id::unique("toolbar_sync_sim_badge"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Simulated network link is active. Click to stop and reconnect directly.");
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!("{label}, click to stop simulated network"),
            )
        });
        let warn = theme::PALETTE_YELLOW();
        let fill_alpha = if resp.hovered() || resp.has_focus() { 52 } else { 30 };
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(10), theme::alpha(warn, fill_alpha));
        painter.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0, theme::alpha(warn, 190)),
            StrokeKind::Inside,
        );
        let y = rect.center().y;
        painter.circle_filled(Pos2::new(rect.left() + SIM_BADGE_PAD_X + 3.0, y), 3.0, warn);
        painter.text(
            Pos2::new(rect.left() + SIM_BADGE_PAD_X + SIM_BADGE_DOT_W, y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(SIM_BADGE_FONT),
            warn,
        );
        if resp.clicked() {
            let _ = self.stop_simulated_link();
            ui.ctx().request_repaint();
        }
    }

    pub(in crate::app) fn sync_toolbar_visible(&self) -> bool {
        self.template_config.sync.effective_enabled() || self.sync.has_active_runtime() || self.sync.flags[3]
    }

    pub(in crate::app) fn sync_toolbar_width(&self, ctx: &Context) -> f32 {
        let (control_state, _) = self.sync_control_state();
        let chip = self.sync_toolbar_chip(&control_state);
        let content = ctx.fonts_mut(|fonts| {
            chip.content_width(|text, font| fonts.layout_no_wrap(text.to_string(), font, Color32::WHITE).size().x)
        });
        toolbar_sync_width_for_text(content - TOOLBAR_SYNC_CHROME_PAD)
    }

    fn sync_toolbar_latency(&self, state: &SyncControlState) -> Option<HubLatencyEvent> {
        let current = self
            .sync
            .pub_sub
            .1
            .as_ref()?
            .hub_latency()
            .current(std::time::Instant::now());
        match state {
            SyncControlState::ConnectedHome { .. } => Some(current.unwrap_or(HubLatencyEvent::Connected)),
            SyncControlState::Unreachable { .. } | SyncControlState::HomeOffline { .. } => {
                current.filter(|event| *event == HubLatencyEvent::Disconnected)
            }
            _ => None,
        }
    }

    pub(in crate::app::sync) fn sync_toolbar_chip(&self, state: &SyncControlState) -> SyncChip {
        let restart = matches!(state, SyncControlState::ConnectedHome { .. })
            .then(|| self.away_home_restart())
            .flatten()
            .map(|pending| pending.chip_text(now_unix_ms()));
        sync_chip(SyncChipInput {
            state,
            local_board: self.sync.is_local_board_mode(),
            active_home_name: self.template_config.sync.active_home().map(|home| home.name.as_str()),
            latency: self.sync_toolbar_latency(state),
            restart: restart.as_deref(),
            health: self.active_toolbar_home_health(state),
        })
    }

    pub(in crate::app) fn render_toolbar_sync_item(&mut self, ui: &mut Ui, rect: Rect) {
        let (control_state, _) = self.sync_control_state();
        let state = control_state.visual_state();
        let active_health = self.active_toolbar_home_health(&control_state);
        let chip = self.sync_toolbar_chip(&control_state);
        ui.ctx()
            .data_mut(|data| data.insert_temp(chip_anchor_id(), rect.right()));
        if self.away_home_restart().is_some() {
            ui.ctx().request_repaint_after(RESTART_REDRAW);
        }

        let resp = ui.interact(rect, Id::unique("toolbar_sync_btn"), Sense::click());
        let mut response = resp.on_hover_cursor(CursorIcon::PointingHand);
        if response.hovered() {
            if state == SyncVisualState::Error {
                response = response.on_hover_text(control_state.popover_text());
            } else if chip.chevron {
                let base = "Choose the board for this window, and see the state of Device Sync.";
                if let Some(h) = active_health {
                    response = response.on_hover_text(format!("{base}\n{}", health::toolbar_health_tooltip(&h)));
                } else {
                    response = response.on_hover_text(base);
                }
            }
        }
        response.widget_info(|| {
            let mut spoken = format!("Device Sync: {}", control_state.toolbar_label());
            if let Some(status) = chip.status.as_ref() {
                if status.tone == ChipTone::Reading {
                    spoken.push_str(", hub latency ");
                    spoken.push_str(&status.text);
                } else if matches!(status.tone, ChipTone::Warn | ChipTone::Error)
                    && matches!(
                        control_state,
                        SyncControlState::Home { .. } | SyncControlState::ConnectedHome { .. }
                    )
                {
                    spoken.push_str(", ");
                    spoken.push_str(&status.text);
                }
            }
            if chip.glyph == ChipGlyph::Laptop {
                spoken.push_str(", this window shows the Local board");
            }
            egui::WidgetInfo::labeled(egui::Role::Button, true, spoken)
        });
        let active = self.sync.flags[3];
        chip.paint(ui.painter(), rect, active, response.hovered() || response.has_focus());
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::root_chrome::root_toolbar_layout;

    #[test]
    fn simulated_link_badge_formats_profiles_custom_and_schedule() {
        use horizon_core::sync::{CustomLinkParams, LinkSpec, ScheduleStepStatus};

        let forty_two = SimulatedLinkStatus {
            spec: LinkSpec::Profile(ProfileName::Satellite),
            remaining: Duration::from_secs(41 * 60 + 15),
            schedule: None,
        };
        assert_eq!(simulated_link_badge_text(forty_two), "Simulated: satellite 42 min");

        let exact_min = SimulatedLinkStatus {
            spec: LinkSpec::Profile(ProfileName::MidHaul),
            remaining: Duration::from_secs(60),
            schedule: None,
        };
        assert_eq!(simulated_link_badge_text(exact_min), "Simulated: mid-haul 1 min");

        let sub_min = SimulatedLinkStatus {
            spec: LinkSpec::Profile(ProfileName::Blackout),
            remaining: Duration::from_secs(12),
            schedule: None,
        };
        assert_eq!(simulated_link_badge_text(sub_min), "Simulated: blackout <1 min");

        let custom = CustomLinkParams::validated(200, 30, 2.0, None, None, None, None).expect("custom");
        let custom_status = SimulatedLinkStatus {
            spec: LinkSpec::Custom(custom),
            remaining: Duration::from_secs(600),
            schedule: None,
        };
        assert_eq!(simulated_link_badge_text(custom_status), "Simulated: custom 10 min");

        let scheduled = SimulatedLinkStatus {
            spec: LinkSpec::Custom(custom),
            remaining: Duration::from_secs(45),
            schedule: Some(ScheduleStepStatus {
                step: 2,
                total_steps: 3,
                step_remaining: Duration::from_secs(15),
            }),
        };
        assert_eq!(simulated_link_badge_text(scheduled), "Simulated: custom (2/3) <1 min");
    }

    #[test]
    fn toolbar_slots_place_simulated_badge_left_of_sync_chip_without_overlap() {
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0));
        let mut layout = root_toolbar_layout(viewport);
        let slots = reserve_toolbar_sync_slots_with_sim(viewport, &mut layout, 150.0, Some(180.0));
        let badge = slots.sim_badge_rect.expect("sim badge rect");
        assert!(badge.max.x < slots.sync_rect.min.x);
        assert!(layout.search_rect.max.x <= badge.min.x);

        let mut layout_plain = root_toolbar_layout(viewport);
        let plain = reserve_toolbar_sync_slots_with_width(viewport, &mut layout_plain, 150.0);
        assert!(plain.sim_badge_rect.is_none());
    }
}

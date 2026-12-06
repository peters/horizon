//! Toolbar slot and interaction of the Device Sync chip.

use egui::{Color32, Context, CursorIcon, Id, Pos2, Rect, Sense, Ui, Vec2};
use horizon_core::sync::HubLatencyEvent;

#[cfg(test)]
use super::SyncStatusInput;
use super::chip::{ChipGlyph, ChipTone, SyncChip, SyncChipInput, sync_chip};
use super::state::{
    MAX_TOOLBAR_SYNC_WIDTH, MIN_TOOLBAR_SYNC_WIDTH, SyncControlState, TOOLBAR_SYNC_CHROME_PAD,
    toolbar_sync_width_for_text,
};
use super::{SyncDraft, SyncPopoverView, SyncVisualState};
use crate::app::root_chrome::{ROOT_TOOLBAR_BUTTON_GAP, ROOT_TOOLBAR_BUTTON_HEIGHT, RootToolbarLayout};
use crate::app::sync::away_ctrl::now_unix_ms;
use crate::app::sync::pending_restart::RESTART_REDRAW;
use crate::app::{HorizonApp, TOOLBAR_HEIGHT};

const CLUSTER_GAP: f32 = 12.0;
const SEARCH_MIN_WIDTH: f32 = 180.0;
const SEARCH_MAX_WIDTH: f32 = 420.0;

pub(in crate::app) struct ToolbarSyncSlots {
    pub(in crate::app) sync_rect: Rect,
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

pub(in crate::app) fn reserve_toolbar_sync_slots_with_width(
    viewport: Rect,
    layout: &mut RootToolbarLayout,
    sync_width: f32,
) -> ToolbarSyncSlots {
    let clamped_sync_width = sync_width.clamp(MIN_TOOLBAR_SYNC_WIDTH, MAX_TOOLBAR_SYNC_WIDTH);
    let sync_left = layout.actions_rect.min.x - ROOT_TOOLBAR_BUTTON_GAP - clamped_sync_width;
    let size = Vec2::new(clamped_sync_width, ROOT_TOOLBAR_BUTTON_HEIGHT);
    let sync_rect = Rect::from_min_size(Pos2::new(sync_left, layout.actions_rect.min.y), size);
    let right_b = sync_rect.min.x - CLUSTER_GAP;
    let mut left_b = layout.brand_rect.max.x + CLUSTER_GAP;
    while right_b - left_b < SEARCH_MIN_WIDTH && layout.hide_next_brand_part() {
        left_b = layout.brand_rect.max.x + CLUSTER_GAP;
    }
    let avail = (right_b - left_b).max(0.0);
    let width = avail.min(SEARCH_MAX_WIDTH);
    let center = Pos2::new(left_b + avail * 0.5, viewport.min.y + TOOLBAR_HEIGHT * 0.5);
    layout.search_rect = Rect::from_center_size(center, Vec2::new(width, TOOLBAR_HEIGHT - 14.0));
    ToolbarSyncSlots { sync_rect }
}

pub(super) fn show_sync_toolbar_control(app: &mut HorizonApp, ui: &mut Ui, slots: &ToolbarSyncSlots) {
    app.render_toolbar_sync_item(ui, slots.sync_rect);
}

impl HorizonApp {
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
        })
    }

    pub(in crate::app) fn render_toolbar_sync_item(&mut self, ui: &mut Ui, rect: Rect) {
        let (control_state, _) = self.sync_control_state();
        let state = control_state.visual_state();
        let chip = self.sync_toolbar_chip(&control_state);
        ui.ctx()
            .data_mut(|data| data.insert_temp(chip_anchor_id(), rect.right()));
        if self.away_home_restart().is_some() {
            ui.ctx().request_repaint_after(RESTART_REDRAW);
        }

        let resp = ui.interact(rect, Id::unique("toolbar_sync_btn"), Sense::click());
        let mut response = resp.on_hover_cursor(CursorIcon::PointingHand);
        if state == SyncVisualState::Error {
            response = response.on_hover_text(control_state.popover_text());
        } else if chip.chevron {
            response = response.on_hover_text("Choose the board for this window, and see the state of Device Sync.");
        }
        response.widget_info(|| {
            let mut spoken = format!("Device Sync: {}", control_state.toolbar_label());
            if let Some(status) = chip.status.as_ref().filter(|s| s.tone == ChipTone::Reading) {
                spoken.push_str(", hub latency ");
                spoken.push_str(&status.text);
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

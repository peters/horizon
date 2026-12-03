//! Device Sync popover route selection and frame dispatcher.

mod advanced;
mod choose_role;
mod widgets;

use egui::{Context, Key};
use horizon_core::SyncMode;

use super::{SyncStatusInput, SyncVisualState};
use crate::app::HorizonApp;

pub(in crate::app::sync) const POPOVER_WIDTH: f32 = 352.0;
pub(in crate::app::sync) const GUIDED_POPOVER_WIDTH: f32 = 400.0;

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
        app.sync.flags[3] = false;
        app.sync.draft.popover_view = SyncPopoverView::Auto;
        return;
    }
    let route = resolve_popover_route(app.sync_popover_route_input());
    match route {
        SyncPopoverRoute::ChooseRole => choose_role::show_choose_role_popover(app, ctx),
        // Home screens H2/H3 (W10b) and away screens A1/A3 (W11) plug in here; fall back cleanly until merged.
        SyncPopoverRoute::Advanced
        | SyncPopoverRoute::Home
        | SyncPopoverRoute::ConnectHome
        | SyncPopoverRoute::ConnectedAway => advanced::show_advanced_sync_popover(app, ctx),
    }
}

impl HorizonApp {
    pub(in crate::app::sync) fn sync_popover_route_input(&self) -> SyncPopoverRouteInput {
        let sc = &self.template_config.sync;
        let legacy_runtime = sc.mode == SyncMode::Off
            && (self.sync.flags[0] || self.sync.pub_sub.0.is_some() || self.sync.pub_sub.1.is_some());
        SyncPopoverRouteInput {
            guided_setup: sc.effective_guided_setup(),
            requested: self.sync.draft.popover_view,
            home_mode_active: self.sync.is_home_mode_active(&self.template_config),
            has_saved_homes: !sc.homes.is_empty(),
            away_connected: sc.mode == SyncMode::Away && (sc.active_home().is_some() || self.sync.has_active_runtime()),
            legacy_hub_configured: sc.is_advanced_hub_configured() || legacy_runtime,
        }
    }
}

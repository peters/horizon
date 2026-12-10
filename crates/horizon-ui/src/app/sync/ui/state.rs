//! Device Sync toolbar control states, banner classification (`A4` / `SYNC-50`),
//! and dynamic toolbar button width sizing.

use horizon_core::sync::{SyncConnectionFailure, SyncMode};

use super::SyncVisualState;
use crate::app::HorizonApp;
use crate::app::sync::board_mode::BoardViewMode;

pub(in crate::app::sync) const MIN_TOOLBAR_SYNC_WIDTH: f32 = 86.0;
pub(in crate::app::sync) const MAX_TOOLBAR_SYNC_WIDTH: f32 = 220.0;
pub(in crate::app::sync) const TOOLBAR_SYNC_CHROME_PAD: f32 = 34.0;
#[cfg(test)]
const TOOLBAR_CHAR_ESTIMATE_PX: f32 = 6.8;

pub(in crate::app::sync) const REFUSED_PAIRING_CODE_TEXT: &str =
    "This code does not work. Make a new code on the home.";
pub(in crate::app::sync) const REMOVED_DEVICE_TEXT: &str = "The home removed this device. Pair again to connect.";

/// All eight user-facing control states from screen `A4` (`SYNC-50`) plus generic error fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app::sync) enum SyncControlState {
    NotSetUp,
    Connecting,
    Home { online_devices: usize },
    ConnectedHome { home_name: String },
    HomeOffline { home_name: String },
    RefusedPairingCode,
    RemovedDevice,
    Unreachable { home_name: String },
    OtherError { message: String },
}

/// The three `A4` banners rendered below the Device Sync popover header, plus an inline error notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app::sync) enum SyncBannerKind {
    UnreachableHome { home_name: String },
    HomeOffline { home_name: String },
    TailscaleOffOnHome,
    ErrorMessage { message: String },
}

#[derive(Clone, Copy, Debug)]
pub(in crate::app::sync) struct SyncControlInput<'a> {
    pub mode: SyncMode,
    pub busy: bool,
    pub configured: bool,
    pub online: bool,
    pub home_service_active: bool,
    pub home_online_devices: usize,
    pub home_tailscale_online: bool,
    pub had_live_remote_session: bool,
    pub remote_home_name: Option<&'a str>,
    pub remote_home_online: Option<bool>,
    pub failure: Option<&'a SyncConnectionFailure>,
    pub raw_error: Option<&'a str>,
}

impl SyncControlState {
    #[must_use]
    pub(in crate::app::sync) const fn visual_state(&self) -> SyncVisualState {
        match self {
            Self::NotSetUp | Self::HomeOffline { .. } => SyncVisualState::Offline,
            Self::Connecting => SyncVisualState::Connecting,
            Self::Home { .. } | Self::ConnectedHome { .. } => SyncVisualState::Online,
            Self::RefusedPairingCode | Self::RemovedDevice | Self::Unreachable { .. } | Self::OtherError { .. } => {
                SyncVisualState::Error
            }
        }
    }

    #[must_use]
    pub(in crate::app::sync) fn toolbar_label(&self) -> String {
        match self {
            Self::NotSetUp => "Sync".into(),
            Self::Connecting => "Sync...".into(),
            Self::Home { online_devices: 0 } => "Home".into(),
            Self::Home { online_devices } => format!("Home · {online_devices}"),
            Self::ConnectedHome { home_name } => home_name.clone(),
            Self::HomeOffline { home_name } => format!("{home_name} · Offline"),
            Self::RefusedPairingCode | Self::RemovedDevice | Self::Unreachable { .. } | Self::OtherError { .. } => {
                "Sync · Error".into()
            }
        }
    }

    #[must_use]
    pub(in crate::app::sync) fn popover_pill_label(&self) -> String {
        match self {
            Self::NotSetUp => "Not set up".into(),
            Self::Connecting => "Connecting...".into(),
            Self::Home { online_devices: 0 } => "Home".into(),
            Self::Home { online_devices } => format!("Home · {online_devices} online"),
            Self::ConnectedHome { .. } => "Connected".into(),
            Self::HomeOffline { .. } => "Offline".into(),
            Self::RefusedPairingCode | Self::RemovedDevice | Self::Unreachable { .. } | Self::OtherError { .. } => {
                "Error".into()
            }
        }
    }

    #[must_use]
    pub(in crate::app::sync) fn popover_text(&self) -> String {
        match self {
            Self::NotSetUp => "No home and no pairing. Horizon starts no sync thread and writes no sync file.".into(),
            Self::Connecting => "Pairing or a reconnect is in progress.".into(),
            Self::Home { .. } => "On the home. The number is the count of online devices.".into(),
            Self::ConnectedHome { .. } => "On an away device. The label is the name of the home.".into(),
            Self::HomeOffline { .. } => "The board stays, with the last output of each panel.".into(),
            Self::RefusedPairingCode => REFUSED_PAIRING_CODE_TEXT.into(),
            Self::RemovedDevice => REMOVED_DEVICE_TEXT.into(),
            Self::Unreachable { home_name } => {
                format!("Cannot reach {home_name}. Make sure that Tailscale is on.")
            }
            Self::OtherError { message } => message.clone(),
        }
    }
}

#[must_use]
pub(in crate::app::sync) fn resolve_control_state(
    input: &SyncControlInput<'_>,
) -> (SyncControlState, Option<SyncBannerKind>) {
    if !input.configured
        && !input.busy
        && !input.home_service_active
        && input.failure.is_none()
        && clean_non_empty(input.raw_error).is_none()
    {
        return (SyncControlState::NotSetUp, None);
    }
    if input.busy {
        return (SyncControlState::Connecting, None);
    }
    if input.home_service_active || input.mode == SyncMode::Home {
        let tailscale_banner = (!input.home_tailscale_online).then_some(SyncBannerKind::TailscaleOffOnHome);
        if let Some(err) = clean_non_empty(input.raw_error) {
            return (
                SyncControlState::OtherError {
                    message: err.to_string(),
                },
                Some(SyncBannerKind::ErrorMessage {
                    message: err.to_string(),
                }),
            );
        }
        if !input.online {
            return (SyncControlState::Connecting, tailscale_banner);
        }
        return (
            SyncControlState::Home {
                online_devices: input.home_online_devices,
            },
            tailscale_banner,
        );
    }

    let home_name = clean_non_empty(input.remote_home_name).unwrap_or("home").to_string();

    if let Some(failure) = input.failure {
        return resolve_failure_state(failure, &home_name, input.had_live_remote_session);
    }

    if let Some(err) = clean_non_empty(input.raw_error) {
        return (
            SyncControlState::OtherError {
                message: err.to_string(),
            },
            Some(SyncBannerKind::ErrorMessage {
                message: err.to_string(),
            }),
        );
    }

    if input.online {
        if input.remote_home_online == Some(false) {
            return (
                SyncControlState::HomeOffline {
                    home_name: home_name.clone(),
                },
                Some(SyncBannerKind::HomeOffline { home_name }),
            );
        }
        return (SyncControlState::ConnectedHome { home_name }, None);
    }

    if input.had_live_remote_session || input.remote_home_online == Some(false) {
        return (
            SyncControlState::HomeOffline {
                home_name: home_name.clone(),
            },
            Some(SyncBannerKind::HomeOffline { home_name }),
        );
    }

    (SyncControlState::Connecting, None)
}

fn resolve_failure_state(
    failure: &SyncConnectionFailure,
    home_name: &str,
    had_live_remote_session: bool,
) -> (SyncControlState, Option<SyncBannerKind>) {
    match failure {
        SyncConnectionFailure::RefusedPairingCode => (
            SyncControlState::RefusedPairingCode,
            Some(SyncBannerKind::ErrorMessage {
                message: REFUSED_PAIRING_CODE_TEXT.into(),
            }),
        ),
        SyncConnectionFailure::RemovedDevice => (
            SyncControlState::RemovedDevice,
            Some(SyncBannerKind::ErrorMessage {
                message: REMOVED_DEVICE_TEXT.into(),
            }),
        ),
        SyncConnectionFailure::Unreachable if had_live_remote_session => (
            SyncControlState::HomeOffline {
                home_name: home_name.to_string(),
            },
            Some(SyncBannerKind::HomeOffline {
                home_name: home_name.to_string(),
            }),
        ),
        SyncConnectionFailure::Unreachable => (
            SyncControlState::Unreachable {
                home_name: home_name.to_string(),
            },
            Some(SyncBannerKind::UnreachableHome {
                home_name: home_name.to_string(),
            }),
        ),
        SyncConnectionFailure::Other(msg) => (
            SyncControlState::OtherError { message: msg.clone() },
            Some(SyncBannerKind::ErrorMessage { message: msg.clone() }),
        ),
    }
}

#[must_use]
pub(in crate::app::sync) fn toolbar_sync_width_for_text(text_width: f32) -> f32 {
    (text_width + TOOLBAR_SYNC_CHROME_PAD)
        .ceil()
        .clamp(MIN_TOOLBAR_SYNC_WIDTH, MAX_TOOLBAR_SYNC_WIDTH)
}

#[cfg(test)]
#[must_use]
pub(in crate::app::sync) fn estimate_toolbar_sync_width(label: &str) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let estimated = (label.chars().count() as f32) * TOOLBAR_CHAR_ESTIMATE_PX;
    toolbar_sync_width_for_text(estimated)
}

fn clean_non_empty(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

fn non_loopback_url_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let after_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let authority = after_scheme.split('/').next().unwrap_or("");
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let clean = host.trim();
    if clean.is_empty() || matches!(clean, "127.0.0.1" | "::1" | "localhost") {
        None
    } else {
        Some(clean.to_string())
    }
}

#[must_use]
pub(in crate::app::sync) fn awaiting_home_canvas_text(state: &SyncControlState, home_name: &str) -> String {
    match state {
        SyncControlState::HomeOffline { home_name } => format!("{home_name} is offline"),
        SyncControlState::Unreachable { home_name } => format!("Cannot reach {home_name}"),
        SyncControlState::RefusedPairingCode => REFUSED_PAIRING_CODE_TEXT.into(),
        SyncControlState::RemovedDevice => REMOVED_DEVICE_TEXT.into(),
        SyncControlState::OtherError { message } if !message.trim().is_empty() => message.clone(),
        _ => format!("Connecting to {home_name}\u{2026}"),
    }
}

impl HorizonApp {
    pub(in crate::app) fn awaiting_home_canvas_status(&self) -> Option<String> {
        let home_id = self.sync.board_mode.awaiting_home.as_deref()?;
        let home_name = self
            .template_config
            .sync
            .homes
            .iter()
            .find(|home| home.id == home_id)
            .and_then(|home| clean_non_empty(Some(home.name.as_str())))
            .unwrap_or(home_id);
        let (state, _) = self.sync_control_state();
        Some(awaiting_home_canvas_text(&state, home_name))
    }

    pub(in crate::app::sync) fn sync_control_state(&self) -> (SyncControlState, Option<SyncBannerKind>) {
        let sc = &self.template_config.sync;
        let (local_nid, _, _) = sc.effective_identity();
        let (home_service_active, home_online_devices, home_tailscale_online) = self.sync.home_status_snapshot();
        let configured = self.sync.has_active_runtime() || (sc.effective_enabled() && sc.mode == SyncMode::Home);
        let active_err = self.sync.active_error();
        let active_failure = self.sync.active_failure();
        let (remote_home_name, remote_home_online) = self.resolve_remote_home_status(&local_nid);

        if sc.mode == SyncMode::Off
            && !home_service_active
            && sc.publish_local
            && !sc.subscribe_remote
            && self.sync.is_online()
            && active_err.is_none()
            && active_failure.is_none()
            && remote_home_name.is_none()
        {
            return (SyncControlState::Home { online_devices: 0 }, None);
        }

        let awaiting_connecting = self.sync.board_mode.awaiting_home.is_some()
            && active_failure.is_none()
            && active_err.is_none()
            && remote_home_online != Some(false);

        resolve_control_state(&SyncControlInput {
            mode: sc.mode,
            busy: self.sync.flags[0] || awaiting_connecting,
            configured,
            online: self.sync.is_online(),
            home_service_active,
            home_online_devices,
            home_tailscale_online,
            had_live_remote_session: self.sync.had_live_remote_session,
            remote_home_name: remote_home_name.as_deref(),
            remote_home_online,
            failure: active_failure.as_ref(),
            raw_error: active_err.as_deref(),
        })
    }

    fn resolve_remote_home_status(&self, local_nid: &str) -> (Option<String>, Option<bool>) {
        let sc = &self.template_config.sync;
        let remote_nodes: Vec<_> = self
            .sync
            .cached_summary
            .as_ref()
            .map(|sum| sum.nodes.iter().filter(|n| n.node_id != local_nid).collect::<Vec<_>>())
            .unwrap_or_default();

        let remote_online = (!remote_nodes.is_empty()).then(|| remote_nodes.iter().any(|n| n.online));
        let summary_name = match self.board_view_mode() {
            BoardViewMode::RemoteNode(active_nid) => remote_nodes.iter().find(|n| n.node_id == *active_nid),
            BoardViewMode::Local => None,
        }
        .or_else(|| remote_nodes.iter().find(|n| n.online))
        .or_else(|| remote_nodes.first())
        .map(|n| {
            let trimmed = n.display_name.trim();
            if trimmed.is_empty() {
                n.node_id.clone()
            } else {
                trimmed.to_string()
            }
        });

        let active_home_name = sc
            .active_home()
            .and_then(|home| clean_non_empty(Some(home.name.as_str())).map(str::to_string));
        let url_host = sc.resolved_hub_url().as_deref().and_then(non_loopback_url_host);
        let resolved_name = active_home_name.or(summary_name).or(url_host);
        (resolved_name, remote_online)
    }
}

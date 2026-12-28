//! Cached Home UI state, redacted active pairing code model, and relative time/address formatting.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_core::stories::{StoryActionHandle, StoryFeed, StoryPullRequestSink};
use horizon_core::sync::{
    AgentModelReader, DEFAULT_HUB_PORT, DEFAULT_PAIRING_TTL_MS, HomePairedDevice, HomePairingCode,
    HomeTailnetDiscovery, HomeTailscaleStatus, PairingQrMatrix, SHORT_PAIRING_CODE_CHARS, SyncDeviceRole,
    SyncHomeService, SyncInputOutcome, SyncNodeCatalog, TailscaleRecoveryAction, TailscaleRecoveryOutcome,
    format_pairing_link, normalize_pairing_code,
};
use horizon_core::{Config, SyncMode};
use zeroize::Zeroizing;

use crate::app::sync::OldPair;
use crate::app::sync::ui::PairingQrCache;
use crate::home_cli::format::{HomeStatusView, endpoint_and_link};

pub(super) const FLAG_STARTING: u8 = 1 << 0;
pub(super) const FLAG_CREATING_CODE: u8 = 1 << 1;
pub(super) const FLAG_REFRESHING: u8 = 1 << 2;
pub(super) const FLAG_SHOW_ADD: u8 = 1 << 3;
pub(super) const FLAG_CONFIRM_STOP: u8 = 1 << 4;
pub(super) const FLAG_AUTO_STARTED: u8 = 1 << 5;
pub(super) const FLAG_SERVICE_ONLINE: u8 = 1 << 6;
pub(super) const FLAG_PENDING_OUTPUT: u8 = 1 << 7;

#[derive(Clone, Debug)]
pub(in crate::app::sync) struct HomeStartOverrides {
    pub port: u16,
    pub tailnet_ips: Option<Vec<IpAddr>>,
    pub device_name: Option<String>,
    pub dns_name: Option<String>,
    pub tailscale_status_override: Option<HomeTailscaleStatus>,
}

impl Default for HomeStartOverrides {
    fn default() -> Self {
        Self {
            port: DEFAULT_HUB_PORT,
            tailnet_ips: None,
            device_name: None,
            dns_name: None,
            tailscale_status_override: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app::sync) struct PreviousAwayBoardSnapshot {
    pub enabled: bool,
    pub mode: SyncMode,
    pub active_home_id: Option<String>,
}

#[derive(Clone)]
pub(in crate::app::sync) struct ActiveHomeCode {
    pub code_id: String,
    pub canonical_code: Zeroizing<String>,
    pub pairing_link: Zeroizing<String>,
    pub qr_matrix: Option<PairingQrMatrix>,
    pub role: SyncDeviceRole,
    pub issued_at: Instant,
    pub ttl: Duration,
    baseline_created: HashMap<String, u64>,
}

impl fmt::Debug for ActiveHomeCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActiveHomeCode")
            .field("code_id", &self.code_id)
            .field("canonical_code", &"[REDACTED]")
            .field("pairing_link", &"[REDACTED]")
            .field("role", &self.role)
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

impl ActiveHomeCode {
    pub(super) fn from_issued(
        status: &HomeStatusView,
        issued: HomePairingCode,
        baseline_devices: &[HomePairedDevice],
    ) -> Self {
        let normalized = Zeroizing::new(
            normalize_pairing_code(issued.code())
                .unwrap_or_else(|_| issued.code().replace('-', "").to_ascii_uppercase()),
        );
        let link_str = Zeroizing::new(
            endpoint_and_link(status, issued.code()).map_or_else(|_| String::new(), |(_, l)| format_pairing_link(&l)),
        );
        let qr_matrix = (!link_str.is_empty())
            .then(|| PairingQrMatrix::encode(link_str.as_str()).ok())
            .flatten();
        let ttl_ms = issued
            .expires_at_ms
            .saturating_sub(status.now_ms)
            .clamp(1_000, DEFAULT_PAIRING_TTL_MS);
        let baseline_created = baseline_devices
            .iter()
            .map(|d| (d.device_id.clone(), d.created_at_ms))
            .collect();
        Self {
            code_id: issued.code_id,
            canonical_code: normalized,
            pairing_link: link_str,
            qr_matrix,
            role: issued.role,
            issued_at: Instant::now(),
            ttl: Duration::from_millis(ttl_ms),
            baseline_created,
        }
    }

    #[must_use]
    pub(in crate::app::sync) fn eight_chars(&self) -> [char; SHORT_PAIRING_CODE_CHARS] {
        let mut out = ['·'; SHORT_PAIRING_CODE_CHARS];
        for (slot, ch) in out.iter_mut().zip(self.canonical_code.chars()) {
            *slot = ch;
        }
        out
    }

    #[must_use]
    pub(in crate::app::sync) fn remaining(&self, now: Instant) -> Duration {
        self.ttl.saturating_sub(now.saturating_duration_since(self.issued_at))
    }

    #[must_use]
    pub(in crate::app::sync) fn fraction_remaining(&self, now: Instant) -> f32 {
        (self.remaining(now).as_secs_f32() / self.ttl.as_secs_f32().max(1.0)).clamp(0.0, 1.0)
    }

    #[must_use]
    pub(in crate::app::sync) fn was_redeemed_in(&self, devices: &[HomePairedDevice]) -> bool {
        devices
            .iter()
            .any(|d| self.baseline_created.get(&d.device_id) != Some(&d.created_at_ms))
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default)]
enum TestHealthOverride {
    #[default]
    Live,
    Fixed(Option<horizon_core::sync::HomeHealth>),
}

#[derive(Default)]
pub(in crate::app::sync) struct HomeUiState {
    bits: u8,
    pub selected_role: SyncDeviceRole,
    pub snapshot: Option<HomeStatusView>,
    pub active_code: Option<ActiveHomeCode>,
    pub pairing_qr: PairingQrCache,
    pub copied_until: Option<Instant>,
    pub revoking_ids: HashSet<String>,
    pub tailscale_probing: bool,
    pub tailscale_last_probe: Option<Instant>,
    pub tailscale_recovering: bool,
    pub tailscale_manual_hint: Option<(String, String)>,
    pub tailscale_pending_open_url: Option<String>,
    pub prev_away_config: Option<PreviousAwayBoardSnapshot>,
    pub(super) probed_tailscale_status: Option<HomeTailscaleStatus>,
    pub(super) last_rebind_ips: Option<Vec<IpAddr>>,
    pub(super) pending_tailnet_rebind: bool,
    pub(super) pending_away_rollback: bool,
    pub(super) last_refresh: Option<Instant>,
    pub(super) last_service_error: Option<String>,
    pub(in crate::app::sync) pending_catalog: Option<SyncNodeCatalog>,
    #[cfg(target_os = "linux")]
    pub(super) desktop: Option<super::desktop::DesktopShare>,
    pub(super) start_gen: Option<u64>,
    pub(super) code_gen: Option<u64>,
    pub(super) refresh_gen: Option<u64>,
    pub(super) probe_gen: Option<u64>,
    pub(super) recover_gen: Option<u64>,
    pub start_overrides: HomeStartOverrides,
    pub story_pull_requests: Option<StoryPullRequestSink>,
    pub story_feed: Option<StoryFeed>,
    pub story_actions: Option<StoryActionHandle>,
    #[cfg(test)]
    health_override: TestHealthOverride,
}

impl HomeUiState {
    #[must_use]
    pub(super) const fn has(&self, mask: u8) -> bool {
        (self.bits & mask) != 0
    }

    pub(super) fn set(&mut self, mask: u8, on: bool) {
        if on {
            self.bits |= mask;
        } else {
            self.bits &= !mask;
        }
    }

    #[must_use]
    pub(in crate::app::sync) const fn is_starting(&self) -> bool {
        self.has(FLAG_STARTING)
    }

    #[must_use]
    pub(in crate::app::sync) const fn is_creating_code(&self) -> bool {
        self.has(FLAG_CREATING_CODE)
    }

    #[must_use]
    pub(in crate::app::sync) const fn show_add_device(&self) -> bool {
        self.has(FLAG_SHOW_ADD)
    }

    pub(in crate::app::sync) fn set_show_add_device(&mut self, show: bool) {
        self.set(FLAG_SHOW_ADD, show);
    }

    #[must_use]
    pub(in crate::app::sync) const fn confirm_stop(&self) -> bool {
        self.has(FLAG_CONFIRM_STOP)
    }

    pub(in crate::app::sync) fn set_confirm_stop(&mut self, confirm: bool) {
        self.set(FLAG_CONFIRM_STOP, confirm);
    }

    #[must_use]
    pub(in crate::app::sync) const fn service_online(&self) -> bool {
        self.has(FLAG_SERVICE_ONLINE)
    }

    #[must_use]
    pub(in crate::app::sync) fn service_error(&self) -> Option<String> {
        self.last_service_error.clone()
    }

    #[must_use]
    pub(in crate::app::sync) fn online_device_count(&self) -> usize {
        self.snapshot
            .as_ref()
            .map_or(0, |s| s.devices.iter().filter(|d| d.online).count())
    }

    #[must_use]
    pub(in crate::app::sync) fn invitation_ready(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| s.tailnet_reachable)
    }

    #[must_use]
    pub(in crate::app::sync) fn tailscale_status(&self) -> Option<&HomeTailscaleStatus> {
        self.snapshot.as_ref().map(|s| &s.tailscale_status)
    }

    pub(in crate::app::sync) fn take_pending_open_url(&mut self) -> Option<String> {
        self.tailscale_pending_open_url.take()
    }

    #[must_use]
    pub(super) const fn tailscale_probe_disabled(&self) -> bool {
        self.start_overrides.tailscale_status_override.is_some() || self.start_overrides.tailnet_ips.is_some()
    }

    pub(super) fn preserve_probed_status(&self, status: &mut HomeStatusView) {
        if !status.tailnet_reachable
            && let Some(probed) = &self.probed_tailscale_status
        {
            status.tailscale_status = probed.clone();
        }
        #[cfg(test)]
        if let TestHealthOverride::Fixed(health_override) = self.health_override {
            status.health = health_override;
        }
    }

    #[cfg(test)]
    pub(in crate::app::sync) fn set_test_health(&mut self, health: Option<horizon_core::sync::HomeHealth>) {
        self.health_override = TestHealthOverride::Fixed(health);
    }

    pub(super) fn update_live_health(&mut self, live: Option<horizon_core::sync::HomeHealth>) {
        #[cfg(test)]
        if matches!(self.health_override, TestHealthOverride::Fixed(_)) {
            return;
        }
        if let Some(snap) = &mut self.snapshot {
            snap.health = live;
        }
    }

    pub(super) fn apply_tailscale_probe(&mut self, discovery: HomeTailnetDiscovery) {
        self.tailscale_last_probe = Some(Instant::now());
        let needs_rebind = self.snapshot.as_ref().is_some_and(|s| !s.tailnet_reachable);
        if needs_rebind && discovery.tailscale_status.is_ready() && !discovery.tailnet_ips.is_empty() {
            if self.last_rebind_ips.as_deref() != Some(discovery.tailnet_ips.as_slice()) {
                self.last_rebind_ips = Some(discovery.tailnet_ips);
                self.pending_tailnet_rebind = true;
                self.probed_tailscale_status = None;
                self.tailscale_manual_hint = None;
                self.tailscale_pending_open_url = None;
            }
            return;
        }
        if needs_rebind {
            self.last_rebind_ips = None;
            self.probed_tailscale_status = Some(discovery.tailscale_status.clone());
            if let Some(snap) = &mut self.snapshot {
                snap.tailscale_status = discovery.tailscale_status;
                snap.tailscale_online = discovery.tailscale_online;
                if discovery.dns_name.is_some() {
                    snap.dns_name = discovery.dns_name;
                }
            }
        }
    }

    pub(super) fn apply_tailscale_recovery(&mut self, outcome: TailscaleRecoveryOutcome) {
        match outcome {
            TailscaleRecoveryOutcome::Launched => {
                self.tailscale_manual_hint = None;
                self.tailscale_pending_open_url = None;
                self.tailscale_last_probe = None;
            }
            TailscaleRecoveryOutcome::OpenUrl(url) => {
                self.tailscale_manual_hint = None;
                self.tailscale_pending_open_url = Some(url);
                self.tailscale_last_probe = None;
            }
            TailscaleRecoveryOutcome::ManualCommand { command, reason } => {
                self.tailscale_manual_hint = Some((command, reason));
                self.tailscale_pending_open_url = None;
            }
        }
    }

    pub(super) fn sync_selected_role_to_active_code(&mut self) {
        self.selected_role = self.active_code.as_ref().map_or(SyncDeviceRole::Full, |c| c.role);
    }

    #[must_use]
    pub(in crate::app::sync) fn effective_role(&self) -> SyncDeviceRole {
        let role = if self.is_creating_code() {
            self.selected_role
        } else {
            self.active_code.as_ref().map_or(self.selected_role, |c| c.role)
        };
        match role {
            SyncDeviceRole::ViewAndApprove => SyncDeviceRole::ViewAndApprove,
            SyncDeviceRole::Full | SyncDeviceRole::Unspecified => SyncDeviceRole::Full,
        }
    }

    pub(in crate::app::sync) fn set_active_code(&mut self, code: Option<ActiveHomeCode>) {
        self.active_code = code;
        self.pairing_qr.clear();
    }

    pub(in crate::app::sync) fn clear_active_code(&mut self) {
        self.active_code = None;
        self.copied_until = None;
        self.pairing_qr.clear();
    }

    pub(in crate::app::sync) fn prune_expired_qr(&mut self, now: Instant) {
        let expired = self.active_code.as_ref().is_none_or(|c| c.remaining(now).is_zero());
        if expired {
            if let Some(code) = &mut self.active_code {
                code.qr_matrix = None;
            }
            self.pairing_qr.clear();
        }
    }

    pub(super) fn reset_after_stop(&mut self) {
        let start_overrides = self.start_overrides.clone();
        let story_pull_requests = self.story_pull_requests.clone();
        let story_feed = self.story_feed.clone();
        let story_actions = self.story_actions.clone();
        #[cfg(test)]
        let health_override = self.health_override;
        *self = Self {
            selected_role: SyncDeviceRole::Full,
            start_overrides,
            story_pull_requests,
            story_feed,
            story_actions,
            #[cfg(test)]
            health_override,
            ..Self::default()
        };
    }

    pub(super) fn apply_snapshot(&mut self, mut status: HomeStatusView) {
        self.preserve_probed_status(&mut status);
        if self
            .active_code
            .as_ref()
            .is_some_and(|code| code.was_redeemed_in(&status.devices))
        {
            self.clear_active_code();
            self.set(FLAG_SHOW_ADD, false);
        } else if status.devices.is_empty() && self.active_code.is_some() {
            self.set(FLAG_SHOW_ADD, true);
        }
        self.revoking_ids
            .retain(|id| status.devices.iter().any(|d| &d.device_id == id));
        self.snapshot = Some(status);
        self.last_refresh = Some(Instant::now());
    }

    pub(in crate::app::sync) fn clear_inflight_flags(&mut self) {
        self.start_gen = None;
        self.code_gen = None;
        self.refresh_gen = None;
        self.probe_gen = None;
        self.recover_gen = None;
        self.tailscale_probing = false;
        self.tailscale_recovering = false;
        self.pending_tailnet_rebind = false;
        self.revoking_ids.clear();
        self.set(FLAG_STARTING | FLAG_CREATING_CODE | FLAG_REFRESHING, false);
    }
}

pub(in crate::app::sync) enum HomeWorkerOp {
    Start {
        generation: u64,
        old_pair: OldPair,
        old_home: Option<Arc<Mutex<SyncHomeService>>>,
        root: PathBuf,
        cfg: Box<Config>,
        explicit_setup: bool,
        overrides: Box<HomeStartOverrides>,
        story_pull_requests: Option<StoryPullRequestSink>,
        story_feed: Option<StoryFeed>,
        story_actions: Option<StoryActionHandle>,
    },
    CreateCode {
        generation: u64,
        service: Arc<Mutex<SyncHomeService>>,
        role: SyncDeviceRole,
    },
    Refresh {
        generation: u64,
        service: Arc<Mutex<SyncHomeService>>,
    },
    Revoke {
        generation: u64,
        service: Arc<Mutex<SyncHomeService>>,
        device_id: String,
    },
    Stop {
        service: Arc<Mutex<SyncHomeService>>,
    },
    CompleteBoardAction {
        service: Arc<Mutex<SyncHomeService>>,
        device_id: String,
        input_seq: u64,
        outcome: SyncInputOutcome,
        detail: String,
    },
    ProbeTailscale {
        generation: u64,
    },
    RecoverTailscale {
        generation: u64,
        action: TailscaleRecoveryAction,
    },
}

pub(in crate::app::sync) struct HomeStartedPayload {
    pub service: Arc<Mutex<SyncHomeService>>,
    pub model_reader: Option<AgentModelReader>,
    pub status: HomeStatusView,
    pub initial_code: Option<ActiveHomeCode>,
}

pub(in crate::app::sync) enum HomeWorkerEvent {
    Started {
        generation: u64,
        result: Result<Box<HomeStartedPayload>, String>,
    },
    CodeCreated {
        generation: u64,
        result: Result<Box<(HomeStatusView, ActiveHomeCode)>, String>,
    },
    Refreshed {
        generation: u64,
        result: Result<Box<HomeStatusView>, String>,
    },
    Revoked {
        generation: u64,
        device_id: String,
        result: Result<Box<HomeStatusView>, String>,
    },
    TailscaleProbed {
        generation: u64,
        discovery: HomeTailnetDiscovery,
    },
    TailscaleRecovered {
        generation: u64,
        outcome: TailscaleRecoveryOutcome,
    },
}

#[must_use]
pub(in crate::app::sync) fn display_home_address(status: &HomeStatusView) -> String {
    let dns = status
        .dns_name
        .as_deref()
        .map(|d| d.trim().trim_end_matches('.'))
        .filter(|d| !d.is_empty());
    let raw_host = if status.tailscale_online {
        dns.map(str::to_owned)
            .or_else(|| {
                status
                    .tailnet_ips
                    .iter()
                    .find(|ip| ip.is_ipv4())
                    .map(ToString::to_string)
            })
            .or_else(|| status.tailnet_ips.first().map(ToString::to_string))
            .unwrap_or_else(|| "127.0.0.1".to_owned())
    } else {
        "127.0.0.1".to_owned()
    };
    let host = if raw_host.contains(':') && !raw_host.starts_with('[') {
        format!("[{raw_host}]")
    } else {
        raw_host
    };
    match status.listen_port {
        0 | DEFAULT_HUB_PORT => host,
        port => format!("{host}:{port}"),
    }
}

#[must_use]
pub(in crate::app::sync) fn format_home_device_last_seen(now_ms: u64, last_seen_ms: u64) -> String {
    if last_seen_ms == 0 {
        return "Last seen never".to_owned();
    }
    let elapsed_ms = now_ms.saturating_sub(last_seen_ms);
    let (count, unit) = if elapsed_ms < 60_000 {
        return "Last seen just now".to_owned();
    } else if elapsed_ms < 3_600_000 {
        (elapsed_ms / 60_000, "minute")
    } else if elapsed_ms < 86_400_000 {
        (elapsed_ms / 3_600_000, "hour")
    } else {
        (elapsed_ms / 86_400_000, "day")
    };
    let suffix = if count == 1 { "" } else { "s" };
    format!("Last seen {count} {unit}{suffix} ago")
}

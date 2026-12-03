//! Off-UI-thread away discovery, pairing redemption, and active-home subscriber bootstrap.

use std::net::{SocketAddr, ToSocketAddrs as _};
use std::path::Path;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::sync::{
    DEFAULT_HUB_PORT, DEFAULT_PROBE_TIMEOUT, DEFAULT_SYNC_DISCOVERY_PORT, DiscoveredHome, MAX_LABEL_CHARS, PairingLink,
    ParsedPairingInput, SavedHome, SyncBoardSummary, SyncDeviceRole, SyncHomeDiscovery, SyncMode, SyncRole,
    SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, normalize_home_ws_url, parse_pairing_input,
    probe_home_endpoint, sanitize_label,
};
use horizon_core::{Config, SyncConfig, current_unix_millis};
use zeroize::Zeroizing;

use super::ui::SyncDraft;
use super::ui::popover::{SyncPopoverView, friendly_away_error};
use super::{CtrlOp, POLL_STEP, RECONN_MAX, RECONN_MIN, StartPairResult};
use crate::app::HorizonApp;

const DISCOVERY_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const FAST_PAIR_PROBE_TIMEOUT: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(in crate::app::sync) struct AwayConnectDraft {
    pub pairing_input: Zeroizing<String>,
    pub selected_discovered_url: Option<String>,
    pub use_manual_address: bool,
    pub manual_address: String,
    pub device_name: String,
    pub return_view: SyncPopoverView,
    pub form_error: Option<String>,
}

pub(in crate::app) struct AwayPairRequest {
    pub home_id: String,
    pub ws_url: String,
    pub fallback_addr: Option<SocketAddr>,
    pub initial_name: String,
    pub name_from_discovery: bool,
    pub device_name: String,
    pub code: Zeroizing<String>,
}

pub(in crate::app::sync) struct PendingAwayPair {
    pub home_id: String,
    pub ws_url: String,
    pub resolved_name: String,
    pub device_name: String,
}

#[derive(Default)]
pub(in crate::app::sync) struct AwayUiController {
    pub draft: AwayConnectDraft,
    discovery: SyncHomeDiscovery,
    last_discovery_at: Option<Instant>,
    pub pending_pair: Option<PendingAwayPair>,
    #[cfg(test)]
    injected_homes: Option<Vec<DiscoveredHome>>,
}

impl AwayUiController {
    #[must_use]
    pub fn discovered_homes(&self) -> &[DiscoveredHome] {
        #[cfg(test)]
        if let Some(homes) = &self.injected_homes {
            return homes.as_slice();
        }
        self.discovery.homes()
    }

    #[cfg(test)]
    pub fn set_discovered_homes_for_test(&mut self, homes: Option<Vec<DiscoveredHome>>) {
        self.injected_homes = homes;
        self.ensure_selected_discovered_home();
    }

    #[must_use]
    pub fn is_discovering(&self) -> bool {
        self.discovery.is_in_flight()
    }

    #[must_use]
    pub fn selected_discovered_home(&self) -> Option<&DiscoveredHome> {
        let homes = self.discovered_homes();
        self.draft
            .selected_discovered_url
            .as_deref()
            .and_then(|sel| homes.iter().find(|h| h.ws_url == sel))
            .or_else(|| homes.first())
    }

    pub fn ensure_selected_discovered_home(&mut self) {
        let sel = self.draft.selected_discovered_url.as_deref();
        if !sel.is_some_and(|u| self.discovered_homes().iter().any(|h| h.ws_url == u)) {
            self.draft.selected_discovered_url = self.discovered_homes().first().map(|h| h.ws_url.clone());
        }
    }

    pub fn on_pairing_input_changed(&mut self) {
        self.draft.form_error = None;
        let trimmed = self.draft.pairing_input.trim_ascii();
        let Some(link) = trimmed
            .get(..10)
            .filter(|p| p.eq_ignore_ascii_case("horizon://"))
            .and_then(|_| PairingLink::parse(trimmed).ok())
        else {
            return;
        };
        let link_ws = link.ws_hub_url(DEFAULT_HUB_PORT);
        let addr_display = link
            .port
            .map_or_else(|| link.host.clone(), |p| format!("{}:{p}", link.host));
        self.draft.pairing_input = Zeroizing::new(link.canonical_code().to_string());
        let matched = self
            .discovered_homes()
            .iter()
            .find(|d| discovered_matches_ws_url(d, &link_ws))
            .map(|d| d.ws_url.clone());
        self.draft.use_manual_address = matched.is_none();
        if let Some(ws_url) = matched {
            self.draft.selected_discovered_url = Some(ws_url);
        }
        self.draft.manual_address = addr_display;
    }

    #[must_use]
    pub fn can_submit_pair(&self) -> bool {
        let raw = self.draft.pairing_input.trim_ascii();
        if raw.is_empty() {
            return false;
        }
        if raw.get(..10).is_some_and(|p| p.eq_ignore_ascii_case("horizon://")) {
            return PairingLink::parse(raw).is_ok();
        }
        if self.draft.use_manual_address {
            !self.draft.manual_address.trim().is_empty()
        } else {
            self.selected_discovered_home().is_some()
        }
    }

    pub fn poll_discovery(&mut self, ctx: &Context, force: bool) {
        if self.discovery.poll() {
            self.ensure_selected_discovered_home();
        }
        #[cfg(test)]
        if self.injected_homes.is_some() {
            return;
        }
        let due = force
            || self
                .last_discovery_at
                .is_none_or(|t| t.elapsed() >= DISCOVERY_REFRESH_INTERVAL);
        if due && !self.discovery.is_in_flight() {
            self.last_discovery_at = Some(Instant::now());
            let wake_ctx = ctx.clone();
            self.discovery
                .start_refresh_with_wake(DEFAULT_SYNC_DISCOVERY_PORT, DEFAULT_PROBE_TIMEOUT, move || {
                    wake_ctx.request_repaint();
                });
        }
    }

    pub fn stop_popover_polls(&mut self) {
        if self.last_discovery_at.take().is_some() || self.discovery.is_in_flight() {
            self.discovery.cancel();
        }
    }
}

impl HorizonApp {
    pub(in crate::app::sync) fn open_connect_home_view(&mut self, return_view: SyncPopoverView) {
        self.sync.away.draft = AwayConnectDraft {
            device_name: self.template_config.sync.effective_identity().2,
            return_view,
            ..AwayConnectDraft::default()
        };
        self.sync.away.ensure_selected_discovered_home();
        self.sync.away.last_discovery_at = None;
        self.sync.draft.popover_view = SyncPopoverView::ConnectHome;
        self.sync.flags[3] = true;
    }

    pub(in crate::app::sync) fn submit_away_pair(&mut self, ctx: &Context) {
        let Ok(parsed) = parse_pairing_input(&self.sync.away.draft.pairing_input)
            .map_err(|err| self.sync.away.draft.form_error = Some(err.to_string()))
        else {
            return;
        };
        let (code, raw_addr, fallback_addr, initial_name, from_discovery) = match parsed {
            ParsedPairingInput::Link(link) => {
                let ws = link.ws_hub_url(DEFAULT_HUB_PORT);
                let disc = self
                    .sync
                    .away
                    .discovered_homes()
                    .iter()
                    .find(|d| discovered_matches_ws_url(d, &ws));
                let (nm, fd) = disc.map_or_else(|| (host_display_label(&link.host), false), |d| (d.name.clone(), true));
                (link.normalized_code(), ws, disc.map(|d| d.addr), nm, fd)
            }
            ParsedPairingInput::Code(code) if self.sync.away.draft.use_manual_address => {
                let addr = self.sync.away.draft.manual_address.trim().to_string();
                (code, addr.clone(), None, host_display_label(&addr), false)
            }
            ParsedPairingInput::Code(code) => {
                let Some(disc) = self.sync.away.selected_discovered_home().cloned() else {
                    self.sync.away.draft.form_error = Some("Select a home or type an address to connect.".into());
                    return;
                };
                (code, disc.ws_url, Some(disc.addr), disc.name, true)
            }
        };
        let (ws_url, home_id) =
            match normalize_home_ws_url(&raw_addr).and_then(|u| SavedHome::id_for_address(&u).map(|id| (u, id))) {
                Ok(pair) => pair,
                Err(err) => {
                    self.sync.away.draft.form_error = Some(err.to_string());
                    return;
                }
            };
        let raw_dev = self.sync.away.draft.device_name.trim();
        if raw_dev.chars().count() > MAX_LABEL_CHARS {
            self.sync.away.draft.form_error = Some(format!("Device name exceeds {MAX_LABEL_CHARS} characters"));
            return;
        }
        let cleaned_dev = sanitize_label(raw_dev, MAX_LABEL_CHARS);
        let device_name = if cleaned_dev.is_empty() {
            self.template_config.sync.effective_identity().2
        } else {
            cleaned_dev
        };
        if self.sync.cfg_gen.0.as_os_str().is_empty() {
            self.sync.cfg_gen.0 = self.session_store.home().root().to_path_buf();
        }
        self.sync.away.draft.pairing_input = Zeroizing::new(String::new());
        (
            self.sync.away.draft.form_error,
            self.sync.status_error,
            self.sync.cached_summary,
        ) = (None, None, None);
        self.sync.clear_mirrors(&mut self.board);
        self.sync.dismissed.clear();
        self.sync.dismissed_hydrated = false;
        self.sync.board_mode.reset_to_local();
        self.sync.away.pending_pair = Some(PendingAwayPair {
            home_id: home_id.clone(),
            ws_url: ws_url.clone(),
            resolved_name: initial_name.clone(),
            device_name: device_name.clone(),
        });
        let req = AwayPairRequest {
            home_id,
            ws_url,
            fallback_addr,
            initial_name,
            name_from_discovery: from_discovery,
            device_name,
            code,
        };
        self.sync.cfg_gen.2 = self.sync.cfg_gen.2.wrapping_add(1);
        (self.sync.flags[2], self.sync.cursors.1) = (false, None);
        let old = (self.sync.pub_sub.0.take(), self.sync.pub_sub.1.take());
        let op = CtrlOp::PairAwayHome(
            self.sync.cfg_gen.2,
            old,
            self.sync.cfg_gen.0.clone(),
            Box::new(self.template_config.clone()),
            Box::new(req),
        );
        self.sync.flags[0] = self.sync.send_op(Some(ctx), op);
    }

    pub(in crate::app::sync) fn poll_away_pair_progress(&mut self, ctx: &Context) {
        let (Some(pending), Some(sub)) = (self.sync.away.pending_pair.as_ref(), self.sync.pub_sub.1.as_ref()) else {
            return;
        };
        if let Some(tok) = sub.redeemed_bearer_token()
            && (sub.is_online() || sub.granted_role().is_some())
        {
            let granted = sub.granted_role().unwrap_or(SyncDeviceRole::Full);
            let Some(done) = self.sync.away.pending_pair.take() else {
                return;
            };
            let now = now_unix_ms();
            let saved = SavedHome {
                id: done.home_id.clone(),
                name: done.resolved_name,
                address: done.ws_url,
                role: SyncRole::from_device_role(granted),
                paired_at_ms: now,
                last_used_ms: now,
            };
            let (node_env, dev_env) = SyncConfig::identity_env_overrides();
            let mut next = self.template_config.clone();
            (next.sync.enabled, next.sync.display_name) = (true, done.device_name);
            let (nid, did, _) = next.sync.effective_identity();
            if !node_env && next.sync.node_id.trim().is_empty() {
                next.sync.node_id = nid;
            }
            if !dev_env && next.sync.device_id.trim().is_empty() {
                next.sync.device_id = did;
            }
            if let Err(err) = next.sync.upsert_home(saved) {
                let msg = err.to_string();
                (self.sync.status_error, self.sync.away.draft.form_error) = (Some(msg.clone()), Some(msg));
                self.abort_pending_away_pair(ctx);
                return;
            }
            let _ = next.sync.select_active_home(&done.home_id, now);
            next.sync.set_device_role(granted);
            self.sync.board_mode.user_chose_local = false;
            (self.sync.flags[2], self.sync.flags[3], self.sync.cfg_gen.1) =
                (true, false, Some(next.sync.fingerprint()));
            (self.template_config, self.sync.draft) = (next.clone(), SyncDraft::from_config(&next));
            self.settings_io.save_config(self.config_path.clone(), next);
            let op = CtrlOp::SaveHomeToken(self.sync.cfg_gen.2, self.sync.cfg_gen.0.clone(), done.home_id, tok);
            let _ = self.sync.send_op(Some(ctx), op);
            self.sync.away.stop_popover_polls();
        } else if let Some(err) = sub.last_error()
            && sub.redeemed_bearer_token().is_none()
            && !sub.is_online()
        {
            self.sync.away.draft.form_error = Some(friendly_away_error(&err, &pending.resolved_name, true));
            self.abort_pending_away_pair(ctx);
        }
    }

    fn abort_pending_away_pair(&mut self, ctx: &Context) {
        self.sync.away.pending_pair = None;
        self.sync.cfg_gen.2 = self.sync.cfg_gen.2.wrapping_add(1);
        let old = (self.sync.pub_sub.0.take(), self.sync.pub_sub.1.take());
        let _ = self.sync.send_op(Some(ctx), CtrlOp::StopOnly(old));
        self.sync.flags[0] = false;
    }

    pub(in crate::app::sync) fn sync_active_home_name_from_summary(&mut self, local_nid: &str, sum: &SyncBoardSummary) {
        if self.template_config.sync.mode != SyncMode::Away {
            return;
        }
        let mut remote_nodes = sum.nodes.iter().filter(|n| n.node_id != local_nid);
        let (Some(node), None) = (remote_nodes.next(), remote_nodes.next()) else {
            return;
        };
        let remote_label = sanitize_label(&node.display_name, MAX_LABEL_CHARS);
        let update = !remote_label.is_empty()
            && self
                .template_config
                .sync
                .active_home()
                .is_some_and(|h| h.name != remote_label && h.name == host_display_label(&h.address));
        if update {
            let mut next = self.template_config.clone();
            if let Some(home) = next.sync.active_home_mut() {
                home.name = remote_label;
            }
            self.sync.cfg_gen.1 = Some(next.sync.fingerprint());
            self.template_config = next.clone();
            self.settings_io.save_config(self.config_path.clone(), next);
        }
    }
}

pub(super) fn start_away_configured_pair(root: &Path, cfg: &Config) -> StartPairResult {
    let sc = &cfg.sync;
    let Some(active) = sc.active_home().filter(|_| sc.effective_enabled()) else {
        return ((None, None), false, None, None);
    };
    let url = match active.normalized_ws_url() {
        Ok(u) => u,
        Err(e) => return ((None, None), false, Some(e.to_string()), None),
    };
    let tok = match Config::read_home_sync_token(root, &active.id) {
        Ok(Some(t)) => t,
        Ok(None) => {
            let msg = String::from("The home removed this device. Pair again to connect.");
            return ((None, None), false, Some(msg), None);
        }
        Err(e) => return ((None, None), false, Some(e.to_string()), None),
    };
    let (_, did, name) = sc.effective_identity();
    let s_cfg = build_away_sub_cfg(
        root,
        &url,
        SyncSubscriberAuth::bearer(&tok),
        (&did, &active.id, &name),
        active.role.to_device_role(),
    );
    match SyncSubscriber::start(s_cfg) {
        Ok(sub) => ((None, Some(sub)), true, None, None),
        Err(err) => ((None, None), true, Some(err.to_string()), None),
    }
}

pub(super) fn run_pair_away_home(
    root: &Path,
    cfg: &Config,
    req: &AwayPairRequest,
) -> (Option<SyncSubscriber>, (String, String, String), Option<String>) {
    let (ws_url, home_id) = resolve_pair_endpoint(&req.ws_url, &req.home_id, req.fallback_addr);
    let resolved_name = if req.name_from_discovery {
        req.initial_name.clone()
    } else {
        probe_ws_home_name(&ws_url).unwrap_or_else(|| req.initial_name.clone())
    };
    let (_, did, _) = cfg.sync.effective_identity();
    let s_cfg = build_away_sub_cfg(
        root,
        &ws_url,
        SyncSubscriberAuth::pairing_code(req.code.trim_ascii()),
        (&did, &home_id, &req.device_name),
        SyncDeviceRole::Full,
    );
    match SyncSubscriber::start(s_cfg) {
        Ok(sub) => (Some(sub), (home_id, ws_url, resolved_name), None),
        Err(err) => (None, (home_id, ws_url, resolved_name), Some(err.to_string())),
    }
}

fn build_away_sub_cfg(
    root: &Path,
    ws_url: &str,
    auth: SyncSubscriberAuth,
    (did, home_id, dev_name): (&str, &str, &str),
    role: SyncDeviceRole,
) -> SyncSubscriberConfig {
    let db = root.join(format!("sync-cache-{did}-{home_id}.sqlite"));
    let mut s_cfg = SyncSubscriberConfig::new(ws_url, auth, db, did, dev_name, role);
    s_cfg.adopt_granted_role = true;
    (s_cfg.poll_interval, s_cfg.reconnect_min, s_cfg.reconnect_max) = (POLL_STEP, RECONN_MIN, RECONN_MAX);
    s_cfg
}

fn discovered_matches_ws_url(disc: &DiscoveredHome, target_ws: &str) -> bool {
    normalize_home_ws_url(&disc.ws_url).ok().as_deref() == Some(target_ws)
        || normalize_home_ws_url(&disc.addr.to_string()).ok().as_deref() == Some(target_ws)
}

fn resolve_pair_endpoint(ws_url: &str, home_id: &str, fallback_addr: Option<SocketAddr>) -> (String, String) {
    let authority = ws_url.split_once("://").and_then(|(_, rest)| rest.split('/').next());
    let resolves = authority.is_some_and(|auth| auth.to_socket_addrs().is_ok_and(|mut it| it.next().is_some()));
    if let Some(addr) = fallback_addr
        && !resolves
        && let Ok(ip_ws) = normalize_home_ws_url(&addr.to_string())
        && let Ok(ip_id) = SavedHome::id_for_address(&ip_ws)
    {
        return (ip_ws, ip_id);
    }
    (ws_url.to_string(), home_id.to_string())
}

fn probe_ws_home_name(ws_url: &str) -> Option<String> {
    let authority = ws_url.split_once("://")?.1.split('/').next()?;
    let host = authority.strip_prefix('[').map_or_else(
        || authority.split(':').next().unwrap_or(""),
        |s| s.split(']').next().unwrap_or(""),
    );
    let addrs: Vec<SocketAddr> = authority.to_socket_addrs().ok()?.collect();
    addrs
        .into_iter()
        .find_map(|addr| probe_home_endpoint(addr, host, FAST_PAIR_PROBE_TIMEOUT).map(|f| f.name))
}

#[must_use]
pub(in crate::app::sync) fn host_display_label(raw: &str) -> String {
    let trimmed = raw.trim();
    let authority = trimmed
        .split_once("://")
        .map_or(trimmed, |(_, r)| r)
        .split('/')
        .next()
        .unwrap_or(trimmed);
    let host = authority.strip_prefix('[').map_or_else(
        || authority.split(':').next().unwrap_or(authority),
        |s| s.split(']').next().unwrap_or(authority),
    );
    let is_ip = host.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b':');
    let short = host.split('.').next().filter(|_| !is_ip).unwrap_or(host);
    let clean = sanitize_label(short, MAX_LABEL_CHARS);
    if clean.is_empty() { String::from("home") } else { clean }
}

#[must_use]
pub(in crate::app::sync) fn now_unix_ms() -> u64 {
    u64::try_from(current_unix_millis()).unwrap_or(0)
}

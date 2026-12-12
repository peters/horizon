//! Off-UI-thread away discovery, pairing redemption, saved-home switching, and unpairing.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use egui::Context;
pub(in crate::app) use horizon_core::sync::AwayPairRequest;
pub(in crate::app::sync) use horizon_core::sync::host_display_label;
use horizon_core::sync::{
    AwayPairEndpoint, AwayPairProgress, AwayPairTarget, AwaySubscriberTiming, DEFAULT_PROBE_TIMEOUT,
    DEFAULT_SYNC_DISCOVERY_PORT, DiscoveredHome, MAX_LABEL_CHARS, MAX_SAVED_HOMES, PairingLink, ParsedPairingInput,
    SavedHome, SyncBoardSummary, SyncHomeDiscovery, SyncMode, SyncSubscriber, SyncSubscriberAuth, apply_away_pair,
    away_pair_progress, away_subscriber_config, friendly_away_error, normalize_home_ws_url, parse_pairing_input,
    probe_ws_home_name, sanitize_label,
};
use horizon_core::{Config, current_unix_millis};
use zeroize::Zeroizing;

use super::ui::SyncDraft;
use super::ui::popover::SyncPopoverView;
use super::{CtrlOp, POLL_STEP, RECONN_MAX, RECONN_MIN, StartPairResult};
use crate::app::HorizonApp;
use crate::terminal_widget::{PairingClick, take_pairing_click};

const DISCOVERY_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
pub(crate) const AWAY_SUBSCRIBER_TIMING: AwaySubscriberTiming = AwaySubscriberTiming {
    poll_interval: POLL_STEP,
    reconnect_min: RECONN_MIN,
    reconnect_max: RECONN_MAX,
};

#[derive(Default)]
pub(in crate::app::sync) struct AwayConnectDraft {
    pub pairing_input: Zeroizing<String>,
    pub selected_discovered_url: Option<String>,
    pub use_manual_address: bool,
    pub reviewing_link: bool,
    pub manual_address: String,
    pub device_name: String,
    pub return_view: SyncPopoverView,
    pub form_error: Option<String>,
}

const INVALID_LINK: &str = "Invalid pairing link. Copy a new link from the home.";
const HOME_LIST_FULL: &str = "The list of homes is full. Unpair a home before you add another one.";

impl AwayConnectDraft {
    fn review_link(&mut self, link: PairingLink) {
        // Discovery may change while this address is on screen. Only send to the address shown.
        self.manual_address = pairing_address(&link);
        self.use_manual_address = true;
        self.reviewing_link = true;
        self.pairing_input = link.code;
        self.form_error = None;
    }
}

pub(in crate::app::sync) struct PendingAwayPair {
    pub endpoint: AwayPairEndpoint,
    pub device_name: String,
}

#[derive(Default)]
pub(in crate::app::sync) struct AwayUiController {
    pub draft: AwayConnectDraft,
    discovery: SyncHomeDiscovery,
    last_discovery_at: Option<Instant>,
    saved_probe_gen: u64,
    saved_probe_rx: Option<(u64, Receiver<HashMap<String, bool>>)>,
    saved_reachability: HashMap<String, bool>,
    last_saved_probe_at: Option<Instant>,
    pub pending_pair: Option<PendingAwayPair>,
    pub(super) confirmation: Option<PairingConfirmation>,
    pub confirm_start_local_home: bool,
    #[cfg(test)]
    injected_homes: Option<Vec<DiscoveredHome>>,
}

fn pairing_address(link: &PairingLink) -> String {
    link.port
        .map_or_else(|| link.host.clone(), |port| format!("{}:{port}", link.host))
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
        if trimmed.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("horizon:")) {
            match PairingLink::parse(trimmed) {
                Ok(link) => self.draft.review_link(link),
                Err(_) => self.draft.form_error = Some(INVALID_LINK.into()),
            }
        }
    }

    #[must_use]
    pub fn can_submit_pair(&self) -> bool {
        let raw = self.draft.pairing_input.trim_ascii();
        if raw.is_empty() || raw.contains(':') {
            return false;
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

    pub fn poll_saved_home_probes(&mut self, ctx: &Context, homes: &[SavedHome], active_id: Option<&str>, force: bool) {
        if let Some((generation, rx)) = self.saved_probe_rx.take() {
            match rx.try_recv() {
                Ok(map) if generation == self.saved_probe_gen => self.saved_reachability = map,
                Err(TryRecvError::Empty) => self.saved_probe_rx = Some((generation, rx)),
                Ok(_) | Err(TryRecvError::Disconnected) => {}
            }
        }
        let targets: Vec<(String, String)> = homes
            .iter()
            .filter(|h| Some(h.id.as_str()) != active_id)
            .map(|h| (h.id.clone(), h.address.clone()))
            .collect();
        let due = force
            || self
                .last_saved_probe_at
                .is_none_or(|t| t.elapsed() >= DISCOVERY_REFRESH_INTERVAL);
        if !targets.is_empty() && due && self.saved_probe_rx.is_none() {
            (self.last_saved_probe_at, self.saved_probe_gen) =
                (Some(Instant::now()), self.saved_probe_gen.wrapping_add(1));
            let (generation, (tx, rx), wake) = (self.saved_probe_gen, sync_channel(1), ctx.clone());
            let probe = move || {
                let is_ok = |a: &str| {
                    normalize_home_ws_url(a)
                        .ok()
                        .and_then(|u| probe_ws_home_name(&u))
                        .is_some()
                };
                let out = targets.into_iter().map(|(id, a)| (id, is_ok(&a))).collect();
                let _ = tx.send(out);
                wake.request_repaint();
            };
            let th = std::thread::Builder::new().name("horizon-sync-saved-probe".into());
            if th.spawn(probe).is_ok() {
                self.saved_probe_rx = Some((generation, rx));
            }
        }
    }

    #[must_use]
    pub fn saved_home_reachable(&self, home_id: &str) -> Option<bool> {
        self.saved_reachability.get(home_id).copied()
    }

    pub fn stop_popover_polls(&mut self) {
        self.confirm_start_local_home = false;
        self.draft.reviewing_link = false;
        if !self.draft.pairing_input.is_empty() {
            self.draft.pairing_input = Zeroizing::new(String::new());
        }
        if self.last_discovery_at.take().is_some() || self.discovery.is_in_flight() {
            self.discovery.cancel();
        }
        if self.last_saved_probe_at.take().is_some() || self.saved_probe_rx.take().is_some() {
            self.saved_probe_gen = self.saved_probe_gen.wrapping_add(1);
        }
    }
}

impl HorizonApp {
    #[must_use]
    pub(in crate::app) fn is_local_home_active(&self) -> bool {
        self.sync.is_home_mode_active(&self.template_config)
    }

    pub(super) fn initialize_away_controls(&mut self) {
        if !self.sync.flags[4] {
            self.ensure_sync_root();
            self.sync.cursors.0 = 1;
            self.sync.draft = SyncDraft::from_config(&self.template_config);
            self.sync.flags[4] = true;
        }
    }

    pub(super) fn poll_terminal_pairing_link(&mut self, ctx: &Context) {
        let Some(click) = take_pairing_click(ctx) else { return };
        let sc = &self.template_config.sync;
        let unavailable = if self.is_local_home_active() {
            Some("This computer is a home. Open the pairing link on an away device.")
        } else if self.sync.flags[0] || self.sync.away.pending_pair.is_some() {
            Some("Device Sync is busy. Try the pairing link again in a moment.")
        } else if !sc.effective_guided_setup() || self.sync_popover_route_input().legacy_hub_configured {
            Some("Pairing links require guided setup without an advanced hub.")
        } else {
            None
        };
        if let Some(message) = unavailable {
            self.sync.set_notice(message.into(), Instant::now());
            ctx.request_repaint_after(super::NOTICE_TTL);
            return;
        }

        let return_view = if sc.homes.is_empty() {
            SyncPopoverView::ChooseRole
        } else {
            SyncPopoverView::ConnectedAway
        };
        self.initialize_away_controls();
        self.open_connect_home_view(return_view);
        let PairingClick::Confirm(link) = click else {
            self.sync.away.draft.form_error = Some(INVALID_LINK.into());
            return;
        };
        let address = pairing_address(&link);
        if self.home_list_full_for(&address) {
            self.sync.away.draft.form_error = Some(HOME_LIST_FULL.into());
            return;
        }
        self.sync.away.draft.review_link(link);
    }

    fn home_list_full_for(&self, address: &str) -> bool {
        let sc = &self.template_config.sync;
        sc.homes.len() >= MAX_SAVED_HOMES && sc.find_home_by_address(address).is_none()
    }

    pub(in crate::app::sync) fn open_connect_home_view(&mut self, return_view: SyncPopoverView) {
        self.sync.away.confirm_start_local_home = false;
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
        if self.sync.flags[0] || self.sync.away.pending_pair.is_some() || self.is_local_home_active() {
            return;
        }
        let Ok(parsed) = parse_pairing_input(&self.sync.away.draft.pairing_input)
            .map_err(|err| self.sync.away.draft.form_error = Some(err.to_string()))
        else {
            return;
        };
        let (code, address, discovered) = match parsed {
            ParsedPairingInput::Link(link) => {
                self.sync.away.draft.review_link(link);
                return;
            }
            ParsedPairingInput::Code(code) if self.sync.away.draft.use_manual_address => {
                (code, self.sync.away.draft.manual_address.trim().to_string(), None)
            }
            ParsedPairingInput::Code(code) => {
                let Some(disc) = self.sync.away.selected_discovered_home().cloned() else {
                    self.sync.away.draft.form_error = Some("Select a home or type an address to connect.".into());
                    return;
                };
                (code, disc.ws_url, Some((disc.name, disc.addr)))
            }
        };
        if self.home_list_full_for(&address) {
            self.sync.away.draft.form_error = Some(HOME_LIST_FULL.into());
            return;
        }
        let target = AwayPairTarget {
            address: &address,
            discovered: discovered.as_ref().map(|(name, addr)| (name.as_str(), *addr)),
        };
        let default_name = || self.template_config.sync.effective_identity().2;
        let Ok(req) = AwayPairRequest::new(target, code, &self.sync.away.draft.device_name, default_name)
            .map_err(|err| self.sync.away.draft.form_error = Some(err.to_string()))
        else {
            return;
        };
        self.ensure_sync_root();
        self.sync.away.draft.pairing_input = Zeroizing::new(String::new());
        self.sync.away.draft.form_error = None;
        self.sync.away.draft.reviewing_link = false;
        self.sync.away.confirmation = None;
        self.capture_current_board_mode_view();
        self.remember_shown_board_view(ctx);
        self.clear_away_session_state();
        // On failure, poll_sync must reconnect the previous home. Success sets the new fingerprint.
        self.sync.cfg_gen.1 = None;
        self.sync.away.pending_pair = Some(PendingAwayPair {
            endpoint: AwayPairEndpoint {
                home_id: req.home_id.clone(),
                ws_url: req.ws_url.clone(),
                resolved_name: req.initial_name.clone(),
            },
            device_name: req.device_name.clone(),
        });
        self.sync.cfg_gen.2 = self.sync.cfg_gen.2.wrapping_add(1);
        (self.sync.flags[1], self.sync.flags[2], self.sync.cursors.1) = (false, false, None);
        let (old, root, cfg_b) = (
            (self.sync.pub_sub.0.take(), self.sync.pub_sub.1.take()),
            self.sync.cfg_gen.0.clone(),
            Box::new(self.template_config.clone()),
        );
        let op = CtrlOp::PairAwayHome(self.sync.cfg_gen.2, old, root, cfg_b, Box::new(req));
        self.sync.flags[0] = self.sync.send_op(Some(ctx), op);
        if !self.sync.flags[0] {
            self.sync.away.pending_pair = None;
            self.sync.away.draft.form_error = Some("Could not start pairing. Try again.".into());
        }
    }

    pub(in crate::app::sync) fn poll_away_pair_progress(&mut self, ctx: &Context) {
        let (Some(pending), Some(sub)) = (self.sync.away.pending_pair.as_ref(), self.sync.pub_sub.1.as_ref()) else {
            return;
        };
        match away_pair_progress(sub) {
            AwayPairProgress::Waiting => {}
            AwayPairProgress::Failed(err) => {
                self.sync.away.draft.form_error =
                    Some(friendly_away_error(&err, &pending.endpoint.resolved_name, true));
                self.abort_pending_away_pair(ctx);
            }
            AwayPairProgress::Redeemed { token, role } => {
                let Some(done) = self.sync.away.pending_pair.take() else {
                    return;
                };
                let home_id = done.endpoint.home_id.clone();
                let mut next = self.template_config.clone();
                if let Err(err) = apply_away_pair(&mut next.sync, done.endpoint, done.device_name, role, now_unix_ms())
                {
                    let msg = err.to_string();
                    (self.sync.status_error, self.sync.away.draft.form_error) = (Some(msg.clone()), Some(msg));
                    self.abort_pending_away_pair(ctx);
                    return;
                }
                self.enter_awaiting_home(ctx, home_id.clone());
                self.sync.cursors.2 = None;
                (self.sync.flags[2], self.sync.flags[3], self.sync.cfg_gen.1) =
                    (true, false, Some(next.sync.fingerprint()));
                (self.template_config, self.sync.draft) = (next.clone(), SyncDraft::from_config(&next));
                self.settings_io.save_config(self.config_path.clone(), next);
                let op = CtrlOp::SaveHomeToken(self.sync.cfg_gen.2, self.sync.cfg_gen.0.clone(), home_id, token);
                if self.sync.send_op(Some(ctx), op) {
                    self.sync.away.confirmation = Some(PairingConfirmation {
                        generation: self.sync.cfg_gen.2,
                        shown_until: None,
                    });
                } else {
                    self.sync.status_error = Some("Could not save this pairing. Try again.".into());
                }
                self.sync.away.stop_popover_polls();
            }
        }
    }

    fn abort_pending_away_pair(&mut self, ctx: &Context) {
        self.sync.away.pending_pair = None;
        self.sync.cfg_gen.2 = self.sync.cfg_gen.2.wrapping_add(1);
        let old = (self.sync.pub_sub.0.take(), self.sync.pub_sub.1.take());
        let _ = self.sync.send_op(Some(ctx), CtrlOp::StopOnly(old));
        self.sync.flags[0] = false;
    }

    pub(in crate::app::sync) fn select_saved_sync_home(&mut self, home_id: &str, ctx: &Context) {
        let sc = &self.template_config.sync;
        let already = sc.active_home_id.as_deref() == Some(home_id)
            && sc.mode == SyncMode::Away
            && self.sync.has_active_runtime();
        let mut next = self.template_config.clone();
        if already || !next.sync.select_active_home(home_id, now_unix_ms()) {
            return;
        }
        next.sync.enabled = true;
        if let Some(active) = next.sync.active_home() {
            next.sync.set_device_role(active.role.to_device_role());
        }
        self.ensure_sync_root();
        self.capture_current_board_mode_view();
        self.remember_shown_board_view(ctx);
        self.clear_away_session_state();
        self.enter_awaiting_home(ctx, home_id.to_string());
        self.sync.away.confirm_start_local_home = false;
        (self.sync.away.last_saved_probe_at, self.template_config) = (None, next.clone());
        self.settings_io.save_config(self.config_path.clone(), next.clone());
        self.sync.dispatch_configure(&next, None, ctx);
    }

    pub(in crate::app::sync) fn unpair_saved_sync_home(&mut self, home_id: &str, ctx: &Context) {
        let mut next = self.template_config.clone();
        if next.sync.remove_home(home_id).is_none() {
            return;
        }
        if let Some(active) = next.sync.active_home() {
            next.sync.set_device_role(active.role.to_device_role());
        }
        self.ensure_sync_root();
        self.reset_away_session_state();
        self.sync.cfg_gen.2 = self.sync.cfg_gen.2.wrapping_add(1);
        (self.sync.flags[1], self.sync.flags[2], self.sync.cfg_gen.1) = (false, false, Some(next.sync.fingerprint()));
        (self.template_config, self.sync.draft) = (next.clone(), SyncDraft::from_config(&next));
        self.settings_io.save_config(self.config_path.clone(), next.clone());
        let (old, root) = (
            (self.sync.pub_sub.0.take(), self.sync.pub_sub.1.take()),
            self.sync.cfg_gen.0.clone(),
        );
        let op = CtrlOp::UnpairAwayHome(self.sync.cfg_gen.2, old, root, home_id.to_string(), Box::new(next));
        self.sync.flags[0] = self.sync.send_op(Some(ctx), op);
    }

    fn ensure_sync_root(&mut self) {
        if self.sync.cfg_gen.0.as_os_str().is_empty() {
            self.sync.cfg_gen.0 = self.session_store.home().root().to_path_buf();
        }
    }

    fn clear_away_session_state(&mut self) {
        self.sync.away.confirm_start_local_home = false;
        (
            self.sync.away.pending_pair,
            self.sync.cached_summary,
            self.sync.status_error,
        ) = (None, None, None);
        self.sync.clear_mirrors(&mut self.board);
        self.sync.dismissed.clear();
        self.sync.dismissed_hydrated = false;
        self.sync.had_live_remote_session = false;
    }

    fn reset_away_session_state(&mut self) {
        self.clear_away_session_state();
        self.sync.board_mode.reset_to_local();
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
        let Some(home) = self.template_config.sync.active_home() else {
            return;
        };
        if remote_label.is_empty() || home.name == remote_label || home.name != host_display_label(&home.address) {
            return;
        }
        let mut next = self.template_config.clone();
        if let Some(active) = next.sync.active_home_mut() {
            active.name = remote_label;
        }
        (self.sync.cfg_gen.1, self.template_config) = (Some(next.sync.fingerprint()), next.clone());
        self.settings_io.save_config(self.config_path.clone(), next);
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
            return (
                (None, None),
                false,
                Some("The home removed this device. Pair again to connect.".into()),
                None,
            );
        }
        Err(e) => return ((None, None), false, Some(e.to_string()), None),
    };
    let (_, did, name) = sc.effective_identity();
    let (auth, id, role) = (
        SyncSubscriberAuth::bearer(&tok),
        (did.as_str(), active.id.as_str(), name.as_str()),
        active.role.to_device_role(),
    );
    let gates = (role, sc.device_mirror);
    let mut sub_cfg = away_subscriber_config((root, &url), auth, id, gates, AWAY_SUBSCRIBER_TIMING);
    sub_cfg.enable_conversation_sync = cfg.features.conversation_view;
    match SyncSubscriber::start(sub_cfg) {
        Ok(sub) => {
            super::reopen_hidden_mirrors_on_full_device(&sub, role);
            ((None, Some(sub)), true, None, None)
        }
        Err(err) => ((None, None), true, Some(err.to_string()), None),
    }
}

/// One success notice for the pairing attempt that installed this subscriber.
pub(super) struct PairingConfirmation {
    generation: u64,
    shown_until: Option<Instant>,
}

impl HorizonApp {
    pub(super) fn update_pairing_confirmation(&mut self, ctx: &Context, now: Instant) {
        let Some(confirm) = &self.sync.away.confirmation else {
            return;
        };
        let node = self.sync.shown_home_board();
        let live = node.is_some_and(|id| self.sync.home_node_reachable(id));
        if self.sync.cfg_gen.2 != confirm.generation
            || self.sync.status_error.is_some()
            || self.sync.is_local_board_mode()
            || confirm.shown_until.is_some_and(|end| now >= end || !live)
        {
            self.sync.away.confirmation = None;
        } else if confirm.shown_until.is_none() && self.sync.flags[1] && live {
            const VISIBLE: Duration = Duration::from_secs(5);
            if let Some(state) = &mut self.sync.away.confirmation {
                state.shown_until = Some(now + VISIBLE);
            }
            // A notice from the previous board must not outlive the new connection.
            self.sync.notice = None;
            ctx.request_repaint_after(VISIBLE);
        }
    }

    pub(super) fn opening_paired_home(&self) -> bool {
        self.sync
            .away
            .confirmation
            .as_ref()
            .is_some_and(|state| state.generation == self.sync.cfg_gen.2 && state.shown_until.is_none())
    }

    pub(super) fn paired_home_name(&self) -> Option<&str> {
        self.sync.away.confirmation.as_ref()?.shown_until?;
        self.template_config.sync.active_home().map(|home| home.name.as_str())
    }
}

pub(super) fn run_unpair_away_home(root: &Path, home_id: &str, next_cfg: &Config) -> StartPairResult {
    let del_err = Config::delete_home_sync_token(root, home_id)
        .err()
        .map(|e| e.to_string());
    if Config::sync_home_token_filename(home_id).is_ok() {
        let (_, did, _) = next_cfg.sync.effective_identity();
        for suffix in ["", "-wal", "-shm"] {
            let path = root.join(format!("sync-cache-{did}-{home_id}.sqlite{suffix}"));
            if std::fs::symlink_metadata(&path).is_ok_and(|m| !m.file_type().is_symlink() && m.file_type().is_file()) {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    if next_cfg.sync.mode == SyncMode::Away && next_cfg.sync.active_home().is_some() {
        let (pair, has_tok, start_err, pinned) = start_away_configured_pair(root, next_cfg);
        return (pair, has_tok, del_err.or(start_err), pinned);
    }
    ((None, None), false, del_err, None)
}

#[must_use]
pub(in crate::app::sync) fn now_unix_ms() -> u64 {
    u64::try_from(current_unix_millis()).unwrap_or(0)
}

#[cfg(test)]
impl HorizonApp {
    pub(in crate::app) fn configure_fast_local_home_for_test(&mut self) {
        let tail_ip = if std::net::TcpListener::bind("127.0.0.2:0").is_ok() {
            std::net::IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 2))
        } else {
            std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
        };
        self.template_config.sync.guided_setup = true;
        self.sync.home.start_overrides = super::home_ctrl::HomeStartOverrides {
            port: 0,
            tailnet_ips: Some(vec![tail_ip]),
            device_name: Some("welcome-home".into()),
            dns_name: Some("welcome-home.example.ts.net.".into()),
            ..super::home_ctrl::HomeStartOverrides::default()
        };
    }

    pub(in crate::app) fn sync_home_snapshot_for_test(
        &self,
    ) -> (bool, bool, Option<u16>, Option<(String, String)>, u64) {
        let popover_open = self.sync.flags[3];
        let is_home_view = self.sync.draft.popover_view == SyncPopoverView::Home;
        let port = self.sync.home.snapshot.as_ref().map(|s| s.listen_port);
        let code = self
            .sync
            .home
            .active_code
            .as_ref()
            .map(|c| (c.code_id.clone(), c.canonical_code.as_str().to_owned()));
        (popover_open, is_home_view, port, code, self.sync.cfg_gen.2)
    }

    pub(in crate::app) fn close_sync_popover_for_test(&mut self) {
        super::ui::popover::close_guided_popover(self);
    }

    pub(in crate::app) fn sync_away_confirm_local_home_for_test(&self) -> (bool, bool, bool) {
        (
            self.sync.flags[3],
            matches!(
                self.sync.draft.popover_view,
                SyncPopoverView::ConnectedAway | SyncPopoverView::Auto
            ),
            self.sync.away.confirm_start_local_home,
        )
    }

    pub(in crate::app) fn shutdown_sync_for_test(&mut self) {
        self.sync.shutdown_bounded(&mut self.board, Duration::from_secs(2));
    }
}

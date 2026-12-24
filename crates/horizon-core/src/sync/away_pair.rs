//! Away pairing that the Device Sync window and `horizon home join` share (`SYNC-47`).
//!
//! The steps are: build an [`AwayPairRequest`] from an address and a code, start a
//! subscriber that redeems the code with [`start_away_pair`], wait until
//! [`away_pair_progress`] reports a redeemed token, and then record the home with
//! [`apply_away_pair`]. The caller persists the settings and the token.
//!
//! The name of the home does not delay the pairing. When the home does not answer
//! the name probe in time, its address is the name, and [`late_home_name`] takes
//! the name from the first board of the home.

use std::net::{SocketAddr, ToSocketAddrs as _};
use std::path::Path;
use std::time::Duration;

use zeroize::Zeroizing;

use super::{
    MAX_LABEL_CHARS, SavedHome, SyncBoardSummary, SyncDeviceRole, SyncRole, SyncSubscriber, SyncSubscriberAuth,
    SyncSubscriberConfig, normalize_home_ws_url, probe_home_endpoint, sanitize_label,
};
use crate::config::DeviceMirrorConfig;
use crate::{Config, SyncConfig};

const FAST_PAIR_PROBE_TIMEOUT: Duration = Duration::from_millis(300);

/// A pairing request is not valid before it reaches the home.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AwayPairError {
    #[error("{0}")]
    Address(String),
    #[error("Device name exceeds {MAX_LABEL_CHARS} characters")]
    DeviceNameTooLong,
}

/// The home that the person selected: an address, and the discovery result when
/// the home was found on the tailnet.
#[derive(Clone, Copy, Debug)]
pub struct AwayPairTarget<'a> {
    pub address: &'a str,
    pub discovered: Option<(&'a str, SocketAddr)>,
}

/// One pairing attempt of this device with a home.
pub struct AwayPairRequest {
    pub home_id: String,
    pub ws_url: String,
    pub fallback_addr: Option<SocketAddr>,
    pub initial_name: String,
    pub name_from_discovery: bool,
    pub device_name: String,
    pub code: Zeroizing<String>,
}

impl AwayPairRequest {
    /// Validate the address and the device name. An empty device name selects
    /// `default_device_name`.
    ///
    /// # Errors
    ///
    /// Returns [`AwayPairError`] when the address is not a home address or the
    /// device name is too long.
    pub fn new(
        target: AwayPairTarget<'_>,
        code: Zeroizing<String>,
        device_name: &str,
        default_device_name: impl FnOnce() -> String,
    ) -> Result<Self, AwayPairError> {
        let (ws_url, home_id) = normalize_home_ws_url(target.address)
            .and_then(|url| SavedHome::id_for_address(&url).map(|id| (url, id)))
            .map_err(|err| AwayPairError::Address(err.to_string()))?;
        let raw_dev = device_name.trim();
        if raw_dev.chars().count() > MAX_LABEL_CHARS {
            return Err(AwayPairError::DeviceNameTooLong);
        }
        let cleaned_dev = sanitize_label(raw_dev, MAX_LABEL_CHARS);
        let device_name = if cleaned_dev.is_empty() {
            default_device_name()
        } else {
            cleaned_dev
        };
        let (initial_name, fallback_addr) = target.discovered.map_or_else(
            || (host_display_label(&ws_url), None),
            |(name, addr)| (name.to_string(), Some(addr)),
        );
        Ok(Self {
            home_id,
            ws_url,
            fallback_addr,
            initial_name,
            name_from_discovery: target.discovered.is_some(),
            device_name,
            code,
        })
    }
}

/// The home address and name that a started pairing attempt uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AwayPairEndpoint {
    pub home_id: String,
    pub ws_url: String,
    pub resolved_name: String,
    /// `false` when `resolved_name` is only the label of the address.
    pub name_from_home: bool,
}

/// Poll and reconnect intervals of an away subscriber.
#[derive(Clone, Copy, Debug)]
pub struct AwaySubscriberTiming {
    pub poll_interval: Duration,
    pub reconnect_min: Duration,
    pub reconnect_max: Duration,
}

/// The state of a pairing attempt.
pub enum AwayPairProgress {
    Waiting,
    Redeemed {
        token: Zeroizing<String>,
        role: SyncDeviceRole,
    },
    Failed(String),
}

/// Start a subscriber that redeems the pairing code of `req`.
///
/// It resolves the endpoint and can probe the home for its name, so call it
/// off the UI thread.
#[must_use]
pub fn start_away_pair(
    root: &Path,
    cfg: &Config,
    req: &AwayPairRequest,
    timing: AwaySubscriberTiming,
) -> (Option<SyncSubscriber>, AwayPairEndpoint, Option<String>) {
    let (ws_url, home_id) = resolve_pair_endpoint(&req.ws_url, &req.home_id, req.fallback_addr);
    let probed_name = (!req.name_from_discovery)
        .then(|| probe_ws_home_name(&ws_url))
        .flatten();
    let name_from_home = req.name_from_discovery || probed_name.is_some();
    let resolved_name = probed_name.unwrap_or_else(|| req.initial_name.clone());
    let (_, did, _) = cfg.sync.effective_identity();
    let auth = SyncSubscriberAuth::pairing_code(req.code.trim_ascii());
    let id = (did.as_str(), home_id.as_str(), req.device_name.as_str());
    let gates = (SyncDeviceRole::Full, cfg.sync.device_mirror);
    let sub_cfg = away_subscriber_config((root, &ws_url), auth, id, gates, timing);
    let started = SyncSubscriber::start(sub_cfg);
    let endpoint = AwayPairEndpoint {
        home_id,
        ws_url,
        resolved_name,
        name_from_home,
    };
    match started {
        Ok(sub) => (Some(sub), endpoint, None),
        Err(err) => (None, endpoint, Some(err.to_string())),
    }
}

/// The subscriber settings of an away device for one home.
#[must_use]
pub fn away_subscriber_config(
    (root, ws_url): (&Path, &str),
    auth: SyncSubscriberAuth,
    (did, home_id, dev_name): (&str, &str, &str),
    (role, device_mirror): (SyncDeviceRole, DeviceMirrorConfig),
    timing: AwaySubscriberTiming,
) -> SyncSubscriberConfig {
    let db = root.join(format!("sync-cache-{did}-{home_id}.sqlite"));
    let mut s_cfg = SyncSubscriberConfig::new(ws_url, auth, db, did, dev_name, role);
    s_cfg.adopt_granted_role = true;
    s_cfg.horizon_root = Some(root.to_path_buf());
    s_cfg.allow_browser_video_h264 = super::browser_video_codec_allows_h264(device_mirror);
    (s_cfg.poll_interval, s_cfg.reconnect_min, s_cfg.reconnect_max) =
        (timing.poll_interval, timing.reconnect_min, timing.reconnect_max);
    s_cfg
}

/// Read the state of a pairing subscriber without blocking.
#[must_use]
pub fn away_pair_progress(sub: &SyncSubscriber) -> AwayPairProgress {
    if let Some(token) = sub.redeemed_bearer_token()
        && (sub.is_online() || sub.granted_role().is_some())
    {
        let role = sub.granted_role().unwrap_or(SyncDeviceRole::Full);
        return AwayPairProgress::Redeemed { token, role };
    }
    match sub.last_error() {
        Some(err) if sub.redeemed_bearer_token().is_none() && !sub.is_online() => AwayPairProgress::Failed(err),
        _ => AwayPairProgress::Waiting,
    }
}

/// Record a redeemed pairing in `sync`: save the home, select it, take the
/// granted role, enable sync as an away device, and fix the node and device IDs.
/// An address never replaces the name that a saved home already has.
///
/// # Errors
///
/// Returns an error when the home cannot be saved, for example because the list
/// of saved homes is full. `sync` can then be partly changed, so apply this to a
/// copy.
pub fn apply_away_pair(
    sync: &mut SyncConfig,
    endpoint: AwayPairEndpoint,
    device_name: String,
    granted: SyncDeviceRole,
    now_ms: u64,
) -> crate::Result<()> {
    let home_id = endpoint.home_id.clone();
    let known_name = sync
        .find_home(&home_id)
        .filter(|_| !endpoint.name_from_home)
        .map(|home| home.name.clone());
    let saved = SavedHome {
        id: endpoint.home_id,
        name: known_name.unwrap_or(endpoint.resolved_name),
        address: endpoint.ws_url,
        role: SyncRole::from_device_role(granted),
        paired_at_ms: now_ms,
        last_used_ms: now_ms,
    };
    let (node_env, dev_env) = SyncConfig::identity_env_overrides();
    (sync.enabled, sync.display_name) = (true, device_name);
    let (nid, did, _) = sync.effective_identity();
    if !node_env && sync.node_id.trim().is_empty() {
        sync.node_id = nid;
    }
    if !dev_env && sync.device_id.trim().is_empty() {
        sync.device_id = did;
    }
    sync.upsert_home(saved)?;
    let _ = sync.select_active_home(&home_id, now_ms);
    sync.set_device_role(granted);
    Ok(())
}

/// The name that the board of a home gives, when `home` still has the label of its
/// address as its name. `None` when `home` has another name, or when the board does
/// not name exactly one node other than `local_node_id`.
#[must_use]
pub fn late_home_name(home: &SavedHome, local_node_id: &str, board: &SyncBoardSummary) -> Option<String> {
    if home.name != host_display_label(&home.address) {
        return None;
    }
    let mut remote_nodes = board.nodes.iter().filter(|node| node.node_id != local_node_id);
    let (Some(node), None) = (remote_nodes.next(), remote_nodes.next()) else {
        return None;
    };
    let name = sanitize_label(&node.display_name, MAX_LABEL_CHARS);
    (!name.is_empty() && name != home.name).then_some(name)
}

/// A message for a person from a raw away connection error.
#[must_use]
pub fn friendly_away_error(raw: &str, home_name: &str, is_pairing_code: bool) -> String {
    const REACH_KEYS: &[&str] = &[
        "refused",
        "timed out",
        "no hub address",
        "unreachable",
        "lookup address",
        "name or service not known",
        "nodename nor servname",
        "no such host",
        "reset",
    ];
    let lower = raw.to_ascii_lowercase();
    if lower.contains("401") || lower.contains("unauthorized") {
        return if is_pairing_code {
            String::from("This code does not work. Make a new code on the home.")
        } else {
            String::from("The home removed this device. Pair again to connect.")
        };
    }
    if lower.contains("429") || lower.contains("rate limit") {
        return String::from("Too many attempts. Wait a minute and try again.");
    }
    if REACH_KEYS.iter().any(|k| lower.contains(k)) {
        return format!("Cannot reach {home_name}. Make sure that Tailscale is on.");
    }
    raw.to_string()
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

fn authority_host(authority: &str) -> &str {
    authority.strip_prefix('[').map_or_else(
        || authority.split(':').next().unwrap_or(authority),
        |s| s.split(']').next().unwrap_or(authority),
    )
}

/// The name that the home at `ws_url` reports, or `None` when it does not answer.
#[must_use]
pub fn probe_ws_home_name(ws_url: &str) -> Option<String> {
    let authority = ws_url.split_once("://")?.1.split('/').next()?;
    let host = authority_host(authority);
    let mut addrs = authority.to_socket_addrs().ok()?;
    addrs.find_map(|addr| probe_home_endpoint(addr, host, FAST_PAIR_PROBE_TIMEOUT).map(|f| f.name))
}

/// A short label for a home from its address: the first DNS label, or the IP address.
#[must_use]
pub fn host_display_label(raw: &str) -> String {
    let trimmed = raw.trim();
    let after = trimmed.split_once("://").map_or(trimmed, |(_, r)| r);
    let host = authority_host(after.split('/').next().unwrap_or(trimmed));
    let is_ip = host.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b':');
    let short = host.split('.').next().filter(|_| !is_ip).unwrap_or(host);
    let clean = sanitize_label(short, MAX_LABEL_CHARS);
    if clean.is_empty() { String::from("home") } else { clean }
}

#[cfg(test)]
mod tests {
    use super::super::SyncNodeSummary;
    use super::*;
    use crate::config::DeviceMirrorVideoCodec;

    #[test]
    fn away_subscriber_config_takes_the_browser_video_gate_from_the_codec_setting() {
        let timing = AwaySubscriberTiming {
            poll_interval: Duration::from_millis(40),
            reconnect_min: Duration::from_millis(500),
            reconnect_max: Duration::from_secs(30),
        };
        let config_for = |video_codec| {
            let device_mirror = DeviceMirrorConfig {
                video_codec,
                ..DeviceMirrorConfig::default()
            };
            away_subscriber_config(
                (Path::new("/nonexistent/horizon-root"), "ws://127.0.0.1:1/sync"),
                SyncSubscriberAuth::bearer("token"),
                ("device", "home", "name"),
                (SyncDeviceRole::Full, device_mirror),
                timing,
            )
        };
        assert!(config_for(DeviceMirrorVideoCodec::Auto).allow_browser_video_h264);
        assert!(!config_for(DeviceMirrorVideoCodec::Jpeg).allow_browser_video_h264);
    }

    fn request(address: &str, device_name: &str) -> Result<AwayPairRequest, AwayPairError> {
        let target = AwayPairTarget {
            address,
            discovered: None,
        };
        AwayPairRequest::new(target, Zeroizing::new("ABCD-EFGH".into()), device_name, || {
            "fallback".into()
        })
    }

    #[test]
    fn away_pair_request_uses_host_label_and_default_device_name() {
        let req = request("studio.example.ts.net:7443", "  ").expect("valid request");
        assert_eq!(req.initial_name, "studio");
        assert_eq!(req.device_name, "fallback");
        assert!(req.ws_url.starts_with("ws://studio.example.ts.net:7443"));
        assert!(!req.name_from_discovery && req.fallback_addr.is_none());
        assert_eq!(req.home_id, SavedHome::id_for_address(&req.ws_url).expect("id"));
    }

    #[test]
    fn away_pair_request_rejects_long_device_name_and_bad_address() {
        let long = "x".repeat(MAX_LABEL_CHARS + 1);
        assert!(matches!(
            request("100.64.0.1:7443", &long),
            Err(AwayPairError::DeviceNameTooLong)
        ));
        assert!(matches!(request("", "laptop"), Err(AwayPairError::Address(_))));
    }

    #[test]
    fn away_pair_request_keeps_discovered_name_and_address() {
        let addr: SocketAddr = "100.64.0.9:7443".parse().expect("addr");
        let target = AwayPairTarget {
            address: "studio:7443",
            discovered: Some(("Studio Mac", addr)),
        };
        let req = AwayPairRequest::new(target, Zeroizing::new(String::new()), "laptop", String::new).expect("ok");
        assert_eq!(req.initial_name, "Studio Mac");
        assert_eq!(req.fallback_addr, Some(addr));
        assert!(req.name_from_discovery);
    }

    #[test]
    fn apply_away_pair_saves_selects_and_enables_the_home() {
        let mut sync = SyncConfig::default();
        let ws_url = normalize_home_ws_url("100.64.0.1:7443").expect("url");
        let endpoint = AwayPairEndpoint {
            home_id: SavedHome::id_for_address(&ws_url).expect("id"),
            ws_url,
            resolved_name: "studio".into(),
            name_from_home: true,
        };
        let home_id = endpoint.home_id.clone();
        apply_away_pair(
            &mut sync,
            endpoint,
            "laptop".into(),
            SyncDeviceRole::ViewAndApprove,
            1_000,
        )
        .expect("apply");
        assert!(sync.enabled);
        assert_eq!(sync.display_name, "laptop");
        assert_eq!(sync.mode, super::super::SyncMode::Away);
        assert_eq!(sync.active_home_id.as_deref(), Some(home_id.as_str()));
        let home = sync.active_home().expect("active home");
        assert_eq!((home.name.as_str(), home.paired_at_ms), ("studio", 1_000));
        assert_eq!(home.role, SyncRole::from_device_role(SyncDeviceRole::ViewAndApprove));
        assert_eq!(sync.role, SyncRole::from_device_role(SyncDeviceRole::ViewAndApprove));
    }

    fn board(names: &[(&str, &str)]) -> SyncBoardSummary {
        let nodes = names.iter().map(|(node_id, name)| SyncNodeSummary {
            node_id: (*node_id).into(),
            display_name: (*name).into(),
            ..Default::default()
        });
        SyncBoardSummary {
            nodes: nodes.collect(),
            ..Default::default()
        }
    }

    fn saved_home(name: &str) -> SavedHome {
        SavedHome {
            id: "home".into(),
            name: name.into(),
            address: "ws://studio.example.ts.net:7443/sync".into(),
            role: SyncRole::Full,
            paired_at_ms: 1,
            last_used_ms: 1,
        }
    }

    #[test]
    fn late_home_name_replaces_only_the_label_of_the_address() {
        let named = board(&[("away", "Laptop"), ("home", "Studio Mac")]);
        assert_eq!(
            late_home_name(&saved_home("studio"), "away", &named).as_deref(),
            Some("Studio Mac")
        );
        assert_eq!(late_home_name(&saved_home("My desk"), "away", &named), None);
    }

    #[test]
    fn late_home_name_needs_one_home_with_a_usable_name() {
        for nodes in [
            &[][..],
            &[("away", "Laptop")],
            &[("home", " \u{7}\n")],
            &[("home", "studio")],
            &[("home", "Studio Mac"), ("other", "Garden")],
        ] {
            assert_eq!(
                late_home_name(&saved_home("studio"), "away", &board(nodes)),
                None,
                "{nodes:?}"
            );
        }
    }

    #[test]
    fn late_home_name_is_short_plain_text() {
        let raw = format!("\u{1b}[31mStudio\u{7}\n{}", "x".repeat(MAX_LABEL_CHARS * 2));
        let name = late_home_name(&saved_home("studio"), "away", &board(&[("home", &raw)])).expect("name");
        assert_eq!(name, sanitize_label(&raw, MAX_LABEL_CHARS));
        assert!(name.chars().count() <= MAX_LABEL_CHARS);
        assert!(!name.contains(char::is_control), "{name:?}");
    }

    #[test]
    fn a_second_pairing_never_replaces_a_name_with_the_address() {
        let ws_url = normalize_home_ws_url("studio.example.ts.net:7443").expect("url");
        let pair = |sync: &mut SyncConfig, name: &str, name_from_home| {
            let endpoint = AwayPairEndpoint {
                home_id: SavedHome::id_for_address(&ws_url).expect("id"),
                ws_url: ws_url.clone(),
                resolved_name: name.into(),
                name_from_home,
            };
            apply_away_pair(sync, endpoint, "laptop".into(), SyncDeviceRole::Full, 1_000).expect("apply");
            sync.active_home().expect("active home").name.clone()
        };
        let mut sync = SyncConfig::default();
        assert_eq!(pair(&mut sync, "studio", false), "studio");
        assert_eq!(pair(&mut sync, "Studio Mac", true), "Studio Mac");
        assert_eq!(pair(&mut sync, "studio", false), "Studio Mac");
        assert_eq!(pair(&mut sync, "studio", true), "studio");
    }

    #[test]
    fn friendly_away_error_maps_known_failures() {
        assert!(friendly_away_error("HTTP 401 unauthorized", "cloud", true).contains("Make a new code"));
        assert!(friendly_away_error("HTTP 401 unauthorized", "cloud", false).contains("removed this device"));
        assert!(friendly_away_error("HTTP 429 rate limit", "cloud", true).contains("Too many attempts"));
        assert!(friendly_away_error("connection refused", "cloud", false).contains("Cannot reach cloud"));
    }

    #[test]
    fn host_display_label_shortens_dns_names_and_keeps_ips() {
        assert_eq!(host_display_label("ws://studio.tail.ts.net:7443/v1"), "studio");
        assert_eq!(host_display_label("100.64.0.1:7443"), "100.64.0.1");
        assert_eq!(host_display_label("[fd7a::1]:7443"), "fd7a::1");
    }
}

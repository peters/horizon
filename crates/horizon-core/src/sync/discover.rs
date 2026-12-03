mod probe;

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{MAX_LABEL_CHARS, sanitize_label};
use serde::Deserialize;

pub use self::probe::{probe_home_endpoint, probe_peers};
use self::probe::{probe_peers_cancellable, sort_discovered_homes};
use super::SyncError;

pub const DEFAULT_SYNC_DISCOVERY_PORT: u16 = 8787;
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_millis(450);
pub const DEFAULT_TAILSCALE_CMD_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_DISCOVERY_PEERS: usize = 1_024;
pub const MAX_DISCOVERY_CONCURRENCY: usize = 32;
pub const MAX_PROBE_RESPONSE_BYTES: usize = 4_096;
pub const SYNC_PROBE_PATH: &str = "/sync/probe";
pub const SYNC_PROBE_VERSION: u32 = 1;

const MAX_TAILSCALE_JSON_BYTES: usize = 16 * 1_048_576;
const MAX_STDERR_BYTES: usize = 4_096;
const MAX_PEER_IPS: usize = 8;
const SUBPROCESS_POLL_INTERVAL: Duration = Duration::from_millis(10);
const WORKSTATION_TAG_HINTS: &[&str] = &["dev", "workstation", "desktop", "laptop", "home"];
const TAILSCALE_FALLBACK_BINS: &[&str] = &[
    "/opt/homebrew/bin/tailscale",
    "/usr/local/bin/tailscale",
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailnetPeer {
    pub host_name: String,
    pub dns_name: Option<String>,
    pub ips: Vec<IpAddr>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TailnetSnapshot {
    pub backend_state: String,
    pub tailscale_online: bool,
    pub self_host_name: String,
    pub self_dns_name: Option<String>,
    pub self_ips: Vec<IpAddr>,
    pub online_peers: Vec<TailnetPeer>,
    /// Number of leading entries in `online_peers` ranked as personal, desktop, or workstation peers.
    pub prioritized_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredHome {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub addr: SocketAddr,
    pub ws_url: String,
    pub node_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiscoveryReport {
    pub tailscale_available: bool,
    pub backend_state: String,
    pub tailscale_online: bool,
    pub self_host_name: String,
    pub self_dns_name: Option<String>,
    pub self_ips: Vec<IpAddr>,
    pub probed_peers: usize,
    pub homes: Vec<DiscoveredHome>,
}

#[derive(Debug)]
struct DiscoveryUpdate {
    result: Result<DiscoveryReport, SyncError>,
    is_final: bool,
}

#[derive(Debug)]
struct InFlightDiscovery {
    generation: u64,
    cancel: Arc<AtomicBool>,
    rx: Receiver<DiscoveryUpdate>,
}

/// Non-blocking handle for polling tailnet home discovery off the UI thread.
#[derive(Debug, Default)]
pub struct SyncHomeDiscovery {
    generation: u64,
    in_flight: Option<InFlightDiscovery>,
    latest: Option<DiscoveryReport>,
    last_error: Option<String>,
}

impl Drop for SyncHomeDiscovery {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl SyncHomeDiscovery {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start_refresh(&mut self, port: u16, timeout: Duration) {
        self.start_refresh_with_wake(port, timeout, || {});
    }

    pub fn start_refresh_with_wake(&mut self, port: u16, timeout: Duration, wake: impl Fn() + Send + 'static) {
        self.spawn_worker(move |tx, cancel| {
            let res = discover_tailnet_homes_progressive(port, timeout, &cancel, |report, is_final| {
                let _ = tx.send(DiscoveryUpdate {
                    result: Ok(report),
                    is_final,
                });
                wake();
            });
            if let Err(err) = res
                && !cancel.load(Ordering::Relaxed)
            {
                let _ = tx.send(DiscoveryUpdate {
                    result: Err(err),
                    is_final: true,
                });
                wake();
            }
        });
    }

    pub fn start_probe_peers(&mut self, peers: Vec<TailnetPeer>, port: u16, timeout: Duration) {
        self.start_probe_peers_with_wake(peers, port, timeout, || {});
    }

    pub fn start_probe_peers_with_wake(
        &mut self,
        peers: Vec<TailnetPeer>,
        port: u16,
        timeout: Duration,
        wake: impl FnOnce() + Send + 'static,
    ) {
        self.spawn_worker(move |tx, cancel| {
            let probed_peers = peers.len().min(MAX_DISCOVERY_PEERS);
            let homes = probe_peers_cancellable(&peers, port, timeout, &cancel);
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(DiscoveryUpdate {
                    result: Ok(DiscoveryReport {
                        tailscale_available: true,
                        backend_state: String::from("Running"),
                        tailscale_online: true,
                        probed_peers,
                        homes,
                        ..DiscoveryReport::default()
                    }),
                    is_final: true,
                });
                wake();
            }
        });
    }

    fn spawn_worker(&mut self, task: impl FnOnce(SyncSender<DiscoveryUpdate>, Arc<AtomicBool>) + Send + 'static) {
        self.cancel();
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = sync_channel(4);
        let builder = std::thread::Builder::new().name("horizon-sync-discover".into());
        match builder.spawn(move || task(tx, worker_cancel)) {
            Ok(_) => {
                self.in_flight = Some(InFlightDiscovery { generation, cancel, rx });
                self.last_error = None;
            }
            Err(err) => {
                (self.in_flight, self.last_error) = (None, Some(format!("failed to spawn discovery worker: {err}")));
            }
        }
    }

    pub fn poll(&mut self) -> bool {
        let Some(flight) = self.in_flight.take() else {
            return false;
        };
        let mut changed = false;
        loop {
            match flight.rx.try_recv() {
                Ok(update) if flight.generation == self.generation => {
                    match update.result {
                        Ok(report) => (self.latest, self.last_error) = (Some(report), None),
                        Err(err) => self.last_error = Some(err.to_string()),
                    }
                    changed = true;
                    if update.is_final {
                        break;
                    }
                }
                Ok(_) => {}
                Err(TryRecvError::Empty) => {
                    self.in_flight = Some(flight);
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    if !changed
                        && self.latest.is_none()
                        && self.last_error.is_none()
                        && flight.generation == self.generation
                    {
                        self.last_error = Some(String::from("home discovery worker disconnected"));
                        changed = true;
                    }
                    break;
                }
            }
        }
        changed
    }

    pub fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(flight) = self.in_flight.take() {
            flight.cancel.store(true, Ordering::Relaxed);
        }
    }

    #[must_use]
    pub fn is_in_flight(&self) -> bool {
        self.in_flight.is_some()
    }

    #[must_use]
    pub fn report(&self) -> Option<&DiscoveryReport> {
        self.latest.as_ref()
    }

    #[must_use]
    pub fn homes(&self) -> &[DiscoveredHome] {
        self.latest.as_ref().map_or(&[], |r| r.homes.as_slice())
    }

    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawTailscaleStatus {
    #[serde(rename = "BackendState")]
    backend_state: Option<String>,
    #[serde(rename = "Self")]
    self_node: Option<RawTailscalePeer>,
    #[serde(rename = "Peer")]
    peers: Option<BTreeMap<String, RawTailscalePeer>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawTailscalePeer {
    #[serde(rename = "HostName")]
    host_name: Option<String>,
    #[serde(rename = "DNSName")]
    dns_name: Option<String>,
    #[serde(rename = "Online")]
    online: Option<bool>,
    #[serde(rename = "UserID")]
    user_id: Option<i64>,
    #[serde(rename = "OS")]
    os: Option<String>,
    #[serde(rename = "Tags")]
    tags: Option<Vec<String>>,
    #[serde(rename = "TailscaleIPs")]
    tailscale_ips: Option<Vec<String>>,
}

fn clean_opt_label(raw: Option<&str>) -> String {
    raw.map_or_else(String::new, |s| sanitize_label(s, MAX_LABEL_CHARS))
}

fn peer_priority_rank(self_user_id: Option<i64>, peer: &RawTailscalePeer) -> u8 {
    let has_tags = peer
        .tags
        .as_deref()
        .is_some_and(|tags| tags.iter().any(|t| !t.trim().is_empty()));
    if !has_tags && self_user_id.is_some_and(|uid| uid > 0) && peer.user_id == self_user_id {
        return 0;
    }
    let desktop_os = peer
        .os
        .as_deref()
        .is_some_and(|os| matches!(os.trim().to_ascii_lowercase().as_str(), "macos" | "darwin" | "windows"));
    let workstation_tag = peer.tags.as_deref().is_some_and(|tags| {
        tags.iter().any(|tag| {
            let lower = tag.to_ascii_lowercase();
            WORKSTATION_TAG_HINTS.iter().any(|hint| lower.contains(hint))
        })
    });
    if !has_tags || desktop_os || workstation_tag {
        1
    } else {
        2
    }
}

/// Parse `tailscale status --json` output into a bounded, workstation-prioritized [`TailnetSnapshot`].
///
/// # Errors
/// Returns [`SyncError::Discovery`] if `raw` exceeds size bounds or is not valid status JSON.
pub fn parse_tailscale_peers_json(raw: &str) -> Result<TailnetSnapshot, SyncError> {
    if raw.len() > MAX_TAILSCALE_JSON_BYTES {
        return Err(SyncError::Discovery(
            "tailscale status json exceeds 16 MiB limit".into(),
        ));
    }
    if !raw.trim_start().starts_with('{') {
        return Err(SyncError::Discovery(
            "invalid tailscale status json: expected JSON object".into(),
        ));
    }
    let parsed: RawTailscaleStatus =
        serde_json::from_str(raw).map_err(|e| SyncError::Discovery(format!("invalid tailscale status json: {e}")))?;
    let backend_state = clean_opt_label(parsed.backend_state.as_deref());
    let self_raw = parsed.self_node.unwrap_or_default();
    let tailscale_online = backend_state == "Running" && self_raw.online.unwrap_or(true);
    let self_user_id = self_raw.user_id;
    let self_host_name = clean_opt_label(self_raw.host_name.as_deref());
    let self_dns_name = clean_dns_name(self_raw.dns_name.as_deref());
    let self_ips = parse_ip_list(self_raw.tailscale_ips.as_deref().unwrap_or(&[]));

    let mut ranked_peers = Vec::new();
    if tailscale_online && let Some(peer_map) = parsed.peers {
        for raw_peer in peer_map.into_values().filter(|p| p.online == Some(true)) {
            let mut ips = parse_ip_list(raw_peer.tailscale_ips.as_deref().unwrap_or(&[]));
            ips.retain(|ip| !self_ips.contains(ip));
            if ips.is_empty() {
                continue;
            }
            let rank = peer_priority_rank(self_user_id, &raw_peer);
            let dns_name = clean_dns_name(raw_peer.dns_name.as_deref());
            let clean_host = clean_opt_label(raw_peer.host_name.as_deref());
            let host_name = if !clean_host.is_empty() {
                clean_host
            } else if let Some(dns) = &dns_name {
                dns.split('.').next().unwrap_or(dns).to_string()
            } else {
                ips[0].to_string()
            };
            ranked_peers.push((
                rank,
                TailnetPeer {
                    host_name,
                    dns_name,
                    ips,
                },
            ));
        }
    }
    ranked_peers.sort_by(|(ra, a), (rb, b)| {
        ra.cmp(rb)
            .then_with(|| a.host_name.to_ascii_lowercase().cmp(&b.host_name.to_ascii_lowercase()))
            .then_with(|| a.host_name.cmp(&b.host_name))
            .then_with(|| a.dns_name.cmp(&b.dns_name))
            .then_with(|| a.ips.cmp(&b.ips))
    });
    ranked_peers.truncate(MAX_DISCOVERY_PEERS);
    let prioritized_count = ranked_peers.iter().take_while(|(rank, _)| *rank <= 1).count();
    let online_peers = ranked_peers.into_iter().map(|(_, peer)| peer).collect();

    Ok(TailnetSnapshot {
        backend_state,
        tailscale_online,
        self_host_name,
        self_dns_name,
        self_ips,
        online_peers,
        prioritized_count,
    })
}

/// Discover Horizon Home hubs across online tailnet peers on `port`.
///
/// # Errors
/// Returns [`SyncError::Discovery`] if invoking `tailscale status --json` fails, times out, or produces invalid JSON.
pub fn discover_tailnet_homes(port: u16, timeout: Duration) -> Result<DiscoveryReport, SyncError> {
    let mut latest = None;
    discover_tailnet_homes_progressive(port, timeout, &AtomicBool::new(false), |report, _| {
        latest = Some(report);
    })?;
    Ok(latest.unwrap_or_default())
}

fn discover_tailnet_homes_progressive(
    port: u16,
    timeout: Duration,
    cancel: &AtomicBool,
    mut on_report: impl FnMut(DiscoveryReport, bool),
) -> Result<(), SyncError> {
    let Some(raw_json) = run_tailscale_status_json(DEFAULT_TAILSCALE_CMD_TIMEOUT)? else {
        if !cancel.load(Ordering::Relaxed) {
            on_report(
                DiscoveryReport {
                    tailscale_available: false,
                    backend_state: String::from("NotInstalled"),
                    ..DiscoveryReport::default()
                },
                true,
            );
        }
        return Ok(());
    };
    let snap = parse_tailscale_peers_json(&raw_json)?;
    if !snap.tailscale_online {
        if !cancel.load(Ordering::Relaxed) {
            on_report(build_discovery_report(&snap, 0, Vec::new()), true);
        }
        return Ok(());
    }

    let split = snap.prioritized_count.min(snap.online_peers.len());
    if split > 0 && split < snap.online_peers.len() {
        let mut homes = probe_peers_cancellable(&snap.online_peers[..split], port, timeout, cancel);
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        on_report(build_discovery_report(&snap, split, homes.clone()), false);

        let extra = probe_peers_cancellable(&snap.online_peers[split..], port, timeout, cancel);
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        for home in extra {
            if !homes.iter().any(|existing| existing.ws_url == home.ws_url) {
                homes.push(home);
            }
        }
        sort_discovered_homes(&mut homes);
        on_report(build_discovery_report(&snap, snap.online_peers.len(), homes), true);
        return Ok(());
    }

    let homes = probe_peers_cancellable(&snap.online_peers, port, timeout, cancel);
    if !cancel.load(Ordering::Relaxed) {
        on_report(build_discovery_report(&snap, snap.online_peers.len(), homes), true);
    }
    Ok(())
}

fn build_discovery_report(snap: &TailnetSnapshot, probed_peers: usize, homes: Vec<DiscoveredHome>) -> DiscoveryReport {
    DiscoveryReport {
        tailscale_available: true,
        backend_state: snap.backend_state.clone(),
        tailscale_online: snap.tailscale_online,
        self_host_name: snap.self_host_name.clone(),
        self_dns_name: snap.self_dns_name.clone(),
        self_ips: snap.self_ips.clone(),
        probed_peers,
        homes,
    }
}

fn clean_dns_name(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim().trim_end_matches('.');
    if !(1..=253).contains(&trimmed.len()) {
        return None;
    }
    for label in trimmed.split('.') {
        let b = label.as_bytes();
        if !(1..=63).contains(&b.len()) || b[0] == b'-' || b[b.len() - 1] == b'-' {
            return None;
        }
        if !b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-') {
            return None;
        }
    }
    Some(trimmed.to_ascii_lowercase())
}

fn parse_ip_list(raw_ips: &[String]) -> Vec<IpAddr> {
    let (mut v4, mut v6) = (Vec::new(), Vec::new());
    for raw in raw_ips {
        match raw.trim().parse::<IpAddr>() {
            Ok(ip @ IpAddr::V4(_)) if !v4.contains(&ip) => v4.push(ip),
            Ok(ip @ IpAddr::V6(_)) if !v6.contains(&ip) => v6.push(ip),
            _ => {}
        }
    }
    v4.extend(v6);
    v4.truncate(MAX_PEER_IPS);
    v4
}

fn run_tailscale_status_json(timeout: Duration) -> Result<Option<String>, SyncError> {
    for candidate in std::iter::once("tailscale").chain(
        TAILSCALE_FALLBACK_BINS
            .iter()
            .copied()
            .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file())),
    ) {
        if let Some(json) = spawn_and_collect_tailscale(Path::new(candidate), timeout)? {
            return Ok(Some(json));
        }
    }
    Ok(None)
}

fn spawn_and_collect_tailscale(program: &Path, timeout: Duration) -> Result<Option<String>, SyncError> {
    let mut child = match Command::new(program)
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(SyncError::Io(err)),
    };

    let (stdout_pipe, stderr_pipe, deadline) = (child.stdout.take(), child.stderr.take(), Instant::now() + timeout);
    let (status_res, stdout_bytes, stderr_bytes) = std::thread::scope(|scope| {
        let out_h = scope.spawn(move || read_pipe_bounded(stdout_pipe, MAX_TAILSCALE_JSON_BYTES + 1));
        let err_h = scope.spawn(move || read_pipe_bounded(stderr_pipe, MAX_STDERR_BYTES));
        let wait_res = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if Instant::now() >= deadline => {
                    let _ = (child.kill(), child.wait());
                    break Err(SyncError::Discovery(String::from("tailscale status --json timed out")));
                }
                Ok(None) => std::thread::sleep(SUBPROCESS_POLL_INTERVAL),
                Err(err) => {
                    let _ = (child.kill(), child.wait());
                    break Err(SyncError::Io(err));
                }
            }
        };
        (
            wait_res,
            out_h.join().unwrap_or_default(),
            err_h.join().unwrap_or_default(),
        )
    });

    let status = status_res?;
    if stdout_bytes.len() > MAX_TAILSCALE_JSON_BYTES {
        return Err(SyncError::Discovery(String::from(
            "tailscale status --json output exceeded 16 MiB limit",
        )));
    }
    if !status.success() {
        let clean_err = sanitize_label(&String::from_utf8_lossy(&stderr_bytes), MAX_LABEL_CHARS);
        let detail = if clean_err.is_empty() {
            String::from("tailscale status --json failed")
        } else {
            format!("tailscale status --json failed: {clean_err}")
        };
        return Err(SyncError::Discovery(detail));
    }
    Ok(Some(String::from_utf8_lossy(&stdout_bytes).into_owned()))
}

fn read_pipe_bounded(pipe: Option<impl Read>, limit: usize) -> Vec<u8> {
    let Some(reader) = pipe else { return Vec::new() };
    let mut out = Vec::new();
    let _ = reader.take(limit as u64).read_to_end(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::net::IpAddr;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    use super::probe::{probe_peers_cancellable, resolve_host_and_ws_url};
    use super::{MAX_DISCOVERY_PEERS, TailnetPeer, clean_dns_name, parse_tailscale_peers_json};

    #[test]
    fn parse_tailscale_status_filters_online_peers_trims_magicdns_and_skips_self_ips() {
        let json = r#"{"Version":"1.78.1","BackendState":"Running","Self":{"HostName":"away-macbook","DNSName":"away-macbook.tailnet-f382.ts.net.","Online":true,"UserID":101,"TailscaleIPs":["100.64.0.2","fd7a:115c:a1e0::2"]},"Peer":{"nodekey:1":{"HostName":"studio-workstation","DNSName":"Studio-Workstation.tailnet-f382.ts.net.","Online":true,"UserID":101,"TailscaleIPs":["fd7a:115c:a1e0::10","100.106.71.89"]},"nodekey:2":{"HostName":"sleeping-box","DNSName":"sleeping-box.tailnet-f382.ts.net.","Online":false,"TailscaleIPs":["100.73.193.60"]},"nodekey:3":{"HostName":"alpha-home","DNSName":"","Online":true,"UserID":101,"TailscaleIPs":["100.88.1.9","100.64.0.2"]}}}"#;

        let snap = parse_tailscale_peers_json(json).expect("valid status");
        assert_eq!(snap.backend_state, "Running");
        assert!(snap.tailscale_online);
        assert_eq!(snap.self_host_name, "away-macbook");
        assert_eq!(snap.self_dns_name.as_deref(), Some("away-macbook.tailnet-f382.ts.net"));
        assert_eq!(snap.online_peers.len(), 2);
        assert_eq!(snap.online_peers[0].host_name, "alpha-home");
        assert_eq!(snap.online_peers[0].dns_name, None);
        assert_eq!(snap.online_peers[1].host_name, "studio-workstation");
        assert_eq!(
            snap.online_peers[1].dns_name.as_deref(),
            Some("studio-workstation.tailnet-f382.ts.net")
        );
        assert_eq!(
            snap.online_peers[1].ips,
            vec![
                "100.106.71.89".parse::<IpAddr>().expect("v4"),
                "fd7a:115c:a1e0::10".parse::<IpAddr>().expect("v6"),
            ]
        );
    }

    #[test]
    fn parse_tailscale_status_prioritizes_personal_and_workstation_peers_ahead_of_fleet() {
        let mut peers_json = String::new();
        for idx in 0..220 {
            if idx > 0 {
                peers_json.push(',');
            }
            let _ = write!(
                peers_json,
                r#""fleet-{idx:03}":{{"HostName":"a-fleet-{idx:03}","DNSName":"a-fleet-{idx:03}.ts.net.","Online":true,"UserID":0,"OS":"linux","Tags":["tag:fleet","tag:prod"],"TailscaleIPs":["100.65.{hi}.{lo}"]}}"#,
                hi = idx / 250,
                lo = (idx % 250) + 1
            );
        }
        let _ = write!(
            peers_json,
            r#","mac-dev":{{"HostName":"m-studio-mac","DNSName":"m-studio-mac.ts.net.","Online":true,"UserID":0,"OS":"macOS","Tags":["tag:dev"],"TailscaleIPs":["100.64.10.2"]}}"#
        );
        let _ = write!(
            peers_json,
            r#","personal-linux":{{"HostName":"z-personal-linux","DNSName":"z-personal-linux.ts.net.","Online":true,"UserID":4242,"OS":"linux","TailscaleIPs":["100.64.10.3"]}}"#
        );
        let payload = format!(
            r#"{{"BackendState":"Running","Self":{{"HostName":"travel-mac","Online":true,"UserID":4242,"TailscaleIPs":["100.64.10.1"]}},"Peer":{{{peers_json}}}}}"#
        );
        let snap = parse_tailscale_peers_json(&payload).expect("fleet + workstation json");
        assert_eq!(snap.online_peers.len(), 222);
        assert_eq!(snap.online_peers[0].host_name, "z-personal-linux");
        assert_eq!(snap.online_peers[1].host_name, "m-studio-mac");
        assert_eq!(snap.online_peers[2].host_name, "a-fleet-000");
        assert_eq!(snap.prioritized_count, 2);
    }

    #[test]
    fn probe_peers_cancellable_stops_immediately_when_cancelled() {
        let peers = vec![TailnetPeer {
            host_name: "unreachable-peer".into(),
            dns_name: None,
            ips: vec!["192.0.2.1".parse().expect("ip")],
        }];
        let cancel = AtomicBool::new(true);
        let started = Instant::now();
        let found = probe_peers_cancellable(&peers, 8787, Duration::from_secs(2), &cancel);
        assert!(found.is_empty());
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn parse_tailscale_status_handles_stopped_backend_null_maps_and_peer_cap() {
        let stopped = r#"{"BackendState":"Stopped","Self":{"HostName":"away-macbook","Online":false,"TailscaleIPs":null},"Peer":null}"#;
        let snap = parse_tailscale_peers_json(stopped).expect("stopped json");
        assert_eq!(snap.backend_state, "Stopped");
        assert!(!snap.tailscale_online);
        assert!(snap.online_peers.is_empty());

        let stale = r#"{"BackendState":"NeedsLogin","Peer":{"n1":{"HostName":"stale","Online":true,"TailscaleIPs":["100.64.0.9"]}}}"#;
        assert!(!parse_tailscale_peers_json(stale).expect("needs login").tailscale_online);

        let mut peers_json = String::new();
        for idx in 0..(MAX_DISCOVERY_PEERS + 16) {
            if idx > 0 {
                peers_json.push(',');
            }
            let _ = write!(
                peers_json,
                r#""k{idx:04}":{{"HostName":"peer-{idx:04}","Online":true,"Tags":["tag:fleet"],"TailscaleIPs":["100.70.{hi}.{lo}"]}}"#,
                hi = idx / 250,
                lo = (idx % 250) + 1
            );
        }
        let many = format!(r#"{{"BackendState":"Running","Peer":{{{peers_json}}}}}"#);
        let capped = parse_tailscale_peers_json(&many).expect("capped peers");
        assert_eq!(capped.online_peers.len(), MAX_DISCOVERY_PEERS);

        assert!(parse_tailscale_peers_json("{not valid json").is_err());
        assert!(parse_tailscale_peers_json("[]").is_err());
    }

    #[test]
    fn clean_dns_and_ws_url_formatting_handles_magicdns_ipv4_ipv6_and_host_injection() {
        assert_eq!(clean_dns_name(Some("box.ts.net.")), Some("box.ts.net".into()));
        assert_eq!(clean_dns_name(Some("-bad.ts.net.")), None);
        assert_eq!(clean_dns_name(Some("bad\r\nHost: evil")), None);

        let v4_addr = "100.64.0.10:8787".parse().expect("v4");
        let (h1, u1, _) = resolve_host_and_ws_url(v4_addr, "studio.tailnet.ts.net.").expect("magicdns");
        assert_eq!(
            (h1.as_str(), u1.as_str()),
            ("studio.tailnet.ts.net", "ws://studio.tailnet.ts.net:8787/sync")
        );

        let (h2, u2, _) = resolve_host_and_ws_url(v4_addr, "evil.com/path\r\nX:1").expect("fallback to ip");
        assert_eq!(
            (h2.as_str(), u2.as_str()),
            ("100.64.0.10", "ws://100.64.0.10:8787/sync")
        );

        let v6_addr = "[fd7a:115c:a1e0::5]:8787".parse().expect("v6");
        let (h3, u3, hdr3) = resolve_host_and_ws_url(v6_addr, "").expect("ipv6");
        assert_eq!(
            (h3.as_str(), u3.as_str(), hdr3.as_str()),
            (
                "fd7a:115c:a1e0::5",
                "ws://[fd7a:115c:a1e0::5]:8787/sync",
                "[fd7a:115c:a1e0::5]:8787"
            )
        );
    }
}

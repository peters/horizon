use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{MAX_LABEL_CHARS, PROTOCOL_VERSION, sanitize_label, validate_sync_id};
use serde::Deserialize;
use url::Url;

use super::{
    DiscoveredHome, MAX_DISCOVERY_CONCURRENCY, MAX_DISCOVERY_PEERS, MAX_PROBE_RESPONSE_BYTES, SYNC_PROBE_PATH,
    SYNC_PROBE_VERSION, TailnetPeer, clean_dns_name,
};

const MAX_PROBE_IPS_PER_PEER: usize = 2;

#[derive(Deserialize)]
struct RawProbeResponse {
    horizon_sync_probe: u32,
    protocol_version: u32,
    #[serde(default)]
    home_name: String,
    #[serde(default)]
    node_id: String,
}

/// Probe up to [`MAX_DISCOVERY_PEERS`] online tailnet peers concurrently and return verified [`DiscoveredHome`]s.
#[must_use]
pub fn probe_peers(peers: &[TailnetPeer], port: u16, timeout: Duration) -> Vec<DiscoveredHome> {
    probe_peers_cancellable(peers, port, timeout, &AtomicBool::new(false), None)
}

/// Probe up to [`MAX_DISCOVERY_PEERS`] peers concurrently with early cancellation and optional total time budget.
#[must_use]
pub(super) fn probe_peers_cancellable(
    peers: &[TailnetPeer],
    port: u16,
    timeout: Duration,
    cancel: &AtomicBool,
    budget: Option<Duration>,
) -> Vec<DiscoveredHome> {
    if peers.is_empty() || port == 0 || timeout.is_zero() || cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }
    let budget_deadline = budget.and_then(|limit| Instant::now().checked_add(limit));
    let capped = &peers[..peers.len().min(MAX_DISCOVERY_PEERS)];
    let worker_count = capped.len().min(MAX_DISCOVERY_CONCURRENCY);
    if worker_count <= 1 {
        let mut homes = Vec::new();
        for peer in capped {
            let Some(effective) = remaining_probe_timeout(timeout, cancel, budget_deadline) else {
                break;
            };
            if let Some(home) = probe_tailnet_peer(peer, port, effective) {
                homes.push(home);
            }
        }
        sort_discovered_homes(&mut homes);
        return homes;
    }

    let next_idx = AtomicUsize::new(0);
    let found: Mutex<Vec<DiscoveredHome>> = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for worker_id in 0..worker_count {
            let (next_ref, found_ref) = (&next_idx, &found);
            let run = move || {
                let mut local = Vec::new();
                while let Some(effective) = remaining_probe_timeout(timeout, cancel, budget_deadline) {
                    let Some(peer) = capped.get(next_ref.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    if let Some(home) = probe_tailnet_peer(peer, port, effective) {
                        local.push(home);
                    }
                }
                if !local.is_empty() {
                    found_ref.lock().unwrap_or_else(PoisonError::into_inner).extend(local);
                }
            };
            if std::thread::Builder::new()
                .name(format!("horizon-sync-probe-{worker_id}"))
                .spawn_scoped(scope, run)
                .is_err()
            {
                run();
            }
        }
    });
    let mut homes = found.into_inner().unwrap_or_else(PoisonError::into_inner);
    sort_discovered_homes(&mut homes);
    homes
}

fn remaining_probe_timeout(
    per_peer_timeout: Duration,
    cancel: &AtomicBool,
    budget_deadline: Option<Instant>,
) -> Option<Duration> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    match budget_deadline {
        Some(deadline) => {
            let rem = deadline.saturating_duration_since(Instant::now());
            (!rem.is_zero()).then(|| per_peer_timeout.min(rem))
        }
        None => Some(per_peer_timeout),
    }
}

/// Send an unauthenticated HTTP `GET /sync/probe` check to `addr` within `timeout`.
#[must_use]
pub fn probe_home_endpoint(addr: SocketAddr, host_label: &str, timeout: Duration) -> Option<DiscoveredHome> {
    probe_endpoint_inner(addr, host_label, host_label, timeout)
}

fn probe_tailnet_peer(peer: &TailnetPeer, port: u16, timeout: Duration) -> Option<DiscoveredHome> {
    let peer_deadline = Instant::now() + timeout;
    for &ip in peer.ips.iter().take(MAX_PROBE_IPS_PER_PEER) {
        let rem = peer_deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        let addr = SocketAddr::new(ip, port);
        let host = peer
            .dns_name
            .as_deref()
            .filter(|d| d.contains('.'))
            .map_or_else(|| ip.to_string(), str::to_owned);
        if let Some(home) = probe_endpoint_inner(addr, &host, &peer.host_name, rem) {
            return Some(home);
        }
    }
    None
}

fn probe_endpoint_inner(
    addr: SocketAddr,
    host_label: &str,
    fallback_name: &str,
    timeout: Duration,
) -> Option<DiscoveredHome> {
    if addr.port() == 0 || timeout.is_zero() {
        return None;
    }
    let (host, ws_url, host_hdr) = resolve_host_and_ws_url(addr, host_label)?;
    let deadline = Instant::now() + timeout;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    let _ = stream.set_nodelay(true);

    let write_rem = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())?;
    stream.set_write_timeout(Some(write_rem)).ok()?;
    let req = format!(
        "GET {SYNC_PROBE_PATH} HTTP/1.1\r\nHost: {host_hdr}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).ok()?;
    stream.flush().ok()?;

    let body = read_bounded_probe_body(&mut stream, deadline)?;
    let _ = stream.shutdown(Shutdown::Both);
    let parsed: RawProbeResponse = serde_json::from_slice(&body).ok()?;
    if parsed.horizon_sync_probe != SYNC_PROBE_VERSION || parsed.protocol_version != PROTOCOL_VERSION {
        return None;
    }

    let trimmed_node = parsed.node_id.trim();
    if !trimmed_node.is_empty() {
        validate_sync_id(trimmed_node, "probe.node_id").ok()?;
    }
    let clean_name = sanitize_label(&parsed.home_name, MAX_LABEL_CHARS);
    let clean_fallback = sanitize_label(fallback_name, MAX_LABEL_CHARS);
    let name = if !clean_name.is_empty() {
        clean_name
    } else if !clean_fallback.is_empty() {
        clean_fallback
    } else {
        host.clone()
    };

    Some(DiscoveredHome {
        name,
        host,
        port: addr.port(),
        addr,
        ws_url,
        node_id: trimmed_node.to_string(),
    })
}

fn read_bounded_probe_body(stream: &mut TcpStream, deadline: Instant) -> Option<Vec<u8>> {
    let mut buf = [0u8; MAX_PROBE_RESPONSE_BYTES + 1];
    let (mut total, mut header_end, mut expected_end) = (0usize, None, None);

    while total < buf.len() {
        let rem = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())?;
        stream.set_read_timeout(Some(rem)).ok()?;
        match stream.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(n);
                if total > MAX_PROBE_RESPONSE_BYTES {
                    return None;
                }
                if header_end.is_none()
                    && let Some(h_end) = buf[..total].windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
                {
                    let (status_ok, content_len) = inspect_probe_headers(&buf[..h_end])?;
                    if !status_ok {
                        return None;
                    }
                    header_end = Some(h_end);
                    if let Some(cl) = content_len {
                        let end = h_end.checked_add(cl).filter(|&e| e <= MAX_PROBE_RESPONSE_BYTES)?;
                        expected_end = Some(end);
                    }
                }
                if expected_end.is_some_and(|end| total >= end) {
                    break;
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }

    let (h_end, b_end) = (header_end?, expected_end.unwrap_or(total));
    (total >= b_end && h_end < b_end).then(|| buf[h_end..b_end].to_vec())
}

fn inspect_probe_headers(header_bytes: &[u8]) -> Option<(bool, Option<usize>)> {
    let mut lines = std::str::from_utf8(header_bytes).ok()?.split("\r\n");
    let mut parts = lines.next()?.split_whitespace();
    if !parts.next()?.starts_with("HTTP/1.") {
        return None;
    }
    if parts.next()? != "200" {
        return Some((false, None));
    }
    let mut content_len = None;
    for line in lines.filter(|l| !l.is_empty()) {
        let (name, val) = line.split_once(':')?;
        let hdr = name.trim();
        if hdr.eq_ignore_ascii_case("transfer-encoding") {
            return None;
        }
        if hdr.eq_ignore_ascii_case("content-length") {
            let parsed = val.trim().parse::<usize>().ok()?;
            if content_len.replace(parsed).is_some_and(|prev| prev != parsed) {
                return None;
            }
        }
    }
    Some((true, content_len))
}

pub(super) fn resolve_host_and_ws_url(addr: SocketAddr, host_label: &str) -> Option<(String, String, String)> {
    let port = addr.port();
    let candidate = host_label
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    let fallback_ip = addr.ip().to_string();
    let chosen = if candidate.is_empty() {
        fallback_ip.as_str()
    } else {
        candidate
    };

    let (clean_host, authority_host) = if let Ok(v6) = chosen.parse::<Ipv6Addr>() {
        let canon = v6.to_string();
        (canon.clone(), format!("[{canon}]"))
    } else if let Ok(v4) = chosen.parse::<Ipv4Addr>() {
        let canon = v4.to_string();
        (canon.clone(), canon)
    } else if let Some(dns) = clean_dns_name(Some(chosen)) {
        (dns.clone(), dns)
    } else if let IpAddr::V6(v6) = addr.ip() {
        let canon = v6.to_string();
        (canon.clone(), format!("[{canon}]"))
    } else {
        (fallback_ip.clone(), fallback_ip)
    };

    let ws_url = format!("ws://{authority_host}:{port}/sync");
    let parsed = Url::parse(&ws_url).ok()?;
    (parsed.scheme() == "ws" && parsed.host_str().is_some_and(|h| !h.is_empty()))
        .then(|| (clean_host, ws_url, format!("{authority_host}:{port}")))
}

pub(super) fn sort_discovered_homes(homes: &mut [DiscoveredHome]) {
    homes.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.host.to_ascii_lowercase().cmp(&b.host.to_ascii_lowercase()))
            .then_with(|| a.host.cmp(&b.host))
            .then_with(|| a.port.cmp(&b.port))
    });
}

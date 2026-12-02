use std::io::{ErrorKind, Read as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::sync::SyncError;

pub const MAX_TAILSCALE_STATUS_BYTES: usize = 16 * 1_048_576;
pub const TAILSCALE_STATUS_TIMEOUT: Duration = Duration::from_secs(3);

const TAILSCALE_BIN_CANDIDATES: &[&str] = &[
    "tailscale",
    "/opt/homebrew/bin/tailscale",
    "/usr/local/bin/tailscale",
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HomeTailnetDiscovery {
    pub tailscale_online: bool,
    pub device_name: String,
    pub dns_name: Option<String>,
    pub tailnet_ips: Vec<IpAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeTailnetState {
    pub tailscale_online: bool,
    pub device_name: String,
    pub dns_name: Option<String>,
    pub tailnet_ips: Vec<IpAddr>,
    pub listen_addrs: Vec<SocketAddr>,
}

/// Resolve listener addresses for the in-process Home service (`SYNC-52`).
///
/// Always binds `127.0.0.1:<port>` first, refuses unspecified wildcard (`0.0.0.0` / `::`),
/// multicast, and broadcast addresses, and appends deduplicated tailnet addresses on `<port>`.
///
/// # Errors
/// Returns [`SyncError::HomeConfig`] if any IP in `tailnet_ips` is unspecified, multicast, or broadcast.
pub fn resolve_home_listen_addrs(port: u16, tailnet_ips: &[IpAddr]) -> Result<Vec<SocketAddr>, SyncError> {
    for &ip in tailnet_ips {
        if ip.is_unspecified() {
            return Err(SyncError::HomeConfig(format!(
                "refusing unspecified wildcard bind address '{ip}'"
            )));
        }
        if ip.is_multicast() || ip == IpAddr::V4(Ipv4Addr::BROADCAST) {
            return Err(SyncError::HomeConfig(format!(
                "refusing non-unicast bind address '{ip}'"
            )));
        }
    }
    let mut addrs = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)];
    for &ip in tailnet_ips {
        if ip == IpAddr::V4(Ipv4Addr::LOCALHOST) {
            continue;
        }
        let candidate = SocketAddr::new(ip, port);
        if !addrs.contains(&candidate) {
            addrs.push(candidate);
        }
    }
    Ok(addrs)
}

#[must_use]
pub fn discover_home_tailnet() -> HomeTailnetDiscovery {
    let Some(stdout) = run_bounded_candidates(
        TAILSCALE_BIN_CANDIDATES,
        &["status", "--json"],
        MAX_TAILSCALE_STATUS_BYTES,
        TAILSCALE_STATUS_TIMEOUT,
    ) else {
        return HomeTailnetDiscovery::default();
    };
    parse_home_tailnet_status(&String::from_utf8_lossy(&stdout)).unwrap_or_default()
}

#[must_use]
pub fn parse_home_tailnet_status(json: &str) -> Option<HomeTailnetDiscovery> {
    if json.len() > MAX_TAILSCALE_STATUS_BYTES {
        return None;
    }
    let raw: RawTailscaleStatus = serde_json::from_str(json).ok()?;
    let self_node = raw.self_node.unwrap_or_default();
    let tailscale_online = match raw.backend_state.as_deref().map(str::trim) {
        Some(state) if !state.is_empty() => state.eq_ignore_ascii_case("Running") && self_node.online.unwrap_or(true),
        _ => self_node.online.unwrap_or(false),
    };
    let dns_name = trim_dns_name(&self_node.dns_name);
    let device_name = dns_name
        .as_deref()
        .map(short_dns_label)
        .or_else(|| sanitized_host_name(&self_node.host_name))
        .unwrap_or_default();
    let mut tailnet_ips = Vec::new();
    if tailscale_online {
        for raw_ip in &self_node.tailscale_ips {
            if let Ok(ip) = raw_ip.trim().parse::<IpAddr>()
                && !ip.is_unspecified()
                && !ip.is_loopback()
                && !ip.is_multicast()
                && ip != IpAddr::V4(Ipv4Addr::BROADCAST)
                && !tailnet_ips.contains(&ip)
            {
                tailnet_ips.push(ip);
            }
        }
    }
    Some(HomeTailnetDiscovery {
        tailscale_online,
        device_name,
        dns_name,
        tailnet_ips,
    })
}

fn run_bounded_candidates(candidates: &[&str], args: &[&str], max_bytes: usize, timeout: Duration) -> Option<Vec<u8>> {
    for &program in candidates {
        match Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => return collect_bounded_child(child, max_bytes, timeout),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                tracing::debug!("{program} spawn failed: {err}");
                return None;
            }
        }
    }
    None
}

fn collect_bounded_child(mut child: Child, max_bytes: usize, timeout: Duration) -> Option<Vec<u8>> {
    let Some(stdout) = child.stdout.take() else {
        let _ = (child.kill(), child.wait());
        return None;
    };
    let cap = u64::try_from(max_bytes).unwrap_or(u64::MAX).saturating_add(1);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    if std::thread::Builder::new()
        .name("tailscale-stdout".into())
        .spawn(move || {
            let mut buf = Vec::new();
            let _ = tx.send(stdout.take(cap).read_to_end(&mut buf).map(|_| buf));
        })
        .is_err()
    {
        let _ = (child.kill(), child.wait());
        return None;
    }
    let (mut captured, deadline) = (None, Instant::now() + timeout);
    let status = loop {
        if captured.is_none()
            && let Ok(res) = rx.try_recv()
        {
            if res.as_ref().is_ok_and(|b| b.len() > max_bytes) {
                let _ = (child.kill(), child.wait());
                return None;
            }
            captured = Some(res);
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                let _ = (child.kill(), child.wait());
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let rem = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(25));
    let bytes = captured.or_else(|| rx.recv_timeout(rem).ok())?.ok()?;
    (bytes.len() <= max_bytes).then_some(bytes)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawTailscaleStatus {
    #[serde(rename = "BackendState")]
    backend_state: Option<String>,
    #[serde(rename = "Self")]
    self_node: Option<RawTailscaleSelf>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawTailscaleSelf {
    #[serde(rename = "DNSName")]
    dns_name: String,
    #[serde(rename = "HostName")]
    host_name: String,
    #[serde(rename = "Online")]
    online: Option<bool>,
    #[serde(rename = "TailscaleIPs")]
    tailscale_ips: Vec<String>,
}

pub(super) fn non_empty_trimmed(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(super) fn trim_dns_name(value: &str) -> Option<String> {
    non_empty_trimmed(value).map(|dns| dns.trim_end_matches('.').to_string())
}

fn sanitized_host_name(value: &str) -> Option<String> {
    let host = non_empty_trimmed(value)?;
    (!host.contains(char::is_whitespace)).then_some(host)
}

fn short_dns_label(value: &str) -> String {
    value.split('.').next().unwrap_or(value).to_string()
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::time::{Duration, Instant};

    use super::{
        MAX_TAILSCALE_STATUS_BYTES, parse_home_tailnet_status, resolve_home_listen_addrs, run_bounded_candidates,
    };
    use crate::sync::DEFAULT_HUB_PORT;

    #[test]
    fn resolve_home_listen_addrs_enforces_loopback_first_and_rejects_wildcards() {
        let ipv4_ts: IpAddr = "100.106.71.89".parse().expect("ipv4");
        let ipv6_ts: IpAddr = "fd7a:115c:a1e0::1".parse().expect("ipv6");
        let loopback: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

        let addrs = resolve_home_listen_addrs(DEFAULT_HUB_PORT, &[loopback, ipv4_ts, ipv6_ts, ipv4_ts]).expect("valid");
        assert_eq!(
            addrs,
            vec![
                SocketAddr::new(loopback, DEFAULT_HUB_PORT),
                SocketAddr::new(ipv4_ts, DEFAULT_HUB_PORT),
                SocketAddr::new(ipv6_ts, DEFAULT_HUB_PORT),
            ]
        );

        assert!(resolve_home_listen_addrs(DEFAULT_HUB_PORT, &[IpAddr::V4(Ipv4Addr::UNSPECIFIED)]).is_err());
        assert!(resolve_home_listen_addrs(DEFAULT_HUB_PORT, &[IpAddr::V6(Ipv6Addr::UNSPECIFIED)]).is_err());
        assert!(resolve_home_listen_addrs(DEFAULT_HUB_PORT, &[IpAddr::V4(Ipv4Addr::BROADCAST)]).is_err());
    }

    #[test]
    fn parse_home_tailnet_status_extracts_self_identity_and_filters_stopped_backends() {
        let running = parse_home_tailnet_status(
            r#"{
                "BackendState": "Running",
                "Self": {
                    "DNSName": "studio-box.example.ts.net.",
                    "HostName": "Studio-Box",
                    "Online": true,
                    "TailscaleIPs": ["100.106.71.89", "fd7a:115c:a1e0::7", "0.0.0.0", "127.0.0.1"]
                }
            }"#,
        )
        .expect("parsed");
        assert!(running.tailscale_online);
        assert_eq!(running.device_name, "studio-box");
        assert_eq!(running.dns_name.as_deref(), Some("studio-box.example.ts.net"));
        assert_eq!(
            running.tailnet_ips,
            vec![
                "100.106.71.89".parse::<IpAddr>().expect("v4"),
                "fd7a:115c:a1e0::7".parse::<IpAddr>().expect("v6"),
            ]
        );

        let stopped = parse_home_tailnet_status(
            r#"{
                "BackendState": "Stopped",
                "Self": {
                    "DNSName": "studio-box.example.ts.net.",
                    "HostName": "Studio-Box",
                    "Online": false,
                    "TailscaleIPs": ["100.106.71.89"]
                }
            }"#,
        )
        .expect("parsed stopped");
        assert!(!stopped.tailscale_online);
        assert!(stopped.tailnet_ips.is_empty());
        assert_eq!(stopped.device_name, "studio-box");
    }

    #[test]
    fn bounded_tailscale_runner_and_parser_handle_fallbacks_oversized_and_stalled_inputs() {
        assert_eq!(MAX_TAILSCALE_STATUS_BYTES, 16 * 1_048_576);
        assert!(parse_home_tailnet_status("{invalid json").is_none());
        let oversized = format!(
            "{{\"BackendState\":\"Running\",\"Pad\":\"{}\"}}",
            "x".repeat(MAX_TAILSCALE_STATUS_BYTES)
        );
        assert!(oversized.len() > MAX_TAILSCALE_STATUS_BYTES);
        assert!(parse_home_tailnet_status(&oversized).is_none());

        #[cfg(unix)]
        {
            let fallback_bytes = run_bounded_candidates(
                &["/nonexistent/tailscale-not-in-path", "/bin/sh"],
                &[
                    "-c",
                    "printf '{\"BackendState\":\"Running\",\"Self\":{\"HostName\":\"mac-studio\",\"Online\":true}}'",
                ],
                512,
                Duration::from_secs(2),
            )
            .expect("fallback candidate stdout");
            let parsed = parse_home_tailnet_status(&String::from_utf8_lossy(&fallback_bytes)).expect("parsed");
            assert_eq!(parsed.device_name, "mac-studio");

            assert!(
                run_bounded_candidates(
                    &["/nonexistent/tailscale-a", "/nonexistent/tailscale-b"],
                    &["status", "--json"],
                    512,
                    Duration::from_secs(1),
                )
                .is_none()
            );

            let too_big = run_bounded_candidates(
                &["/bin/sh"],
                &["-c", "dd if=/dev/zero bs=256 count=8 2>/dev/null"],
                512,
                Duration::from_secs(2),
            );
            assert!(too_big.is_none());

            let started = Instant::now();
            let timed_out = run_bounded_candidates(&["/bin/sh"], &["-c", "sleep 5"], 512, Duration::from_millis(60));
            assert!(timed_out.is_none());
            assert!(started.elapsed() < Duration::from_secs(2));
        }
    }
}

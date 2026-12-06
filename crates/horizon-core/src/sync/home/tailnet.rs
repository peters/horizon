mod process;
mod recovery;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use serde::Deserialize;
use url::Url;

use self::process::{CandidateRun, run_bounded_candidates};
pub use self::recovery::{
    TailscaleRecoveryAction, TailscaleRecoveryOutcome, extract_tailscale_auth_url, run_tailscale_recovery,
};
use crate::sync::SyncError;

pub const MAX_TAILSCALE_STATUS_BYTES: usize = 16 * 1_048_576;
pub const TAILSCALE_STATUS_TIMEOUT: Duration = Duration::from_secs(3);
pub const MAX_TAILSCALE_AUTH_URL_LEN: usize = 2_048;

pub(super) const TAILSCALE_BIN_CANDIDATES: &[&str] = &[
    "tailscale",
    "/opt/homebrew/bin/tailscale",
    "/usr/local/bin/tailscale",
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HomeTailscaleStatus {
    Ready,
    Missing,
    #[default]
    Stopped,
    SignedOut {
        auth_url: Option<String>,
    },
    LoopbackOnly,
}

impl HomeTailscaleStatus {
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HomeTailnetDiscovery {
    pub tailscale_status: HomeTailscaleStatus,
    pub tailscale_online: bool,
    pub device_name: String,
    pub dns_name: Option<String>,
    pub tailnet_ips: Vec<IpAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeTailnetState {
    pub tailscale_status: HomeTailscaleStatus,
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
    discover_home_tailnet_with_candidates(
        TAILSCALE_BIN_CANDIDATES,
        &["status", "--json"],
        MAX_TAILSCALE_STATUS_BYTES,
        TAILSCALE_STATUS_TIMEOUT,
    )
}

fn discover_home_tailnet_with_candidates(
    candidates: &[&str],
    args: &[&str],
    max_bytes: usize,
    timeout: Duration,
) -> HomeTailnetDiscovery {
    match run_bounded_candidates(candidates, args, max_bytes, timeout, false) {
        CandidateRun::NotFound => HomeTailnetDiscovery {
            tailscale_status: HomeTailscaleStatus::Missing,
            ..HomeTailnetDiscovery::default()
        },
        CandidateRun::Failed | CandidateRun::Output { timed_out: true, .. } => HomeTailnetDiscovery::default(),
        CandidateRun::Output {
            stdout,
            timed_out: false,
            ..
        } => parse_home_tailnet_status(&String::from_utf8_lossy(&stdout)).unwrap_or_default(),
    }
}

#[must_use]
pub fn sanitize_tailscale_auth_url(raw: &str) -> Option<String> {
    if raw.len() > MAX_TAILSCALE_AUTH_URL_LEN || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return None;
    }
    let after_scheme = raw.strip_prefix("https://")?;
    if after_scheme.is_empty() || after_scheme.starts_with(['/', '\\', '@', ':']) {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    Some(raw.to_string())
}

#[must_use]
pub fn parse_home_tailnet_status(json: &str) -> Option<HomeTailnetDiscovery> {
    if json.len() > MAX_TAILSCALE_STATUS_BYTES {
        return None;
    }
    let raw: RawTailscaleStatus = serde_json::from_str(json).ok()?;
    let auth_url = raw.auth_url.as_deref().and_then(sanitize_tailscale_auth_url);
    let self_node = raw.self_node.unwrap_or_default();
    let dns_name = trim_dns_name(&self_node.dns_name);
    let device_name = dns_name
        .as_deref()
        .map(short_dns_label)
        .or_else(|| sanitized_host_name(&self_node.host_name))
        .unwrap_or_default();
    let candidate_ips = collect_valid_tailnet_ips(&self_node.tailscale_ips);
    let backend_state = raw
        .backend_state
        .as_deref()
        .map(str::trim)
        .filter(|state| !state.is_empty())
        .map(str::to_ascii_lowercase);
    let (tailscale_status, tailscale_online, tailnet_ips) = match backend_state.as_deref() {
        Some("needslogin" | "needsmachineauth") => (HomeTailscaleStatus::SignedOut { auth_url }, false, Vec::new()),
        Some("stopped" | "nostate" | "starting") => (HomeTailscaleStatus::Stopped, false, Vec::new()),
        Some("running") => {
            if self_node.online.unwrap_or(true) && !candidate_ips.is_empty() {
                (HomeTailscaleStatus::Ready, true, candidate_ips)
            } else {
                (HomeTailscaleStatus::LoopbackOnly, false, Vec::new())
            }
        }
        _ => {
            if self_node.online.unwrap_or(false) && !candidate_ips.is_empty() {
                (HomeTailscaleStatus::Ready, true, candidate_ips)
            } else {
                (HomeTailscaleStatus::Stopped, false, Vec::new())
            }
        }
    };
    Some(HomeTailnetDiscovery {
        tailscale_status,
        tailscale_online,
        device_name,
        dns_name,
        tailnet_ips,
    })
}

fn collect_valid_tailnet_ips(raw_ips: &[String]) -> Vec<IpAddr> {
    let mut tailnet_ips = Vec::new();
    for raw_ip in raw_ips {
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
    tailnet_ips
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawTailscaleStatus {
    #[serde(rename = "BackendState")]
    backend_state: Option<String>,
    #[serde(rename = "AuthURL")]
    auth_url: Option<String>,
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
        HomeTailscaleStatus, MAX_TAILSCALE_AUTH_URL_LEN, MAX_TAILSCALE_STATUS_BYTES,
        discover_home_tailnet_with_candidates, parse_home_tailnet_status, resolve_home_listen_addrs,
        sanitize_tailscale_auth_url,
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
    fn sanitize_tailscale_auth_url_enforces_https_length_and_charset_rules() {
        assert_eq!(
            sanitize_tailscale_auth_url("https://login.tailscale.com/a/abc123").as_deref(),
            Some("https://login.tailscale.com/a/abc123")
        );
        assert!(sanitize_tailscale_auth_url("").is_none());
        assert!(sanitize_tailscale_auth_url("http://login.tailscale.com/a/abc123").is_none());
        assert!(sanitize_tailscale_auth_url("https://").is_none());
        assert!(sanitize_tailscale_auth_url("https:///path").is_none());
        assert!(sanitize_tailscale_auth_url("https://login.tailscale.com/a/abc 123").is_none());
        assert!(sanitize_tailscale_auth_url("https://login.tailscale.com/a/abc\n123").is_none());
        assert!(sanitize_tailscale_auth_url("https://user@login.tailscale.com/a/abc123").is_none());

        let prefix = "https://login.tailscale.com/a/";
        let exact_max = format!("{prefix}{}", "a".repeat(MAX_TAILSCALE_AUTH_URL_LEN - prefix.len()));
        assert_eq!(exact_max.len(), MAX_TAILSCALE_AUTH_URL_LEN);
        assert!(sanitize_tailscale_auth_url(&exact_max).is_some());

        let too_long = format!("{exact_max}x");
        assert!(sanitize_tailscale_auth_url(&too_long).is_none());
    }

    #[test]
    fn parse_home_tailnet_status_classifies_all_backend_states() {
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
        assert_eq!(running.tailscale_status, HomeTailscaleStatus::Ready);
        assert!(running.tailscale_status.is_ready());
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

        let needs_login = parse_home_tailnet_status(
            r#"{
                "BackendState": "NeedsLogin",
                "AuthURL": "https://login.tailscale.com/a/123456",
                "Self": { "HostName": "Studio-Box", "TailscaleIPs": ["100.106.71.89"] }
            }"#,
        )
        .expect("needs login");
        assert_eq!(
            needs_login.tailscale_status,
            HomeTailscaleStatus::SignedOut {
                auth_url: Some("https://login.tailscale.com/a/123456".into()),
            }
        );
        assert!(!needs_login.tailscale_online);
        assert!(needs_login.tailnet_ips.is_empty());

        let needs_machine_auth = parse_home_tailnet_status(
            r#"{
                "BackendState": "needsmachineauth",
                "AuthURL": "http://insecure.example/bad",
                "Self": { "HostName": "Studio-Box" }
            }"#,
        )
        .expect("needs machine auth");
        assert_eq!(
            needs_machine_auth.tailscale_status,
            HomeTailscaleStatus::SignedOut { auth_url: None }
        );

        for state in ["Stopped", "NoState", "Starting"] {
            let parsed = parse_home_tailnet_status(&format!(
                r#"{{"BackendState":"{state}","Self":{{"DNSName":"studio-box.example.ts.net.","Online":false,"TailscaleIPs":["100.106.71.89"]}}}}"#
            ))
            .expect("parsed stopped-like");
            assert_eq!(parsed.tailscale_status, HomeTailscaleStatus::Stopped);
            assert!(!parsed.tailscale_online);
            assert!(parsed.tailnet_ips.is_empty());
        }

        let running_offline = parse_home_tailnet_status(
            r#"{"BackendState":"Running","Self":{"HostName":"Studio-Box","Online":false,"TailscaleIPs":["100.106.71.89"]}}"#,
        )
        .expect("running offline");
        assert_eq!(running_offline.tailscale_status, HomeTailscaleStatus::LoopbackOnly);
        assert!(!running_offline.tailscale_online);
        assert!(running_offline.tailnet_ips.is_empty());

        let running_no_ips = parse_home_tailnet_status(
            r#"{"BackendState":"Running","Self":{"HostName":"Studio-Box","Online":true,"TailscaleIPs":["127.0.0.1"]}}"#,
        )
        .expect("running no ips");
        assert_eq!(running_no_ips.tailscale_status, HomeTailscaleStatus::LoopbackOnly);
        assert!(!running_no_ips.tailscale_online);

        let missing_state_online = parse_home_tailnet_status(
            r#"{"Self":{"HostName":"Studio-Box","Online":true,"TailscaleIPs":["100.106.71.89"]}}"#,
        )
        .expect("missing state online");
        assert_eq!(missing_state_online.tailscale_status, HomeTailscaleStatus::Ready);
        assert!(missing_state_online.tailscale_online);

        let missing_state_offline =
            parse_home_tailnet_status(r#"{"Self":{"HostName":"Studio-Box"}}"#).expect("missing state offline");
        assert_eq!(missing_state_offline.tailscale_status, HomeTailscaleStatus::Stopped);
        assert!(!missing_state_offline.tailscale_online);
    }

    #[test]
    fn bounded_tailscale_runner_distinguishes_missing_stopped_nonzero_json_and_limits() {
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
            let missing = discover_home_tailnet_with_candidates(
                &["/nonexistent/tailscale-a", "/nonexistent/tailscale-b"],
                &["status", "--json"],
                512,
                Duration::from_secs(1),
            );
            assert_eq!(missing.tailscale_status, HomeTailscaleStatus::Missing);
            assert!(!missing.tailscale_online);

            let nonzero_json = discover_home_tailnet_with_candidates(
                &["/nonexistent/tailscale-not-in-path", "/bin/sh"],
                &[
                    "-c",
                    "printf '{\"BackendState\":\"NeedsLogin\",\"AuthURL\":\"https://login.tailscale.com/a/nonzero\",\"Self\":{\"HostName\":\"mac-studio\"}}'; exit 1",
                ],
                512,
                Duration::from_secs(2),
            );
            assert_eq!(
                nonzero_json.tailscale_status,
                HomeTailscaleStatus::SignedOut {
                    auth_url: Some("https://login.tailscale.com/a/nonzero".into()),
                }
            );
            assert_eq!(nonzero_json.device_name, "mac-studio");

            let nonzero_plain_error = discover_home_tailnet_with_candidates(
                &["/bin/sh"],
                &["-c", "printf 'failed to connect to local tailscaled\\n'; exit 1"],
                512,
                Duration::from_secs(2),
            );
            assert_eq!(nonzero_plain_error.tailscale_status, HomeTailscaleStatus::Stopped);

            let too_big = discover_home_tailnet_with_candidates(
                &["/bin/sh"],
                &["-c", "dd if=/dev/zero bs=256 count=8 2>/dev/null"],
                512,
                Duration::from_secs(2),
            );
            assert_eq!(too_big.tailscale_status, HomeTailscaleStatus::Stopped);

            let started = Instant::now();
            let timed_out = discover_home_tailnet_with_candidates(
                &["/bin/sh"],
                &["-c", "exec sleep 5"],
                512,
                Duration::from_millis(60),
            );
            assert_eq!(timed_out.tailscale_status, HomeTailscaleStatus::Stopped);
            assert!(started.elapsed() < Duration::from_secs(2));
        }
    }
}

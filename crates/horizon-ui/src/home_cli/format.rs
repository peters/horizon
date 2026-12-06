//! Output formatting, pairing link assembly, and device lookup for `horizon home` (`H4`).

use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr};

use horizon_core::current_unix_millis;
use horizon_core::sync::{
    DEFAULT_HUB_PORT, HomePairedDevice, HomePairingCode, HomeTailscaleStatus, PairingLink, PairingQrMatrix,
    SyncDeviceRole, SyncHomeService, format_pairing_link,
};

/// Snapshot of a running home service used to render `H4` CLI summaries and pairing links.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HomeStatusView {
    pub home_name: String,
    pub node_id: String,
    pub listen_port: u16,
    pub tailscale_online: bool,
    pub tailscale_status: HomeTailscaleStatus,
    pub tailnet_reachable: bool,
    pub dns_name: Option<String>,
    pub tailnet_ips: Vec<IpAddr>,
    pub devices: Vec<HomePairedDevice>,
    pub now_ms: u64,
}

impl HomeStatusView {
    pub(crate) fn from_service(service: &SyncHomeService) -> Result<Self, String> {
        let tailnet = service.tailnet_state();
        let listen_port = tailnet.listen_addrs.first().map_or(DEFAULT_HUB_PORT, SocketAddr::port);
        let home_name = if tailnet.device_name.trim().is_empty() {
            service.node_id().to_owned()
        } else {
            tailnet.device_name.clone()
        };
        let devices = service.devices().map_err(|error| error.to_string())?;
        let now_ms = u64::try_from(current_unix_millis()).unwrap_or(0);
        Ok(Self {
            home_name,
            node_id: service.node_id().to_owned(),
            listen_port,
            tailscale_online: tailnet.tailscale_online,
            tailscale_status: tailnet.tailscale_status.clone(),
            tailnet_reachable: service.tailnet_reachable(),
            dns_name: tailnet.dns_name.clone(),
            tailnet_ips: tailnet.tailnet_ips.clone(),
            devices,
            now_ms,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RevokeResolveError {
    NotFound(String),
    Ambiguous { query: String, device_ids: Vec<String> },
}

impl std::fmt::Display for RevokeResolveError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(query) => write!(formatter, "no paired device matches '{query}'"),
            Self::Ambiguous { query, device_ids } => write!(
                formatter,
                "'{query}' matches multiple paired devices ({}); pass an exact device ID",
                device_ids.join(", ")
            ),
        }
    }
}

#[must_use]
pub(crate) const fn role_label(role: SyncDeviceRole) -> &'static str {
    match role {
        SyncDeviceRole::Full => "Full access",
        SyncDeviceRole::ViewAndApprove => "View & approve",
        SyncDeviceRole::Unspecified => "Unspecified",
    }
}

/// Resolves the preferred externally reachable host and builds the canonical `horizon://pair?...` link.
pub(crate) fn endpoint_and_link(status: &HomeStatusView, code: &str) -> Result<(String, PairingLink), String> {
    let link_port = (status.listen_port != 0 && status.listen_port != DEFAULT_HUB_PORT).then_some(status.listen_port);
    let candidate_hosts = preferred_hosts(status);
    for host in candidate_hosts {
        if let Ok(link) = PairingLink::new(&host, link_port, code) {
            let display_host = if link.host.contains(':') && !link.host.starts_with('[') {
                format!("[{}]", link.host)
            } else {
                link.host.clone()
            };
            let address = match link.port {
                Some(port) => format!("{display_host}:{port}"),
                None => display_host,
            };
            return Ok((address, link));
        }
    }
    Err("could not build a valid pairing link for this home address".to_owned())
}

fn preferred_hosts(status: &HomeStatusView) -> Vec<String> {
    let mut hosts = Vec::new();
    if status.tailscale_online {
        if let Some(dns) = &status.dns_name {
            let trimmed = dns.trim().trim_end_matches('.');
            if !trimmed.is_empty() {
                hosts.push(trimmed.to_owned());
            }
        }
        for ip in status.tailnet_ips.iter().filter(|ip| ip.is_ipv4()) {
            hosts.push(ip.to_string());
        }
        for ip in status.tailnet_ips.iter().filter(|ip| ip.is_ipv6()) {
            hosts.push(ip.to_string());
        }
    }
    hosts.push("127.0.0.1".to_owned());
    hosts
}

/// Formats the `H4` terminal output of `horizon home`.
pub(crate) fn format_home_summary(
    status: &HomeStatusView,
    code: &HomePairingCode,
    service_note: Option<&str>,
) -> Result<String, String> {
    let (address, link) = endpoint_and_link(status, code.code())?;
    let mut out = String::new();
    let _ = writeln!(out, "Horizon home is running on {}.", status.home_name);
    out.push('\n');
    let _ = writeln!(out, "  Address  {address}");
    if !status.tailscale_online {
        let _ = writeln!(
            out,
            "  Note     Tailscale is not on. Turn on Tailscale so away devices can reach this home."
        );
    }
    if let Some(note) = service_note.filter(|text| !text.trim().is_empty()) {
        let _ = writeln!(out, "  Service  {}", note.trim());
    }
    let _ = writeln!(
        out,
        "  Code     {}   {} · single use · 10 min",
        link.canonical_code(),
        role_label(code.role)
    );
    let _ = writeln!(out, "  Link     {link}");
    out.push('\n');
    write_summary_devices(&mut out, &status.devices, status.now_ms);
    out.push('\n');
    let _ = writeln!(out, "  New code  horizon home code [--view-and-approve]");
    let _ = writeln!(out, "  Devices   horizon home devices");
    let _ = writeln!(out, "  Remove    horizon home revoke <device>");
    let _ = writeln!(out, "  Stop      horizon home stop");
    Ok(out)
}

fn write_summary_devices(out: &mut String, devices: &[HomePairedDevice], now_ms: u64) {
    if devices.is_empty() {
        let _ = writeln!(out, "  Devices  none yet");
        return;
    }
    let online_count = devices.iter().filter(|device| device.online).count();
    let _ = writeln!(out, "  Devices  {} paired · {online_count} online", devices.len());
    for device in devices {
        let presence = device_presence_label(device, now_ms);
        let _ = writeln!(
            out,
            "           {} ({}) · {} · {presence}",
            device.display_name,
            device.device_id,
            role_label(device.role)
        );
    }
}

/// Formats the output of `horizon home code [--view-and-approve]`.
#[cfg(test)]
pub(crate) fn format_code_output(status: &HomeStatusView, code: &HomePairingCode) -> Result<String, String> {
    format_code_output_with_style(status, code, false)
}

/// Formats the output of `horizon home code [--view-and-approve]`, optionally
/// wrapping the terminal QR blocks in fixed 256-color black-on-white ANSI SGR.
pub(crate) fn format_code_output_with_style(
    status: &HomeStatusView,
    code: &HomePairingCode,
    ansi_color: bool,
) -> Result<String, String> {
    let (_address, link) = endpoint_and_link(status, code.code())?;
    let link_text = format_pairing_link(&link);
    let qr = PairingQrMatrix::encode(&link_text).map_err(|err| err.to_string())?;
    let mut out = String::new();
    if !status.tailscale_online {
        let _ = writeln!(
            out,
            "  Note     Tailscale is not on. Turn on Tailscale so away devices can reach this home."
        );
    }
    let _ = writeln!(
        out,
        "  Code     {}   {} · single use · 10 min",
        link.canonical_code(),
        role_label(code.role)
    );
    let _ = writeln!(out, "  Link     {link_text}");
    out.push('\n');
    let qr_blocks = if ansi_color {
        qr.to_ansi_terminal_blocks("  ")
    } else {
        qr.to_terminal_blocks("  ")
    };
    out.push_str(&qr_blocks);
    Ok(out)
}

/// Formats the output of `horizon home devices`.
#[must_use]
pub(crate) fn format_devices_output(home_name: &str, devices: &[HomePairedDevice], now_ms: u64) -> String {
    let mut out = String::new();
    if devices.is_empty() {
        let _ = writeln!(out, "Devices on {home_name}: none yet");
        return out;
    }
    let online_count = devices.iter().filter(|device| device.online).count();
    let _ = writeln!(
        out,
        "Devices on {home_name} ({} paired · {online_count} online):",
        devices.len()
    );
    out.push('\n');
    let name_width = devices
        .iter()
        .map(|device| device.display_name.chars().count())
        .max()
        .unwrap_or(6)
        .max(6);
    let id_width = devices
        .iter()
        .map(|device| device.device_id.chars().count())
        .max()
        .unwrap_or(9)
        .max(9);
    for device in devices {
        let presence = device_presence_label(device, now_ms);
        let role = role_label(device.role);
        let _ = writeln!(
            out,
            "  {:<name_width$}  {:<id_width$}  {:<14}  {presence}",
            device.display_name, device.device_id, role
        );
    }
    out
}

#[must_use]
pub(crate) fn device_presence_label(device: &HomePairedDevice, now_ms: u64) -> String {
    if device.online {
        return "Online".to_owned();
    }
    format_last_seen(now_ms, device.last_seen_ms)
}

#[must_use]
pub(crate) fn format_last_seen(now_ms: u64, last_seen_ms: u64) -> String {
    if last_seen_ms == 0 {
        return "Last seen never".to_owned();
    }
    let elapsed_ms = now_ms.saturating_sub(last_seen_ms);
    if elapsed_ms < 60_000 {
        "Last seen just now".to_owned()
    } else if elapsed_ms < 3_600_000 {
        format!("Last seen {}m ago", elapsed_ms / 60_000)
    } else if elapsed_ms < 86_400_000 {
        format!("Last seen {}h ago", elapsed_ms / 3_600_000)
    } else {
        format!("Last seen {}d ago", elapsed_ms / 86_400_000)
    }
}

/// Resolves `<device>` for `horizon home revoke <device>` by exact `device_id`
/// first, then by unique case-insensitive `display_name`.
pub(crate) fn resolve_revoke_target<'a>(
    devices: &'a [HomePairedDevice],
    query: &str,
) -> Result<&'a HomePairedDevice, RevokeResolveError> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(RevokeResolveError::NotFound(String::new()));
    }
    if let Some(exact) = devices.iter().find(|device| device.device_id == trimmed) {
        return Ok(exact);
    }
    let matches: Vec<&HomePairedDevice> = devices
        .iter()
        .filter(|device| device.display_name.eq_ignore_ascii_case(trimmed))
        .collect();
    match matches.as_slice() {
        [] => Err(RevokeResolveError::NotFound(trimmed.to_owned())),
        [single] => Ok(*single),
        many => Err(RevokeResolveError::Ambiguous {
            query: trimmed.to_owned(),
            device_ids: many.iter().map(|device| device.device_id.clone()).collect(),
        }),
    }
}

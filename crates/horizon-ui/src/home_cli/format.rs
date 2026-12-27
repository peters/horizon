//! Output formatting, pairing link assembly, and device lookup for `horizon home` (`H4`).

use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr};

use horizon_core::current_unix_millis;
use horizon_core::restart_drain::{RestartNotice, when_text};
use horizon_core::sync::{
    DEFAULT_HUB_PORT, HomeBrowserPicture, HomeDevicePicture, HomeHealth, HomePairedDevice, HomePairingCode,
    HomePanelPicture, HomeTailscaleStatus, MAX_LABEL_CHARS, PairingLink, PairingQrMatrix, SyncDeviceRole,
    SyncHomeService, evaluate_home_health, format_bytes_human, format_load_avg, format_pairing_link,
    format_uptime_short, sanitize_label,
};

/// Snapshot of a running home service used to render `H4` CLI summaries and pairing links.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HomeStatusView {
    pub home_name: String,
    pub node_id: String,
    pub listen_port: u16,
    pub listen_addrs: Vec<SocketAddr>,
    pub tailscale_online: bool,
    pub tailscale_status: HomeTailscaleStatus,
    pub tailnet_reachable: bool,
    pub dns_name: Option<String>,
    pub tailnet_ips: Vec<IpAddr>,
    pub devices: Vec<HomePairedDevice>,
    pub pending_restart: Option<RestartNotice>,
    pub health: Option<HomeHealth>,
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
            listen_addrs: tailnet.listen_addrs.clone(),
            tailscale_online: tailnet.tailscale_online,
            tailscale_status: tailnet.tailscale_status.clone(),
            tailnet_reachable: service.tailnet_reachable(),
            dns_name: tailnet.dns_name.clone(),
            tailnet_ips: tailnet.tailnet_ips.clone(),
            devices,
            pending_restart: None,
            health: service.home_health(),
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

/// Formats the read-only output of `horizon home status` without issuing a pairing code.
#[must_use]
pub(crate) fn format_status_output(status: &HomeStatusView) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Horizon home is running on {}.", status.home_name);
    out.push('\n');

    let listen = format_status_listen_addrs(status);
    let _ = writeln!(out, "  Listen: {listen}");
    let _ = writeln!(out, "  Tailscale: {}", format_status_tailscale(status));
    let online_count = status.devices.iter().filter(|device| device.online).count();
    let _ = writeln!(
        out,
        "  Devices: {} paired · {online_count} online",
        status.devices.len()
    );
    if let Some(notice) = &status.pending_restart {
        let remaining = notice.remaining(status.now_ms);
        let when = if remaining.is_zero() {
            String::from("now")
        } else {
            when_text(remaining)
        };
        match notice.reason.as_deref() {
            Some(reason) if !reason.trim().is_empty() => {
                let _ = writeln!(out, "  Restart: {when} ({})", reason.trim());
            }
            _ => {
                let _ = writeln!(out, "  Restart: {when}");
            }
        }
    }

    out.push('\n');
    if let Some(health) = &status.health {
        let eval = evaluate_home_health(health);
        if health.uptime_secs != 0 {
            let _ = writeln!(
                out,
                "  Health: {} (up {})",
                eval.badge,
                format_uptime_short(health.uptime_secs)
            );
        } else {
            let _ = writeln!(out, "  Health: {}", eval.badge);
        }

        let load = format_load_avg(health.load_avg_1m_x100);
        let cpu_detail = match health.cpu_cores {
            0 => format!("load {load}"),
            1 => format!("load {load}, 1 core"),
            cores => format!("load {load}, {cores} cores"),
        };
        let _ = writeln!(out, "  CPU: {}% ({cpu_detail})", eval.cpu_percent);

        if let Some(mem_pct) = eval.memory_percent {
            let used = health.memory_used_bytes.min(health.memory_total_bytes);
            let _ = writeln!(
                out,
                "  Memory: {} / {} ({mem_pct}%)",
                format_bytes_human(used),
                format_bytes_human(health.memory_total_bytes)
            );
        } else {
            let _ = writeln!(out, "  Memory: unavailable");
        }

        if let Some(disk_used_pct) = eval.disk_used_percent {
            let avail = health.disk_avail_bytes.min(health.disk_total_bytes);
            let _ = writeln!(
                out,
                "  Disk: {} free of {} ({disk_used_pct}% used)",
                format_bytes_human(avail),
                format_bytes_human(health.disk_total_bytes)
            );
        } else {
            let _ = writeln!(out, "  Disk: unavailable");
        }
    } else {
        let _ = writeln!(out, "  Health: unavailable");
    }
    out
}

fn format_status_listen_addrs(status: &HomeStatusView) -> String {
    if !status.listen_addrs.is_empty() {
        return status
            .listen_addrs
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
    }
    let port = if status.listen_port == 0 {
        DEFAULT_HUB_PORT
    } else {
        status.listen_port
    };
    let mut derived = vec![SocketAddr::new(IpAddr::from([127, 0, 0, 1]), port).to_string()];
    if status.tailnet_reachable {
        for ip in &status.tailnet_ips {
            let addr = SocketAddr::new(*ip, port).to_string();
            if !derived.contains(&addr) {
                derived.push(addr);
            }
        }
    }
    derived.join(", ")
}

fn format_status_tailscale(status: &HomeStatusView) -> String {
    if status.tailnet_reachable {
        let host = status
            .dns_name
            .as_deref()
            .map(|d| d.trim().trim_end_matches('.'))
            .filter(|d| !d.is_empty())
            .map(str::to_owned)
            .or_else(|| status.tailnet_ips.first().map(ToString::to_string));
        return match host {
            Some(h) => format!("online ({h})"),
            None => String::from("online"),
        };
    }
    match &status.tailscale_status {
        HomeTailscaleStatus::Ready | HomeTailscaleStatus::LoopbackOnly => String::from("loopback only"),
        HomeTailscaleStatus::Missing => String::from("not installed"),
        HomeTailscaleStatus::Stopped => String::from("stopped"),
        HomeTailscaleStatus::SignedOut { .. } => String::from("signed out"),
    }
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
#[cfg(test)]
pub(crate) fn format_devices_output(home_name: &str, devices: &[HomePairedDevice], now_ms: u64) -> String {
    format_devices_output_with_pictures(home_name, devices, &[], &[], now_ms)
}

/// Formats the output of `horizon home devices`, appending watched browser and device panel
/// picture status sections only when their respective lists are non-empty.
#[must_use]
pub(crate) fn format_devices_output_with_pictures(
    home_name: &str,
    devices: &[HomePairedDevice],
    browser_pictures: &[HomeBrowserPicture],
    device_pictures: &[HomeDevicePicture],
    now_ms: u64,
) -> String {
    let mut out = String::new();
    if devices.is_empty() {
        let _ = writeln!(out, "Devices on {home_name}: none yet");
    } else {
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
    }
    write_pictures_section(&mut out, "Browser panels watched now:", "browser", browser_pictures);
    write_pictures_section(&mut out, "Device panels watched now:", "device", device_pictures);
    out
}

fn write_pictures_section(out: &mut String, heading: &str, fallback_label: &str, pictures: &[HomePanelPicture]) {
    if pictures.is_empty() {
        return;
    }
    out.push('\n');
    let _ = writeln!(out, "{heading}");
    for pic in pictures {
        let clean_title = sanitize_label(pic.title(), MAX_LABEL_CHARS);
        let label = if clean_title.is_empty() {
            let clean_id = sanitize_label(pic.panel_id(), MAX_LABEL_CHARS);
            if clean_id.is_empty() {
                fallback_label.to_owned()
            } else {
                clean_id
            }
        } else {
            clean_title
        };
        let watchers = pic.watchers();
        let unit = if watchers == 1 { "device" } else { "devices" };
        let format = pic.format().label();
        // Watched picture statuses carry a reason exactly when their format is JPEG.
        match pic.jpeg_reason() {
            Some(reason) => {
                let _ = writeln!(
                    out,
                    "  {label} · {watchers} {unit} · {format} ({})",
                    reason.description()
                );
            }
            None => {
                let _ = writeln!(out, "  {label} · {watchers} {unit} · {format}");
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use horizon_core::sync::HomeJpegReason;

    use super::*;

    fn sample_device() -> HomePairedDevice {
        HomePairedDevice {
            device_id: "dev-away-1".into(),
            display_name: "Laptop".into(),
            role: SyncDeviceRole::Full,
            online: true,
            created_at_ms: 100,
            last_seen_ms: 999_000,
        }
    }

    #[test]
    fn devices_output_with_zero_one_and_two_browser_panels() {
        let devices = [sample_device()];
        let baseline = format_devices_output("cloud-node", &devices, 1_000_000);
        let with_zero = format_devices_output_with_pictures("cloud-node", &devices, &[], &[], 1_000_000);
        assert_eq!(with_zero, baseline);
        assert!(!with_zero.contains("Browser panels watched now:"));

        let one = format_devices_output_with_pictures(
            "cloud-node",
            &devices,
            &[HomeBrowserPicture::h264("br-1", "Horizon Docs", 1)],
            &[],
            1_000_000,
        );
        assert!(one.starts_with(&baseline));
        assert!(one.contains("\nBrowser panels watched now:\n  Horizon Docs · 1 device · H.264\n"));

        let two = format_devices_output_with_pictures(
            "cloud-node",
            &devices,
            &[
                HomeBrowserPicture::h264("br-1", "Horizon Docs", 1),
                HomeBrowserPicture::jpeg("br-2", "", 2, HomeJpegReason::NotAllWatchersAsked),
            ],
            &[],
            1_000_000,
        );
        assert!(two.contains("  Horizon Docs · 1 device · H.264\n"));
        assert!(two.contains("  br-2 · 2 devices · JPEG (Not every watching device asked for H.264)\n"));
    }

    #[test]
    fn devices_output_sanitizes_hostile_browser_panel_titles() {
        let devices = [sample_device()];
        let hostile = format!("\x1b[31mEvil\x1b]0;pwn\x07\n\t{}", "A".repeat(MAX_LABEL_CHARS + 40));
        let rendered = format_devices_output_with_pictures(
            "cloud-node",
            &devices,
            &[HomeBrowserPicture::h264("br-1", hostile, 1)],
            &[],
            1_000_000,
        );
        assert!(!rendered.contains('\x1b'));
        assert!(!rendered.contains('\x07'));
        let line = rendered
            .lines()
            .find(|line| line.contains("· 1 device · H.264"))
            .expect("browser panel line");
        let label = line.trim().split(" · ").next().expect("label");
        assert!(label.chars().count() <= MAX_LABEL_CHARS);
    }

    #[test]
    fn devices_output_with_device_pictures_only_and_with_both_blocks() {
        let devices = [sample_device()];
        let baseline = format_devices_output("cloud-node", &devices, 1_000_000);
        let with_empty = format_devices_output_with_pictures("cloud-node", &devices, &[], &[], 1_000_000);
        assert_eq!(with_empty, baseline);
        assert!(!with_empty.contains("Browser panels watched now:"));
        assert!(!with_empty.contains("Device panels watched now:"));

        let device_only = format_devices_output_with_pictures(
            "cloud-node",
            &devices,
            &[],
            &[
                HomeDevicePicture::h264("dev-1", "Lab PC", 1),
                HomeDevicePicture::jpeg("dev-2", "", 2, HomeJpegReason::CodecSetting),
            ],
            1_000_000,
        );
        assert!(device_only.starts_with(&baseline));
        assert!(!device_only.contains("Browser panels watched now:"));
        assert!(device_only.contains(
            "\nDevice panels watched now:\n  Lab PC · 1 device · H.264\n  dev-2 · 2 devices · JPEG (This home is set to JPEG)\n"
        ));

        let both = format_devices_output_with_pictures(
            "cloud-node",
            &devices,
            &[HomeBrowserPicture::h264("br-1", "Horizon Docs", 1)],
            &[HomeDevicePicture::jpeg(
                "dev-1",
                "Lab PC",
                1,
                HomeJpegReason::NotAllWatchersAsked,
            )],
            1_000_000,
        );
        let browser_pos = both.find("Browser panels watched now:").expect("browser block");
        let device_pos = both.find("Device panels watched now:").expect("device block");
        assert!(browser_pos < device_pos);
        assert!(both.contains("  Horizon Docs · 1 device · H.264\n"));
        assert!(both.contains("  Lab PC · 1 device · JPEG (Not every watching device asked for H.264)\n"));
    }

    #[test]
    fn devices_output_sanitizes_hostile_device_panel_titles_and_falls_back_to_device() {
        let devices = [sample_device()];
        let hostile = format!("\x1b[31mEvil\x1b]0;pwn\x07\n\t{}", "A".repeat(MAX_LABEL_CHARS + 40));
        let rendered = format_devices_output_with_pictures(
            "cloud-node",
            &devices,
            &[],
            &[
                HomeDevicePicture::h264("dev-1", hostile, 1),
                HomeDevicePicture::h264("", "", 1),
            ],
            1_000_000,
        );
        assert!(!rendered.contains('\x1b'));
        assert!(!rendered.contains('\x07'));
        let line = rendered
            .lines()
            .find(|line| line.contains("Evil") && line.contains("· 1 device · H.264"))
            .expect("sanitized device panel line");
        let label = line.trim().split(" · ").next().expect("label");
        assert!(label.chars().count() <= MAX_LABEL_CHARS);
        assert!(rendered.contains("  device · 1 device · H.264\n"));
    }
}

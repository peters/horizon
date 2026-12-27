//! Bounded JSON wire codec for `horizon home` local Unix socket IPC.

use std::net::{IpAddr, SocketAddr};

use horizon_core::restart_drain::{MAX_DRAIN, MAX_REASON_CHARS, RestartNotice};
use horizon_core::sync::{
    BrowserPictureFormat, HomeHealth, HomeJpegReason, HomePairedDevice, HomePairingCode, HomePanelPicture,
    HomeTailscaleStatus, MAX_LABEL_CHARS, NetworkProxyStatus, NetworkShareStatus, SyncDeviceRole, sanitize_home_health,
    sanitize_label, sanitize_tailscale_auth_url,
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::{ControlIpcError, ControlRequest, ControlResponse, MAX_TARGET_CHARS};
use crate::home_cli::format::HomeStatusView;
use crate::home_cli::network::NetworkStatusView;
use crate::home_cli::restart::RestartView;

pub(super) fn encode_request(request: &ControlRequest) -> Value {
    match request {
        ControlRequest::Status => json!({ "v": 1, "op": "status" }),
        ControlRequest::CreateCode { role } => json!({
            "v": 1,
            "op": "create_code",
            "role": encode_role(*role),
        }),
        ControlRequest::Devices => json!({ "v": 1, "op": "devices" }),
        ControlRequest::Revoke { target } => json!({
            "v": 1,
            "op": "revoke",
            "target": target,
        }),
        ControlRequest::Stop => json!({ "v": 1, "op": "stop" }),
        ControlRequest::RestartDrain { drain_ms, reason } => json!({
            "v": 1,
            "op": "restart_drain",
            "drain_ms": drain_ms,
            "reason": reason,
        }),
        ControlRequest::RestartCancel => json!({ "v": 1, "op": "restart_cancel" }),
        ControlRequest::RestartStatus => json!({ "v": 1, "op": "restart_status" }),
        ControlRequest::NetworkStatus => json!({ "v": 1, "op": "network_status" }),
        ControlRequest::NetworkStop => json!({ "v": 1, "op": "network_stop" }),
    }
}

pub(super) fn decode_request(raw_line: &str) -> Result<ControlRequest, String> {
    let value: Value =
        serde_json::from_str(raw_line.trim()).map_err(|error| format!("invalid JSON request: {error}"))?;
    let Some(obj) = value.as_object() else {
        return Err("control request must be a JSON object".into());
    };
    if obj.get("v").and_then(Value::as_u64) != Some(1) {
        return Err("unsupported control protocol version".into());
    }
    match obj.get("op").and_then(Value::as_str) {
        Some("status") if obj.len() == 2 => Ok(ControlRequest::Status),
        Some("devices") if obj.len() == 2 => Ok(ControlRequest::Devices),
        Some("stop") if obj.len() == 2 => Ok(ControlRequest::Stop),
        Some("restart_cancel") if obj.len() == 2 => Ok(ControlRequest::RestartCancel),
        Some("restart_status") if obj.len() == 2 => Ok(ControlRequest::RestartStatus),
        Some("network_status") if obj.len() == 2 => Ok(ControlRequest::NetworkStatus),
        Some("network_stop") if obj.len() == 2 => Ok(ControlRequest::NetworkStop),
        Some("restart_drain") if obj.len() == 4 => {
            let max_drain_ms = u64::try_from(MAX_DRAIN.as_millis()).unwrap_or(u64::MAX);
            let drain_ms = obj
                .get("drain_ms")
                .and_then(Value::as_u64)
                .filter(|drain_ms| *drain_ms <= max_drain_ms)
                .ok_or_else(|| "invalid drain_ms".to_owned())?;
            let reason = match obj.get("reason") {
                Some(Value::Null) => None,
                Some(Value::String(reason)) if reason.chars().count() <= MAX_REASON_CHARS * 2 => Some(reason.clone()),
                _ => return Err("invalid restart reason".into()),
            };
            Ok(ControlRequest::RestartDrain { drain_ms, reason })
        }
        Some("create_code") if obj.len() == 3 => {
            let role = obj
                .get("role")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing role string".to_owned())
                .and_then(decode_role)?;
            Ok(ControlRequest::CreateCode { role })
        }
        Some("revoke") if obj.len() == 3 => {
            let target = obj
                .get("target")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().count() <= MAX_TARGET_CHARS)
                .ok_or_else(|| "invalid revoke target".to_owned())?;
            Ok(ControlRequest::Revoke {
                target: target.to_owned(),
            })
        }
        _ => Err("unknown or malformed control operation".into()),
    }
}

pub(super) fn encode_response(response: &ControlResponse) -> Zeroizing<String> {
    let value = match response {
        ControlResponse::Status(status) => json!({
            "ok": true,
            "kind": "status",
            "status": encode_status(status),
        }),
        ControlResponse::CodeCreated { status, code } => json!({
            "ok": true,
            "kind": "code_created",
            "status": encode_status(status),
            "code": {
                "code_id": code.code_id,
                "pairing_code": code.code(),
                "role": encode_role(code.role),
                "expires_at_ms": code.expires_at_ms,
            },
        }),
        ControlResponse::Devices {
            home_name,
            devices,
            browser_pictures,
            device_pictures,
            now_ms,
        } => {
            let mut map = serde_json::Map::new();
            map.insert("ok".into(), Value::Bool(true));
            map.insert("kind".into(), Value::String("devices".into()));
            map.insert("home_name".into(), Value::String(home_name.clone()));
            map.insert(
                "devices".into(),
                Value::Array(devices.iter().map(encode_device).collect()),
            );
            map.insert("now_ms".into(), json!(now_ms));
            if !browser_pictures.is_empty() {
                map.insert(
                    "browser_pictures".into(),
                    Value::Array(browser_pictures.iter().map(encode_picture).collect()),
                );
            }
            if !device_pictures.is_empty() {
                map.insert(
                    "device_pictures".into(),
                    Value::Array(device_pictures.iter().map(encode_picture).collect()),
                );
            }
            Value::Object(map)
        }
        ControlResponse::Revoked {
            device_id,
            display_name,
        } => json!({
            "ok": true,
            "kind": "revoked",
            "device_id": device_id,
            "display_name": display_name,
        }),
        ControlResponse::Stopped => json!({
            "ok": true,
            "kind": "stopped",
        }),
        ControlResponse::Restart(view) => json!({
            "ok": true,
            "kind": "restart",
            "notice": view.notice,
            "working_agents": view.working_agents,
            "restarting": view.restarting,
            "now_ms": view.now_ms,
        }),
        ControlResponse::RestartCancelled(notice) => json!({
            "ok": true,
            "kind": "restart_cancelled",
            "notice": notice,
        }),
        ControlResponse::NetworkStatus(view) => json!({
            "ok": true,
            "kind": "network_status",
            "proxy": encode_network_proxy_status(&view.proxy),
            "share": view.share.as_ref().map(encode_network_share_status),
        }),
        ControlResponse::NetworkStopped { stopped } => json!({
            "ok": true,
            "kind": "network_stopped",
            "stopped": stopped,
        }),
    };
    Zeroizing::new(value.to_string())
}

pub(super) fn decode_response(raw_line: &str) -> Result<ControlResponse, ControlIpcError> {
    let value: Value =
        serde_json::from_str(raw_line.trim()).map_err(|error| ControlIpcError::Transport(error.to_string()))?;
    let Some(obj) = value.as_object() else {
        return Err(ControlIpcError::Transport("control response is not an object".into()));
    };
    if obj.get("ok").and_then(Value::as_bool) != Some(true) {
        let err = obj
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("home control request failed");
        return Err(ControlIpcError::Remote(err.to_owned()));
    }
    match obj.get("kind").and_then(Value::as_str) {
        Some("status") => {
            let status = obj
                .get("status")
                .ok_or_else(|| ControlIpcError::Transport("missing status".into()))?;
            decode_status(status).map(ControlResponse::Status)
        }
        Some("code_created") => {
            let status = decode_status(
                obj.get("status")
                    .ok_or_else(|| ControlIpcError::Transport("missing status".into()))?,
            )?;
            let code_obj = obj
                .get("code")
                .and_then(Value::as_object)
                .ok_or_else(|| ControlIpcError::Transport("missing code".into()))?;
            let code_id = req_str(code_obj, "code_id")?;
            let raw_code = Zeroizing::new(req_str(code_obj, "pairing_code")?);
            let role = decode_role(&req_str(code_obj, "role")?).map_err(ControlIpcError::Transport)?;
            let expires_at_ms = req_u64(code_obj, "expires_at_ms")?;
            Ok(ControlResponse::CodeCreated {
                status,
                code: HomePairingCode {
                    code_id,
                    pairing_code: raw_code,
                    role,
                    expires_at_ms,
                },
            })
        }
        Some("devices") => {
            let home_name = req_str(obj, "home_name")?;
            let now_ms = req_u64(obj, "now_ms")?;
            let devices = decode_devices(obj.get("devices"))?;
            let browser_pictures = decode_pictures(obj.get("browser_pictures"));
            let device_pictures = decode_pictures(obj.get("device_pictures"));
            Ok(ControlResponse::Devices {
                home_name,
                devices,
                browser_pictures,
                device_pictures,
                now_ms,
            })
        }
        Some("revoked") => Ok(ControlResponse::Revoked {
            device_id: req_str(obj, "device_id")?,
            display_name: req_str(obj, "display_name")?,
        }),
        Some("stopped") => Ok(ControlResponse::Stopped),
        Some("restart") => Ok(ControlResponse::Restart(RestartView {
            notice: match obj.get("notice") {
                Some(Value::Null) | None => None,
                Some(value) => Some(decode_notice(value)?),
            },
            working_agents: req_u64(obj, "working_agents")?,
            restarting: obj
                .get("restarting")
                .and_then(Value::as_bool)
                .ok_or_else(|| ControlIpcError::Transport("missing restarting bool".into()))?,
            now_ms: req_u64(obj, "now_ms")?,
        })),
        Some("restart_cancelled") => Ok(ControlResponse::RestartCancelled(decode_notice(
            obj.get("notice")
                .ok_or_else(|| ControlIpcError::Transport("missing notice".into()))?,
        )?)),
        Some("network_status") => {
            let proxy = decode_network_proxy_status(
                obj.get("proxy")
                    .ok_or_else(|| ControlIpcError::Transport("missing proxy".into()))?,
            )?;
            let share = match obj.get("share") {
                Some(Value::Null) | None => None,
                Some(value) => Some(decode_network_share_status(value)?),
            };
            Ok(ControlResponse::NetworkStatus(NetworkStatusView { proxy, share }))
        }
        Some("network_stopped") => Ok(ControlResponse::NetworkStopped {
            stopped: obj
                .get("stopped")
                .and_then(Value::as_bool)
                .ok_or_else(|| ControlIpcError::Transport("missing stopped bool".into()))?,
        }),
        _ => Err(ControlIpcError::Transport("unknown control response kind".into())),
    }
}

fn decode_notice(value: &Value) -> Result<RestartNotice, ControlIpcError> {
    serde_json::from_value::<RestartNotice>(value.clone())
        .ok()
        .filter(RestartNotice::is_valid)
        .ok_or_else(|| ControlIpcError::Transport("invalid restart notice".into()))
}

fn encode_home_health(health: HomeHealth) -> Value {
    json!({
        "cpu_percent": health.cpu_percent,
        "cpu_cores": health.cpu_cores,
        "load_avg_1m_x100": health.load_avg_1m_x100,
        "memory_used_bytes": health.memory_used_bytes,
        "memory_total_bytes": health.memory_total_bytes,
        "disk_avail_bytes": health.disk_avail_bytes,
        "disk_total_bytes": health.disk_total_bytes,
        "uptime_secs": health.uptime_secs,
        "sampled_at_ms": health.sampled_at_ms,
    })
}

fn decode_home_health(raw: &Value, now_ms: u64) -> Option<HomeHealth> {
    let obj = raw.as_object()?;
    let u32_field = |key: &str| {
        obj.get(key)
            .and_then(Value::as_u64)
            .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX))
    };
    let u64_field = |key: &str| obj.get(key).and_then(Value::as_u64).unwrap_or(0);
    sanitize_home_health(
        Some(HomeHealth {
            cpu_percent: u32_field("cpu_percent"),
            cpu_cores: u32_field("cpu_cores"),
            load_avg_1m_x100: u32_field("load_avg_1m_x100"),
            memory_used_bytes: u64_field("memory_used_bytes"),
            memory_total_bytes: u64_field("memory_total_bytes"),
            disk_avail_bytes: u64_field("disk_avail_bytes"),
            disk_total_bytes: u64_field("disk_total_bytes"),
            uptime_secs: u64_field("uptime_secs"),
            sampled_at_ms: u64_field("sampled_at_ms"),
        }),
        now_ms,
    )
}

fn encode_status(status: &HomeStatusView) -> Value {
    let mut val = json!({
        "home_name": status.home_name,
        "node_id": status.node_id,
        "listen_port": status.listen_port,
        "tailscale_online": status.tailscale_online,
        "tailscale_status": encode_tailscale_status(&status.tailscale_status),
        "tailnet_reachable": status.tailnet_reachable,
        "dns_name": status.dns_name,
        "tailnet_ips": status.tailnet_ips.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "devices": status.devices.iter().map(encode_device).collect::<Vec<_>>(),
        "now_ms": status.now_ms,
    });
    if let Some(map) = val.as_object_mut() {
        if !status.listen_addrs.is_empty() {
            map.insert(
                "listen_addrs".into(),
                Value::Array(
                    status
                        .listen_addrs
                        .iter()
                        .map(|addr| Value::String(addr.to_string()))
                        .collect(),
                ),
            );
        }
        if let Some(notice) = &status.pending_restart {
            map.insert("pending_restart".into(), json!(notice));
        }
        if let Some(health) = status.health {
            map.insert("health".into(), encode_home_health(health));
        }
    }
    val
}

fn encode_tailscale_status(status: &HomeTailscaleStatus) -> Value {
    match status {
        HomeTailscaleStatus::Ready => json!({ "state": "ready" }),
        HomeTailscaleStatus::Missing => json!({ "state": "missing" }),
        HomeTailscaleStatus::Stopped => json!({ "state": "stopped" }),
        HomeTailscaleStatus::SignedOut { auth_url } => json!({
            "state": "signed_out",
            "auth_url": auth_url,
        }),
        HomeTailscaleStatus::LoopbackOnly => json!({ "state": "loopback_only" }),
    }
}

fn decode_tailscale_status(
    value: Option<&Value>,
    tailscale_online: bool,
    tailnet_reachable: bool,
) -> Result<HomeTailscaleStatus, ControlIpcError> {
    let Some(val) = value else {
        return Ok(if tailnet_reachable {
            HomeTailscaleStatus::Ready
        } else if tailscale_online {
            HomeTailscaleStatus::LoopbackOnly
        } else {
            HomeTailscaleStatus::Stopped
        });
    };
    let obj = val
        .as_object()
        .ok_or_else(|| ControlIpcError::Transport("tailscale_status must be an object".into()))?;
    match obj.get("state").and_then(Value::as_str) {
        Some("ready") => Ok(HomeTailscaleStatus::Ready),
        Some("missing") => Ok(HomeTailscaleStatus::Missing),
        Some("stopped") => Ok(HomeTailscaleStatus::Stopped),
        Some("signed_out") => Ok(HomeTailscaleStatus::SignedOut {
            auth_url: obj
                .get("auth_url")
                .and_then(Value::as_str)
                .and_then(sanitize_tailscale_auth_url),
        }),
        Some("loopback_only") => Ok(HomeTailscaleStatus::LoopbackOnly),
        _ => Err(ControlIpcError::Transport("invalid tailscale_status state".into())),
    }
}

fn decode_status(value: &Value) -> Result<HomeStatusView, ControlIpcError> {
    let obj = value
        .as_object()
        .ok_or_else(|| ControlIpcError::Transport("status must be an object".into()))?;
    let listen_port = u16::try_from(req_u64(obj, "listen_port")?)
        .map_err(|_| ControlIpcError::Transport("invalid listen_port".into()))?;
    let tailscale_online = obj
        .get("tailscale_online")
        .and_then(Value::as_bool)
        .ok_or_else(|| ControlIpcError::Transport("missing tailscale_online".into()))?;
    let dns_name = obj.get("dns_name").and_then(Value::as_str).map(str::to_owned);
    let mut tailnet_ips = Vec::new();
    if let Some(arr) = obj.get("tailnet_ips").and_then(Value::as_array) {
        for item in arr {
            let ip: IpAddr = item
                .as_str()
                .ok_or_else(|| ControlIpcError::Transport("invalid tailnet_ip".into()))?
                .parse()
                .map_err(|_| ControlIpcError::Transport("invalid tailnet_ip".into()))?;
            tailnet_ips.push(ip);
        }
    }
    let tailnet_reachable = obj
        .get("tailnet_reachable")
        .and_then(Value::as_bool)
        .unwrap_or(tailscale_online && !tailnet_ips.is_empty());
    let tailscale_status = decode_tailscale_status(obj.get("tailscale_status"), tailscale_online, tailnet_reachable)?;
    let now_ms = req_u64(obj, "now_ms")?;
    let mut listen_addrs = Vec::new();
    if let Some(arr) = obj.get("listen_addrs").and_then(Value::as_array) {
        for entry in arr.iter().take(32) {
            if let Some(addr) = entry.as_str().and_then(|s| s.parse::<SocketAddr>().ok()) {
                listen_addrs.push(addr);
            }
        }
    }
    let pending_restart = match obj.get("pending_restart") {
        None | Some(Value::Null) => None,
        Some(raw) => decode_notice(raw).ok(),
    };
    let health = match obj.get("health") {
        None | Some(Value::Null) => None,
        Some(raw) => decode_home_health(raw, now_ms),
    };
    Ok(HomeStatusView {
        home_name: req_str(obj, "home_name")?,
        node_id: req_str(obj, "node_id")?,
        listen_port,
        listen_addrs,
        tailscale_online,
        tailscale_status,
        tailnet_reachable,
        dns_name,
        tailnet_ips,
        devices: decode_devices(obj.get("devices"))?,
        pending_restart,
        health,
        now_ms,
    })
}

fn encode_device(device: &HomePairedDevice) -> Value {
    json!({
        "device_id": device.device_id,
        "display_name": device.display_name,
        "role": encode_role(device.role),
        "online": device.online,
        "created_at_ms": device.created_at_ms,
        "last_seen_ms": device.last_seen_ms,
    })
}

fn decode_devices(value: Option<&Value>) -> Result<Vec<HomePairedDevice>, ControlIpcError> {
    let arr = value
        .and_then(Value::as_array)
        .ok_or_else(|| ControlIpcError::Transport("missing devices array".into()))?;
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let obj = entry
            .as_object()
            .ok_or_else(|| ControlIpcError::Transport("device entry must be an object".into()))?;
        out.push(HomePairedDevice {
            device_id: req_str(obj, "device_id")?,
            display_name: req_str(obj, "display_name")?,
            role: decode_role(&req_str(obj, "role")?).map_err(ControlIpcError::Transport)?,
            online: obj
                .get("online")
                .and_then(Value::as_bool)
                .ok_or_else(|| ControlIpcError::Transport("missing online bool".into()))?,
            created_at_ms: req_u64(obj, "created_at_ms")?,
            last_seen_ms: req_u64(obj, "last_seen_ms")?,
        });
    }
    Ok(out)
}

const fn encode_role(role: SyncDeviceRole) -> &'static str {
    match role {
        SyncDeviceRole::ViewAndApprove => "view_and_approve",
        SyncDeviceRole::Full | SyncDeviceRole::Unspecified => "full",
    }
}

fn decode_role(raw: &str) -> Result<SyncDeviceRole, String> {
    match raw {
        "full" => Ok(SyncDeviceRole::Full),
        "view_and_approve" => Ok(SyncDeviceRole::ViewAndApprove),
        other => Err(format!("invalid role '{other}'")),
    }
}

fn encode_network_proxy_status(status: &NetworkProxyStatus) -> Value {
    match status {
        NetworkProxyStatus::Listening(addr) => json!({
            "state": "listening",
            "address": addr.to_string(),
        }),
        NetworkProxyStatus::Disabled => json!({ "state": "disabled" }),
        NetworkProxyStatus::BindFailed { port, error } => json!({
            "state": "bind_failed",
            "port": port,
            "error": error,
        }),
    }
}

fn decode_network_proxy_status(value: &Value) -> Result<NetworkProxyStatus, ControlIpcError> {
    let obj = value
        .as_object()
        .ok_or_else(|| ControlIpcError::Transport("proxy must be an object".into()))?;
    match obj.get("state").and_then(Value::as_str) {
        Some("listening") => {
            let raw = req_str(obj, "address")?;
            let addr: SocketAddr = raw
                .parse()
                .map_err(|_| ControlIpcError::Transport("invalid proxy address".into()))?;
            Ok(NetworkProxyStatus::Listening(addr))
        }
        Some("disabled") => Ok(NetworkProxyStatus::Disabled),
        Some("bind_failed") => {
            let port = u16::try_from(req_u64(obj, "port")?)
                .map_err(|_| ControlIpcError::Transport("invalid proxy port".into()))?;
            Ok(NetworkProxyStatus::BindFailed {
                port,
                error: req_str(obj, "error")?,
            })
        }
        _ => Err(ControlIpcError::Transport("invalid proxy state".into())),
    }
}

fn encode_network_share_status(share: &NetworkShareStatus) -> Value {
    json!({
        "device_id": share.device_id,
        "device_label": share.device_label,
        "network_label": share.network_label,
        "cidrs": share.cidrs,
        "open_streams": share.open_streams,
        "bytes_to_device": share.bytes_to_device,
        "bytes_from_device": share.bytes_from_device,
    })
}

fn decode_network_share_status(value: &Value) -> Result<NetworkShareStatus, ControlIpcError> {
    let obj = value
        .as_object()
        .ok_or_else(|| ControlIpcError::Transport("share must be an object".into()))?;
    let cidrs_val = obj
        .get("cidrs")
        .and_then(Value::as_array)
        .ok_or_else(|| ControlIpcError::Transport("missing share cidrs".into()))?;
    let mut cidrs = Vec::with_capacity(cidrs_val.len());
    for entry in cidrs_val {
        let cidr = entry
            .as_str()
            .ok_or_else(|| ControlIpcError::Transport("invalid share cidr".into()))?;
        cidrs.push(cidr.to_owned());
    }
    let open_streams = usize::try_from(req_u64(obj, "open_streams")?)
        .map_err(|_| ControlIpcError::Transport("invalid open_streams".into()))?;
    Ok(NetworkShareStatus {
        device_id: req_str(obj, "device_id")?,
        device_label: req_str(obj, "device_label")?,
        network_label: req_str(obj, "network_label")?,
        cidrs,
        open_streams,
        bytes_to_device: req_u64(obj, "bytes_to_device")?,
        bytes_from_device: req_u64(obj, "bytes_from_device")?,
    })
}

fn req_str(obj: &serde_json::Map<String, Value>, key: &str) -> Result<String, ControlIpcError> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ControlIpcError::Transport(format!("missing string field '{key}'")))
}

fn req_u64(obj: &serde_json::Map<String, Value>, key: &str) -> Result<u64, ControlIpcError> {
    obj.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| ControlIpcError::Transport(format!("missing integer field '{key}'")))
}

const MAX_IPC_PICTURES: usize = 256;

fn encode_picture(pic: &HomePanelPicture) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("panel_id".into(), Value::String(pic.panel_id().to_owned()));
    if !pic.title().is_empty() {
        map.insert("title".into(), Value::String(pic.title().to_owned()));
    }
    map.insert("watchers".into(), json!(pic.watchers()));
    map.insert(
        "format".into(),
        Value::String(encode_picture_format(pic.format()).into()),
    );
    if let Some(reason) = pic.jpeg_reason() {
        map.insert(
            "jpeg_reason".into(),
            Value::String(encode_home_jpeg_reason(reason).into()),
        );
    }
    Value::Object(map)
}

fn decode_pictures(value: Option<&Value>) -> Vec<HomePanelPicture> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len().min(MAX_IPC_PICTURES));
    for entry in arr.iter().take(MAX_IPC_PICTURES) {
        if let Some(pic) = decode_picture_entry(entry) {
            out.push(pic);
        }
    }
    out
}

fn decode_picture_entry(entry: &Value) -> Option<HomePanelPicture> {
    let obj = entry.as_object()?;
    let panel_id = sanitize_label(obj.get("panel_id")?.as_str()?, MAX_LABEL_CHARS);
    let title = match obj.get("title") {
        None | Some(Value::Null) => String::new(),
        Some(raw) => sanitize_label(raw.as_str()?, MAX_LABEL_CHARS),
    };
    let watchers = u32::try_from(obj.get("watchers")?.as_u64()?).ok()?;
    match obj.get("format")?.as_str()? {
        "h264" => Some(HomePanelPicture::h264(panel_id, title, watchers)),
        "jpeg" => {
            let reason = decode_home_jpeg_reason(obj.get("jpeg_reason")?.as_str()?)?;
            Some(HomePanelPicture::jpeg(panel_id, title, watchers, reason))
        }
        _ => None,
    }
}

const fn encode_picture_format(format: BrowserPictureFormat) -> &'static str {
    match format {
        BrowserPictureFormat::Jpeg => "jpeg",
        BrowserPictureFormat::H264 => "h264",
    }
}

const fn encode_home_jpeg_reason(reason: HomeJpegReason) -> &'static str {
    match reason {
        HomeJpegReason::NotAllWatchersAsked => "not_all_watchers_asked",
        HomeJpegReason::CodecSetting => "codec_setting",
        HomeJpegReason::LibraryLoading => "library_loading",
        HomeJpegReason::LibraryFailed => "library_failed",
        HomeJpegReason::LibraryUnsupported => "library_unsupported",
        HomeJpegReason::EncoderFailed => "encoder_failed",
    }
}

fn decode_home_jpeg_reason(raw: &str) -> Option<HomeJpegReason> {
    match raw {
        "not_all_watchers_asked" => Some(HomeJpegReason::NotAllWatchersAsked),
        "codec_setting" => Some(HomeJpegReason::CodecSetting),
        "library_loading" => Some(HomeJpegReason::LibraryLoading),
        "library_failed" => Some(HomeJpegReason::LibraryFailed),
        "library_unsupported" => Some(HomeJpegReason::LibraryUnsupported),
        "encoder_failed" => Some(HomeJpegReason::EncoderFailed),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::sync::{HomeBrowserPicture, HomeDevicePicture};

    use super::*;

    #[test]
    fn devices_response_round_trips_browser_pictures_and_omits_when_empty() {
        let empty = ControlResponse::Devices {
            home_name: "home-a".into(),
            devices: Vec::new(),
            browser_pictures: Vec::new(),
            device_pictures: Vec::new(),
            now_ms: 42,
        };
        let empty_json = encode_response(&empty);
        let parsed_empty: Value = serde_json::from_str(&empty_json).expect("valid json");
        assert!(parsed_empty.get("browser_pictures").is_none());
        assert!(parsed_empty.get("device_pictures").is_none());

        let populated = ControlResponse::Devices {
            home_name: "home-a".into(),
            devices: Vec::new(),
            browser_pictures: vec![
                HomeBrowserPicture::h264("br-1", "Docs", 1),
                HomeBrowserPicture::jpeg("br-2", "App", 2, HomeJpegReason::NotAllWatchersAsked),
                HomeBrowserPicture::jpeg("br-3", "", 1, HomeJpegReason::CodecSetting),
                HomeBrowserPicture::jpeg("br-4", "Load", 1, HomeJpegReason::LibraryLoading),
                HomeBrowserPicture::jpeg("br-5", "Fail", 1, HomeJpegReason::LibraryFailed),
                HomeBrowserPicture::jpeg("br-6", "Unsup", 1, HomeJpegReason::LibraryUnsupported),
                HomeBrowserPicture::jpeg("br-7", "Enc", 1, HomeJpegReason::EncoderFailed),
            ],
            device_pictures: Vec::new(),
            now_ms: 99,
        };
        let raw = encode_response(&populated);
        let decoded = decode_response(&raw).expect("decode populated");
        match decoded {
            ControlResponse::Devices {
                home_name,
                devices,
                browser_pictures,
                device_pictures,
                now_ms,
            } => {
                assert_eq!(home_name, "home-a");
                assert!(devices.is_empty());
                assert!(device_pictures.is_empty());
                assert_eq!(now_ms, 99);
                assert_eq!(browser_pictures.len(), 7);
                assert_eq!(browser_pictures[0], HomeBrowserPicture::h264("br-1", "Docs", 1));
                assert_eq!(
                    browser_pictures[1],
                    HomeBrowserPicture::jpeg("br-2", "App", 2, HomeJpegReason::NotAllWatchersAsked)
                );
                assert_eq!(
                    browser_pictures[6],
                    HomeBrowserPicture::jpeg("br-7", "Enc", 1, HomeJpegReason::EncoderFailed)
                );
            }
            other => panic!("expected Devices response, got {other:?}"),
        }
    }

    #[test]
    fn devices_response_is_compatible_with_older_home_and_older_cli() {
        // Old home sends no browser_pictures or device_pictures field: new CLI decodes empty lists.
        let legacy_home_wire = r#"{"ok":true,"kind":"devices","home_name":"legacy","devices":[],"now_ms":123}"#;
        let decoded = decode_response(legacy_home_wire).expect("decode legacy home");
        match decoded {
            ControlResponse::Devices {
                home_name,
                devices,
                browser_pictures,
                device_pictures,
                now_ms,
            } => {
                assert_eq!(home_name, "legacy");
                assert!(devices.is_empty());
                assert!(browser_pictures.is_empty());
                assert!(device_pictures.is_empty());
                assert_eq!(now_ms, 123);
            }
            other => panic!("expected Devices response, got {other:?}"),
        }

        // New home sends browser_pictures: old CLI (which only reads ok/kind/home_name/devices/now_ms)
        // still sees every required field unchanged.
        let new_home_wire = encode_response(&ControlResponse::Devices {
            home_name: "modern".into(),
            devices: Vec::new(),
            browser_pictures: vec![HomeBrowserPicture::h264("br-1", "Docs", 1)],
            device_pictures: Vec::new(),
            now_ms: 456,
        });
        let obj: Value = serde_json::from_str(&new_home_wire).expect("valid json");
        assert_eq!(obj.get("ok").and_then(Value::as_bool), Some(true));
        assert_eq!(obj.get("kind").and_then(Value::as_str), Some("devices"));
        assert_eq!(obj.get("home_name").and_then(Value::as_str), Some("modern"));
        assert_eq!(obj.get("devices").and_then(Value::as_array).map(Vec::len), Some(0));
        assert_eq!(obj.get("now_ms").and_then(Value::as_u64), Some(456));
        assert_eq!(
            obj.get("browser_pictures").and_then(Value::as_array).map(Vec::len),
            Some(1)
        );
    }

    #[test]
    fn devices_response_skips_unreadable_browser_picture_entries() {
        let wire = json!({
            "ok": true,
            "kind": "devices",
            "home_name": "newer-home",
            "devices": [],
            "browser_pictures": [
                {
                    "panel_id": "br-good",
                    "title": "Docs",
                    "watchers": 1,
                    "format": "h264"
                },
                {
                    "panel_id": "br-future-reason",
                    "title": "App",
                    "watchers": 2,
                    "format": "jpeg",
                    "jpeg_reason": "future_reason"
                },
                {
                    "panel_id": "br-future-format",
                    "title": "Video",
                    "watchers": 1,
                    "format": "av1"
                },
                {
                    "panel_id": "br-missing-watchers",
                    "format": "h264"
                },
                {
                    "panel_id": "br-wrong-type",
                    "watchers": "two",
                    "format": "h264"
                },
                123
            ],
            "now_ms": 789
        })
        .to_string();

        let decoded = decode_response(&wire).expect("newer home entries must not fail devices response");
        match decoded {
            ControlResponse::Devices {
                home_name,
                devices,
                browser_pictures,
                device_pictures,
                now_ms,
            } => {
                assert_eq!(home_name, "newer-home");
                assert!(devices.is_empty());
                assert_eq!(now_ms, 789);
                assert_eq!(browser_pictures, vec![HomeBrowserPicture::h264("br-good", "Docs", 1)]);
                assert!(device_pictures.is_empty());
            }
            other => panic!("expected Devices response, got {other:?}"),
        }
    }

    #[test]
    fn devices_response_round_trips_device_pictures_and_omits_when_empty() {
        let populated = ControlResponse::Devices {
            home_name: "home-a".into(),
            devices: Vec::new(),
            browser_pictures: Vec::new(),
            device_pictures: vec![
                HomeDevicePicture::h264("dev-1", "Lab PC", 1),
                HomeDevicePicture::jpeg("dev-2", "Build Box", 2, HomeJpegReason::NotAllWatchersAsked),
                HomeDevicePicture::jpeg("dev-3", "", 1, HomeJpegReason::CodecSetting),
                HomeDevicePicture::jpeg("dev-4", "Load", 1, HomeJpegReason::LibraryLoading),
                HomeDevicePicture::jpeg("dev-5", "Fail", 1, HomeJpegReason::LibraryFailed),
                HomeDevicePicture::jpeg("dev-6", "Unsup", 1, HomeJpegReason::LibraryUnsupported),
                HomeDevicePicture::jpeg("dev-7", "Enc", 1, HomeJpegReason::EncoderFailed),
            ],
            now_ms: 101,
        };
        let raw = encode_response(&populated);
        let parsed: Value = serde_json::from_str(&raw).expect("valid json");
        assert!(parsed.get("browser_pictures").is_none());
        assert_eq!(
            parsed.get("device_pictures").and_then(Value::as_array).map(Vec::len),
            Some(7)
        );
        let decoded = decode_response(&raw).expect("decode populated");
        match decoded {
            ControlResponse::Devices {
                home_name,
                devices,
                browser_pictures,
                device_pictures,
                now_ms,
            } => {
                assert_eq!(home_name, "home-a");
                assert!(devices.is_empty());
                assert!(browser_pictures.is_empty());
                assert_eq!(now_ms, 101);
                assert_eq!(device_pictures.len(), 7);
                assert_eq!(device_pictures[0], HomeDevicePicture::h264("dev-1", "Lab PC", 1));
                assert_eq!(
                    device_pictures[1],
                    HomeDevicePicture::jpeg("dev-2", "Build Box", 2, HomeJpegReason::NotAllWatchersAsked)
                );
                assert_eq!(
                    device_pictures[6],
                    HomeDevicePicture::jpeg("dev-7", "Enc", 1, HomeJpegReason::EncoderFailed)
                );
            }
            other => panic!("expected Devices response, got {other:?}"),
        }
    }

    #[test]
    fn devices_response_skips_unreadable_device_picture_entries() {
        let wire = json!({
            "ok": true,
            "kind": "devices",
            "home_name": "newer-home",
            "devices": [],
            "device_pictures": [
                {
                    "panel_id": "dev-good",
                    "title": "Lab PC",
                    "watchers": 1,
                    "format": "h264"
                },
                {
                    "panel_id": "dev-future-reason",
                    "title": "Box",
                    "watchers": 2,
                    "format": "jpeg",
                    "jpeg_reason": "future_reason"
                },
                {
                    "panel_id": "dev-future-format",
                    "title": "Video",
                    "watchers": 1,
                    "format": "av1"
                },
                {
                    "panel_id": "dev-missing-watchers",
                    "format": "h264"
                },
                {
                    "panel_id": "dev-wrong-type",
                    "watchers": "two",
                    "format": "h264"
                },
                123
            ],
            "now_ms": 790
        })
        .to_string();

        let decoded = decode_response(&wire).expect("newer home entries must not fail devices response");
        match decoded {
            ControlResponse::Devices {
                home_name,
                devices,
                browser_pictures,
                device_pictures,
                now_ms,
            } => {
                assert_eq!(home_name, "newer-home");
                assert!(devices.is_empty());
                assert!(browser_pictures.is_empty());
                assert_eq!(now_ms, 790);
                assert_eq!(device_pictures, vec![HomeDevicePicture::h264("dev-good", "Lab PC", 1)]);
            }
            other => panic!("expected Devices response, got {other:?}"),
        }
    }

    #[test]
    fn status_response_round_trips_optional_health_and_preserves_legacy_compatibility() {
        use horizon_core::sync::GIB_BYTES;

        let base_status = HomeStatusView {
            home_name: "cloud-node".into(),
            node_id: "cloud-node".into(),
            listen_port: 8787,
            listen_addrs: Vec::new(),
            tailscale_online: true,
            tailscale_status: HomeTailscaleStatus::Ready,
            tailnet_reachable: true,
            dns_name: Some("cloud-node.example.ts.net".into()),
            tailnet_ips: vec!["100.64.0.42".parse().expect("ip")],
            devices: Vec::new(),
            pending_restart: None,
            health: None,
            now_ms: 1_700_000_000_000,
        };

        // 1. When health, listen_addrs, and pending_restart are empty/None, wire JSON omits all three.
        let none_wire = encode_response(&ControlResponse::Status(base_status.clone()));
        let none_json: Value = serde_json::from_str(&none_wire).expect("valid json");
        let status_obj = none_json
            .get("status")
            .and_then(Value::as_object)
            .expect("status object");
        assert!(status_obj.get("health").is_none());
        assert!(status_obj.get("listen_addrs").is_none());
        assert!(status_obj.get("pending_restart").is_none());
        let decoded_none = decode_response(&none_wire).expect("decode none");
        match decoded_none {
            ControlResponse::Status(s) => assert_eq!(s, base_status),
            other => panic!("expected Status, got {other:?}"),
        }

        // 2. Populated health round-trips and clamps out-of-range values through sanitize_home_health.
        let mut with_health = base_status;
        with_health.listen_addrs = vec!["127.0.0.1:8787".parse().expect("addr")];
        with_health.health = Some(HomeHealth {
            cpu_percent: 24,
            cpu_cores: 16,
            load_avg_1m_x100: 185,
            memory_used_bytes: 18 * GIB_BYTES,
            memory_total_bytes: 64 * GIB_BYTES,
            disk_avail_bytes: 721 * GIB_BYTES,
            disk_total_bytes: 3 * 1_024 * GIB_BYTES,
            uptime_secs: 86_400,
            sampled_at_ms: 1_700_000_000_000,
        });
        let health_wire = encode_response(&ControlResponse::Status(with_health.clone()));
        match decode_response(&health_wire).expect("decode with health") {
            ControlResponse::Status(s) => assert_eq!(s, with_health),
            other => panic!("expected Status, got {other:?}"),
        }

        // 3. Legacy daemon status JSON without `health` decodes cleanly with `health: None`.
        let legacy_wire = json!({
            "ok": true,
            "kind": "status",
            "status": {
                "home_name": "legacy-home",
                "node_id": "legacy-home",
                "listen_port": 8787,
                "tailscale_online": false,
                "tailnet_ips": [],
                "devices": [],
                "now_ms": 5000
            }
        })
        .to_string();
        match decode_response(&legacy_wire).expect("decode legacy status") {
            ControlResponse::Status(s) => {
                assert_eq!(s.home_name, "legacy-home");
                assert_eq!(s.health, None);
            }
            other => panic!("expected Status, got {other:?}"),
        }
    }
}

//! Bounded JSON wire codec for `horizon home` local Unix socket IPC.

use std::net::{IpAddr, SocketAddr};

use horizon_core::restart_drain::{MAX_DRAIN, MAX_REASON_CHARS, RestartNotice};
use horizon_core::sync::{
    HomePairedDevice, HomePairingCode, HomeTailscaleStatus, NetworkProxyStatus, NetworkShareStatus, SyncDeviceRole,
    sanitize_tailscale_auth_url,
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
            now_ms,
        } => json!({
            "ok": true,
            "kind": "devices",
            "home_name": home_name,
            "devices": devices.iter().map(encode_device).collect::<Vec<_>>(),
            "now_ms": now_ms,
        }),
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
            Ok(ControlResponse::Devices {
                home_name,
                devices,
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

fn encode_status(status: &HomeStatusView) -> Value {
    json!({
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
    })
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
    Ok(HomeStatusView {
        home_name: req_str(obj, "home_name")?,
        node_id: req_str(obj, "node_id")?,
        listen_port,
        tailscale_online,
        tailscale_status,
        tailnet_reachable,
        dns_name,
        tailnet_ips,
        devices: decode_devices(obj.get("devices"))?,
        now_ms: req_u64(obj, "now_ms")?,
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

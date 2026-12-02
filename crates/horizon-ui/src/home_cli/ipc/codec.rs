//! Bounded JSON wire codec for `horizon home` local Unix socket IPC.

use std::net::IpAddr;

use horizon_core::sync::{HomePairedDevice, HomePairingCode, SyncDeviceRole};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::{ControlIpcError, ControlRequest, ControlResponse, MAX_TARGET_CHARS};
use crate::home_cli::format::HomeStatusView;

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
        _ => Err(ControlIpcError::Transport("unknown control response kind".into())),
    }
}

fn encode_status(status: &HomeStatusView) -> Value {
    json!({
        "home_name": status.home_name,
        "node_id": status.node_id,
        "listen_port": status.listen_port,
        "tailscale_online": status.tailscale_online,
        "dns_name": status.dns_name,
        "tailnet_ips": status.tailnet_ips.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "devices": status.devices.iter().map(encode_device).collect::<Vec<_>>(),
        "now_ms": status.now_ms,
    })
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
    Ok(HomeStatusView {
        home_name: req_str(obj, "home_name")?,
        node_id: req_str(obj, "node_id")?,
        listen_port,
        tailscale_online,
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

use std::net::TcpStream;
use std::sync::MutexGuard;

use horizon_sync_protocol::{DeviceSelfRevokeResult, EnvelopePayload};
use tungstenite::WebSocket;

use crate::server::{HubState, SharedHub, revoke_device_locked};
use crate::session::{send_envelope, send_fatal_error};

/// Reserved `device_id` used by an in-process home's local loopback publisher.
pub const HOME_LOCAL_DEVICE_ID: &str = "__horizon_home_local__";

/// Returns `true` when `device_id` names the internal home publisher device,
/// which must never be revoked through home UI/CLI or self-revoke.
#[must_use]
pub fn is_internal_home_publisher(device_id: &str) -> bool {
    device_id.trim() == HOME_LOCAL_DEVICE_ID
}

/// Self-revoke is permitted only for authenticated away-device sessions that hold
/// no node publish grant and are not the internal home publisher.
pub(crate) fn is_self_revoke_allowed(device_id: &str, has_node_grant: bool, session_node_id: Option<&str>) -> bool {
    session_node_id.is_none() && !has_node_grant && !is_internal_home_publisher(device_id)
}

/// Revoke the authenticated away device of `conn_id`, send `DeviceSelfRevokeResult`,
/// and disconnect every session of that device. Always returns `false` so the caller's
/// session loop exits and closes the socket.
pub(crate) fn handle_device_self_revoke(
    ws: &mut WebSocket<TcpStream>,
    shared: &SharedHub,
    mut st: MutexGuard<'_, HubState>,
    conn_id: u64,
    now_ms: u64,
) -> bool {
    let Some(slot) = st.sessions.get(&conn_id) else {
        return false;
    };
    let (dev_id, has_node_grant, session_node_id) = (slot.device_id.clone(), slot.has_node_grant, slot.node_id.clone());

    if !is_self_revoke_allowed(&dev_id, has_node_grant, session_node_id.as_deref()) {
        drop(st);
        send_fatal_error(ws, "policy_violation", "publisher device cannot self-revoke");
        return false;
    }

    match revoke_device_locked(&mut st, shared, &dev_id, now_ms) {
        Ok(revoked) => {
            tracing::info!(
                device_id = %dev_id,
                revoked,
                "away device revoked its own pairing"
            );
            drop(st);
            let _ = send_envelope(
                ws,
                EnvelopePayload::DeviceSelfRevokeResult(DeviceSelfRevokeResult { revoked }),
            );
            let _ = ws.flush();
        }
        Err(err) => {
            tracing::warn!(
                device_id = %dev_id,
                error = %err,
                "failed to revoke away device on self-revoke"
            );
            drop(st);
            send_fatal_error(ws, "internal_error", "failed to revoke device");
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{HOME_LOCAL_DEVICE_ID, is_internal_home_publisher, is_self_revoke_allowed};

    #[test]
    fn sync_self_revoke_policy_allows_away_devices_and_refuses_publishers() {
        assert!(is_self_revoke_allowed("dev-away-1", false, None));
        assert!(!is_self_revoke_allowed("dev-node", true, Some("node-1")));
        assert!(!is_self_revoke_allowed("dev-node", true, None));
        assert!(!is_self_revoke_allowed("dev-weird", false, Some("node-1")));
        assert!(!is_self_revoke_allowed(HOME_LOCAL_DEVICE_ID, false, None));
        assert!(!is_self_revoke_allowed(HOME_LOCAL_DEVICE_ID, true, Some("home-node")));
        assert!(is_internal_home_publisher(HOME_LOCAL_DEVICE_ID));
        assert!(is_internal_home_publisher("  __horizon_home_local__  "));
        assert!(!is_internal_home_publisher("dev-away-1"));
    }
}

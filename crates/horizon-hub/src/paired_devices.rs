//! The hub lists its paired away devices for a Full access away device and removes one on request.
//!
//! The hub answers from its own store and never relays these messages to a node.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_PAIRED_DEVICES_V1 as CAP, CAPABILITY_STORIES_V1, DeviceRole, EnvelopePayload, MAX_CAPABILITIES,
    MAX_PAIRED_DEVICES, MAX_WELCOME_CAPABILITIES, PairedDevice, PairedDevicesOutcome as Outcome, PairedDevicesReply,
    PairedDevicesRequest,
};

use crate::server::{HubState, SharedHub, revoke_device_locked};
use crate::session::SessionSlot;
use crate::{HubDeviceStatus, MAX_REGISTERED_DEVICES, Result, is_internal_home_publisher};

/// Each request reads the device table under the hub lock, so a session gets a few in each window.
const REQUEST_WINDOW: Duration = Duration::from_secs(1);
const MAX_REQUESTS_PER_WINDOW: u32 = 8;

const _: () = assert!(MAX_PAIRED_DEVICES >= MAX_REGISTERED_DEVICES);

#[derive(Default)]
pub(crate) struct PairedDevicesSlot {
    last_id: u64,
    window: Option<(Instant, u32)>,
}

impl PairedDevicesSlot {
    fn has_room(&mut self, now: Instant) -> bool {
        let (started, used) = self
            .window
            .filter(|(started, _)| now.duration_since(*started) < REQUEST_WINDOW)
            .unwrap_or((now, 0));
        self.window = Some((started, used.saturating_add(1)));
        used < MAX_REQUESTS_PER_WINDOW
    }
}

/// Every device with an active pairing, also the publishers of nodes.
pub(crate) fn active_devices(st: &HubState) -> Result<Vec<HubDeviceStatus>> {
    let online: HashSet<&str> = st
        .sessions
        .values()
        .filter(|s| !s.disconnect.load(Ordering::Acquire))
        .map(|s| s.device_id.as_str())
        .collect();
    let devices = st.store.list_devices()?.into_iter();
    Ok(devices
        .filter(|d| d.revoked_at_ms.is_none())
        .map(|d| HubDeviceStatus {
            online: online.contains(d.device_id.as_str()),
            device_id: d.device_id,
            display_name: d.display_name,
            role: d.role,
            node_id: d.node_id,
            created_at_ms: d.created_at_ms,
            last_seen_ms: d.last_seen_ms,
        })
        .collect())
}

/// A home, a publisher and the internal publisher are not away devices. No away device sees or removes them.
fn is_away_device(device: &HubDeviceStatus) -> bool {
    device.node_id.is_empty() && !is_internal_home_publisher(&device.device_id)
}

fn allowed(slot: &SessionSlot) -> bool {
    slot.role == DeviceRole::Full
        && slot.node_id.is_none()
        && !slot.has_node_grant
        && !is_internal_home_publisher(&slot.device_id)
        && slot.capabilities.contains(CAP)
}

pub(crate) fn negotiate(slot: &mut SessionSlot, caps: &mut Vec<String>) {
    // A peer without `stories-v1` rejects a longer `Welcome` and cannot connect.
    let limit = if slot.capabilities.contains(CAPABILITY_STORIES_V1) {
        MAX_WELCOME_CAPABILITIES
    } else {
        MAX_CAPABILITIES
    };
    if allowed(slot) && caps.len() < limit {
        caps.push(CAP.into());
    } else {
        slot.capabilities.remove(CAP);
    }
}

/// `false` ends the session: the peer did not negotiate this or repeated a request ID.
pub(crate) fn dispatch(
    shared: &SharedHub,
    st: &mut HubState,
    conn_id: u64,
    request: &PairedDevicesRequest,
    now_ms: u64,
) -> bool {
    let Some(slot) = st.sessions.get_mut(&conn_id) else {
        return false;
    };
    if !allowed(slot) || request.request_id <= slot.paired_devices.last_id {
        return false;
    }
    let caller = slot.device_id.clone();
    slot.paired_devices.last_id = request.request_id;
    let (outcome, devices) = if slot.paired_devices.has_room(Instant::now()) {
        answer(shared, st, &caller, request, now_ms).unwrap_or_else(|error| {
            tracing::warn!(device_id = %caller, %error, "paired device request failed");
            (Outcome::Failed, Vec::new())
        })
    } else {
        (Outcome::Busy, Vec::new())
    };
    if let Some(slot) = st.sessions.get_mut(&conn_id) {
        slot.push_control(EnvelopePayload::PairedDevicesReply(PairedDevicesReply {
            request_id: request.request_id,
            outcome: outcome as i32,
            devices,
            server_time_ms: now_ms,
        }));
    }
    true
}

fn answer(
    shared: &SharedHub,
    st: &mut HubState,
    caller: &str,
    request: &PairedDevicesRequest,
    now_ms: u64,
) -> Result<(Outcome, Vec<PairedDevice>)> {
    let target = request.remove_device_id.as_str();
    let outcome = if target.is_empty() {
        Outcome::Ok
    } else if target == caller {
        Outcome::Refused
    } else {
        // The hub lock holds from this check to the end of the removal, so a new pairing cannot come between.
        let paired = active_devices(st)?
            .into_iter()
            .any(|d| is_away_device(&d) && d.device_id == target && d.created_at_ms == request.remove_paired_at_ms);
        if paired && revoke_device_locked(st, shared, target, now_ms)? {
            tracing::info!(device_id = %caller, removed_device_id = %target, "away device removed a paired device");
            Outcome::Ok
        } else {
            Outcome::NotFound
        }
    };
    let devices = active_devices(st)?.into_iter().filter(is_away_device);
    Ok((
        outcome,
        devices
            .map(|d| PairedDevice {
                this_device: d.device_id == caller,
                device_id: d.device_id,
                display_name: d.display_name,
                role: d.role as i32,
                online: d.online,
                paired_at_ms: d.created_at_ms,
                last_seen_ms: d.last_seen_ms,
            })
            .collect(),
    ))
}

//! Keep the cache of a temporary desktop within a single interval of live demand.
use std::collections::HashMap;
use std::sync::atomic::Ordering;

use horizon_sync_protocol::{
    DeviceWatchDemand, EnvelopePayload, PanelKind, PanelSummary, Ping, Pong, is_attended_desktop_id,
};
use uuid::Uuid;

use super::{HubState, PanelKey, SessionSlot};

/// A publisher owns at most one entry per live, explicitly selected desktop in its catalog.
#[derive(Default)]
pub(super) struct Grants(HashMap<String, Grant>);

#[derive(Default)]
struct Grant {
    pause: Option<Pause>,
    next_rate: Option<DeviceWatchDemand>,
}

enum Pause {
    Send(DeviceWatchDemand),
    Ping,
    Await { seq: u64, sent_at_ms: u64 },
}

impl Grant {
    fn next_message(&mut self) -> Option<EnvelopePayload> {
        match self.pause.take() {
            Some(Pause::Send(zero)) => {
                self.pause = Some(Pause::Ping);
                Some(EnvelopePayload::DeviceWatchDemand(zero))
            }
            Some(Pause::Ping) => {
                let seq = Uuid::new_v4().as_u64_pair().0 & !(1 << 63);
                let sent_at_ms = crate::unix_now_ms();
                self.pause = Some(Pause::Await { seq, sent_at_ms });
                Some(EnvelopePayload::Ping(Ping {
                    seq,
                    sent_at_ms,
                    node_health: None,
                }))
            }
            Some(wait @ Pause::Await { .. }) => {
                self.pause = Some(wait);
                None
            }
            None => self.next_rate.take().map(EnvelopePayload::DeviceWatchDemand),
        }
    }
}

pub(crate) fn published(st: &mut HubState, cid: u64, node: &str, panels: &[PanelSummary]) {
    let Some(slot) = st.sessions.get_mut(&cid) else { return };
    let grants = &mut slot.device.attended.0;
    let mut previous = std::mem::take(grants);
    for panel in panels {
        if panel.kind != PanelKind::Device as i32
            || !is_attended_desktop_id(&panel.panel_id)
            || !panel.device_meta.as_ref().is_some_and(|meta| meta.connected)
        {
            continue;
        }
        let grant = previous.remove(&panel.panel_id).unwrap_or_else(|| Grant {
            pause: None,
            next_rate: st
                .device_demands
                .get(&(node.to_owned(), panel.panel_id.clone()))
                .cloned(),
        });
        grants.insert(panel.panel_id.clone(), grant);
    }
    for panel in previous.into_keys() {
        let key = (node.to_owned(), panel);
        st.device_frames.remove_entry(&key);
        st.device_key_frames.remove(&key);
    }
    flush(slot);
}

pub(super) fn can_cache(st: &HubState, key: &PanelKey) -> bool {
    st.device_demands.contains_key(key)
        && st
            .active_node_conn
            .get(&key.0)
            .and_then(|cid| st.sessions.get(cid))
            .filter(|slot| !slot.disconnect.load(Ordering::Acquire))
            .and_then(|slot| slot.device.attended.0.get(&key.1))
            .is_some_and(|grant| grant.pause.is_none())
}

pub(super) fn demand(slot: &mut SessionSlot, demand: DeviceWatchDemand) {
    let Some(grant) = slot.device.attended.0.get_mut(&demand.panel_id) else {
        return;
    };
    if demand.active_watchers == 0 {
        grant.next_rate = None;
        grant.pause.get_or_insert(Pause::Send(demand));
    } else {
        grant.next_rate = Some(demand);
    }
    flush(slot);
}

// A publisher applies zero demand before it answers the following Ping on the same socket.
// Old frames can arrive before that Pong, even if a new watch has already arrived.
pub(crate) fn confirm(slot: &mut SessionSlot, pong: &Pong) {
    for grant in slot.device.attended.0.values_mut() {
        if matches!(grant.pause, Some(Pause::Await { seq, sent_at_ms })
            if (seq, sent_at_ms) == (pong.seq, pong.sent_at_ms))
        {
            grant.pause = None;
            break;
        }
    }
    flush(slot);
}

/// Retry after a full queue drains. Preserve the pause and coalesce later rate changes.
pub(crate) fn flush(slot: &mut SessionSlot) {
    while !slot.is_control_queue_full() {
        let Some(payload) = slot.device.attended.0.values_mut().find_map(Grant::next_message) else {
            break;
        };
        slot.push_control(payload);
    }
}

// Revocation can remove a publisher before the socket's usual disconnect path runs.
pub(crate) fn revoked(st: &mut HubState, node: &str) {
    for key in st
        .panel_heads
        .keys()
        .filter(|(n, id)| n == node && is_attended_desktop_id(id))
    {
        st.device_frames.remove_entry(key);
        st.device_key_frames.remove(key);
        st.device_demands.remove(key);
    }
}

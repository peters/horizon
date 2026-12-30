//! A direct desktop grant belongs to two live connections. Several devices can hold a grant for
//! one desktop at the same time. No images, input or proof pass through the hub.
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_DIRECT_DESKTOP_V1, CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1, DIRECT_DESKTOP_LEASE, DeviceRole,
    DirectDesktopOperation as Operation, DirectDesktopOutcome as Outcome, DirectDesktopReply as Reply,
    DirectDesktopRequest as Request, EnvelopePayload as Payload, MAX_DIRECT_DESKTOP_VIEWERS, PanelKind, PanelSummary,
    is_direct_desktop_id,
};

use super::{HubState, PanelKey, SessionSlot};
use crate::MAX_REGISTERED_DEVICES;

const MAX_OPENS: usize = 8;
const MIN_RENEW_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct Peer {
    sources: HashMap<String, bool>,
    last_open: u64,
    // At most one end per live grant. No new grants while this queue waits for room.
    ends: VecDeque<Payload>,
}

#[derive(Default)]
pub(crate) struct Grants {
    next_id: u64,
    /// The key is the request ID that the publisher knows. It is unique in this hub.
    active: BTreeMap<u64, Lease>,
    opens: HashMap<String, VecDeque<Instant>>,
}

struct Lease {
    panel: PanelKey,
    viewer: u64,
    publisher: u64,
    viewer_id: u64,
    control: bool,
    started: Instant,
    phase: Phase,
}

enum Phase {
    Opening,
    Active,
    Renewing(Instant),
}

impl Grants {
    fn allow_open(&mut self, device: &str, now: Instant) -> bool {
        self.opens.retain(|_, times| {
            times.retain(|&t| now.saturating_duration_since(t) < DIRECT_DESKTOP_LEASE);
            !times.is_empty()
        });
        if self.opens.len() >= MAX_REGISTERED_DEVICES && !self.opens.contains_key(device) {
            return false;
        }
        let times = self.opens.entry(device.to_owned()).or_default();
        if times.len() >= MAX_OPENS {
            return false;
        }
        times.push_back(now);
        true
    }

    fn of_viewer(&self, cid: u64, panel: &PanelKey) -> Option<(u64, &Lease)> {
        let mut leases = self.active.iter();
        leases
            .find(|(_, l)| l.viewer == cid && l.panel == *panel)
            .map(|(id, lease)| (*id, lease))
    }

    /// The socket can have been blocked since the request, reply or last renewal.
    pub(crate) fn permits_queued(&self, cid: u64, payload: Option<&Payload>) -> bool {
        let current = |lease: &Lease| lease.started.elapsed() < DIRECT_DESKTOP_LEASE;
        match payload {
            Some(Payload::DirectDesktopRequest(r)) if r.operation() != Operation::Close => {
                let lease = self.active.get(&r.request_id);
                lease.is_some_and(|l| {
                    l.publisher == cid && l.panel.0 == r.node_id && l.panel.1 == r.panel_id && current(l)
                })
            }
            Some(Payload::DirectDesktopReply(r)) if matches!(r.outcome(), Outcome::Ready | Outcome::Renewed) => self
                .of_viewer(cid, &(r.node_id.clone(), r.panel_id.clone()))
                .is_some_and(|(_, l)| l.viewer_id == r.request_id && current(l)),
            _ => true,
        }
    }
}

fn live(slot: &SessionSlot) -> bool {
    slot.capabilities.contains(CAPABILITY_DIRECT_DESKTOP_V1) && !slot.disconnect.load(Ordering::Acquire)
}

pub(crate) fn published(st: &mut HubState, cid: u64, panels: &[PanelSummary]) {
    let Some(slot) = st.sessions.get_mut(&cid).filter(|s| live(s)) else {
        return;
    };
    slot.direct.sources.clear();
    for panel in panels {
        if panel.kind == PanelKind::Device as i32
            && is_direct_desktop_id(&panel.panel_id)
            && let Some(meta) = panel.device_meta.as_ref().filter(|m| m.connected)
        {
            slot.direct
                .sources
                .insert(panel.panel_id.clone(), meta.desktop_control && !meta.view_only);
        }
    }
    sweep(st, Instant::now());
}

fn permitted(st: &HubState, lease: &Lease) -> bool {
    let key = &lease.panel;
    st.active_node_conn.get(&key.0) == Some(&lease.publisher)
        && st
            .sessions
            .get(&lease.publisher)
            .filter(|p| live(p))
            .and_then(|p| p.direct.sources.get(&key.1))
            .is_some_and(|control| !lease.control || *control)
        && st
            .sessions
            .get(&lease.viewer)
            .is_some_and(|s| live(s) && s.node_id.is_none() && (!lease.control || s.role == DeviceRole::Full))
}

pub(crate) fn sweep(st: &mut HubState, now: Instant) {
    let ended: Vec<_> = st
        .direct_desktops
        .active
        .iter()
        .filter(|(_, l)| now.saturating_duration_since(l.started) >= DIRECT_DESKTOP_LEASE || !permitted(st, l))
        .map(|(id, _)| *id)
        .collect();
    for id in ended {
        end(st, id, Outcome::Closed);
    }
}

fn notify(st: &mut HubState, cid: u64, message: Payload) {
    if let Some(slot) = st.sessions.get_mut(&cid).filter(|s| live(s)) {
        slot.direct.ends.push_back(message);
        flush(slot);
    }
}

pub(crate) fn flush(slot: &mut SessionSlot) {
    while !slot.is_control_queue_full() {
        let Some(end) = slot.direct.ends.pop_front() else { break };
        slot.push_control(end);
    }
}

fn status(key: &PanelKey, request_id: u64, outcome: Outcome) -> Reply {
    Reply {
        node_id: key.0.clone(),
        panel_id: key.1.clone(),
        request_id,
        outcome: outcome as i32,
        ..Reply::default()
    }
}

/// The name of a connected device, if `reader` accepts names.
fn name_for(st: &HubState, reader: u64, device: u64) -> Option<String> {
    let named = |id| st.sessions.get(&id).filter(|s| live(s));
    named(reader).filter(|s| s.capabilities.contains(CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1))?;
    let name = named(device)?.display_name.trim();
    Some(if name.is_empty() { "Another device" } else { name }.to_owned())
}

/// The other devices that have this desktop open. A grant that waits for the publisher does not count,
/// and neither does an earlier connection of the reader that has not expired.
fn others(st: &HubState, reader: u64, panel: &PanelKey) -> Vec<String> {
    let device = |cid| st.sessions.get(&cid).map(|s| &s.device_id);
    st.direct_desktops
        .active
        .values()
        .filter(|l| l.panel == *panel && !matches!(l.phase, Phase::Opening) && device(l.viewer) != device(reader))
        .filter_map(|l| name_for(st, reader, l.viewer))
        .collect()
}

fn end(st: &mut HubState, id: u64, outcome: Outcome) {
    let Some(lease) = st.direct_desktops.active.remove(&id) else {
        return;
    };
    notify(
        st,
        lease.publisher,
        Payload::DirectDesktopRequest(Request {
            node_id: lease.panel.0.clone(),
            panel_id: lease.panel.1.clone(),
            request_id: id,
            operation: Operation::Close as i32,
            ..Request::default()
        }),
    );
    let mut last = status(&lease.panel, lease.viewer_id, outcome);
    if outcome == Outcome::Unavailable {
        // An older helper refuses a second viewer. The names explain why.
        last.viewer_names = others(st, lease.viewer, &lease.panel);
    }
    notify(st, lease.viewer, Payload::DirectDesktopReply(last));
}

pub(crate) fn request(st: &mut HubState, cid: u64, mut req: Request, now: Instant) -> bool {
    sweep(st, now);
    let Some(viewer) = st.sessions.get_mut(&cid).filter(|s| live(s) && s.node_id.is_none()) else {
        return false;
    };
    let key = (req.node_id.clone(), req.panel_id.clone());
    if req.operation() == Operation::Open {
        if req.request_id <= viewer.direct.last_open {
            return false;
        }
        viewer.direct.last_open = req.request_id;
        if !st.direct_desktops.allow_open(&viewer.device_id, now) || !open(st, cid, &key, &req, now) {
            let refusal = Reply {
                viewer_names: others(st, cid, &key),
                ..status(&key, req.request_id, Outcome::Unavailable)
            };
            if let Some(s) = st.sessions.get_mut(&cid) {
                s.push_control(Payload::DirectDesktopReply(refusal));
            }
        }
        return true;
    }

    let held = st.direct_desktops.of_viewer(cid, &key);
    let Some(id) = held.filter(|(_, l)| l.viewer_id == req.request_id).map(|(id, _)| id) else {
        viewer.push_control(Payload::DirectDesktopReply(status(
            &key,
            req.request_id,
            Outcome::Unavailable,
        )));
        return true;
    };
    if req.operation() == Operation::Close {
        end(st, id, Outcome::Closed);
    } else if req.operation() == Operation::Renew
        && let Some(lease) = st.direct_desktops.active.get_mut(&id)
        && matches!(lease.phase, Phase::Active)
        && now.saturating_duration_since(lease.started) >= MIN_RENEW_INTERVAL
    {
        lease.phase = Phase::Renewing(now);
        req.request_id = id;
        if !st
            .sessions
            .get_mut(&lease.publisher)
            .is_some_and(|s| s.try_push_control(Payload::DirectDesktopRequest(req)))
        {
            end(st, id, Outcome::Unavailable);
        }
    }
    true
}

fn open(st: &mut HubState, viewer: u64, key: &PanelKey, req: &Request, now: Instant) -> bool {
    let Some(&publisher) = st.active_node_conn.get(&key.0) else {
        return false;
    };
    let Some(publisher_id) = st.direct_desktops.next_id.checked_add(1) else {
        return false;
    };
    let grants = &st.direct_desktops;
    if grants.of_viewer(viewer, key).is_some()
        || grants.active.values().filter(|l| l.panel == *key).count() >= MAX_DIRECT_DESKTOP_VIEWERS
    {
        return false;
    }
    let lease = Lease {
        panel: key.clone(),
        viewer,
        publisher,
        viewer_id: req.request_id,
        control: req.control,
        started: now,
        phase: Phase::Opening,
    };
    let blocked = [viewer, publisher].into_iter().any(|id| {
        st.sessions
            .get(&id)
            .is_none_or(|s| !s.direct.ends.is_empty() || s.is_control_queue_full())
    });
    if !permitted(st, &lease) || blocked {
        return false;
    }
    let viewer_name = name_for(st, publisher, viewer).unwrap_or_default();
    let Some(slot) = st.sessions.get_mut(&publisher) else {
        return false;
    };
    slot.push_control(Payload::DirectDesktopRequest(Request {
        request_id: publisher_id,
        viewer_name,
        ..req.clone()
    }));
    st.direct_desktops.next_id = publisher_id;
    st.direct_desktops.active.insert(publisher_id, lease);
    true
}

pub(crate) fn reply(st: &mut HubState, cid: u64, mut msg: Reply, now: Instant) -> bool {
    if !st
        .sessions
        .get(&cid)
        .is_some_and(|s| live(s) && s.node_id.as_ref() == Some(&msg.node_id))
    {
        return false;
    }
    sweep(st, now);
    let id = msg.request_id;
    let Some(lease) = st
        .direct_desktops
        .active
        .get_mut(&id)
        .filter(|l| l.publisher == cid && l.panel.0 == msg.node_id && l.panel.1 == msg.panel_id)
    else {
        return true;
    };
    match (&lease.phase, msg.outcome()) {
        (Phase::Opening, Outcome::Ready) if !msg.control || lease.control => {
            lease.control = msg.control;
        }
        (Phase::Renewing(requested), Outcome::Renewed) => lease.started = *requested,
        (_, Outcome::Closed | Outcome::Unavailable) => {
            end(st, id, msg.outcome());
            return true;
        }
        _ => {
            end(st, id, Outcome::Unavailable);
            return true;
        }
    }
    lease.phase = Phase::Active;
    let (viewer, panel) = (lease.viewer, lease.panel.clone());
    msg.request_id = lease.viewer_id;
    msg.viewer_names = others(st, viewer, &panel);
    if std::mem::take(&mut msg.home_views) {
        msg.viewer_names.extend(name_for(st, viewer, cid));
        // The Home can come on top of the largest number of devices.
        msg.viewer_names.truncate(MAX_DIRECT_DESKTOP_VIEWERS);
    }
    if !st
        .sessions
        .get_mut(&viewer)
        .is_some_and(|s| s.try_push_control(Payload::DirectDesktopReply(msg)))
    {
        end(st, id, Outcome::Unavailable);
    }
    true
}

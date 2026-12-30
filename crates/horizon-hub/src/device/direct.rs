//! A direct desktop grant belongs to two live connections. No images, input or proof pass through the hub.
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_DIRECT_DESKTOP_TAKE_OVER_V1, CAPABILITY_DIRECT_DESKTOP_V1, DIRECT_DESKTOP_LEASE, DeviceRole,
    DirectDesktopOperation as Operation, DirectDesktopOutcome as Outcome, DirectDesktopReply as Reply,
    DirectDesktopRequest as Request, EnvelopePayload as Payload, PanelKind, PanelSummary, is_direct_desktop_id,
};

use super::{HubState, PanelKey, SessionSlot};
use crate::MAX_REGISTERED_DEVICES;

const MAX_OPENS: usize = 8;
const MIN_RENEW_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct Peer {
    sources: HashMap<String, bool>,
    last_open: u64,
    // At most one end per live panel. No new grants while this queue waits for room.
    ends: VecDeque<Payload>,
}

#[derive(Default)]
pub(crate) struct Grants {
    next_id: u64,
    active: HashMap<PanelKey, Lease>,
    opens: HashMap<String, VecDeque<Instant>>,
}

struct Lease {
    viewer: u64,
    publisher: u64,
    viewer_id: u64,
    publisher_id: u64,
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

    /// The socket can have been blocked since the request, reply or last renewal.
    pub(crate) fn permits_queued(&self, cid: u64, payload: Option<&Payload>) -> bool {
        let current = |node: &String, panel: &String| {
            self.active
                .get(&(node.clone(), panel.clone()))
                .filter(|lease| lease.started.elapsed() < DIRECT_DESKTOP_LEASE)
        };
        match payload {
            Some(Payload::DirectDesktopRequest(r)) if r.operation() != Operation::Close => {
                current(&r.node_id, &r.panel_id).is_some_and(|l| l.publisher == cid && l.publisher_id == r.request_id)
            }
            Some(Payload::DirectDesktopReply(r)) if matches!(r.outcome(), Outcome::Ready | Outcome::Renewed) => {
                current(&r.node_id, &r.panel_id).is_some_and(|l| l.viewer == cid && l.viewer_id == r.request_id)
            }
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

fn permitted(st: &HubState, key: &PanelKey, lease: &Lease) -> bool {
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
        .filter(|(key, l)| now.saturating_duration_since(l.started) >= DIRECT_DESKTOP_LEASE || !permitted(st, key, l))
        .map(|(key, _)| key.clone())
        .collect();
    for key in ended {
        end(st, &key, Outcome::Closed, None);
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

/// The name that `reader` can show for the device that has the desktop open.
fn viewer_name(st: &HubState, reader: u64, viewer: u64) -> Option<String> {
    let named = |id| st.sessions.get(&id).filter(|s| live(s));
    named(reader).filter(|s| s.capabilities.contains(CAPABILITY_DIRECT_DESKTOP_TAKE_OVER_V1))?;
    let name = named(viewer)?.display_name.trim();
    Some(if name.is_empty() { "Another device" } else { name }.to_owned())
}

/// `next` is the connection that takes the place of the viewer.
fn end(st: &mut HubState, key: &PanelKey, outcome: Outcome, next: Option<u64>) {
    let Some(lease) = st.direct_desktops.active.remove(key) else {
        return;
    };
    notify(
        st,
        lease.publisher,
        Payload::DirectDesktopRequest(Request {
            node_id: key.0.clone(),
            panel_id: key.1.clone(),
            request_id: lease.publisher_id,
            operation: Operation::Close as i32,
            ..Request::default()
        }),
    );
    let viewer_name = next
        .and_then(|next| viewer_name(st, lease.viewer, next))
        .unwrap_or_default();
    let last = Reply {
        viewer_name,
        ..status(key, lease.viewer_id, outcome)
    };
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
            let holder = st
                .direct_desktops
                .active
                .get(&key)
                .map(|lease| lease.viewer)
                .filter(|id| *id != cid);
            let viewer_name = holder.and_then(|id| viewer_name(st, cid, id)).unwrap_or_default();
            if let Some(s) = st.sessions.get_mut(&cid) {
                s.push_control(Payload::DirectDesktopReply(Reply {
                    viewer_name,
                    ..status(&key, req.request_id, Outcome::Unavailable)
                }));
            }
        }
        return true;
    }

    let Some(lease) = st
        .direct_desktops
        .active
        .get_mut(&key)
        .filter(|l| l.viewer == cid && l.viewer_id == req.request_id)
    else {
        viewer.push_control(Payload::DirectDesktopReply(status(
            &key,
            req.request_id,
            Outcome::Unavailable,
        )));
        return true;
    };
    if req.operation() == Operation::Close {
        end(st, &key, Outcome::Closed, None);
    } else if req.operation() == Operation::Renew
        && matches!(lease.phase, Phase::Active)
        && now.saturating_duration_since(lease.started) >= MIN_RENEW_INTERVAL
    {
        lease.phase = Phase::Renewing(now);
        req.request_id = lease.publisher_id;
        if !st
            .sessions
            .get_mut(&lease.publisher)
            .is_some_and(|s| s.try_push_control(Payload::DirectDesktopRequest(req)))
        {
            end(st, &key, Outcome::Unavailable, None);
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
    let lease = Lease {
        viewer,
        publisher,
        viewer_id: req.request_id,
        publisher_id,
        control: req.control,
        started: now,
        phase: Phase::Opening,
    };
    let blocked = |st: &HubState| {
        [viewer, publisher].into_iter().any(|id| {
            st.sessions
                .get(&id)
                .is_none_or(|s| !s.direct.ends.is_empty() || s.is_control_queue_full())
        })
    };
    if !permitted(st, key, &lease) || blocked(st) {
        return false;
    }
    if st.direct_desktops.active.contains_key(key) {
        let take_over = req.take_over
            && st.sessions.get(&viewer).is_some_and(|s| {
                s.role == DeviceRole::Full && s.capabilities.contains(CAPABILITY_DIRECT_DESKTOP_TAKE_OVER_V1)
            });
        if !take_over {
            return false;
        }
        // The publisher must get the end of the old grant before the new request.
        end(st, key, Outcome::Closed, Some(viewer));
        if blocked(st) {
            return false;
        }
    }
    let Some(slot) = st.sessions.get_mut(&publisher) else {
        return false;
    };
    slot.push_control(Payload::DirectDesktopRequest(Request {
        request_id: publisher_id,
        take_over: false,
        ..req.clone()
    }));
    st.direct_desktops.next_id = publisher_id;
    st.direct_desktops.active.insert(key.clone(), lease);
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
    let key = (msg.node_id.clone(), msg.panel_id.clone());
    let Some(lease) = st
        .direct_desktops
        .active
        .get_mut(&key)
        .filter(|l| l.publisher == cid && l.publisher_id == msg.request_id)
    else {
        return true;
    };
    match (&lease.phase, msg.outcome()) {
        (Phase::Opening, Outcome::Ready) if !msg.control || lease.control => {
            lease.control = msg.control;
        }
        (Phase::Renewing(requested), Outcome::Renewed) => lease.started = *requested,
        (_, Outcome::Closed | Outcome::Unavailable) => {
            end(st, &key, msg.outcome(), None);
            return true;
        }
        _ => {
            end(st, &key, Outcome::Unavailable, None);
            return true;
        }
    }
    lease.phase = Phase::Active;
    msg.request_id = lease.viewer_id;
    if !st
        .sessions
        .get_mut(&lease.viewer)
        .is_some_and(|s| s.try_push_control(Payload::DirectDesktopReply(msg)))
    {
        end(st, &key, Outcome::Unavailable, None);
    }
    true
}

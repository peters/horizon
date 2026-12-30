//! Subscriber-side connection grants. Only their control messages travel through Sync.
mod mirrors;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use crypto_box::aead::{OsRng, rand_core::RngCore};
use horizon_sync_protocol::{
    CAPABILITY_DIRECT_DESKTOP_TAKE_OVER_V1, CAPABILITY_DIRECT_DESKTOP_V1, DIRECT_DESKTOP_LEASE,
    DIRECT_DESKTOP_RENEW_INTERVAL, DevicePanelMeta, DeviceRole, DirectDesktopOperation as Operation,
    DirectDesktopOutcome as Outcome, DirectDesktopReply as Reply, DirectDesktopRequest as Request, EnvelopePayload,
    is_direct_desktop_ipv4,
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::browser_video::BrowserVideoRuntime;
use super::{PanelKey, SharedSub, SubRun, SubscriberMem, SyncDeviceMirrorHandle, remote_device_meta, send_payload};
use crate::device::{DirectOffer, DirectViewer};

#[derive(Default)]
pub(super) struct Watches {
    owner: Weak<SharedSub>,
    enabled: bool,
    take_over: bool,
    dirty: bool,
    last_id: u64,
    desired: HashMap<PanelKey, u32>,
    // A failed offer or lost stream requires a new watch. Never redial in a loop.
    attempted: HashSet<PanelKey>,
    active: HashMap<PanelKey, Grant>,
    closing: Vec<Request>,
}

struct Grant {
    id: u64,
    meta: DevicePanelMeta,
    control: bool,
    expires: Instant,
    pending_renewal: Option<Instant>,
    phase: Phase,
}

enum Phase {
    Opening(Zeroizing<[u8; 32]>),
    Viewing(DirectViewer),
}

impl Grant {
    fn request(&self, key: &PanelKey, operation: Operation) -> Request {
        Request {
            node_id: key.0.clone(),
            panel_id: key.1.clone(),
            request_id: self.id,
            operation: operation as i32,
            ..Default::default()
        }
    }

    fn renewal(&self) -> Option<Instant> {
        if !matches!(self.phase, Phase::Viewing(_)) || self.pending_renewal.is_some() {
            return None;
        }
        self.expires
            .checked_sub(DIRECT_DESKTOP_LEASE)?
            .checked_add(DIRECT_DESKTOP_RENEW_INTERVAL)
    }

    fn ended(&self, now: Instant) -> bool {
        now >= self.expires || matches!(&self.phase, Phase::Viewing(viewer) if viewer.stopped())
    }
}

impl Watches {
    pub(super) fn connected(&mut self, caps: &[String]) {
        self.enabled = caps.iter().any(|c| c == CAPABILITY_DIRECT_DESKTOP_V1);
        self.take_over = caps.iter().any(|c| c == CAPABILITY_DIRECT_DESKTOP_TAKE_OVER_V1);
        self.dirty = self.enabled && !self.desired.is_empty();
    }

    pub(super) fn next_wait(&self, now: Instant) -> Option<Duration> {
        if self.dirty || !self.closing.is_empty() {
            return Some(Duration::ZERO);
        }
        self.active
            .values()
            .map(|g| {
                if g.ended(now) {
                    Duration::ZERO
                } else {
                    g.renewal().unwrap_or(g.expires).saturating_duration_since(now)
                }
            })
            .min()
    }

    fn open(&mut self, key: PanelKey, meta: DevicePanelMeta, full: bool, now: Instant) -> Option<Request> {
        self.attempted.insert(key.clone());
        let id = self.last_id.checked_add(1)?;
        let mut proof = Zeroizing::new([0; 32]);
        OsRng.try_fill_bytes(&mut proof[..]).ok()?;
        let digest = Sha256::digest(&proof[..]).to_vec();
        let control = full && meta.desktop_control && !meta.view_only;
        let grant = Grant {
            id,
            meta,
            control,
            expires: now + DIRECT_DESKTOP_LEASE,
            pending_renewal: None,
            phase: Phase::Opening(proof),
        };
        let request = Request {
            proof_sha256: digest,
            control,
            ..grant.request(&key, Operation::Open)
        };
        self.last_id = id;
        self.active.insert(key, grant);
        Some(request)
    }
}

fn current(mem: &SubscriberMem, key: &PanelKey) -> Option<DevicePanelMeta> {
    if !mem.direct.enabled
        || !mem.core.0
        || mem.live_board_session.is_none()
        || !matches!(mem.granted_role, Some(DeviceRole::Full | DeviceRole::ViewAndApprove))
        || !mem.direct.desired.contains_key(key)
        || !mem
            .device_mirrors
            .get(key)
            .is_some_and(|hs| hs.iter().any(|h| h.strong_count() > 0))
    {
        return None;
    }
    remote_device_meta(mem.core.3.as_ref()?, &key.0, &key.1).filter(|m| m.connected)
}

type Wakes = Vec<SyncDeviceMirrorHandle>;

pub(super) fn notify(handles: Wakes) {
    for h in handles {
        h.frame_slot().notify_waker();
    }
}

fn finish(mem: &mut SubscriberMem, key: &PanelKey, send_close: bool, wakes: &mut Wakes) {
    let Some(grant) = mem.direct.active.remove(key) else {
        return;
    };
    if send_close {
        mem.direct.closing.push(grant.request(key, Operation::Close));
    }
    if let Phase::Viewing(viewer) = grant.phase {
        viewer.close();
    }
    // A lost Home connection opens the desktop again after a reconnect. Each other end is final.
    if mem.direct.enabled && mem.direct.desired.contains_key(key) {
        mirrors::end_view(mem, key, None);
    }
    mirrors::clear(mem, key, wakes);
}

pub(super) fn stop(shared: &SharedSub) {
    let wakes = {
        let mut m = shared.lock();
        m.direct.enabled = false;
        m.direct.dirty = false;
        m.direct.closing.clear();
        m.direct.attempted.clear();
        let mut wakes = Vec::new();
        for key in m.direct.active.keys().cloned().collect::<Vec<_>>() {
            finish(&mut m, &key, false, &mut wakes);
        }
        wakes
    };
    notify(wakes);
}

pub(super) fn board_changed(mem: &mut SubscriberMem) -> Wakes {
    let mut wakes = Vec::new();
    if mem.direct.enabled && !mem.direct.desired.is_empty() {
        mem.direct.dirty = true;
    }
    let lost = mem
        .direct
        .active
        .iter()
        .filter(|(key, g)| {
            current(mem, key).is_none_or(|meta| {
                g.control && (mem.granted_role != Some(DeviceRole::Full) || !meta.desktop_control || meta.view_only)
            })
        })
        .map(|(key, _)| key.clone())
        .collect::<Vec<_>>();
    for key in lost {
        finish(mem, &key, true, &mut wakes);
    }
    wakes
}

fn outbound(mem: &mut SubscriberMem, now: Instant) -> (Vec<Request>, Wakes) {
    let mut wakes = Vec::new();
    let ended = mem
        .direct
        .active
        .iter()
        .filter(|(key, g)| {
            g.ended(now)
                || !mem
                    .device_mirrors
                    .get(*key)
                    .is_some_and(|handles| handles.iter().any(|h| h.strong_count() > 0))
        })
        .map(|(key, _)| key.clone())
        .collect::<Vec<_>>();
    for key in ended {
        finish(mem, &key, true, &mut wakes);
    }
    let mut commands = std::mem::take(&mut mem.direct.closing);
    for (key, grant) in &mut mem.direct.active {
        if grant.renewal().is_some_and(|due| due <= now) {
            commands.push(grant.request(key, Operation::Renew));
            grant.pending_renewal = Some(now);
        }
    }
    if std::mem::take(&mut mem.direct.dirty) && mem.direct.enabled {
        let wanted = mem
            .direct
            .desired
            .keys()
            .filter(|key| !mem.direct.attempted.contains(*key))
            .cloned()
            .collect::<Vec<_>>();
        let full = mem.granted_role == Some(DeviceRole::Full);
        for key in wanted {
            let Some(meta) = current(mem, &key) else { continue };
            let take_over = mirrors::use_take_over(mem, &key) && full && mem.direct.take_over;
            if let Some(req) = mem.direct.open(key, meta, full, now) {
                commands.push(Request { take_over, ..req });
            }
        }
    }
    (commands, wakes)
}

pub(super) fn flush(ctx: &mut SubRun<'_>, video: &BrowserVideoRuntime) -> Result<bool, ()> {
    let (commands, wakes) = outbound(&mut ctx.2.lock(), Instant::now());
    notify(wakes);
    let mut sent = false;
    for req in commands {
        if req.operation() != Operation::Close
            && !ctx
                .2
                .lock()
                .direct
                .active
                .get(&(req.node_id.clone(), req.panel_id.clone()))
                .is_some_and(|g| g.id == req.request_id && !g.ended(Instant::now()))
        {
            continue;
        }
        if req.operation() == Operation::Open {
            // Use the subscriber's existing codec permission and verification path.
            video.request_library_if_needed(true);
        }
        send_payload(ctx.0, EnvelopePayload::DirectDesktopRequest(req)).map_err(|_| ())?;
        sent = true;
    }
    Ok(sent)
}

fn begin_viewing(
    grant: &mut Grant,
    owner: &Weak<SharedSub>,
    key: &PanelKey,
    fps: u32,
    reply: &Reply,
    video_rt: &BrowserVideoRuntime,
) -> bool {
    let Phase::Opening(proof) = &mut grant.phase else {
        return false;
    };
    let (Ok(ipv4), Ok(certificate_sha256)) = (reply.ipv4.parse(), reply.certificate_sha256.as_slice().try_into())
    else {
        return false;
    };
    if !is_direct_desktop_ipv4(ipv4) || (reply.control && !grant.control) {
        return false;
    }
    grant.control = reply.control;
    let offer = DirectOffer {
        ipv4,
        certificate_sha256,
        proof: std::mem::take(proof),
        control: grant.control,
        deadline: grant.expires,
        decoder_path: video_rt.direct_decoder_path(),
    };
    let frame = mirrors::sink(owner.clone(), key.clone(), grant.id);
    let weak = owner.clone();
    let wake = Arc::new(move || {
        if let Some(sh) = weak.upgrade() {
            sh.wake_io();
        }
    });
    grant.phase = Phase::Viewing(DirectViewer::connect(offer, fps, frame, wake));
    true
}

fn renew(grant: &mut Grant) -> bool {
    let (Some(sent), Phase::Viewing(viewer)) = (grant.pending_renewal.take(), &grant.phase) else {
        return false;
    };
    grant.expires = sent + DIRECT_DESKTOP_LEASE;
    viewer.set_deadline(grant.expires);
    true
}

pub(super) fn reply(shared: &SharedSub, reply: &Reply, video_rt: &BrowserVideoRuntime) -> bool {
    let key = (reply.node_id.clone(), reply.panel_id.clone());
    let mut mem = shared.lock();
    let state = &mut mem.direct;
    if !state.enabled {
        return false;
    }
    let terminal = matches!(reply.outcome(), Outcome::Unavailable | Outcome::Closed);
    let Some(grant) = state.active.get_mut(&key).filter(|g| g.id == reply.request_id) else {
        // The socket can end before the terminal reply reaches the subscriber.
        if terminal {
            state.closing.retain(|req| {
                req.request_id != reply.request_id || req.node_id != reply.node_id || req.panel_id != reply.panel_id
            });
        }
        return true;
    };
    if !grant.ended(Instant::now())
        && match reply.outcome() {
            Outcome::Ready => state
                .desired
                .get(&key)
                .is_some_and(|&fps| begin_viewing(grant, &state.owner, &key, fps, reply, video_rt)),
            Outcome::Renewed => renew(grant),
            _ => false,
        }
    {
        return true;
    }
    let mut wakes = Vec::new();
    if terminal && !reply.viewer_name.is_empty() {
        mirrors::end_view(&mut mem, &key, Some(&reply.viewer_name));
    }
    finish(&mut mem, &key, !terminal, &mut wakes);
    drop(mem);
    notify(wakes);
    true
}

#[cfg(test)]
mod tests;

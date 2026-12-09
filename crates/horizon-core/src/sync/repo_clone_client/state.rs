//! Pure away-side state machine for `repo-clone-v1` searches, probes, and clones.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    EnvelopePayload, RepoCloneCancel, RepoCloneEvent, RepoCloneProbeReply, RepoCloneProbeRequest, RepoCloneStart,
    RepoSearchReply, RepoSearchRequest,
};

use super::validate::{validate_clone_event, validate_probe_reply, validate_search_reply};
use super::{
    CloneJobSlot, MAX_INFLIGHT_REPO_PROBES, MAX_INFLIGHT_REPO_SEARCHES, RepoCloneJobEvent, RepoCloneJobHandle,
    RepoCloneProbe, RepoCloneProbeError, RepoCloneProbeHandle, RepoCloneRefusalReason, RepoCloneRequest, RepoCloneWake,
    RepoSearchError, RepoSearchHandle, RepoSearchListing,
};

struct PendingOneShot<T, E> {
    request_id: u64,
    node_id: String,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
    wake: Option<RepoCloneWake>,
    tx: SyncSender<Result<T, E>>,
}

impl<T, E> PendingOneShot<T, E> {
    fn finish(self, result: Result<T, E>) -> Option<RepoCloneWake> {
        if self.cancelled.load(Ordering::Acquire) {
            return None;
        }
        let _ = self.tx.try_send(result);
        self.wake
    }
}

struct WireSlot {
    request_id: u64,
    node_id: String,
    deadline: Instant,
}

struct OneShotLane<Req, T, E> {
    open: Vec<PendingOneShot<T, E>>,
    pending_send: VecDeque<(u64, Req)>,
    wire: Option<WireSlot>,
}

impl<Req, T, E> Default for OneShotLane<Req, T, E> {
    fn default() -> Self {
        Self {
            open: Vec::new(),
            pending_send: VecDeque::new(),
            wire: None,
        }
    }
}

impl<Req, T, E: Copy> OneShotLane<Req, T, E> {
    fn uses_id(&self, id: u64) -> bool {
        self.open.iter().any(|e| e.request_id == id) || self.wire.as_ref().is_some_and(|w| w.request_id == id)
    }

    fn prune_cancelled(&mut self) {
        let mut idx = 0;
        while idx < self.open.len() {
            if self.open[idx].cancelled.load(Ordering::Acquire) {
                let removed = self.open.swap_remove(idx);
                self.pending_send.retain(|(id, _)| *id != removed.request_id);
            } else {
                idx += 1;
            }
        }
    }

    fn has_pending_outbound(&self) -> bool {
        self.wire.is_none() && !self.pending_send.is_empty()
    }

    fn next_timeout_wait(&self, now: Instant) -> Option<Duration> {
        self.open
            .iter()
            .map(|e| e.deadline)
            .chain(self.wire.iter().map(|w| w.deadline))
            .map(|d| d.saturating_duration_since(now))
            .min()
    }

    fn supersede_node(&mut self, node_id: &str, superseded_err: E, wakes: &mut Vec<RepoCloneWake>) {
        let mut idx = 0;
        while idx < self.open.len() {
            if self.open[idx].node_id == node_id {
                let older = self.open.swap_remove(idx);
                self.pending_send.retain(|(id, _)| *id != older.request_id);
                if self.wire.as_ref().is_some_and(|w| w.request_id == older.request_id) {
                    self.wire = None;
                }
                if let Some(w) = older.finish(Err(superseded_err)) {
                    wakes.push(w);
                }
            } else {
                idx += 1;
            }
        }
    }

    fn take_outbound(&mut self, mut wrap: impl FnMut(Req) -> EnvelopePayload) -> Option<EnvelopePayload> {
        if self.wire.is_some() {
            return None;
        }
        while let Some((req_id, req)) = self.pending_send.pop_front() {
            let Some(entry) = self.open.iter().find(|e| e.request_id == req_id) else {
                continue;
            };
            self.wire = Some(WireSlot {
                request_id: req_id,
                node_id: entry.node_id.clone(),
                deadline: entry.deadline,
            });
            return Some(wrap(req));
        }
        None
    }

    fn finish_reply(
        &mut self,
        node_id: &str,
        request_id: u64,
        now: Instant,
        timed_out_err: E,
        label: &'static str,
        validate: impl FnOnce() -> Result<T, E>,
    ) -> Option<RepoCloneWake> {
        self.prune_cancelled();
        if self
            .wire
            .as_ref()
            .is_some_and(|w| w.request_id == request_id && w.node_id == node_id)
        {
            self.wire = None;
        }
        let Some(idx) = self
            .open
            .iter()
            .position(|e| e.request_id == request_id && e.node_id == node_id)
        else {
            tracing::warn!(node_id = %node_id, request_id, "dropping unmatched {label}");
            return None;
        };
        let entry = self.open.swap_remove(idx);
        self.pending_send.retain(|(id, _)| *id != entry.request_id);
        if entry.cancelled.load(Ordering::Acquire) {
            return None;
        }
        if now >= entry.deadline {
            return entry.finish(Err(timed_out_err));
        }
        entry.finish(validate())
    }

    fn sweep_timeouts(&mut self, now: Instant, timed_out_err: E, wakes: &mut Vec<RepoCloneWake>) {
        self.prune_cancelled();
        if self.wire.as_ref().is_some_and(|w| now >= w.deadline) {
            self.wire = None;
        }
        let mut idx = 0;
        while idx < self.open.len() {
            if now >= self.open[idx].deadline {
                let expired = self.open.swap_remove(idx);
                self.pending_send.retain(|(id, _)| *id != expired.request_id);
                if let Some(w) = expired.finish(Err(timed_out_err)) {
                    wakes.push(w);
                }
            } else {
                idx += 1;
            }
        }
    }

    fn fail_all(&mut self, err: E, wakes: &mut Vec<RepoCloneWake>) {
        self.wire = None;
        self.pending_send.clear();
        for entry in self.open.drain(..) {
            if let Some(w) = entry.finish(Err(err)) {
                wakes.push(w);
            }
        }
    }
}

struct ActiveCloneJob {
    request_id: u64,
    node_id: String,
    slot: Arc<CloneJobSlot>,
    wake: Option<RepoCloneWake>,
    detached_on_disconnect: bool,
}

impl ActiveCloneJob {
    fn is_dropped(&self) -> bool {
        self.slot.lock().dropped
    }

    fn push_event(&self, ev: RepoCloneJobEvent) -> Option<RepoCloneWake> {
        let pushed = {
            let mut q = self.slot.lock();
            let ok = q.push_event(ev);
            if ok {
                self.slot.cv.notify_all();
            }
            ok
        };
        pushed.then(|| self.wake.clone()).flatten()
    }

    fn mark_needs_probe(&self) -> Option<RepoCloneWake> {
        let changed = {
            let mut q = self.slot.lock();
            if q.dropped || q.terminal_seen || q.needs_probe {
                false
            } else {
                q.needs_probe = true;
                self.slot.cv.notify_all();
                true
            }
        };
        changed.then(|| self.wake.clone()).flatten()
    }
}

/// Pure away-side state machine for `repo-clone-v1` searches, probes, and clones.
#[derive(Default)]
pub struct SubscriberRepoCloneState {
    next_request_id: u64,
    searches: OneShotLane<RepoSearchRequest, RepoSearchListing, RepoSearchError>,
    probes: OneShotLane<RepoCloneProbeRequest, RepoCloneProbe, RepoCloneProbeError>,
    clones: Vec<ActiveCloneJob>,
    pending_clone_send: VecDeque<EnvelopePayload>,
}

impl SubscriberRepoCloneState {
    fn alloc_request_id(&mut self) -> u64 {
        loop {
            let id = self.next_request_id.wrapping_add(1).max(1);
            self.next_request_id = id;
            if !self.searches.uses_id(id) && !self.probes.uses_id(id) && !self.clones.iter().any(|c| c.request_id == id)
            {
                return id;
            }
        }
    }

    fn prune_cancelled(&mut self) {
        self.searches.prune_cancelled();
        self.probes.prune_cancelled();
        self.clones.retain(|job| !job.is_dropped());
    }

    #[must_use]
    pub fn has_pending_outbound(&self) -> bool {
        !self.pending_clone_send.is_empty()
            || self.searches.has_pending_outbound()
            || self.probes.has_pending_outbound()
    }

    #[must_use]
    pub fn next_timeout_wait(&self, now: Instant) -> Option<Duration> {
        match (self.searches.next_timeout_wait(now), self.probes.next_timeout_wait(now)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }

    #[must_use]
    pub fn start_search(
        &mut self,
        node_id: &str,
        query: &str,
        now: Instant,
        timeout: Duration,
        wake: Option<RepoCloneWake>,
    ) -> (RepoSearchHandle, Vec<RepoCloneWake>) {
        self.prune_cancelled();
        let mut wakes = self.sweep_timeouts(now);
        self.searches
            .supersede_node(node_id, RepoSearchError::Superseded, &mut wakes);

        if self.searches.open.len() >= MAX_INFLIGHT_REPO_SEARCHES {
            if let Some(w) = wake {
                wakes.push(w);
            }
            return (RepoSearchHandle::ready(Err(RepoSearchError::Unavailable)), wakes);
        }

        let request_id = self.alloc_request_id();
        let (tx, rx) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        self.searches.open.push(PendingOneShot {
            request_id,
            node_id: node_id.to_string(),
            deadline: now + timeout,
            cancelled: Arc::clone(&cancelled),
            wake,
            tx,
        });
        self.searches.pending_send.push_back((
            request_id,
            RepoSearchRequest {
                node_id: node_id.to_string(),
                request_id,
                query: query.to_string(),
            },
        ));
        (RepoSearchHandle::new(request_id, rx, cancelled), wakes)
    }

    #[must_use]
    pub fn start_probe(
        &mut self,
        node_id: &str,
        source: &str,
        destination: Option<&str>,
        now: Instant,
        timeout: Duration,
        wake: Option<RepoCloneWake>,
    ) -> (RepoCloneProbeHandle, Vec<RepoCloneWake>) {
        self.prune_cancelled();
        let mut wakes = self.sweep_timeouts(now);
        self.probes
            .supersede_node(node_id, RepoCloneProbeError::Superseded, &mut wakes);

        if self.probes.open.len() >= MAX_INFLIGHT_REPO_PROBES {
            if let Some(w) = wake {
                wakes.push(w);
            }
            return (
                RepoCloneProbeHandle::ready(Err(RepoCloneProbeError::Unavailable)),
                wakes,
            );
        }

        let request_id = self.alloc_request_id();
        let (tx, rx) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        self.probes.open.push(PendingOneShot {
            request_id,
            node_id: node_id.to_string(),
            deadline: now + timeout,
            cancelled: Arc::clone(&cancelled),
            wake,
            tx,
        });
        self.probes.pending_send.push_back((
            request_id,
            RepoCloneProbeRequest {
                node_id: node_id.to_string(),
                request_id,
                source: source.to_string(),
                destination: destination.unwrap_or_default().to_string(),
            },
        ));
        (RepoCloneProbeHandle::new(request_id, rx, cancelled), wakes)
    }

    #[must_use]
    pub fn start_clone(
        &mut self,
        node_id: &str,
        request: RepoCloneRequest,
        wake: Option<RepoCloneWake>,
    ) -> (RepoCloneJobHandle, Vec<RepoCloneWake>) {
        self.prune_cancelled();
        if !self.clones.is_empty() {
            let wakes = wake.into_iter().collect();
            return (
                RepoCloneJobHandle::ready(
                    node_id,
                    &request.destination,
                    RepoCloneJobEvent::Refused {
                        refusal: RepoCloneRefusalReason::Busy,
                        destination_state: None,
                    },
                ),
                wakes,
            );
        }

        let request_id = self.alloc_request_id();
        let slot = CloneJobSlot::new();
        self.clones.push(ActiveCloneJob {
            request_id,
            node_id: node_id.to_string(),
            slot: Arc::clone(&slot),
            wake,
            detached_on_disconnect: false,
        });
        self.pending_clone_send
            .push_back(EnvelopePayload::RepoCloneStart(RepoCloneStart {
                node_id: node_id.to_string(),
                request_id,
                source: request.source,
                destination: request.destination.clone(),
                workspace_name: request.workspace_name,
                color_idx: request.color_idx,
            }));

        (
            RepoCloneJobHandle::new(request_id, node_id.to_string(), request.destination, slot),
            Vec::new(),
        )
    }

    #[must_use]
    pub fn cancel_clone(&mut self, node_id: &str, request_id: u64) -> Option<RepoCloneWake> {
        self.prune_cancelled();
        let idx = self
            .clones
            .iter()
            .position(|job| job.node_id == node_id && job.request_id == request_id)?;

        let mut unsent_start = false;
        self.pending_clone_send.retain(|payload| {
            let is_this_start = matches!(
                payload,
                EnvelopePayload::RepoCloneStart(start)
                    if start.node_id == node_id && start.request_id == request_id
            );
            if is_this_start {
                unsent_start = true;
                false
            } else {
                true
            }
        });
        if unsent_start {
            let job = self.clones.swap_remove(idx);
            return job.push_event(RepoCloneJobEvent::Cancelled);
        }

        let already_queued = self.pending_clone_send.iter().any(|payload| {
            matches!(
                payload,
                EnvelopePayload::RepoCloneCancel(c) if c.node_id == node_id && c.request_id == request_id
            )
        });
        if !already_queued {
            self.pending_clone_send
                .push_back(EnvelopePayload::RepoCloneCancel(RepoCloneCancel {
                    node_id: node_id.to_string(),
                    request_id,
                }));
        }
        None
    }

    #[must_use]
    pub fn take_outbound(&mut self, now: Instant) -> (Option<EnvelopePayload>, Vec<RepoCloneWake>) {
        self.prune_cancelled();
        let wakes = self.sweep_timeouts(now);
        if let Some(payload) = self.pending_clone_send.pop_front() {
            return (Some(payload), wakes);
        }
        if let Some(payload) = self.searches.take_outbound(EnvelopePayload::RepoSearchRequest) {
            return (Some(payload), wakes);
        }
        if let Some(payload) = self.probes.take_outbound(EnvelopePayload::RepoCloneProbeRequest) {
            return (Some(payload), wakes);
        }
        (None, wakes)
    }

    #[must_use]
    pub fn on_search_reply(&mut self, reply: &RepoSearchReply, now: Instant) -> Option<RepoCloneWake> {
        self.searches.finish_reply(
            &reply.node_id,
            reply.request_id,
            now,
            RepoSearchError::TimedOut,
            "repo search reply",
            || validate_search_reply(reply),
        )
    }

    #[must_use]
    pub fn on_probe_reply(&mut self, reply: &RepoCloneProbeReply, now: Instant) -> Option<RepoCloneWake> {
        self.probes.finish_reply(
            &reply.node_id,
            reply.request_id,
            now,
            RepoCloneProbeError::TimedOut,
            "repo clone probe reply",
            || validate_probe_reply(reply),
        )
    }

    #[must_use]
    pub fn on_clone_event(&mut self, event: &RepoCloneEvent) -> Option<RepoCloneWake> {
        self.prune_cancelled();
        let Some(idx) = self
            .clones
            .iter()
            .position(|c| c.request_id == event.request_id && c.node_id == event.node_id)
        else {
            tracing::warn!(node_id = %event.node_id, request_id = event.request_id, "dropping unmatched repo clone event");
            return None;
        };
        let mapped = validate_clone_event(event);
        if mapped.is_terminal() {
            let job = self.clones.swap_remove(idx);
            job.push_event(mapped)
        } else {
            self.clones[idx].push_event(mapped)
        }
    }

    #[must_use]
    pub fn sweep_timeouts(&mut self, now: Instant) -> Vec<RepoCloneWake> {
        let mut wakes = Vec::new();
        self.searches.sweep_timeouts(now, RepoSearchError::TimedOut, &mut wakes);
        self.probes
            .sweep_timeouts(now, RepoCloneProbeError::TimedOut, &mut wakes);
        wakes
    }

    #[must_use]
    pub fn on_disconnected(&mut self) -> Vec<RepoCloneWake> {
        self.prune_cancelled();
        let mut wakes = Vec::new();
        self.searches.fail_all(RepoSearchError::HomeOffline, &mut wakes);
        self.probes.fail_all(RepoCloneProbeError::HomeOffline, &mut wakes);

        let mut unsent_starts = Vec::new();
        let mut unsent_cancels = Vec::new();
        for payload in self.pending_clone_send.drain(..) {
            match payload {
                EnvelopePayload::RepoCloneStart(start) => unsent_starts.push((start.node_id, start.request_id)),
                EnvelopePayload::RepoCloneCancel(cancel) => unsent_cancels.push(cancel),
                _ => {}
            }
        }
        for (node_id, req_id) in unsent_starts {
            if let Some(idx) = self
                .clones
                .iter()
                .position(|c| c.node_id == node_id && c.request_id == req_id)
            {
                let job = self.clones.swap_remove(idx);
                if let Some(w) = job.push_event(RepoCloneJobEvent::Refused {
                    refusal: RepoCloneRefusalReason::HomeOffline,
                    destination_state: None,
                }) {
                    wakes.push(w);
                }
            }
        }
        // The clone still runs on the home, so a cancel that did not go out is sent after the reconnect.
        for cancel in unsent_cancels {
            if self
                .clones
                .iter()
                .any(|c| c.node_id == cancel.node_id && c.request_id == cancel.request_id)
            {
                self.pending_clone_send
                    .push_back(EnvelopePayload::RepoCloneCancel(cancel));
            }
        }
        for job in &mut self.clones {
            if !job.detached_on_disconnect {
                job.detached_on_disconnect = true;
                if let Some(w) = job.push_event(RepoCloneJobEvent::ConnectionLost) {
                    wakes.push(w);
                }
            }
        }
        wakes
    }

    #[must_use]
    pub fn on_connected(&mut self) -> Vec<RepoCloneWake> {
        let mut wakes = self.on_disconnected();
        for job in &self.clones {
            if job.detached_on_disconnect
                && let Some(w) = job.mark_needs_probe()
            {
                wakes.push(w);
            }
        }
        wakes
    }
}

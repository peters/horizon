use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{AssetRef, ConversationDocument, StatusLine};
use horizon_sync_protocol::{
    ConversationFallbackReason, ConversationResync, ConversationUnsubscribe, EnvelopePayload,
    MAX_CONVERSATION_FULL_BYTES, MAX_CONVERSATION_FULL_CHUNKS, MAX_CONVERSATION_UPDATES_PER_SEC,
    join_conversation_deltas,
};

use super::{NODE_ID, doc_with, payload_panel_and_sub, text_block};
use crate::sync::conversation::publisher::{
    CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher, MAX_CONVERSATION_REVISION_HISTORY,
    MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL, MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER, SyntheticPanelState,
};
use crate::sync::conversation::receiver::{DeltaApplyOutcome, RemoteConversationState};

/// Deterministic xorshift64* PRNG for reproducible property testing.
pub(super) struct Rng(pub(super) u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub(super) fn gen_range(&mut self, upper: usize) -> usize {
        usize::try_from(self.next_u64() % (upper as u64)).unwrap_or(0)
    }
}

/// Simulated per-receiver bounded hub queue mirroring `horizon-hub::conversation::outbound`:
/// - fallbacks replace prior panel state and are never dropped;
/// - a full queue joins the new delta with the last waiting one;
/// - a delta that cannot join drops only that panel's data and schedules one
///   `ConversationResync(last_revision = 0)`;
/// - revoked receivers receive zero frames.
struct SimReceiver {
    subscriber_id: u64,
    connected: bool,
    revoked: bool,
    slow: bool,
    subscribed: HashSet<String>,
    states: HashMap<String, RemoteConversationState>,
    hub_queues: HashMap<String, VecDeque<EnvelopePayload>>,
    hub_needs_resync: HashSet<String>,
    hub_resync_sent: HashSet<String>,
    /// Hub's stored `(stream_epoch, last_revision)` per panel for replay on home reconnect.
    hub_last_delivered: HashMap<String, (u64, u64)>,
    delivered_after_revoke: usize,
    cross_epoch_deltas_applied: usize,
    joined_deltas: usize,
    dropped_queues: usize,
}

impl SimReceiver {
    fn new(subscriber_id: u64, slow: bool) -> Self {
        Self {
            subscriber_id,
            connected: true,
            revoked: false,
            slow,
            subscribed: HashSet::new(),
            states: HashMap::new(),
            hub_queues: HashMap::new(),
            hub_needs_resync: HashSet::new(),
            hub_resync_sent: HashSet::new(),
            hub_last_delivered: HashMap::new(),
            delivered_after_revoke: 0,
            cross_epoch_deltas_applied: 0,
            joined_deltas: 0,
            dropped_queues: 0,
        }
    }

    fn enqueue_from_home(&mut self, payload: EnvelopePayload, resyncs_to_home: &mut Vec<ConversationResync>) {
        if self.revoked {
            self.delivered_after_revoke += 1;
            return;
        }
        if !self.connected {
            return;
        }
        let pid = match &payload {
            EnvelopePayload::ConversationFull(m) => m.panel_id.clone(),
            EnvelopePayload::ConversationDelta(m) => m.panel_id.clone(),
            EnvelopePayload::ConversationFallback(m) => m.panel_id.clone(),
            _ => return,
        };
        if !self.subscribed.contains(&pid) {
            return;
        }
        if matches!(payload, EnvelopePayload::ConversationFallback(_)) {
            self.hub_needs_resync.remove(&pid);
            self.hub_resync_sent.remove(&pid);
            self.hub_last_delivered.insert(pid.clone(), (0, 0));
            let q = self.hub_queues.entry(pid).or_default();
            q.clear();
            q.push_back(payload);
            return;
        }
        if let EnvelopePayload::ConversationFull(ref f) = payload
            && f.chunk_index == 0
        {
            self.hub_needs_resync.remove(&pid);
            self.hub_resync_sent.remove(&pid);
            let q = self.hub_queues.entry(pid).or_default();
            q.clear();
            q.push_back(payload);
            return;
        }
        if self.hub_needs_resync.contains(&pid) {
            return;
        }
        let cap = if self.slow { 1 } else { 8 };
        let q = self.hub_queues.entry(pid.clone()).or_default();
        if q.len() >= cap {
            if let EnvelopePayload::ConversationDelta(newer) = payload
                && let Some(EnvelopePayload::ConversationDelta(older)) = q.pop_back()
                && let Some(joined) = join_conversation_deltas(older, newer)
            {
                self.joined_deltas += 1;
                q.push_back(EnvelopePayload::ConversationDelta(joined));
                return;
            }
            self.dropped_queues += 1;
            q.clear();
            self.hub_needs_resync.insert(pid.clone());
            self.hub_last_delivered.insert(pid.clone(), (0, 0));
            if self.hub_resync_sent.insert(pid.clone()) {
                resyncs_to_home.push(ConversationResync {
                    node_id: NODE_ID.into(),
                    panel_id: pid,
                    last_revision: 0,
                    subscriber_id: self.subscriber_id,
                    stream_epoch: 0,
                });
            }
            return;
        }
        q.push_back(payload);
    }

    fn drain_one_step(&mut self, max_frames: usize, resyncs_to_home: &mut Vec<ConversationResync>) {
        if self.revoked || !self.connected {
            return;
        }
        let keys: Vec<String> = self.hub_queues.keys().cloned().collect();
        let mut drained = 0usize;
        for pid in keys {
            while drained < max_frames {
                let Some(frame) = self.hub_queues.get_mut(&pid).and_then(VecDeque::pop_front) else {
                    break;
                };
                drained += 1;
                let entry = self.states.entry(pid.clone()).or_default();
                match frame {
                    EnvelopePayload::ConversationFull(msg) => {
                        if msg.chunk_index + 1 == msg.chunk_count {
                            self.hub_last_delivered
                                .insert(pid.clone(), (msg.stream_epoch, msg.revision));
                        }
                        if entry.apply_full(msg).is_err() {
                            resyncs_to_home.push(ConversationResync {
                                node_id: NODE_ID.into(),
                                panel_id: pid.clone(),
                                last_revision: 0,
                                subscriber_id: self.subscriber_id,
                                stream_epoch: 0,
                            });
                        }
                    }
                    EnvelopePayload::ConversationDelta(msg) => {
                        self.hub_last_delivered
                            .insert(pid.clone(), (msg.stream_epoch, msg.revision));
                        let prev_epoch = entry.stream_epoch();
                        let delta_epoch = msg.stream_epoch;
                        match entry.apply_delta(msg) {
                            Ok(DeltaApplyOutcome::Applied) => {
                                if prev_epoch != delta_epoch {
                                    self.cross_epoch_deltas_applied += 1;
                                }
                            }
                            Ok(DeltaApplyOutcome::NeedsResync {
                                stream_epoch,
                                last_revision,
                            }) => {
                                resyncs_to_home.push(ConversationResync {
                                    node_id: NODE_ID.into(),
                                    panel_id: pid.clone(),
                                    last_revision,
                                    subscriber_id: self.subscriber_id,
                                    stream_epoch,
                                });
                            }
                            Err(_) => {
                                resyncs_to_home.push(ConversationResync {
                                    node_id: NODE_ID.into(),
                                    panel_id: pid.clone(),
                                    last_revision: 0,
                                    subscriber_id: self.subscriber_id,
                                    stream_epoch: 0,
                                });
                            }
                            Ok(DeltaApplyOutcome::Duplicate) => {}
                        }
                    }
                    EnvelopePayload::ConversationFallback(fb) => {
                        let reason = ConversationFallbackReason::try_from(fb.reason)
                            .unwrap_or(ConversationFallbackReason::Unavailable);
                        entry.apply_fallback(reason);
                    }
                    _ => {}
                }
            }
        }
    }
}

fn route_outputs(
    outputs: Vec<EnvelopePayload>,
    now: Instant,
    receivers: &mut [SimReceiver; 2],
    resyncs: &mut Vec<ConversationResync>,
    send_times: &mut HashMap<(String, u64), VecDeque<Instant>>,
) {
    let window = Duration::from_secs(1);
    for payload in outputs {
        let Some((pid, sid)) = payload_panel_and_sub(&payload) else {
            continue;
        };
        let is_rate_limited_msg = match &payload {
            EnvelopePayload::ConversationFull(f) => f.chunk_index == 0,
            EnvelopePayload::ConversationDelta(_) => true,
            EnvelopePayload::ConversationFallback(fb) => fb.reason != ConversationFallbackReason::PanelClosed as i32,
            _ => false,
        };
        if is_rate_limited_msg {
            let log = send_times.entry((pid.to_owned(), sid)).or_default();
            while log.front().is_some_and(|&t| now.saturating_duration_since(t) >= window) {
                log.pop_front();
            }
            log.push_back(now);
            assert!(
                log.len() <= MAX_CONVERSATION_UPDATES_PER_SEC as usize,
                "panel {pid} sub {sid} exceeded MAX_CONVERSATION_UPDATES_PER_SEC: {} sends in 1s",
                log.len()
            );
        }
        if let Some(rx) = receivers.iter_mut().find(|r| r.connected && r.subscriber_id == sid) {
            rx.enqueue_from_home(payload, resyncs);
        }
    }
}

struct PropertyHarness {
    seed: u64,
    rng: Rng,
    pub_state: ConversationPublisher,
    now: Instant,
    revs: [u64; 4],
    live: HashMap<String, SyntheticPanelState>,
    receivers: [SimReceiver; 2],
    next_conn_id: u64,
    pending_resyncs: Vec<ConversationResync>,
    send_times: HashMap<(String, u64), VecDeque<Instant>>,
}

const PROPERTY_PANELS: [&str; 4] = ["p0", "p1", "p2", "p3"];

impl PropertyHarness {
    fn new(seed: u64) -> Self {
        let mut live = HashMap::new();
        for &name in &PROPERTY_PANELS {
            live.insert(
                name.into(),
                SyntheticPanelState::Doc(doc_with(1, vec![text_block(1, &format!("{name}-init"))], None)),
            );
        }
        Self {
            seed,
            rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
            pub_state: ConversationPublisher::default(),
            now: Instant::now(),
            revs: [1; 4],
            live,
            receivers: [SimReceiver::new(100, false), SimReceiver::new(200, true)],
            next_conn_id: 300,
            pending_resyncs: Vec::new(),
            send_times: HashMap::new(),
        }
    }

    fn step_random(&mut self, step: usize) {
        let action = self.rng.gen_range(16);
        let p_idx = self.rng.gen_range(PROPERTY_PANELS.len());
        let pid = PROPERTY_PANELS[p_idx];
        let r_idx = self.rng.gen_range(2);

        match action {
            0..=3 => self.emit_terminal_output(p_idx, pid),
            4 => self.subscribe_receiver(r_idx, p_idx, pid),
            5 => self.unsubscribe_receiver(r_idx, pid),
            6 => self.toggle_disconnect_reconnect(r_idx),
            7 => self.inject_hub_resync(r_idx, pid),
            8 => {
                if p_idx > 0 {
                    if self.live.contains_key(pid) {
                        self.live.remove(pid);
                    } else {
                        // Reopen a new panel with the same ID starting at revision 1;
                        // connected subscribers see the panel reappear and re-subscribe with their last (epoch, rev).
                        self.revs[p_idx] = 1;
                        self.live.insert(
                            pid.into(),
                            SyntheticPanelState::Doc(doc_with(
                                1,
                                vec![text_block(1, &format!("{pid}-reopened-{step}"))],
                                None,
                            )),
                        );
                        let resub: Vec<(u64, u64, u64)> = self
                            .receivers
                            .iter()
                            .filter(|rx| !rx.revoked && rx.connected && rx.subscribed.contains(pid))
                            .map(|rx| {
                                let (ep, rev) = rx
                                    .states
                                    .get(pid)
                                    .map_or((0, 0), |s| (s.stream_epoch(), s.last_revision()));
                                (rx.subscriber_id, ep, rev)
                            })
                            .collect();
                        for (sid, ep, rev) in resub {
                            let imm = self.pub_state.subscribe_synthetic(NODE_ID, pid, sid, ep, rev, true);
                            route_outputs(
                                imm,
                                self.now,
                                &mut self.receivers,
                                &mut self.pending_resyncs,
                                &mut self.send_times,
                            );
                        }
                    }
                }
            }
            9 => self.maybe_revoke_second_receiver(step),
            10 => self.simulate_home_restart(step),
            11 => self.simulate_hub_restart(step),
            12 => self.simulate_source_reset(p_idx, pid, step),
            _ => {
                self.now += if self.rng.gen_range(2) == 0 {
                    Duration::from_millis(30)
                } else {
                    Duration::from_millis(110)
                };
            }
        }

        self.publish_step();
        self.receivers[0].drain_one_step(8, &mut self.pending_resyncs);
        self.receivers[1].drain_one_step(1, &mut self.pending_resyncs);
        self.assert_bounds();
    }

    fn publish_step(&mut self) {
        for resync in self.pending_resyncs.drain(..) {
            self.pub_state.handle_resync(NODE_ID, &resync);
        }
        let (out, _) = self.pub_state.step_synthetic(NODE_ID, &self.live, self.now);
        route_outputs(
            out,
            self.now,
            &mut self.receivers,
            &mut self.pending_resyncs,
            &mut self.send_times,
        );
    }

    /// One panel writes all the time, and the slow receiver takes frames only in the middle. First
    /// a delta comes while a document waits, and later more deltas come than can wait.
    fn stop_the_slow_receiver_while_a_panel_writes(&mut self) {
        self.subscribe_receiver(1, 0, PROPERTY_PANELS[0]);
        for update in 0..12 {
            self.now += Duration::from_millis(110);
            if (4..6).contains(&update) {
                self.receivers[1].drain_one_step(8, &mut self.pending_resyncs);
            }
            self.emit_terminal_output(0, PROPERTY_PANELS[0]);
            self.publish_step();
        }
        self.assert_bounds();
    }

    fn simulate_home_restart(&mut self, step: usize) {
        // Home restarts: publisher resets, document revisions restart at 1, send rate-limit clock resets
        // with the new process, and hub replays stored (stream_epoch, last_revision) for connected aways.
        self.pub_state.reset();
        self.send_times.clear();
        self.pending_resyncs.clear();
        for (idx, &name) in PROPERTY_PANELS.iter().enumerate() {
            if self.live.contains_key(name) {
                self.revs[idx] = 1;
                self.live.insert(
                    name.into(),
                    SyntheticPanelState::Doc(doc_with(
                        1,
                        vec![text_block(1, &format!("{name}-home-restart-{step}"))],
                        None,
                    )),
                );
            }
        }
        let mut replay = Vec::new();
        for rx in &mut self.receivers {
            if rx.revoked || !rx.connected {
                continue;
            }
            rx.hub_needs_resync.clear();
            rx.hub_resync_sent.clear();
            for spid in &rx.subscribed {
                let (ep, rev) = rx.hub_last_delivered.get(spid).copied().unwrap_or((0, 0));
                replay.push((spid.clone(), rx.subscriber_id, ep, rev));
            }
        }
        for (spid, sid, ep, rev) in replay {
            let imm = self
                .pub_state
                .subscribe_synthetic(NODE_ID, &spid, sid, ep, rev, self.live.contains_key(&spid));
            route_outputs(
                imm,
                self.now,
                &mut self.receivers,
                &mut self.pending_resyncs,
                &mut self.send_times,
            );
        }
    }

    fn simulate_hub_restart(&mut self, step: usize) {
        // Hub restarts: both home and away lose their links; conn IDs restart at 1; home resets
        // and away reconnects with its held (stream_epoch, last_revision).
        self.pub_state.reset();
        self.send_times.clear();
        self.pending_resyncs.clear();
        self.next_conn_id = 1;
        for (idx, &name) in PROPERTY_PANELS.iter().enumerate() {
            if self.live.contains_key(name) {
                self.revs[idx] = 1;
                self.live.insert(
                    name.into(),
                    SyntheticPanelState::Doc(doc_with(
                        1,
                        vec![text_block(1, &format!("{name}-hub-restart-{step}"))],
                        None,
                    )),
                );
            }
        }
        let mut replay = Vec::new();
        for rx in &mut self.receivers {
            if rx.revoked {
                continue;
            }
            rx.hub_queues.clear();
            rx.hub_needs_resync.clear();
            rx.hub_resync_sent.clear();
            rx.hub_last_delivered.clear();
            if rx.connected {
                let sid = self.next_conn_id;
                self.next_conn_id += 1;
                rx.subscriber_id = sid;
                for spid in &rx.subscribed {
                    let (ep, rev) = rx
                        .states
                        .get(spid)
                        .map_or((0, 0), |s| (s.stream_epoch(), s.last_revision()));
                    replay.push((spid.clone(), sid, ep, rev));
                }
            } else {
                rx.subscriber_id = 0;
            }
        }
        for (spid, sid, ep, rev) in replay {
            let imm = self
                .pub_state
                .subscribe_synthetic(NODE_ID, &spid, sid, ep, rev, self.live.contains_key(&spid));
            route_outputs(
                imm,
                self.now,
                &mut self.receivers,
                &mut self.pending_resyncs,
                &mut self.send_times,
            );
        }
    }

    fn simulate_source_reset(&mut self, p_idx: usize, pid: &str, step: usize) {
        if !self.live.contains_key(pid) {
            return;
        }
        self.revs[p_idx] = 1;
        self.pub_state.reset_panel_chain_synthetic(pid);
        self.live.insert(
            pid.into(),
            SyntheticPanelState::Doc(doc_with(
                1,
                vec![text_block(1, &format!("{pid}-source-reset-{step}"))],
                None,
            )),
        );
    }

    fn emit_terminal_output(&mut self, p_idx: usize, pid: &str) {
        if !self.live.contains_key(pid) {
            return;
        }
        self.revs[p_idx] += 1;
        let rev = self.revs[p_idx];
        let next_state = match self.rng.gen_range(12) {
            0 => SyntheticPanelState::AlternateScreen,
            1 => SyntheticPanelState::AgentExited,
            2 => SyntheticPanelState::Doc(Arc::new(ConversationDocument {
                has_conversation_form: false,
                blocks: Vec::new(),
                revision: rev,
                ..ConversationDocument::default()
            })),
            3 => {
                // `agent_sent_files`-only update when current state is already a Document:
                // blocks stay unchanged while `agent_sent_files` adds, changes, or clears entries.
                let prev_blocks = match self.live.get(pid) {
                    Some(SyntheticPanelState::Doc(d)) if d.has_conversation_form => d.blocks.clone(),
                    _ => vec![text_block(1, &format!("{pid}-head-0"))],
                };
                let agent_sent_files = match rev % 3 {
                    0 => Vec::new(),
                    1 => vec![AssetRef::new(format!("/home/demo/{pid}/shot-{rev}.png"))],
                    _ => vec![
                        AssetRef::new(format!("/home/demo/{pid}/shot-{rev}.png")),
                        AssetRef::new(format!("~/work/out/{pid}-summary.webp")),
                    ],
                };
                SyntheticPanelState::Doc(Arc::new(ConversationDocument {
                    has_conversation_form: true,
                    blocks: prev_blocks,
                    status: rev.is_multiple_of(2).then(|| StatusLine { text: "Working".into() }),
                    revision: rev,
                    agent_sent_files,
                    ..ConversationDocument::default()
                }))
            }
            _ => {
                let blocks = vec![
                    text_block(1, &format!("{pid}-head-{}", rev % 3)),
                    text_block(2 + (rev % 4), &format!("{pid}-rev-{rev}")),
                ];
                let agent_sent_files = match rev % 4 {
                    0 => Vec::new(),
                    1 => vec![AssetRef::new(format!("/home/demo/{pid}/img-{rev}.png"))],
                    2 => vec![AssetRef::new(format!("/home/demo/{pid}/img-stable.png"))],
                    _ => vec![
                        AssetRef::new(format!("/home/demo/{pid}/img-stable.png")),
                        AssetRef::new(format!("/home/demo/{pid}/img-{rev}.webp")),
                    ],
                };
                SyntheticPanelState::Doc(Arc::new(ConversationDocument {
                    has_conversation_form: true,
                    blocks,
                    status: rev.is_multiple_of(2).then(|| StatusLine { text: "Working".into() }),
                    revision: rev,
                    agent_sent_files,
                    ..ConversationDocument::default()
                }))
            }
        };
        self.live.insert(pid.into(), next_state);
    }

    fn subscribe_receiver(&mut self, r_idx: usize, p_idx: usize, pid: &str) {
        let (sid, epoch, base) = {
            let rx = &mut self.receivers[r_idx];
            if rx.revoked || !rx.connected {
                return;
            }
            let (epoch, base) = match self.rng.gen_range(3) {
                0 => (0, 0),
                1 => rx
                    .states
                    .get(pid)
                    .map_or((0, 0), |s| (s.stream_epoch(), s.last_revision())),
                _ => (999_999, self.revs[p_idx].saturating_add(99)),
            };
            rx.subscribed.insert(pid.into());
            (rx.subscriber_id, epoch, base)
        };
        let imm = self
            .pub_state
            .subscribe_synthetic(NODE_ID, pid, sid, epoch, base, self.live.contains_key(pid));
        route_outputs(
            imm,
            self.now,
            &mut self.receivers,
            &mut self.pending_resyncs,
            &mut self.send_times,
        );
    }

    fn unsubscribe_receiver(&mut self, r_idx: usize, pid: &str) {
        let rx = &mut self.receivers[r_idx];
        if rx.subscribed.remove(pid) {
            rx.states.remove(pid);
            rx.hub_queues.remove(pid);
            rx.hub_needs_resync.remove(pid);
            rx.hub_resync_sent.remove(pid);
            rx.hub_last_delivered.remove(pid);
            self.pub_state.handle_unsubscribe(
                NODE_ID,
                &ConversationUnsubscribe {
                    node_id: NODE_ID.into(),
                    panel_id: pid.into(),
                    subscriber_id: rx.subscriber_id,
                },
            );
        }
    }

    fn toggle_disconnect_reconnect(&mut self, r_idx: usize) {
        if self.receivers[r_idx].revoked {
            return;
        }
        if self.receivers[r_idx].connected {
            let old_sid = self.receivers[r_idx].subscriber_id;
            let subs: Vec<String> = self.receivers[r_idx].subscribed.iter().cloned().collect();
            self.receivers[r_idx].connected = false;
            self.receivers[r_idx].hub_queues.clear();
            self.receivers[r_idx].hub_needs_resync.clear();
            self.receivers[r_idx].hub_resync_sent.clear();
            self.receivers[r_idx].hub_last_delivered.clear();
            for spid in subs {
                self.pub_state.handle_unsubscribe(
                    NODE_ID,
                    &ConversationUnsubscribe {
                        node_id: NODE_ID.into(),
                        panel_id: spid,
                        subscriber_id: old_sid,
                    },
                );
            }
            return;
        }
        self.next_conn_id += 1;
        let sid = self.next_conn_id;
        let subs: Vec<(String, u64, u64)> = {
            let rx = &mut self.receivers[r_idx];
            rx.connected = true;
            rx.subscriber_id = sid;
            rx.subscribed
                .iter()
                .map(|spid| {
                    let (ep, base) = if self.rng.gen_range(2) == 0 {
                        rx.states
                            .get(spid)
                            .map_or((0, 0), |s| (s.stream_epoch(), s.last_revision()))
                    } else {
                        (rx.states.get(spid).map_or(0, RemoteConversationState::stream_epoch), 1)
                    };
                    (spid.clone(), ep, base)
                })
                .collect()
        };
        for (spid, ep, base) in subs {
            let imm = self
                .pub_state
                .subscribe_synthetic(NODE_ID, &spid, sid, ep, base, self.live.contains_key(&spid));
            route_outputs(
                imm,
                self.now,
                &mut self.receivers,
                &mut self.pending_resyncs,
                &mut self.send_times,
            );
        }
    }

    fn inject_hub_resync(&mut self, r_idx: usize, pid: &str) {
        let rx = &self.receivers[r_idx];
        if !rx.revoked && rx.connected && rx.subscribed.contains(pid) {
            self.pub_state.handle_resync(
                NODE_ID,
                &ConversationResync {
                    node_id: NODE_ID.into(),
                    panel_id: pid.into(),
                    last_revision: 0,
                    subscriber_id: rx.subscriber_id,
                    stream_epoch: 0,
                },
            );
        }
    }

    fn maybe_revoke_second_receiver(&mut self, step: usize) {
        if !self.seed.is_multiple_of(2) || self.receivers[1].revoked || step <= 90 {
            return;
        }
        let old_sid = self.receivers[1].subscriber_id;
        let subs: Vec<String> = self.receivers[1].subscribed.drain().collect();
        self.receivers[1].revoked = true;
        self.receivers[1].connected = false;
        self.receivers[1].hub_queues.clear();
        for spid in subs {
            self.pub_state.handle_unsubscribe(
                NODE_ID,
                &ConversationUnsubscribe {
                    node_id: NODE_ID.into(),
                    panel_id: spid,
                    subscriber_id: old_sid,
                },
            );
        }
    }

    fn assert_bounds(&self) {
        for &name in &PROPERTY_PANELS {
            assert!(self.pub_state.panel_history_len(name) <= MAX_CONVERSATION_REVISION_HISTORY);
            assert!(self.pub_state.panel_subscriber_count(name) <= MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL);
        }
        for rx in &self.receivers {
            assert_eq!(
                rx.delivered_after_revoke, 0,
                "seed {}: frame delivered after revoke",
                self.seed
            );
            assert_eq!(
                rx.cross_epoch_deltas_applied, 0,
                "seed {}: delta applied across epochs",
                self.seed
            );
            assert!(
                self.pub_state.subscriber_subscription_count(rx.subscriber_id)
                    <= MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER
            );
            for st in rx.states.values() {
                assert!(st.buffered_chunks() <= MAX_CONVERSATION_FULL_CHUNKS);
                assert!(st.buffered_bytes() <= MAX_CONVERSATION_FULL_BYTES);
            }
        }
    }

    fn quiesce_and_assert_convergence(&mut self) {
        for rx in &mut self.receivers {
            if !rx.revoked && !rx.connected {
                rx.connected = true;
                self.next_conn_id += 1;
                rx.subscriber_id = self.next_conn_id;
                let sid = rx.subscriber_id;
                let subs: Vec<(String, u64, u64)> = rx
                    .subscribed
                    .iter()
                    .map(|spid| {
                        let (ep, rev) = rx
                            .states
                            .get(spid)
                            .map_or((0, 0), |s| (s.stream_epoch(), s.last_revision()));
                        (spid.clone(), ep, rev)
                    })
                    .collect();
                for (spid, ep, base) in subs {
                    let imm = self.pub_state.subscribe_synthetic(
                        NODE_ID,
                        &spid,
                        sid,
                        ep,
                        base,
                        self.live.contains_key(&spid),
                    );
                    for payload in imm {
                        rx.enqueue_from_home(payload, &mut self.pending_resyncs);
                    }
                }
            }
        }

        for _ in 0..10 {
            self.now += CONVERSATION_MIN_UPDATE_INTERVAL;
            self.publish_step();
            self.receivers[0].drain_one_step(64, &mut self.pending_resyncs);
            self.receivers[1].drain_one_step(64, &mut self.pending_resyncs);
        }

        for rx in &self.receivers {
            assert_eq!(rx.delivered_after_revoke, 0, "seed {}: post-revoke delivery", self.seed);
            assert_eq!(
                rx.cross_epoch_deltas_applied, 0,
                "seed {}: delta applied across epochs",
                self.seed
            );
            if rx.revoked {
                continue;
            }
            for spid in &rx.subscribed {
                let st = rx
                    .states
                    .get(spid)
                    .unwrap_or_else(|| panic!("seed {}: missing state for {spid}", self.seed));
                match self.live.get(spid) {
                    None => assert_eq!(st.fallback_reason(), Some(ConversationFallbackReason::PanelClosed)),
                    Some(SyntheticPanelState::AlternateScreen) => {
                        assert_eq!(st.fallback_reason(), Some(ConversationFallbackReason::AlternateScreen));
                    }
                    Some(SyntheticPanelState::AgentExited) => {
                        assert_eq!(st.fallback_reason(), Some(ConversationFallbackReason::AgentExited));
                    }
                    Some(SyntheticPanelState::Doc(home_doc)) if !home_doc.has_conversation_form => {
                        assert_eq!(
                            st.fallback_reason(),
                            Some(ConversationFallbackReason::NoConversationForm)
                        );
                    }
                    Some(SyntheticPanelState::Doc(home_doc)) => {
                        assert!(
                            !st.needs_resync(),
                            "seed {} panel {spid}: still needs_resync",
                            self.seed
                        );
                        // The home gives the same document a new revision to answer a client that has it.
                        let mut published = ConversationDocument::clone(home_doc);
                        published.revision = self.pub_state.panel_published_revision(spid).unwrap_or(0);
                        assert_eq!(
                            st.document().as_deref(),
                            Some(&published),
                            "seed {} panel {spid}: receiver document must equal home document",
                            self.seed
                        );
                        assert_eq!(
                            Some(st.stream_epoch()),
                            self.pub_state.panel_stream_epoch(spid),
                            "seed {} panel {spid}: receiver epoch must match home epoch",
                            self.seed
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn property_random_interleavings_home_hub_two_receivers() {
    let (mut joined_deltas, mut dropped_queues) = (0, 0);
    for seed in 1..=32u64 {
        let mut harness = PropertyHarness::new(seed);
        harness.stop_the_slow_receiver_while_a_panel_writes();
        for step in 0..180 {
            harness.step_random(step);
        }
        harness.quiesce_and_assert_convergence();
        joined_deltas += harness.receivers[1].joined_deltas;
        dropped_queues += harness.receivers[1].dropped_queues;
    }
    assert!(
        joined_deltas > 0 && dropped_queues > 0,
        "the slow receiver must reach both: {joined_deltas} joined deltas, {dropped_queues} dropped queues"
    );
}

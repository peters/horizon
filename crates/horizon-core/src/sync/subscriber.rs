mod connection;
mod panel_files;

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    Attention, BROWSER_ACTION_MAX_TTL_MS, BoardSummary, BrowserFrame, BrowserFrameAck, BrowserWatch,
    BrowserWatchTarget, CAPABILITY_DEVICE_FRAMES_V1, CAPABILITY_NODE_PUBLISH_GRANT_V1, ClientInput, ClientInputPayload,
    DEFAULT_DEVICE_ACTION_TTL_MS, DEFAULT_INPUT_TTL_MS, DeviceAction, DeviceFrame, DeviceRole, DeviceWatch,
    DeviceWatchTarget, EnvelopePayload, InputOutcome, MAX_BROWSER_FPS, MAX_BROWSER_QUALITY,
    MAX_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_WATCH_TARGETS, MAX_PENDING_INPUTS_PER_DEVICE,
    MAX_SCROLLBACK_PAGE_LIMIT, MAX_SUBSCRIBED_PANELS, MIN_BROWSER_FPS, MIN_BROWSER_QUALITY,
    MIN_BROWSER_VIEWPORT_HEIGHT, MIN_BROWSER_VIEWPORT_WIDTH, PanelMirrorState, PanelRef, PanelSyncRequest, Pong,
    ProtocolValidationError, RetentionPolicy, ScrollbackPageRequest, SetSubscription, decode_and_sanitize_envelope,
    is_input_expired, validate_sync_id,
};
use tungstenite::{Error as WsErr, Message, WebSocket};
use zeroize::Zeroizing;

use super::browser::{SyncBrowserMirrorHandle, WeakBrowserMirrorHandle, decode_browser_frame_rgb};
use super::cache::{DismissedOp, MAX_DISMISSED_PANELS, prepare_input};
use super::device::{
    clamp_device_watch_targets, collect_device_meta_updates, deliver_decoded_device_frame, live_device_handles,
};
use super::{
    PubResult, SyncConnectionFailure, SyncError, SyncInputRecord, SyncMirrorHandle, SyncPromptAction,
    SyncSubscriberAuth, SyncSubscriberCache, SyncSubscriberConfig, classify_protocol_error,
    classify_subscriber_failure, connect_sub_ws, next_backoff_delay, send_payload,
};
use crate::current_unix_millis;
use crate::device::{SyncDeviceMirrorHandle, WeakDeviceMirrorHandle};
use crate::terminal::WeakMirrorHandle;

type Ws = WebSocket<TcpStream>;
type PanelKey = (String, String);
type SubPolicy = (String, DeviceRole, RetentionPolicy);
type SubRun<'a> = (
    &'a mut Ws,
    &'a mut SyncSubscriberCache,
    &'a SharedSub,
    connection::Session,
);
const MAX_PAGE_QUEUE: usize = 64;

fn now_ms() -> u64 {
    u64::try_from(current_unix_millis()).unwrap_or(0)
}

#[derive(Default)]
struct SubscriberMem {
    hub_pings: super::latency::HubPings,
    input_latency: super::latency::InputLatencyTracker,
    core: (bool, Option<String>, Option<Zeroizing<String>>, Option<BoardSummary>),
    granted_role: Option<DeviceRole>,
    last_error: Option<String>,
    last_failure: Option<SyncConnectionFailure>,
    retry_requested: bool,
    node_publish_grant: Option<bool>,
    panel_files: panel_files::PanelFileTransfers,
    hub_device_frames: bool,
    mirrors: HashMap<PanelKey, PanelMirrorState>,
    attached: HashMap<PanelKey, Vec<WeakMirrorHandle>>,
    browser_mirrors: HashMap<PanelKey, Vec<WeakBrowserMirrorHandle>>,
    device_mirrors: HashMap<PanelKey, Vec<WeakDeviceMirrorHandle>>,
    visible_panels: Vec<PanelRef>,
    browser_watches: Vec<BrowserWatchTarget>,
    device_watches: Vec<DeviceWatchTarget>,
    device_watches_dirty: bool,
    dirty: (bool, bool, bool),
    pages: (u64, VecDeque<ScrollbackPageRequest>),
    outbox: (u64, VecDeque<ClientInput>, Vec<SyncInputRecord>, Option<String>),
    dismissed: HashSet<PanelKey>,
    dismissed_ops: VecDeque<DismissedOp>,
}

struct SharedSub(SubPolicy, Mutex<SubscriberMem>, AtomicBool, Condvar);

impl SharedSub {
    fn lock(&self) -> MutexGuard<'_, SubscriberMem> {
        self.1.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn wake(&self, guard: MutexGuard<'_, SubscriberMem>) {
        drop(guard);
        self.3.notify_all();
    }
    fn signal_stop(&self) {
        self.2.store(true, Ordering::Release);
        self.3.notify_all();
    }
}

/// Off-UI-thread Sync v2 subscriber, SQLite cache worker, and mirror coordinator.
pub struct SyncSubscriber(Arc<SharedSub>, Option<JoinHandle<()>>);

impl SyncSubscriber {
    /// # Errors
    /// Returns [`SyncError`] if configuration validation, SQLite hydration, or thread spawn fails.
    pub fn start(config: SyncSubscriberConfig) -> PubResult<Self> {
        config.validate()?;
        let mut cache = SyncSubscriberCache::open(&config.cache_path, &config.device_id, config.retention)?;
        cache.persist_inputs(&[], now_ms())?;
        let mut m = SubscriberMem::default();
        (m.dirty.1, (m.core.1, m.core.3, m.mirrors, (m.outbox.0, m.outbox.2))) = (true, cache.load_snapshot()?);
        m.dismissed = cache.load_dismissed_panels()?;
        let pol = (config.device_id.clone(), config.role, config.retention);
        let shared = Arc::new(SharedSub(pol, Mutex::new(m), AtomicBool::new(false), Condvar::new()));
        let bg = Arc::clone(&shared);
        let b = std::thread::Builder::new().name("horizon-sync-sub".into());
        let spawn = move || run_subscriber_worker(config, cache, &bg);
        Ok(Self(shared, Some(b.spawn(spawn)?)))
    }

    #[must_use]
    pub fn role(&self) -> DeviceRole {
        self.0.lock().granted_role.unwrap_or(self.0.0.1)
    }

    #[must_use]
    pub fn granted_role(&self) -> Option<DeviceRole> {
        self.0.lock().granted_role
    }

    #[must_use]
    pub fn is_online(&self) -> bool {
        self.0.lock().core.0
    }

    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.0.lock().last_error.clone()
    }
    #[must_use]
    pub fn last_failure(&self) -> Option<SyncConnectionFailure> {
        self.0.lock().last_failure.clone()
    }
    /// Wake the subscriber worker out of reconnect backoff immediately without blocking the UI thread.
    pub fn retry_now(&self) {
        let mut st = self.0.lock();
        st.retry_requested = true;
        if !st.core.0 {
            st.last_failure = None;
            st.last_error = None;
        }
        self.0.wake(st);
    }
    #[must_use]
    pub fn has_node_publish_grant(&self) -> Option<bool> {
        self.0.lock().node_publish_grant
    }
    #[must_use]
    pub fn hub_supports_device_frames(&self) -> bool {
        self.0.lock().hub_device_frames
    }
    #[must_use]
    pub fn redeemed_bearer_token(&self) -> Option<Zeroizing<String>> {
        self.0.lock().core.2.clone()
    }
    #[must_use]
    pub fn last_input_error(&self) -> Option<String> {
        self.0.lock().outbox.3.clone()
    }
    #[must_use]
    pub fn panel_mirror(&self, node_id: &str, panel_id: &str) -> Option<PanelMirrorState> {
        self.0.lock().mirrors.get(&(node_id.into(), panel_id.into())).cloned()
    }

    #[must_use]
    pub fn board_summary(&self) -> Option<BoardSummary> {
        let st = self.0.lock();
        let mut b = st.core.3.clone()?;
        let _ = (!st.core.0).then(|| b.nodes.iter_mut().for_each(|n| n.online = false));
        Some(b)
    }

    pub fn set_visible_panels(&self, panels: Vec<PanelRef>) {
        let (mut seen, mut clean) = (HashSet::new(), Vec::new());
        for r in panels {
            let valid = validate_sync_id(&r.node_id, "id").is_ok() && validate_sync_id(&r.panel_id, "id").is_ok();
            if valid && seen.insert((r.node_id.clone(), r.panel_id.clone())) && clean.len() < MAX_SUBSCRIBED_PANELS {
                clean.push(r);
            }
        }
        let mut st = self.0.lock();
        if st.visible_panels != clean {
            (st.visible_panels, st.dirty.0) = (clean, true);
            self.0.wake(st);
        }
    }

    pub fn set_browser_watches(&self, targets: Vec<BrowserWatchTarget>) {
        let (mut seen, mut clean) = (HashSet::new(), Vec::new());
        for mut t in targets {
            let valid = validate_sync_id(&t.node_id, "id").is_ok() && validate_sync_id(&t.panel_id, "id").is_ok();
            if valid && seen.insert((t.node_id.clone(), t.panel_id.clone())) && clean.len() < MAX_BROWSER_WATCH_TARGETS
            {
                t.max_width = t
                    .max_width
                    .clamp(MIN_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_VIEWPORT_WIDTH);
                t.max_height = t
                    .max_height
                    .clamp(MIN_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_HEIGHT);
                t.max_fps = t.max_fps.clamp(MIN_BROWSER_FPS, MAX_BROWSER_FPS);
                t.quality = t.quality.clamp(MIN_BROWSER_QUALITY, MAX_BROWSER_QUALITY);
                clean.push(t);
            }
        }
        let mut st = self.0.lock();
        if st.browser_watches != clean {
            st.input_latency.set_browser_watches(&clean, Instant::now());
            (st.browser_watches, st.dirty.2) = (clean, true);
            self.0.wake(st);
        }
    }

    pub fn set_device_watches(&self, targets: Vec<DeviceWatchTarget>) {
        let clean = clamp_device_watch_targets(targets);
        let mut st = self.0.lock();
        if st.device_watches != clean {
            st.device_watches = clean;
            st.device_watches_dirty = true;
            self.0.wake(st);
        }
    }

    pub fn register_device_mirror(&self, node_id: &str, panel_id: &str, handle: &SyncDeviceMirrorHandle) {
        let (sh, nid, pid) = (Arc::clone(&self.0), node_id.to_string(), panel_id.to_string());
        handle.set_action_sink(Some(Arc::new(move |action| {
            let payload = ClientInputPayload::DeviceAction(action);
            enqueue_mem(&sh, (&nid, &pid), payload, DEFAULT_DEVICE_ACTION_TTL_MS).is_ok()
        })));
        let mut st = self.0.lock();
        let key = (node_id.to_string(), panel_id.to_string());
        let meta = st.core.3.as_ref().and_then(|b| {
            b.panels
                .iter()
                .find(|p| p.node_id == node_id && p.panel_id == panel_id)
                .and_then(|p| p.device_meta.clone())
        });
        let slot = st.device_mirrors.entry(key).or_default();
        slot.retain(|w| w.strong_count() > 0 && !w.matches(handle));
        slot.push(handle.downgrade());
        drop(st);
        if let Some(m) = meta {
            handle.apply_synced_meta(m);
        }
    }

    pub fn unregister_device_mirror(&self, node_id: &str, panel_id: &str, handle: &SyncDeviceMirrorHandle) {
        handle.set_action_sink(None);
        let mut st = self.0.lock();
        let key = (node_id.to_string(), panel_id.to_string());
        if let Some(slot) = st.device_mirrors.get_mut(&key) {
            slot.retain(|w| w.strong_count() > 0 && !w.matches(handle));
            if slot.is_empty() {
                st.device_mirrors.remove(&key);
            }
        }
    }

    pub fn attach_browser_mirror(&self, node_id: &str, panel_id: &str, handle: &SyncBrowserMirrorHandle) {
        let (sh, nid, pid) = (Arc::clone(&self.0), node_id.to_string(), panel_id.to_string());
        handle.set_action_sink(Some(Arc::new(move |action| {
            let payload = ClientInputPayload::BrowserAction(action);
            enqueue_mem(&sh, (&nid, &pid), payload, BROWSER_ACTION_MAX_TTL_MS).is_ok()
        })));
        let mut st = self.0.lock();
        let key = (node_id.to_string(), panel_id.to_string());
        let meta = st.core.3.as_ref().and_then(|b| {
            b.panels
                .iter()
                .find(|p| p.node_id == node_id && p.panel_id == panel_id)
                .and_then(|p| p.browser_meta.clone())
        });
        let slot = st.browser_mirrors.entry(key).or_default();
        slot.retain(|w| w.strong_count() > 0);
        slot.push(handle.downgrade());
        drop(st);
        if let Some(m) = meta {
            handle.apply_meta(m);
        }
    }

    pub fn attach_mirror(&self, node_id: &str, panel_id: &str, handle: &SyncMirrorHandle) {
        let (sh, nid, pid) = (Arc::clone(&self.0), node_id.to_string(), panel_id.to_string());
        handle.set_input_sink(Some(Arc::new(move |bytes| {
            let _ = enqueue_mem_raw_chunks(&sh, (&nid, &pid), bytes, DEFAULT_INPUT_TTL_MS);
        })));
        let mut st = self.0.lock();
        let key = (node_id.to_string(), panel_id.to_string());
        let exited = st.core.3.as_ref().is_some_and(|b| panel_state(b, node_id, panel_id).1);
        let history = st
            .core
            .3
            .as_ref()
            .and_then(|b| panel_history_meta(b, node_id, panel_id));
        let slot = st.attached.entry(key.clone()).or_default();
        slot.retain(|w| w.strong_count() > 0);
        slot.push(handle.downgrade());
        let snap = st.mirrors.get(&key).cloned();
        drop(st);
        if let Some((ep, hist, lim)) = history {
            handle.set_remote_history(ep, hist, lim);
        }
        let _ = snap.as_ref().map(|m| handle.apply_mirror_state(m));
        handle.set_exited(exited);
    }

    /// # Errors
    /// Returns [`SyncError`] when validation, role authorization, or outbox capacity fails.
    pub fn enqueue_input(&self, nid: &str, pid: &str, payload: ClientInputPayload, ttl_ms: u32) -> PubResult<u64> {
        enqueue_mem(&self.0, (nid, pid), payload, ttl_ms)
    }

    /// Enqueue a board-level action targeting `target_node_id` (requires [`DeviceRole::Full`]).
    ///
    /// # Errors
    /// Returns [`SyncError`] when validation, role authorization, or outbox capacity fails.
    pub fn send_board_action(&self, target_node_id: &str, action: super::SyncBoardAction) -> PubResult<u64> {
        enqueue_mem(
            &self.0,
            (target_node_id, ""),
            ClientInputPayload::BoardAction(action),
            DEFAULT_INPUT_TTL_MS,
        )
    }

    /// Enqueue a device input action targeting `(node_id, panel_id)` (requires [`DeviceRole::Full`]).
    ///
    /// # Errors
    /// Returns [`SyncError`] when validation, role authorization, or outbox capacity fails.
    pub fn send_device_action(&self, node_id: &str, panel_id: &str, action: DeviceAction) -> PubResult<u64> {
        enqueue_mem(
            &self.0,
            (node_id, panel_id),
            ClientInputPayload::DeviceAction(action),
            DEFAULT_DEVICE_ACTION_TTL_MS,
        )
    }

    /// # Errors
    /// Returns [`SyncError`] when validation, role authorization, or outbox capacity fails.
    pub fn send_prompt_action(&self, node_id: &str, panel_id: &str, action: SyncPromptAction) -> PubResult<u64> {
        enqueue_mem(
            &self.0,
            (node_id, panel_id),
            ClientInputPayload::PromptAction(action),
            DEFAULT_INPUT_TTL_MS,
        )
    }

    #[must_use]
    pub fn input_records(&self) -> Vec<SyncInputRecord> {
        let mut st = self.0.lock();
        expire_records(&mut st.outbox.2, now_ms());
        st.outbox.2.clone()
    }

    /// # Errors
    /// Returns [`SyncError`] if identifiers or `epoch` are invalid.
    pub fn request_scrollback_page(&self, nid: &str, pid: &str, ep: u64, end_excl: u64, lim: u32) -> PubResult<u64> {
        validate_sync_id(nid, "node_id")?;
        validate_sync_id(pid, "panel_id")?;
        let bad_pg = SyncError::Validation(ProtocolValidationError::InvalidPayload("page_request"));
        let () = (ep > 0).then_some(()).ok_or(bad_pg)?;
        let mut st = self.0.lock();
        let _ = (st.pages.1.len() >= MAX_PAGE_QUEUE).then(|| st.pages.1.pop_front());
        st.pages.0 = st.pages.0.saturating_add(1).max(1);
        let (id, mut req) = (st.pages.0, ScrollbackPageRequest::default());
        (req.node_id, req.panel_id, req.epoch, req.request_id) = (nid.into(), pid.into(), ep, id);
        (req.end_line_no_exclusive, req.limit) = (end_excl, lim.clamp(1, MAX_SCROLLBACK_PAGE_LIMIT));
        st.pages.1.push_back(req);
        self.0.wake(st);
        Ok(id)
    }

    #[must_use]
    pub fn dismissed_panels(&self) -> Vec<(String, String)> {
        let mut out: Vec<_> = self.0.lock().dismissed.iter().cloned().collect();
        out.sort();
        out
    }

    #[must_use]
    pub fn dismiss_panel(&self, node_id: &str, panel_id: &str) -> bool {
        if validate_sync_id(node_id, "node_id").is_err() || validate_sync_id(panel_id, "panel_id").is_err() {
            return false;
        }
        let key = (node_id.to_string(), panel_id.to_string());
        let mut st = self.0.lock();
        if st.dismissed.contains(&key) || st.dismissed.len() >= MAX_DISMISSED_PANELS {
            return false;
        }
        st.dismissed.insert(key.clone());
        st.dismissed_ops.push_back(DismissedOp::Dismiss(key.0, key.1));
        self.0.wake(st);
        true
    }

    #[must_use]
    pub fn reopen_panel(&self, node_id: &str, panel_id: &str) -> bool {
        if validate_sync_id(node_id, "node_id").is_err() || validate_sync_id(panel_id, "panel_id").is_err() {
            return false;
        }
        let key = (node_id.to_string(), panel_id.to_string());
        let mut st = self.0.lock();
        let removed = st.dismissed.remove(&key);
        st.dismissed_ops.push_back(DismissedOp::Reopen(key.0, key.1));
        self.0.wake(st);
        removed
    }

    #[must_use]
    pub fn reopen_all_panels(&self) -> bool {
        let mut st = self.0.lock();
        let had_any = !st.dismissed.is_empty();
        st.dismissed.clear();
        st.dismissed_ops.clear();
        st.dismissed_ops.push_back(DismissedOp::ReopenAll);
        self.0.wake(st);
        had_any
    }

    #[must_use]
    pub fn shutdown(&mut self, timeout: Duration) -> bool {
        self.0.signal_stop();
        let Some(handle) = self.1.take() else { return true };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || _ = (handle.join(), tx.send(())));
        rx.recv_timeout(timeout).is_ok()
    }
}

impl Drop for SyncSubscriber {
    fn drop(&mut self) {
        self.0.signal_stop();
    }
}

fn record_from_input(c: &ClientInput) -> SyncInputRecord {
    let mut r = SyncInputRecord::default();
    (r.device_id, r.input_seq) = (c.device_id.clone(), c.input_seq);
    (r.target_node_id, r.target_panel_id) = (c.target_node_id.clone(), c.target_panel_id.clone());
    (r.created_at_ms, r.ttl_ms) = (c.created_at_ms, c.ttl_ms);
    r
}

fn enqueue_mem(sh: &SharedSub, dst: (&str, &str), payload: ClientInputPayload, ttl_ms: u32) -> PubResult<u64> {
    let now = now_ms();
    let mut m = sh.lock();
    expire_records(&mut m.outbox.2, now);
    if m.outbox.2.iter().filter(|r| r.outcome.is_none()).count() >= MAX_PENDING_INPUTS_PER_DEVICE {
        m.outbox.3 = Some(SyncError::OutboxFull.to_string());
        return Err(SyncError::OutboxFull);
    }
    let seq = m.outbox.0.max(1);
    let eff_role = m.granted_role.unwrap_or(sh.0.1);
    let res = prepare_input((&sh.0.0, eff_role, seq, ttl_ms, now), dst, payload);
    let clean = res.inspect_err(|e| m.outbox.3 = Some(e.to_string()))?;
    (m.outbox.0, m.outbox.3, m.dirty.1) = (seq + 1, None, true);
    connection::record_queued_input(&mut m.input_latency, &clean, seq);
    m.outbox.2.push(record_from_input(&clean));
    m.outbox.1.push_back(clean);
    sh.wake(m);
    Ok(seq)
}

fn enqueue_mem_raw_chunks(sh: &SharedSub, dst: (&str, &str), bytes: &[u8], ttl_ms: u32) -> PubResult<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    let chunks: Vec<&[u8]> = bytes.chunks(horizon_sync_protocol::MAX_RAW_INPUT_BYTES).collect();
    let now = now_ms();
    let mut m = sh.lock();
    expire_records(&mut m.outbox.2, now);
    let pending = m.outbox.2.iter().filter(|r| r.outcome.is_none()).count();
    if pending.saturating_add(chunks.len()) > MAX_PENDING_INPUTS_PER_DEVICE {
        m.outbox.3 = Some(SyncError::OutboxFull.to_string());
        return Err(SyncError::OutboxFull);
    }
    let base_seq = m.outbox.0.max(1);
    let eff_role = m.granted_role.unwrap_or(sh.0.1);
    let mut prepared = Vec::with_capacity(chunks.len());
    for (idx, chunk) in chunks.into_iter().enumerate() {
        let seq = base_seq.saturating_add(idx as u64);
        let payload = ClientInputPayload::RawBytes(chunk.to_vec());
        let clean = prepare_input((&sh.0.0, eff_role, seq, ttl_ms, now), dst, payload)
            .inspect_err(|e| m.outbox.3 = Some(e.to_string()))?;
        prepared.push(clean);
    }
    let next_seq = base_seq.saturating_add(prepared.len() as u64);
    (m.outbox.0, m.outbox.3, m.dirty.1) = (next_seq, None, true);
    let queued_ttl = prepared[0].ttl_ms;
    m.input_latency
        .record_typing_queued((dst.0.into(), dst.1.into()), base_seq, queued_ttl, Instant::now());
    for clean in prepared {
        m.outbox.2.push(record_from_input(&clean));
        m.outbox.1.push_back(clean);
    }
    sh.wake(m);
    Ok(())
}

fn expire_records(recs: &mut [SyncInputRecord], now: u64) {
    for r in recs {
        if r.outcome.is_none() && !r.acked && is_input_expired(r.created_at_ms, r.ttl_ms, now) {
            (r.outcome, r.detail) = (Some(InputOutcome::Expired), "expired before delivery".into());
        }
    }
}

fn sync_view(cache: &SyncSubscriberCache, sh: &SharedSub) -> bool {
    let v = cache.outbox_view();
    let Ok((next_seq, mut recs)) = v else { return false };
    let mut m = sh.lock();
    let max_db = recs.last().map_or(0, |r| r.input_seq);
    for inp in m.outbox.1.iter().filter(|i| i.input_seq > max_db) {
        recs.push(record_from_input(inp));
    }
    (m.outbox.2, m.outbox.0) = (recs, m.outbox.0.max(next_seq));
    true
}

fn flush_staged(cache: &mut SyncSubscriberCache, sh: &SharedSub, force_exp: bool) -> Result<bool, ()> {
    let (batch, dis_ops): (Vec<_>, Vec<_>) = {
        let mut m = sh.lock();
        (m.outbox.1.drain(..).collect(), m.dismissed_ops.drain(..).collect())
    };
    if !dis_ops.is_empty() {
        let _ = cache
            .apply_dismissed_ops(&dis_ops)
            .inspect_err(|e| tracing::warn!("sync cache dismissed persist failed: {e}"));
    }
    if batch.is_empty() && !force_exp {
        return Ok(false);
    }
    cache.persist_inputs(&batch, now_ms()).map_err(|e| {
        tracing::warn!("sync cache input persist failed: {e}");
        sh.lock().outbox.3 = Some(e.to_string());
    })?;
    sync_view(cache, sh).then_some(!batch.is_empty()).ok_or(())
}

fn live_handles(slot: &mut Vec<WeakMirrorHandle>) -> Vec<SyncMirrorHandle> {
    let mut out = Vec::with_capacity(slot.len());
    slot.retain(|w| SyncMirrorHandle::from_weak(w).map(|h| out.push(h)).is_some());
    out
}

fn run_subscriber_worker(mut cfg: SyncSubscriberConfig, mut cache: SyncSubscriberCache, shared: &SharedSub) {
    let fold = cfg.device_id.bytes().fold(0u64, |a, b| a.rotate_left(5) ^ u64::from(b));
    let (mut delay, mut rng) = (cfg.reconnect_min, (now_ms() ^ fold) | 1);
    while !shared.2.load(Ordering::Acquire) {
        let _ = flush_staged(&mut cache, shared, false);
        let (known, mut redeemed) = (shared.lock().core.1.clone().unwrap_or_default(), None);
        let was_pairing = matches!(cfg.auth, SyncSubscriberAuth::PairingCode(_));
        let conn_res = connect_sub_ws(&mut cfg, &known, &mut redeemed);
        let _ = redeemed.as_ref().map(|t| shared.lock().core.2 = Some(t.clone()));
        match conn_res {
            Ok((mut ws, welcome)) => {
                let connected_at = Instant::now();
                let _ = flush_staged(&mut cache, shared, false);
                match cache.apply_welcome(&welcome) {
                    Ok(changed) => {
                        let caps = &welcome.capabilities;
                        let reconcile = known == welcome.store_id
                            && caps
                                .iter()
                                .any(|c| c == horizon_sync_protocol::CAPABILITY_INPUT_STATUS_RECONCILE_V1);
                        let has_pub = caps.iter().any(|c| c == CAPABILITY_NODE_PUBLISH_GRANT_V1);
                        let has_dev = caps.iter().any(|c| c == CAPABILITY_DEVICE_FRAMES_V1);
                        let granted_role = DeviceRole::try_from(welcome.role)
                            .ok()
                            .filter(|&r| r != DeviceRole::Unspecified);
                        let hs = {
                            let mut m = shared.lock();
                            m.hub_pings.connected(connected_at, cfg.ping_interval, changed);
                            m.input_latency.connected(connected_at, changed);
                            (m.granted_role, m.hub_device_frames, m.retry_requested) = (granted_role, has_dev, false);
                            m.panel_files.connected(caps);
                            m.device_watches_dirty = has_dev && !m.device_watches.is_empty();
                            (
                                m.core.0,
                                m.core.1,
                                m.dirty,
                                m.last_error,
                                m.last_failure,
                                m.node_publish_grant,
                            ) = (
                                true,
                                Some(welcome.store_id),
                                (true, true, true),
                                None,
                                None,
                                Some(has_pub),
                            );
                            changed.then(|| {
                                (m.core.3, m.pages.1, m.outbox.0) = (None, VecDeque::new(), 1);
                                (m.mirrors, m.outbox.1, m.dismissed, m.dismissed_ops) = Default::default();
                                m.attached.values_mut().flat_map(live_handles).collect::<Vec<_>>()
                            })
                        };
                        if sync_view(&cache, shared) {
                            let empty = PanelMirrorState::default();
                            for h in hs.into_iter().flatten() {
                                let _ = h.apply_mirror_state(&empty);
                            }
                            connection::run(&mut ws, &mut cache, shared, &cfg, reconcile);
                        }
                    }
                    Err(err) => {
                        let mut m = shared.lock();
                        m.last_failure = Some(SyncConnectionFailure::Other(err.to_string()));
                        m.last_error = Some(err.to_string());
                    }
                }
                {
                    let mut m = shared.lock();
                    if m.core.0 {
                        m.hub_pings.disconnected(Instant::now());
                    }
                    m.input_latency.disconnected(Instant::now());
                    (m.core.0, m.hub_device_frames) = (false, false);
                    m.panel_files.disconnected();
                }
                let _ = ws.close(None);
                if !shared.2.load(Ordering::Acquire) && connected_at.elapsed() >= cfg.reconnect_min {
                    delay = cfg.reconnect_min;
                }
            }
            Err(err) => {
                if record_connect_error(shared, &err, was_pairing && redeemed.is_none()) {
                    wait_reconnect(&mut cache, shared, &cfg, &mut delay, None);
                    continue;
                }
            }
        }
        let deadline = Instant::now() + next_backoff_delay(&mut delay, cfg.reconnect_min, cfg.reconnect_max, &mut rng);
        wait_reconnect(&mut cache, shared, &cfg, &mut delay, Some(deadline));
    }
    let _ = flush_staged(&mut cache, shared, true);
}

fn record_connect_error(shared: &SharedSub, err: &SyncError, using_pairing_code: bool) -> bool {
    let failure = classify_subscriber_failure(err, using_pairing_code);
    let terminal_auth = matches!(
        failure,
        SyncConnectionFailure::RefusedPairingCode | SyncConnectionFailure::RemovedDevice
    );
    let mut m = shared.lock();
    let keep_auth = matches!(err, SyncError::HttpRejected { status: 429, .. })
        && matches!(
            m.last_failure,
            Some(SyncConnectionFailure::RefusedPairingCode | SyncConnectionFailure::RemovedDevice)
        );
    if !keep_auth {
        m.last_failure = Some(failure);
    }
    m.last_error = Some(err.to_string());
    terminal_auth
}

fn wait_reconnect(
    cache: &mut SyncSubscriberCache,
    shared: &SharedSub,
    cfg: &SyncSubscriberConfig,
    delay: &mut Duration,
    deadline: Option<Instant>,
) {
    while !shared.2.load(Ordering::Acquire) && deadline.is_none_or(|d| Instant::now() < d) {
        let _ = flush_staged(cache, shared, true);
        let mut m = shared.lock();
        if m.retry_requested {
            m.retry_requested = false;
            *delay = cfg.reconnect_min;
            break;
        }
        if m.outbox.1.is_empty() && m.dismissed_ops.is_empty() && !shared.2.load(Ordering::Acquire) {
            let wait = deadline.map_or(cfg.poll_interval, |d| {
                cfg.poll_interval.min(d.saturating_duration_since(Instant::now()))
            });
            let _ = shared.3.wait_timeout(m, wait);
        }
    }
}

fn flush_outbound(ctx: &mut SubRun<'_>, sw: &mut Instant) -> bool {
    let (sub_opt, br_watch_opt, dev_watch_opt, due, pages, file_out) = {
        let mut m = ctx.2.lock();
        let sub = std::mem::take(&mut m.dirty.0).then(|| build_subscription(&m, ctx.3.catchup_lines));
        let br_watch = std::mem::take(&mut m.dirty.2).then(|| BrowserWatch {
            targets: m.browser_watches.clone(),
        });
        let dev_watch = (m.hub_device_frames && std::mem::take(&mut m.device_watches_dirty)).then(|| DeviceWatch {
            targets: m.device_watches.clone(),
        });
        let due = std::mem::take(&mut m.dirty.1) || sw.elapsed() >= Duration::from_millis(80);
        let file_out = m.panel_files.take_outbound(Instant::now());
        (
            sub,
            br_watch,
            dev_watch,
            due,
            m.pages.1.drain(..).collect::<Vec<_>>(),
            file_out,
        )
    };
    let r_st = flush_staged(ctx.1, ctx.2, false);
    let Ok(persisted) = r_st else { return false };
    if sub_opt.is_some_and(|s| send_payload(ctx.0, EnvelopePayload::SetSubscription(s)).is_err()) {
        return false;
    }
    if br_watch_opt.is_some_and(|w| send_payload(ctx.0, EnvelopePayload::BrowserWatch(w)).is_err()) {
        return false;
    }
    if dev_watch_opt.is_some_and(|w| send_payload(ctx.0, EnvelopePayload::DeviceWatch(w)).is_err()) {
        return false;
    }
    if !file_out.into_iter().flatten().all(|p| send_payload(ctx.0, p).is_ok()) {
        return false;
    }
    if due || persisted {
        *sw = Instant::now();
        let r_rep = ctx.1.collect_unacked_replay(now_ms());
        let Ok(replay) = r_rep else { return false };
        let _ = sync_view(ctx.1, ctx.2);
        for inp in replay {
            if ctx.3.sent_inputs.insert(inp.input_seq)
                && send_payload(ctx.0, EnvelopePayload::ClientInput(inp)).is_err()
            {
                return false;
            }
        }
    }
    let send_pg = |req| send_payload(ctx.0, EnvelopePayload::ScrollbackPageRequest(req)).is_ok();
    pages.into_iter().all(send_pg)
}

fn read_inbound(ctx: &mut SubRun<'_>, rx: &mut Instant) -> bool {
    for _ in 0..16 {
        match ctx.0.read() {
            Ok(Message::Binary(bytes)) => {
                *rx = Instant::now();
                let res = decode_and_sanitize_envelope(&bytes);
                let Ok(env) = res else { return false };
                let ok = match env.payload {
                    Some(EnvelopePayload::Ping(p)) => {
                        let mut pong = Pong::default();
                        (pong.seq, pong.sent_at_ms) = (p.seq, p.sent_at_ms);
                        send_payload(ctx.0, EnvelopePayload::Pong(pong)).is_ok()
                    }
                    Some(EnvelopePayload::Pong(p)) => {
                        ctx.2.lock().hub_pings.received(&p, *rx);
                        true
                    }
                    Some(EnvelopePayload::BoardSummary(b)) => apply_board_summary(ctx.1, ctx.2, &b),
                    Some(EnvelopePayload::InputAck(a)) => ctx.1.apply_input_ack(&a).is_ok() && sync_view(ctx.1, ctx.2),
                    Some(EnvelopePayload::InputStatus(s)) => connection::apply_status(ctx, &s),
                    Some(EnvelopePayload::BrowserFrame(frame)) => apply_browser_frame(ctx, &frame),
                    Some(EnvelopePayload::DeviceFrame(frame)) => apply_device_frame(ctx, &frame),
                    Some(EnvelopePayload::PanelFileChunk(chunk)) => panel_files::apply_chunk(ctx, &chunk),
                    Some(EnvelopePayload::PanelFileUploadReply(r)) => panel_files::apply_upload_reply(ctx, &r),
                    Some(EnvelopePayload::Error(err)) => {
                        let mut m = ctx.2.lock();
                        m.last_failure = Some(classify_protocol_error(&err.code, &err.message));
                        m.last_error = Some(format!("{}: {}", err.code, err.message));
                        !err.fatal
                    }
                    Some(ref p) => update_panel(ctx, p),
                    None => true,
                };
                if !ok {
                    return false;
                }
            }
            Ok(Message::Ping(_)) => (*rx, _) = (Instant::now(), ctx.0.flush()),
            Ok(Message::Pong(_)) => *rx = Instant::now(),
            Ok(Message::Frame(_)) => {}
            Err(WsErr::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return true,
            Ok(Message::Close(_) | Message::Text(_)) | Err(_) => return false,
        }
    }
    true
}

fn update_panel(ctx: &mut SubRun<'_>, p: &EnvelopePayload) -> bool {
    let key = match p {
        EnvelopePayload::LineLogBatch(b) => (b.node_id.clone(), b.panel_id.clone()),
        EnvelopePayload::ScreenSnapshot(sc) => (sc.node_id.clone(), sc.panel_id.clone()),
        EnvelopePayload::ScrollbackPageResponse(pg) => (pg.node_id.clone(), pg.panel_id.clone()),
        _ => return true,
    };
    let ret = ctx.2.0.2;
    let (next_state, handles, heal_cur, log_snap) = {
        let mut m_lock = ctx.2.lock();
        let mk = || PanelMirrorState::with_retention(&key.0, &key.1, ret);
        let m = m_lock.mirrors.entry(key.clone()).or_insert_with(mk);
        let changed = connection::apply_panel_payload(m, p);
        let (next, cur) = (m.clone(), m.needs_catch_up());
        let log_snap = changed
            .then(|| m_lock.input_latency.record_terminal_mirror_change(&key, Instant::now()))
            .flatten();
        let hs = m_lock.attached.get_mut(&key).map_or_else(Vec::new, live_handles);
        (next, hs, cur, log_snap)
    };
    if let Some(snap) = log_snap {
        super::latency::log_latency_snapshot(&snap);
    }
    let _ = ctx
        .1
        .persist_panel_delta((&key.0, &key.1), &next_state)
        .inspect_err(|e| tracing::warn!("{e}"));
    for h in handles {
        let _ = h.apply_mirror_state(&next_state);
    }
    let Some(mut cur) = heal_cur else {
        ctx.3.catchup_requests.remove(&key);
        return true;
    };
    if cur.epoch == 0 || cur.acked_line_no == 0 {
        cur.max_catchup_lines = ctx.3.catchup_lines;
    }
    let mark = (cur.epoch, cur.acked_line_no);
    ctx.3.catchup_requests.insert(key, mark) == Some(mark)
        || send_payload(
            ctx.0,
            EnvelopePayload::PanelSyncRequest(PanelSyncRequest { cursors: vec![cur] }),
        )
        .is_ok()
}

fn build_subscription(m: &SubscriberMem, catchup_lines: u32) -> SetSubscription {
    let mut cursors = Vec::with_capacity(m.visible_panels.len());
    for r in &m.visible_panels {
        let key = (r.node_id.clone(), r.panel_id.clone());
        let cur_o = m.mirrors.get(&key).map(PanelMirrorState::sync_cursor);
        let mut cur = cur_o.unwrap_or_default();
        (cur.node_id, cur.panel_id) = key;
        if cur.epoch == 0 || cur.acked_line_no == 0 {
            cur.max_catchup_lines = catchup_lines;
        }
        cursors.push(cur);
    }
    let mut sub = SetSubscription::default();
    (sub.visible_panels, sub.cursors) = (m.visible_panels.clone(), cursors);
    sub
}

fn panel_state(b: &BoardSummary, nid: &str, pid: &str) -> (bool, bool) {
    if let Some(p) = b.panels.iter().find(|p| p.node_id == nid && p.panel_id == pid) {
        return (true, p.attention == Attention::Exited as i32);
    }
    let known = b.nodes.iter().any(|n| n.node_id == nid);
    (!known, known)
}

fn panel_history_meta(b: &BoardSummary, nid: &str, pid: &str) -> Option<(u64, u64, u32)> {
    b.panels
        .iter()
        .find(|p| p.node_id == nid && p.panel_id == pid)
        .map(|p| (p.epoch, p.history_lines, p.scrollback_limit))
}

fn apply_browser_frame(ctx: &mut SubRun<'_>, frame: &BrowserFrame) -> bool {
    let key = (frame.node_id.clone(), frame.panel_id.clone());
    let (handles, log_snap) = {
        let mut m = ctx.2.lock();
        let log_snap = m.input_latency.record_browser_frame(&key, Instant::now());
        let hs = m
            .browser_mirrors
            .get_mut(&key)
            .map_or_else(Vec::new, live_browser_handles);
        (hs, log_snap)
    };
    if let Some(snap) = log_snap {
        super::latency::log_latency_snapshot(&snap);
    }
    if !handles.is_empty() {
        let existing_arc = handles[0].frame_slot().latest();
        let existing = existing_arc.as_deref().map(|f| (f.width, f.height, f.rgb.as_slice()));
        if let Some((w, h, rgb)) = decode_browser_frame_rgb(frame, existing) {
            for (idx, handle) in handles.iter().enumerate() {
                if idx + 1 == handles.len() {
                    handle.apply_decoded_rgb(w, h, rgb);
                    break;
                }
                handle.apply_decoded_rgb(w, h, rgb.clone());
            }
        }
    }
    send_payload(
        ctx.0,
        EnvelopePayload::BrowserFrameAck(BrowserFrameAck {
            node_id: frame.node_id.clone(),
            panel_id: frame.panel_id.clone(),
            frame_rev: frame.frame_rev,
        }),
    )
    .is_ok()
}

fn live_browser_handles(slot: &mut Vec<WeakBrowserMirrorHandle>) -> Vec<SyncBrowserMirrorHandle> {
    let mut out = Vec::with_capacity(slot.len());
    slot.retain(|w| SyncBrowserMirrorHandle::from_weak(w).map(|h| out.push(h)).is_some());
    out
}

fn apply_device_frame(ctx: &mut SubRun<'_>, frame: &DeviceFrame) -> bool {
    let key = (frame.node_id.clone(), frame.panel_id.clone());
    let handles = ctx
        .2
        .lock()
        .device_mirrors
        .get_mut(&key)
        .map_or_else(Vec::new, live_device_handles);
    let ack = deliver_decoded_device_frame(&handles, frame);
    send_payload(ctx.0, EnvelopePayload::DeviceFrameAck(ack)).is_ok()
}

fn apply_board_summary(cache: &mut SyncSubscriberCache, sh: &SharedSub, summary: &BoardSummary) -> bool {
    let (mut gone, mut mirror_updates, mut browser_meta_updates) = (Vec::new(), Vec::new(), Vec::new());
    let nodes_with_panels: HashSet<&str> = summary.panels.iter().map(|p| p.node_id.as_str()).collect();
    let prunable_nodes: HashSet<&str> = summary
        .nodes
        .iter()
        .filter(|n| n.online && nodes_with_panels.contains(n.node_id.as_str()))
        .map(|n| n.node_id.as_str())
        .collect();
    let live_panels: HashSet<(&str, &str)> = summary
        .panels
        .iter()
        .map(|p| (p.node_id.as_str(), p.panel_id.as_str()))
        .collect();
    let device_meta_updates = {
        let mut st = sh.lock();
        if !prunable_nodes.is_empty() {
            st.dismissed.retain(|(nid, pid)| {
                !prunable_nodes.contains(nid.as_str()) || live_panels.contains(&(nid.as_str(), pid.as_str()))
            });
            st.dismissed_ops.retain(|op| match op {
                DismissedOp::Dismiss(nid, pid) => {
                    !prunable_nodes.contains(nid.as_str()) || live_panels.contains(&(nid.as_str(), pid.as_str()))
                }
                DismissedOp::Reopen(_, _) | DismissedOp::ReopenAll => true,
            });
        }
        st.mirrors.retain(|k, _| {
            let keep = panel_state(summary, &k.0, &k.1).0;
            let _ = (!keep).then(|| gone.push(k.clone()));
            keep
        });
        for ((nid, pid), hs) in &mut st.attached {
            let ex = panel_state(summary, nid, pid).1;
            let hist = panel_history_meta(summary, nid, pid);
            mirror_updates.extend(live_handles(hs).into_iter().map(|h| (h, ex, hist)));
        }
        st.attached.retain(|_, hs| !hs.is_empty());
        for ((nid, pid), hs) in &mut st.browser_mirrors {
            let meta = summary
                .panels
                .iter()
                .find(|p| p.node_id == *nid && p.panel_id == *pid)
                .and_then(|p| p.browser_meta.clone());
            if let Some(m) = meta {
                browser_meta_updates.extend(live_browser_handles(hs).into_iter().map(|h| (h, m.clone())));
            } else {
                let _ = live_browser_handles(hs);
            }
        }
        st.browser_mirrors.retain(|_, hs| !hs.is_empty());
        let dev_updates = collect_device_meta_updates(&mut st.device_mirrors, summary);
        st.core.3 = Some(summary.clone());
        dev_updates
    };
    let _ = cache
        .save_board_summary(summary, &gone)
        .inspect_err(|e| tracing::warn!("{e}"));
    for (h, ex, hist) in mirror_updates {
        if let Some((ep, lines, lim)) = hist {
            h.set_remote_history(ep, lines, lim);
        }
        h.set_exited(ex);
    }
    for (h, m) in browser_meta_updates {
        h.apply_meta(m);
    }
    for (h, m) in device_meta_updates {
        h.apply_synced_meta(m);
    }
    true
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;
    use crate::sync::SyncSubscriberAuth;

    #[test]
    fn subscriber_persists_dismissed_panels_across_restart_and_supports_reopen() {
        let dir = tempdir().expect("tempdir");
        let db = dir.path().join("sub-dismissed.sqlite");
        let auth = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
        let make_cfg = || {
            let mut cfg = SyncSubscriberConfig::new(
                "ws://127.0.0.1:9/sync",
                auth.clone(),
                db.clone(),
                "dev-away",
                "Away",
                DeviceRole::Full,
            );
            cfg.poll_interval = Duration::from_millis(15);
            cfg.reconnect_min = Duration::from_millis(50);
            cfg.reconnect_max = Duration::from_millis(100);
            cfg
        };

        let mut sub1 = SyncSubscriber::start(make_cfg()).expect("start 1");
        assert!(sub1.dismissed_panels().is_empty());
        assert!(sub1.dismiss_panel("rig-home", "panel-1"));
        assert!(sub1.dismiss_panel("rig-home", "panel-2"));
        assert!(
            !sub1.dismiss_panel("rig-home", "panel-1"),
            "duplicate dismiss is a no-op"
        );
        assert!(!sub1.dismiss_panel("bad space", "panel-3"), "invalid IDs are rejected");
        assert_eq!(
            sub1.dismissed_panels(),
            vec![
                ("rig-home".into(), "panel-1".into()),
                ("rig-home".into(), "panel-2".into()),
            ]
        );
        assert!(sub1.shutdown(Duration::from_secs(2)));

        let mut sub2 = SyncSubscriber::start(make_cfg()).expect("start 2");
        assert_eq!(
            sub2.dismissed_panels(),
            vec![
                ("rig-home".into(), "panel-1".into()),
                ("rig-home".into(), "panel-2".into()),
            ]
        );
        assert!(sub2.reopen_panel("rig-home", "panel-1"));
        assert_eq!(sub2.dismissed_panels(), vec![("rig-home".into(), "panel-2".into())]);
        assert!(sub2.shutdown(Duration::from_secs(2)));

        let mut sub3 = SyncSubscriber::start(make_cfg()).expect("start 3");
        assert_eq!(sub3.dismissed_panels(), vec![("rig-home".into(), "panel-2".into())]);
        assert!(sub3.reopen_all_panels());
        assert!(sub3.dismissed_panels().is_empty());
        assert!(sub3.shutdown(Duration::from_secs(2)));

        let mut sub4 = SyncSubscriber::start(make_cfg()).expect("start 4");
        assert!(sub4.dismissed_panels().is_empty());
        assert!(sub4.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn apply_board_summary_prunes_stale_dismissed_keys_in_memory_and_sqlite() {
        use horizon_sync_protocol::{NodeSummary, PanelSummary};

        let dir = tempdir().expect("tempdir");
        let db = dir.path().join("sub-prune.sqlite");
        let mut cache = SyncSubscriberCache::open(&db, "dev-away", RetentionPolicy::default()).expect("open");
        let pol = ("dev-away".to_string(), DeviceRole::Full, RetentionPolicy::default());
        let sh = SharedSub(
            pol,
            Mutex::new(SubscriberMem::default()),
            AtomicBool::new(false),
            Condvar::new(),
        );
        {
            let mut st = sh.lock();
            st.dismissed.insert(("home-a".into(), "live-p".into()));
            st.dismissed.insert(("home-a".into(), "stale-p".into()));
            st.dismissed.insert(("home-b".into(), "offline-p".into()));
            st.dismissed_ops
                .push_back(DismissedOp::Dismiss("home-a".into(), "live-p".into()));
            st.dismissed_ops
                .push_back(DismissedOp::Dismiss("home-a".into(), "stale-p".into()));
            st.dismissed_ops
                .push_back(DismissedOp::Dismiss("home-b".into(), "offline-p".into()));
        }
        assert!(flush_staged(&mut cache, &sh, false).is_ok());

        let empty_online = BoardSummary {
            store_id: "s1".into(),
            board_rev: 1,
            nodes: vec![
                NodeSummary {
                    node_id: "home-a".into(),
                    display_name: "Home A".into(),
                    online: true,
                    ..Default::default()
                },
                NodeSummary {
                    node_id: "home-b".into(),
                    display_name: "Home B".into(),
                    online: false,
                    ..Default::default()
                },
            ],
            panels: Vec::new(),
            ..Default::default()
        };
        assert!(apply_board_summary(&mut cache, &sh, &empty_online));
        assert_eq!(sh.lock().dismissed.len(), 3);
        assert_eq!(cache.load_dismissed_panels().expect("db preserved").len(), 3);

        let mut summary = empty_online;
        summary.board_rev = 2;
        summary.panels = vec![PanelSummary {
            node_id: "home-a".into(),
            workspace_id: "w1".into(),
            panel_id: "live-p".into(),
            ..Default::default()
        }];
        assert!(apply_board_summary(&mut cache, &sh, &summary));

        let mem_dismissed = sh.lock().dismissed.clone();
        assert!(mem_dismissed.contains(&("home-a".into(), "live-p".into())));
        assert!(!mem_dismissed.contains(&("home-a".into(), "stale-p".into())));
        assert!(mem_dismissed.contains(&("home-b".into(), "offline-p".into())));

        let db_dismissed = cache.load_dismissed_panels().expect("load db");
        assert_eq!(db_dismissed, mem_dismissed);
    }

    #[test]
    fn granted_role_overrides_configured_role_for_local_input_authorization() {
        use horizon_sync_protocol::{BoardAction, BoardActionKind, ClosePanelAction, PromptAction};

        let pol = ("dev-away".to_string(), DeviceRole::Full, RetentionPolicy::default());
        let sh = SharedSub(
            pol,
            Mutex::new(SubscriberMem::default()),
            AtomicBool::new(false),
            Condvar::new(),
        );
        let raw_ok = enqueue_mem(
            &sh,
            ("node-a", "panel-1"),
            ClientInputPayload::RawBytes(b"ls\n".to_vec()),
            DEFAULT_INPUT_TTL_MS,
        );
        assert!(raw_ok.is_ok());

        sh.lock().granted_role = Some(DeviceRole::ViewAndApprove);

        let raw_denied = enqueue_mem(
            &sh,
            ("node-a", "panel-1"),
            ClientInputPayload::RawBytes(b"ls\n".to_vec()),
            DEFAULT_INPUT_TTL_MS,
        );
        assert!(matches!(
            raw_denied,
            Err(SyncError::Validation(ProtocolValidationError::RoleDenied))
        ));

        let board_denied = enqueue_mem(
            &sh,
            ("node-a", ""),
            ClientInputPayload::BoardAction(BoardAction {
                action: Some(BoardActionKind::ClosePanel(ClosePanelAction {
                    panel_id: "panel-1".into(),
                })),
            }),
            DEFAULT_INPUT_TTL_MS,
        );
        assert!(matches!(
            board_denied,
            Err(SyncError::Validation(ProtocolValidationError::RoleDenied))
        ));

        let prompt_ok = enqueue_mem(
            &sh,
            ("node-a", "panel-1"),
            ClientInputPayload::PromptAction(PromptAction::approve("prompt-1")),
            DEFAULT_INPUT_TTL_MS,
        );
        assert!(prompt_ok.is_ok());
    }

    #[test]
    fn enqueue_mem_raw_chunks_is_all_or_nothing_when_outbox_lacks_capacity() {
        let pol = ("dev-away".to_string(), DeviceRole::Full, RetentionPolicy::default());
        let sh = SharedSub(
            pol,
            Mutex::new(SubscriberMem::default()),
            AtomicBool::new(false),
            Condvar::new(),
        );
        // 3 chunks (40 KiB) fit in an empty outbox and enqueue in order.
        let ok_paste = vec![b'a'; horizon_sync_protocol::MAX_RAW_INPUT_BYTES * 2 + 128];
        assert!(enqueue_mem_raw_chunks(&sh, ("node-a", "panel-1"), &ok_paste, DEFAULT_INPUT_TTL_MS).is_ok());
        assert_eq!(sh.lock().outbox.1.len(), 3);
        assert_eq!(sh.lock().outbox.2.len(), 3);

        // An oversized paste needing more chunks than free outbox slots fails atomically with 0 partial chunks added.
        let too_big = vec![b'b'; horizon_sync_protocol::MAX_RAW_INPUT_BYTES * MAX_PENDING_INPUTS_PER_DEVICE + 1];
        let res = enqueue_mem_raw_chunks(&sh, ("node-a", "panel-1"), &too_big, DEFAULT_INPUT_TTL_MS);
        assert!(matches!(res, Err(SyncError::OutboxFull)));
        assert_eq!(sh.lock().outbox.1.len(), 3);
        assert_eq!(sh.lock().outbox.2.len(), 3);
    }
}

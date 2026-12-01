use std::collections::{HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    Attention, BoardSummary, ClientInputPayload, DEFAULT_INPUT_TTL_MS, DeviceRole, EnvelopePayload,
    MAX_SCROLLBACK_PAGE_LIMIT, MAX_SUBSCRIBED_PANELS, PanelMirrorState, PanelRef, PanelSyncRequest, Ping, Pong,
    ProtocolValidationError, RetentionPolicy, ScrollbackPageRequest, SetSubscription, decode_and_sanitize_envelope,
    validate_sync_id,
};
use tungstenite::{Error as WsErr, Message, WebSocket};
use zeroize::Zeroizing;

use super::{
    PubResult, SyncError, SyncInputRecord, SyncMirrorHandle, SyncSubscriberCache, SyncSubscriberConfig, connect_sub_ws,
    next_backoff_delay, send_payload,
};
use crate::current_unix_millis;
use crate::terminal::WeakMirrorHandle;

type Ws = WebSocket<TcpStream>;
type PanelKey = (String, String);
type SubPair = (SyncSubscriberCache, SubscriberMem);
type SubSess = (u32, HashSet<u64>, HashMap<PanelKey, (u64, u64)>);
const MAX_PAGE_QUEUE: usize = 64;

fn now_ms() -> u64 {
    u64::try_from(current_unix_millis()).unwrap_or(0)
}

#[derive(Default)]
struct SubscriberMem {
    online: bool,
    store_id: Option<String>,
    redeemed_token: Option<Zeroizing<String>>,
    board: Option<BoardSummary>,
    mirrors: HashMap<PanelKey, PanelMirrorState>,
    attached: HashMap<PanelKey, Vec<WeakMirrorHandle>>,
    visible_panels: Vec<PanelRef>,
    dirty: (bool, bool),
    pages: (u64, VecDeque<ScrollbackPageRequest>),
}

struct SharedSub((DeviceRole, RetentionPolicy), Mutex<SubPair>, AtomicBool, Condvar);

impl SharedSub {
    fn lock(&self) -> MutexGuard<'_, SubPair> {
        self.1.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Off-UI-thread Sync v2 subscriber maintaining a per-row SQLite cache, durable
/// `InputOutbox`, visibility-scoped subscriptions, and live [`SyncMirrorHandle`]s.
pub struct SyncSubscriber(Arc<SharedSub>, Option<JoinHandle<()>>);

impl SyncSubscriber {
    /// # Errors
    /// Returns [`SyncError`] if configuration validation, SQLite hydration, or thread spawn fails.
    pub fn start(config: SyncSubscriberConfig) -> PubResult<Self> {
        config.validate()?;
        let mut cache = SyncSubscriberCache::open(&config.cache_path, &config.device_id, config.retention)?;
        cache.expire_stale_inputs(now_ms())?;
        let mut m = SubscriberMem {
            dirty: (false, true),
            ..Default::default()
        };
        (m.store_id, m.board, m.mirrors) = cache.load_snapshot()?;
        let pol = (config.role, config.retention);
        let shared = Arc::new(SharedSub(
            pol,
            Mutex::new((cache, m)),
            AtomicBool::new(false),
            Condvar::new(),
        ));
        let bg = Arc::clone(&shared);
        let b = std::thread::Builder::new().name("horizon-sync-sub".into());
        Ok(Self(shared, Some(b.spawn(move || run_subscriber_worker(config, &bg))?)))
    }

    #[must_use]
    pub fn is_online(&self) -> bool {
        self.0.lock().1.online
    }
    #[must_use]
    pub fn redeemed_bearer_token(&self) -> Option<Zeroizing<String>> {
        self.0.lock().1.redeemed_token.clone()
    }
    #[must_use]
    pub fn panel_mirror(&self, node_id: &str, panel_id: &str) -> Option<PanelMirrorState> {
        self.0.lock().1.mirrors.get(&(node_id.into(), panel_id.into())).cloned()
    }

    #[must_use]
    pub fn board_summary(&self) -> Option<BoardSummary> {
        let st = self.0.lock();
        let mut board = st.1.board.clone()?;
        for n in board.nodes.iter_mut().filter(|_| !st.1.online) {
            n.online = false;
        }
        Some(board)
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
        if st.1.visible_panels != clean {
            (st.1.visible_panels, st.1.dirty.0) = (clean, true);
            drop(st);
            self.0.3.notify_all();
        }
    }

    pub fn attach_mirror(&self, node_id: &str, panel_id: &str, handle: &SyncMirrorHandle) {
        if self.0.0.0 == DeviceRole::Full {
            let (sh, nid, pid) = (Arc::clone(&self.0), node_id.to_string(), panel_id.to_string());
            handle.set_input_sink(Some(Arc::new(move |bytes| {
                let p = ClientInputPayload::RawBytes(bytes.to_vec());
                let ctx = (sh.0.0, DEFAULT_INPUT_TTL_MS, now_ms());
                let mut st = sh.lock();
                if st.0.enqueue(ctx, (&nid, &pid), p).is_ok() {
                    st.1.dirty.1 = true;
                    drop(st);
                    sh.3.notify_all();
                }
            })));
        }
        let mut st = self.0.lock();
        let key = (node_id.to_string(), panel_id.to_string());
        let exited = st.1.board.as_ref().is_some_and(|b| panel_exited(b, node_id, panel_id));
        let slot = st.1.attached.entry(key.clone()).or_default();
        slot.retain(|w| w.strong_count() > 0);
        slot.push(handle.downgrade());
        let snap = st.1.mirrors.get(&key).cloned();
        drop(st);
        if let Some(m) = &snap {
            let _ = handle.apply_mirror_state(m);
        }
        handle.set_exited(exited);
    }

    /// # Errors
    /// Returns [`SyncError`] when validation, role authorization, outbox capacity, or SQLite fails.
    pub fn enqueue_input(&self, nid: &str, pid: &str, payload: ClientInputPayload, ttl_ms: u32) -> PubResult<u64> {
        let mut st = self.0.lock();
        let inp = st.0.enqueue((self.0.0.0, ttl_ms, now_ms()), (nid, pid), payload)?;
        st.1.dirty.1 = true;
        drop(st);
        self.0.3.notify_all();
        Ok(inp.input_seq)
    }

    /// # Errors
    /// Returns [`SyncError`] on SQLite failure.
    pub fn input_records(&self) -> PubResult<Vec<SyncInputRecord>> {
        let mut st = self.0.lock();
        st.0.expire_stale_inputs(now_ms())?;
        st.0.input_records()
    }

    /// # Errors
    /// Returns [`SyncError`] if identifiers or `epoch` are invalid.
    pub fn request_scrollback_page(&self, nid: &str, pid: &str, ep: u64, end_excl: u64, lim: u32) -> PubResult<u64> {
        validate_sync_id(nid, "node_id")?;
        validate_sync_id(pid, "panel_id")?;
        let bad = ProtocolValidationError::InvalidPayload("page_request");
        if ep == 0 {
            return Err(SyncError::Validation(bad));
        }
        let mut st = self.0.lock();
        if st.1.pages.1.len() >= MAX_PAGE_QUEUE {
            st.1.pages.1.pop_front();
        }
        st.1.pages.0 = st.1.pages.0.saturating_add(1).max(1);
        let req_id = st.1.pages.0;
        let mut req = ScrollbackPageRequest::default();
        (req.node_id, req.panel_id, req.epoch) = (nid.into(), pid.into(), ep);
        (req.end_line_no_exclusive, req.limit) = (end_excl, lim.clamp(1, MAX_SCROLLBACK_PAGE_LIMIT));
        req.request_id = req_id;
        st.1.pages.1.push_back(req);
        drop(st);
        self.0.3.notify_all();
        Ok(req_id)
    }

    #[must_use]
    pub fn shutdown(&mut self, timeout: Duration) -> bool {
        self.0.2.store(true, Ordering::Release);
        self.0.3.notify_all();
        let Some(handle) = self.1.take() else { return true };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || _ = (handle.join(), tx.send(())));
        rx.recv_timeout(timeout).is_ok()
    }
}

impl Drop for SyncSubscriber {
    fn drop(&mut self) {
        self.0.2.store(true, Ordering::Release);
        self.0.3.notify_all();
    }
}

fn live_handles(slot: &mut Vec<WeakMirrorHandle>) -> Vec<SyncMirrorHandle> {
    let mut out = Vec::with_capacity(slot.len());
    slot.retain(|w| SyncMirrorHandle::from_weak(w).map(|h| out.push(h)).is_some());
    out
}

fn run_subscriber_worker(mut cfg: SyncSubscriberConfig, shared: &SharedSub) {
    let fold = cfg.device_id.bytes().fold(0u64, |a, b| a.rotate_left(5) ^ u64::from(b));
    let (mut delay, mut rng) = (cfg.reconnect_min, (now_ms() ^ fold) | 1);
    while !shared.2.load(Ordering::Acquire) {
        let (known, mut redeemed) = (shared.lock().1.store_id.clone().unwrap_or_default(), None);
        let conn_res = connect_sub_ws(&mut cfg, &known, &mut redeemed);
        if let Some(t) = redeemed {
            shared.lock().1.redeemed_token = Some(t);
        }
        if let Ok((mut ws, welcome)) = conn_res {
            let connected_at = Instant::now();
            let accepted = {
                let mut st = shared.lock();
                st.0.apply_welcome(&welcome).map(|changed| {
                    (st.1.online, st.1.store_id, st.1.dirty) = (true, Some(welcome.store_id), (true, true));
                    if !changed {
                        return Vec::new();
                    }
                    (st.1.board, st.1.pages.1) = (None, VecDeque::new());
                    st.1.mirrors.clear();
                    st.1.attached.values_mut().flat_map(live_handles).collect::<Vec<_>>()
                })
            };
            if let Ok(hs) = accepted {
                let empty = PanelMirrorState::default();
                for h in hs {
                    let _ = h.apply_mirror_state(&empty);
                }
                run_sub_session(&mut ws, &cfg, shared);
            }
            shared.lock().1.online = false;
            let _ = ws.close(None);
            if !shared.2.load(Ordering::Acquire) && connected_at.elapsed() >= cfg.reconnect_min {
                delay = cfg.reconnect_min;
            }
        }
        let deadline = Instant::now() + next_backoff_delay(&mut delay, cfg.reconnect_min, cfg.reconnect_max, &mut rng);
        while Instant::now() < deadline && !shared.2.load(Ordering::Acquire) {
            let mut st = shared.lock();
            let _ = st.0.expire_stale_inputs(now_ms());
            let rem = deadline.saturating_duration_since(Instant::now());
            if !shared.2.load(Ordering::Acquire) {
                let _ = shared.3.wait_timeout(st, cfg.poll_interval.min(rem));
            }
        }
    }
}

fn run_sub_session(ws: &mut Ws, cfg: &SyncSubscriberConfig, shared: &SharedSub) {
    let (mut last_rx, mut last_ping, mut last_sweep, mut seq) = (Instant::now(), Instant::now(), Instant::now(), 0u64);
    let mut s: SubSess = (cfg.initial_catchup_lines, HashSet::new(), HashMap::new());
    while !shared.2.load(Ordering::Acquire) && last_rx.elapsed() < cfg.silence_timeout {
        if last_ping.elapsed() >= cfg.ping_interval {
            (seq, last_ping) = (seq.saturating_add(1), Instant::now());
            let mut p = Ping::default();
            (p.seq, p.sent_at_ms) = (seq, now_ms());
            if send_payload(ws, EnvelopePayload::Ping(p)).is_err() {
                return;
            }
        }
        if !flush_outbound(ws, shared, &mut s, &mut last_sweep) || !read_inbound(ws, shared, &mut s, &mut last_rx) {
            return;
        }
    }
}

fn flush_outbound(ws: &mut Ws, shared: &SharedSub, s: &mut SubSess, sweep: &mut Instant) -> bool {
    let (sub_opt, replay_res, pages) = {
        let mut st = shared.lock();
        let sub = std::mem::take(&mut st.1.dirty.0).then(|| build_subscription(&st.1, s.0));
        let due = std::mem::take(&mut st.1.dirty.1) || sweep.elapsed() >= Duration::from_millis(80);
        if due {
            *sweep = Instant::now();
        }
        let rep = due.then(|| st.0.collect_unacked_replay(now_ms()));
        (sub, rep, st.1.pages.1.drain(..).collect::<Vec<_>>())
    };
    if let Some(sub) = sub_opt
        && send_payload(ws, EnvelopePayload::SetSubscription(sub)).is_err()
    {
        return false;
    }
    if let Some(res) = replay_res {
        let Ok(replay) = res else { return false };
        for inp in replay {
            if s.1.insert(inp.input_seq) && send_payload(ws, EnvelopePayload::ClientInput(inp)).is_err() {
                return false;
            }
        }
    }
    let send_pg = |req| send_payload(ws, EnvelopePayload::ScrollbackPageRequest(req)).is_ok();
    pages.into_iter().all(send_pg)
}

fn read_inbound(ws: &mut Ws, shared: &SharedSub, s: &mut SubSess, last_rx: &mut Instant) -> bool {
    for _ in 0..16 {
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                *last_rx = Instant::now();
                let res = decode_and_sanitize_envelope(&bytes);
                let Ok(env) = res else { return false };
                let ok = match env.payload {
                    Some(EnvelopePayload::Ping(p)) => {
                        let mut pong = Pong::default();
                        (pong.seq, pong.sent_at_ms) = (p.seq, p.sent_at_ms);
                        send_payload(ws, EnvelopePayload::Pong(pong)).is_ok()
                    }
                    Some(EnvelopePayload::BoardSummary(b)) => apply_board_summary(shared, b),
                    Some(EnvelopePayload::InputAck(ack)) => shared.lock().0.apply_input_ack(&ack).is_ok(),
                    Some(EnvelopePayload::InputStatus(st)) => shared.lock().0.apply_input_status(&st).is_ok(),
                    Some(EnvelopePayload::Error(err)) => !err.fatal,
                    Some(ref p) => update_panel(ws, shared, s, p),
                    None => true,
                };
                if !ok {
                    return false;
                }
            }
            Ok(Message::Ping(_)) => (*last_rx, _) = (Instant::now(), ws.flush()),
            Ok(Message::Pong(_)) => *last_rx = Instant::now(),
            Ok(Message::Frame(_)) => {}
            Err(WsErr::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return true,
            Ok(Message::Close(_) | Message::Text(_)) | Err(_) => return false,
        }
    }
    true
}

fn update_panel(ws: &mut Ws, shared: &SharedSub, s: &mut SubSess, payload: &EnvelopePayload) -> bool {
    let key = match payload {
        EnvelopePayload::LineLogBatch(b) => (b.node_id.clone(), b.panel_id.clone()),
        EnvelopePayload::ScreenSnapshot(sc) => (sc.node_id.clone(), sc.panel_id.clone()),
        EnvelopePayload::ScrollbackPageResponse(p) => (p.node_id.clone(), p.panel_id.clone()),
        _ => return true,
    };
    let ret = shared.0.1;
    let (next_state, handles, heal_cur) = {
        let mut st = shared.lock();
        let mk = || PanelMirrorState::with_retention(&key.0, &key.1, ret);
        let m = st.1.mirrors.entry(key.clone()).or_insert_with(mk);
        match payload {
            EnvelopePayload::LineLogBatch(b) => _ = m.apply_line_log_batch(b),
            EnvelopePayload::ScreenSnapshot(sc) => _ = m.apply_screen_snapshot(sc),
            EnvelopePayload::ScrollbackPageResponse(p) => _ = m.prepend_scrollback_page(p),
            _ => {}
        }
        let (next, cur) = (m.clone(), m.needs_catch_up());
        let hs = st.1.attached.get_mut(&key).map_or_else(Vec::new, live_handles);
        if let Err(e) = st.0.persist_panel_delta((&key.0, &key.1), &next) {
            tracing::warn!("sync cache panel persist failed: {e}");
        }
        (next, hs, cur)
    };
    for h in handles {
        let _ = h.apply_mirror_state(&next_state);
    }
    if let Some(mut cur) = heal_cur {
        if cur.epoch == 0 || cur.acked_line_no == 0 {
            cur.max_catchup_lines = s.0;
        }
        let mark = (cur.epoch, cur.acked_line_no);
        if s.2.get(&key) != Some(&mark) {
            s.2.insert(key, mark);
            let p = EnvelopePayload::PanelSyncRequest(PanelSyncRequest { cursors: vec![cur] });
            return send_payload(ws, p).is_ok();
        }
    } else {
        s.2.remove(&key);
    }
    true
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

fn panel_exited(b: &BoardSummary, nid: &str, pid: &str) -> bool {
    match b.panels.iter().find(|p| p.node_id == nid && p.panel_id == pid) {
        Some(p) => p.attention == Attention::Exited as i32,
        None => b.nodes.iter().any(|n| n.node_id == nid),
    }
}

fn apply_board_summary(shared: &SharedSub, summary: BoardSummary) -> bool {
    let mut exit_updates = Vec::new();
    {
        let mut st = shared.lock();
        if let Err(e) = st.0.save_board_summary(&summary) {
            tracing::warn!("sync cache board save failed: {e}");
        }
        st.1.mirrors.retain(|(nid, pid), _| {
            let known = summary.nodes.iter().any(|n| n.node_id == *nid);
            !known || summary.panels.iter().any(|p| p.node_id == *nid && p.panel_id == *pid)
        });
        for ((nid, pid), hs) in &mut st.1.attached {
            let ex = panel_exited(&summary, nid, pid);
            exit_updates.extend(live_handles(hs).into_iter().map(|h| (h, ex)));
        }
        st.1.attached.retain(|_, hs| !hs.is_empty());
        st.1.board = Some(summary);
    }
    for (h, ex) in exit_updates {
        h.set_exited(ex);
    }
    true
}

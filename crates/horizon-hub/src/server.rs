use std::collections::HashMap;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use horizon_sync_protocol::{
    BrowserWatchDemand, EnvelopePayload, InputStatus, LineLogBatch, MAX_SUBSCRIBED_PANELS, MAX_SYNC_TOTAL_PANELS,
    PanelSyncCursor, PanelSyncRequest, ScreenSnapshot, SetSubscription,
};

use crate::auth::AuthRateLimiter;
use crate::browser::{BrowserFrameCache, prune_browser_state};
use crate::session::{SessionSlot, ensure_cursor, run_socket};
use crate::store::{PanelHead, sql_i64};
use crate::{HubConfig, HubStore, MAX_CONCURRENT_SESSIONS, Result, unix_now_ms};

const MAX_STAGED_BATCHES: usize = 64;
const MAX_TRACKED_CURSORS: usize = MAX_SYNC_TOTAL_PANELS + MAX_SUBSCRIBED_PANELS;

pub(crate) struct HubState {
    pub(crate) store: HubStore,
    pub(crate) limiter: AuthRateLimiter,
    pub(crate) config: HubConfig,
    pub(crate) next_conn_id: u64,
    pub(crate) sessions: HashMap<u64, SessionSlot>,
    pub(crate) active_node_conn: HashMap<String, u64>,
    pub(crate) panel_heads: HashMap<(String, String), PanelHead>,
    pub(crate) staged_logs: Vec<LineLogBatch>,
    pub(crate) staged_screens: HashMap<(String, String), ScreenSnapshot>,
    pub(crate) browser_frames: BrowserFrameCache,
    pub(crate) browser_demands: HashMap<(String, String), BrowserWatchDemand>,
}

pub(crate) struct SharedHub(Mutex<HubState>);

impl SharedHub {
    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, HubState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct HubHandle {
    local_addr: SocketAddr,
    store_id: String,
    stop: Arc<AtomicBool>,
    shared: Arc<SharedHub>,
}

impl HubHandle {
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    #[must_use]
    pub fn store_id(&self) -> &str {
        &self.store_id
    }

    pub fn with_store<T>(&self, f: impl FnOnce(&mut HubStore) -> T) -> T {
        f(&mut self.shared.lock().store)
    }

    #[must_use]
    pub fn tracked_cursor_count(&self) -> usize {
        self.shared.lock().sessions.values().map(|s| s.cursors.len()).sum()
    }

    #[must_use]
    pub fn browser_frame_cache_bytes(&self) -> usize {
        self.shared.lock().browser_frames.total_bytes()
    }

    /// # Errors
    /// Returns [`HubError`] on SQLite failure.
    pub fn revoke_device(&self, device_id: &str) -> Result<bool> {
        let mut st = self.shared.lock();
        let revoked = st.store.revoke_device(device_id, unix_now_ms())?;
        if revoked {
            disconnect_revoked_slots(&mut st, |id| id == device_id);
            broadcast_board_summary(&mut st);
        }
        Ok(revoked)
    }

    pub fn stop(&self) {
        if !self.stop.swap(true, Ordering::AcqRel) {
            let mut st = self.shared.lock();
            for slot in st.sessions.values() {
                slot.disconnect.store(true, Ordering::Release);
            }
            let _ = flush_and_distribute(&mut st, unix_now_ms());
            drop(st);
            let _ = TcpStream::connect_timeout(&self.local_addr, Duration::from_millis(50));
        }
    }
}

impl Drop for HubHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// # Errors
/// Returns [`HubError`] if config validation, SQLite opening, or socket binding fails.
pub fn start_hub(config: &HubConfig) -> Result<HubHandle> {
    config.validate()?;
    let mut store = HubStore::open(&config.db_path)?;
    store.reset_presence()?;
    let panel_heads = store.load_panel_heads()?;
    let store_id = store.store_id().to_string();
    let listener = TcpListener::bind(config.bind)?;
    let local_addr = listener.local_addr()?;
    listener.set_nonblocking(false)?;

    let (stop, active_sockets) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let shared = Arc::new(SharedHub(Mutex::new(HubState {
        store,
        limiter: AuthRateLimiter::default(),
        config: config.clone(),
        next_conn_id: 1,
        sessions: HashMap::new(),
        active_node_conn: HashMap::new(),
        panel_heads,
        staged_logs: Vec::new(),
        staged_screens: HashMap::new(),
        browser_frames: BrowserFrameCache::default(),
        browser_demands: HashMap::new(),
    })));
    let (tick_hub, tick_stop, interval) = (Arc::clone(&shared), Arc::clone(&stop), config.flush_interval);
    std::thread::Builder::new()
        .name("horizon-hub-tick".into())
        .spawn(move || {
            while !tick_stop.load(Ordering::Acquire) {
                std::thread::sleep(interval);
                let _ = flush_and_distribute(&mut tick_hub.lock(), unix_now_ms());
            }
        })?;
    let (acc_hub, acc_stop) = (Arc::clone(&shared), Arc::clone(&stop));
    std::thread::Builder::new()
        .name("horizon-hub-accept".into())
        .spawn(move || {
            for incoming in listener.incoming() {
                if acc_stop.load(Ordering::Acquire) {
                    break;
                }
                let Ok(stream) = incoming else { continue };
                if active_sockets.fetch_add(1, Ordering::AcqRel) >= MAX_CONCURRENT_SESSIONS {
                    active_sockets.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let (hub, stop_flag, cnt) = (Arc::clone(&acc_hub), Arc::clone(&acc_stop), Arc::clone(&active_sockets));
                if std::thread::Builder::new()
                    .name("horizon-hub-conn".into())
                    .spawn(move || {
                        run_socket(stream, &hub, &stop_flag);
                        cnt.fetch_sub(1, Ordering::AcqRel);
                    })
                    .is_err()
                {
                    active_sockets.fetch_sub(1, Ordering::AcqRel);
                }
            }
        })?;
    Ok(HubHandle {
        local_addr,
        store_id,
        stop,
        shared,
    })
}

fn disconnect_revoked_slots(st: &mut HubState, mut is_revoked: impl FnMut(&str) -> bool) {
    for (&cid, slot) in &st.sessions {
        if is_revoked(&slot.device_id) {
            slot.disconnect.store(true, Ordering::Release);
            if let Some(nid) = &slot.node_id
                && st.active_node_conn.get(nid) == Some(&cid)
            {
                st.active_node_conn.remove(nid);
            }
        }
    }
}

pub(crate) fn refresh_panel_heads(st: &mut HubState) {
    let Ok(heads) = st.store.load_panel_heads() else { return };
    st.panel_heads = heads;
    for slot in st.sessions.values_mut() {
        slot.coalesced_screens.retain(|k, _| st.panel_heads.contains_key(k));
        slot.cursors
            .retain(|k, _| slot.visible_panels.contains(k) || st.panel_heads.contains_key(k));
    }
    prune_browser_state(st);
}

pub(crate) fn flush_and_distribute(st: &mut HubState, now_ms: u64) -> Result {
    if let Ok(revoked) = st.store.revoked_device_ids()
        && !revoked.is_empty()
    {
        disconnect_revoked_slots(st, |id| revoked.contains(id));
    }
    let (logs, screens, ret) = (
        std::mem::take(&mut st.staged_logs),
        std::mem::take(&mut st.staged_screens),
        st.config.retention,
    );
    let had_terminal_updates = !logs.is_empty() || !screens.is_empty();
    let mut by_node: HashMap<String, Vec<PanelSyncCursor>> = HashMap::new();
    for cur in st.store.flush_staged_terminal_state(&logs, &screens, ret)? {
        by_node.entry(cur.node_id.clone()).or_default().push(cur);
    }
    if had_terminal_updates {
        refresh_panel_heads(st);
    }
    for (node_id, cursors) in by_node {
        if let Some(&cid) = st.active_node_conn.get(&node_id)
            && let Some(slot) = st.sessions.get_mut(&cid)
        {
            slot.push_control(EnvelopePayload::PanelSyncRequest(PanelSyncRequest { cursors }));
        }
    }
    for expired in st.store.sweep_expired_inputs(now_ms)? {
        deliver_status_to_device(st, &expired);
    }
    Ok(())
}

pub(crate) fn stage_line_batch(st: &mut HubState, owned: Option<&str>, b: LineLogBatch, now_ms: u64) -> bool {
    let valid_end = b
        .start_line_no
        .checked_add(b.lines.len() as u64)
        .is_some_and(|e| sql_i64(e).is_ok());
    if owned != Some(b.node_id.as_str()) || sql_i64(b.epoch).is_err() || sql_i64(b.base_line_no).is_err() || !valid_end
    {
        return false;
    }
    st.staged_logs.push(b);
    if st.staged_logs.len() >= MAX_STAGED_BATCHES {
        let _ = flush_and_distribute(st, now_ms);
    }
    true
}

pub(crate) fn stage_screen_snapshot(st: &mut HubState, owned: Option<&str>, s: ScreenSnapshot) -> bool {
    if owned != Some(s.node_id.as_str()) || sql_i64(s.epoch).is_err() || sql_i64(s.screen_rev).is_err() {
        return false;
    }
    let key = (s.node_id.clone(), s.panel_id.clone());
    for slot in st.sessions.values_mut() {
        if slot.visible_panels.contains(&key)
            && slot
                .coalesced_screens
                .get(&key)
                .is_none_or(|c| (s.epoch, s.screen_rev) > (c.epoch, c.screen_rev))
        {
            slot.coalesced_screens.insert(key.clone(), s.clone());
        }
    }
    if st
        .staged_screens
        .get(&key)
        .is_none_or(|c| (s.epoch, s.screen_rev) > (c.epoch, c.screen_rev))
    {
        st.staged_screens.insert(key, s);
    }
    true
}

pub(crate) fn apply_subscription(st: &mut HubState, conn_id: u64, sub: SetSubscription) {
    let Some(slot) = st.sessions.get_mut(&conn_id) else {
        return;
    };
    slot.visible_panels = sub
        .visible_panels
        .into_iter()
        .map(|r| (r.node_id, r.panel_id))
        .collect();
    slot.coalesced_screens.retain(|k, _| slot.visible_panels.contains(k));
    slot.cursors.retain(|k, _| slot.visible_panels.contains(k));
    for key in slot.visible_panels.clone() {
        let _ = ensure_cursor(&mut slot.cursors, &key);
    }
    upsert_bounded_cursors(&st.panel_heads, slot, sub.cursors);
}

pub(crate) fn apply_panel_sync_request(st: &mut HubState, conn_id: u64, req: PanelSyncRequest) {
    let Some(slot) = st.sessions.get_mut(&conn_id) else {
        return;
    };
    upsert_bounded_cursors(&st.panel_heads, slot, req.cursors);
}

fn upsert_bounded_cursors(
    heads: &HashMap<(String, String), PanelHead>,
    slot: &mut SessionSlot,
    cursors: Vec<PanelSyncCursor>,
) {
    for cur in cursors {
        let key = (cur.node_id.clone(), cur.panel_id.clone());
        let is_vis = slot.visible_panels.contains(&key);
        if !is_vis && !heads.contains_key(&key) {
            continue;
        }
        if !slot.cursors.contains_key(&key) && slot.cursors.len() >= MAX_TRACKED_CURSORS {
            if !is_vis {
                continue;
            }
            if let Some(evict) = slot.cursors.keys().find(|k| !slot.visible_panels.contains(*k)).cloned() {
                slot.cursors.remove(&evict);
            }
        }
        slot.cursors.insert(key, cur);
    }
}

pub(crate) fn dispatch_pending_inputs_to_node(st: &mut HubState, node_id: &str, now_ms: u64) {
    let _ = flush_and_distribute(st, now_ms);
    let Some(&cid) = st.active_node_conn.get(node_id) else {
        return;
    };
    let Ok(pending) = st.store.pending_inputs_for_node(node_id, now_ms) else {
        return;
    };
    let Some(slot) = st.sessions.get_mut(&cid) else { return };
    for inp in pending {
        if slot.dispatched_inputs.insert((inp.device_id.clone(), inp.input_seq)) {
            slot.push_control(EnvelopePayload::ClientInput(inp));
        }
    }
}

pub(crate) fn deliver_status_to_device(st: &mut HubState, status: &InputStatus) {
    let mut delivered = false;
    for slot in st.sessions.values_mut() {
        if slot.device_id == status.device_id && slot.node_id.is_none() {
            slot.push_control(EnvelopePayload::InputStatus(status.clone()));
            delivered = true;
        }
    }
    if delivered {
        let _ = st.store.mark_status_delivered(&status.device_id, status.input_seq);
    }
}

pub(crate) fn broadcast_board_summary(st: &mut HubState) {
    let Ok(summary) = st.store.board_summary() else { return };
    for slot in st.sessions.values_mut() {
        slot.push_control(EnvelopePayload::BoardSummary(summary.clone()));
    }
}

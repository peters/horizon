use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BoardAction, BoardActionKind, BrowserEngine, BrowserWatchDemand, CAPABILITY_BROWSER_ENGINE_V1,
    CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1, CAPABILITY_INPUT_SUBMIT_V1, CAPABILITY_PANEL_RESTART_V1, ClientInput,
    ClientInputPayload, DeviceRole, DeviceWatchDemand, EnvelopePayload, InputOutcome, InputStatus, LineLogBatch,
    MAX_SUBSCRIBED_PANELS, MAX_SYNC_TOTAL_PANELS, PanelSyncCursor, PanelSyncRequest, ScreenSnapshot, SetSubscription,
};

use crate::auth::AuthRateLimiter;
use crate::browser::{BrowserFrameCache, prune_browser_state};
use crate::conversation::{
    ConversationRelayState, flush_all_pending_conversation_control,
    on_device_revoked as on_conversation_device_revoked, on_node_disconnect as on_conversation_node_disconnect,
    prune_conversation_state, sweep_expired_file_relays, sweep_expired_picture_relays,
};
use crate::device::{DeviceFrameCache, PanelKeyFrameState, prune_device_state};
use crate::folder_list::{
    FolderListRelayState, on_device_revoked as on_folder_list_device_revoked,
    on_node_disconnect as on_folder_list_node_disconnect, sweep_expired_folder_lists,
};
use crate::network_share::{
    NetworkShareState, NetworkShareStatus, NetworkStream, NetworkStreamOpenError,
    on_device_revoked as on_network_share_device_revoked, open_network_stream as open_network_stream_impl,
    stop_network_share_locked, sweep_expired_network_streams,
};
use crate::panel_file::{
    PanelFileRelayState, on_device_revoked, on_node_disconnect as on_panel_file_node_disconnect,
    sweep_expired_panel_files,
};
use crate::repo_clone::{
    RepoCloneRelayState, on_device_revoked as on_repo_clone_device_revoked,
    on_node_disconnect as on_repo_clone_node_disconnect, sweep_expired_repo_clones,
};
use crate::session::{PanelCursor, SessionSlot, ensure_cursor, run_socket};
use crate::store::{PanelHead, sql_i64};
use crate::{HubConfig, HubDeviceStatus, HubStore, IssuedPairingCode, MAX_CONCURRENT_SESSIONS, Result, unix_now_ms};

const MAX_STAGED_BATCHES: usize = 64;
const MAX_TRACKED_CURSORS: usize = MAX_SYNC_TOTAL_PANELS + MAX_SUBSCRIBED_PANELS;
const ACCEPT_RETRY_BACKOFF: Duration = Duration::from_millis(50);
const WAKE_TOKEN: mio::Token = mio::Token(usize::MAX);
const UNSUPPORTED_BROWSER_ENGINE_DETAIL: &str = "home does not support browser engine choice";
const UNSUPPORTED_PANEL_RESTART_DETAIL: &str = "home does not support panel restart";
const UNSUPPORTED_WAITING_QUESTIONS_DETAIL: &str = "home does not open waiting questions";
const UNSUPPORTED_INPUT_SUBMIT_DETAIL: &str = "home does not take a message and its Enter in one input";

pub(crate) struct HubState {
    pub(crate) store: HubStore,
    pub(crate) limiter: AuthRateLimiter,
    pub(crate) config: HubConfig,
    pub(crate) next_conn_id: u64,
    pub(crate) sessions: HashMap<u64, SessionSlot>,
    pub(crate) active_node_conn: HashMap<String, u64>,
    pub(crate) node_health: HashMap<String, horizon_sync_protocol::HomeHealth>,
    pub(crate) panel_heads: HashMap<(String, String), PanelHead>,
    pub(crate) staged_logs: Vec<LineLogBatch>,
    pub(crate) staged_screens: HashMap<(String, String), ScreenSnapshot>,
    pub(crate) browser_frames: BrowserFrameCache,
    pub(crate) browser_demands: HashMap<(String, String), BrowserWatchDemand>,
    pub(crate) browser_key_frames: HashMap<(String, String), PanelKeyFrameState>,
    pub(crate) device_frames: DeviceFrameCache,
    pub(crate) device_demands: HashMap<(String, String), DeviceWatchDemand>,
    pub(crate) device_key_frames: HashMap<(String, String), PanelKeyFrameState>,
    pub(crate) panel_files: PanelFileRelayState,
    pub(crate) direct_desktops: crate::device::direct::Grants,
    pub(crate) folder_lists: FolderListRelayState,
    pub(crate) network_share: NetworkShareState,
    pub(crate) conversations: ConversationRelayState,
    pub(crate) repo_clones: RepoCloneRelayState,
}

pub(crate) struct SharedHub {
    state: Mutex<HubState>,
    online_devices: Mutex<Vec<String>>,
    present_devices: Mutex<Vec<String>>,
}

impl SharedHub {
    fn new(state: HubState) -> Self {
        Self {
            state: Mutex::new(state),
            online_devices: Mutex::new(Vec::new()),
            present_devices: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn refresh_online_devices(&self, st: &HubState) {
        let mut ids: Vec<String> = st
            .sessions
            .values()
            .filter(|s| !s.disconnect.load(Ordering::Acquire))
            .map(|s| s.device_id.clone())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        *self.online_devices.lock().unwrap_or_else(PoisonError::into_inner) = ids;
        *self.present_devices.lock().unwrap_or_else(PoisonError::into_inner) =
            crate::push_target::present_device_ids(st);
    }
}

#[derive(Default)]
struct ActiveSockets {
    count: AtomicUsize,
    zero_lock: Mutex<()>,
    zero_cv: Condvar,
}

impl ActiveSockets {
    fn try_acquire(&self) -> bool {
        if self.count.fetch_add(1, Ordering::AcqRel) >= MAX_CONCURRENT_SESSIONS {
            self.release();
            return false;
        }
        true
    }

    fn release(&self) {
        if self.count.fetch_sub(1, Ordering::AcqRel) == 1 {
            let _guard = self.zero_lock.lock().unwrap_or_else(PoisonError::into_inner);
            self.zero_cv.notify_all();
        }
    }

    fn wait_zero(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self.zero_lock.lock().unwrap_or_else(PoisonError::into_inner);
        while self.count.load(Ordering::Acquire) > 0 {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            let (next_guard, _) = self
                .zero_cv
                .wait_timeout(guard, rem)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next_guard;
        }
        true
    }
}

pub struct HubHandle {
    local_addrs: Vec<SocketAddr>,
    store_id: String,
    stop: Arc<AtomicBool>,
    accept_waker: Arc<mio::Waker>,
    tick_wake: Arc<(Mutex<()>, Condvar)>,
    active_sockets: Arc<ActiveSockets>,
    worker_joins: Mutex<Vec<JoinHandle<()>>>,
    shared: Arc<SharedHub>,
}

impl HubHandle {
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addrs[0]
    }

    #[must_use]
    pub fn local_addrs(&self) -> &[SocketAddr] {
        &self.local_addrs
    }

    #[must_use]
    pub fn store_id(&self) -> &str {
        &self.store_id
    }

    pub fn with_store<T>(&self, f: impl FnOnce(&mut HubStore) -> T) -> T {
        f(&mut self.shared.lock().store)
    }

    #[cfg(test)]
    pub(crate) fn shared(&self) -> &Arc<SharedHub> {
        &self.shared
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn received_conversation_frame_count(&self) -> usize {
        self.shared.lock().conversations.received_frame_count()
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn received_home_conversation_frame_count(&self) -> usize {
        self.shared.lock().conversations.received_home_frame_count()
    }

    #[must_use]
    pub fn tracked_cursor_count(&self) -> usize {
        self.shared.lock().sessions.values().map(|s| s.cursors.len()).sum()
    }

    #[must_use]
    pub fn browser_frame_cache_bytes(&self) -> usize {
        self.shared.lock().browser_frames.total_bytes()
    }

    #[must_use]
    pub fn device_frame_cache_bytes(&self) -> usize {
        self.shared.lock().device_frames.total_bytes()
    }

    /// Look up the sanitized `(client_software, client_version)` of the session that originated
    /// an active panel-file relay (`relay_request_id`), for home-side diagnostic logs only.
    #[must_use]
    pub fn panel_file_relay_client(&self, relay_request_id: u64) -> Option<(String, String)> {
        self.shared.lock().panel_files.relay_client(relay_request_id)
    }

    /// Pause or resume outbound draining for all active sessions of `device_id`.
    ///
    /// Returns the number of matching sessions updated. Intended for integration tests that
    /// exercise bounded outbound queues under controlled receiver backpressure.
    #[doc(hidden)]
    pub fn set_device_outbound_paused(&self, device_id: &str, paused: bool) -> usize {
        let mut st = self.shared.lock();
        let mut updated = 0usize;
        for slot in st.sessions.values_mut() {
            if slot.device_id == device_id {
                slot.outbound_paused = paused;
                if !paused {
                    slot.wake();
                }
                updated += 1;
            }
        }
        updated
    }

    /// Whether a person uses `device_id` now, or any away device when it is `None` (I/O-free snapshot).
    /// A session that only refreshes push state does not count.
    #[must_use]
    pub fn away_device_present(&self, device_id: Option<&str>) -> bool {
        let present = self
            .shared
            .present_devices
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        device_id.map_or(!present.is_empty(), |wanted| present.iter().any(|id| id == wanted))
    }

    /// Count distinct online connected devices from the I/O-free in-memory snapshot, excluding `excluded_device_id`.
    #[must_use]
    pub fn online_device_count_excluding(&self, excluded_device_id: &str) -> usize {
        self.try_online_device_count_excluding(excluded_device_id)
            .unwrap_or_else(|| {
                self.shared
                    .online_devices
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .iter()
                    .filter(|id| id.as_str() != excluded_device_id)
                    .count()
            })
    }

    /// Non-blocking snapshot count for UI callers (`None` only if the in-memory list is mid-update).
    #[must_use]
    pub fn try_online_device_count_excluding(&self, excluded_device_id: &str) -> Option<usize> {
        self.shared
            .online_devices
            .try_lock()
            .ok()
            .map(|ids| ids.iter().filter(|id| id.as_str() != excluded_device_id).count())
    }

    /// # Errors
    /// Returns [`HubError`] on SQLite failure.
    pub fn devices(&self) -> Result<Vec<HubDeviceStatus>> {
        let st = self.shared.lock();
        let online_ids: HashSet<&str> = st
            .sessions
            .values()
            .filter(|s| !s.disconnect.load(Ordering::Acquire))
            .map(|s| s.device_id.as_str())
            .collect();
        let mut out = Vec::new();
        for d in st.store.list_devices()? {
            if d.revoked_at_ms.is_none() {
                let online = online_ids.contains(d.device_id.as_str());
                out.push(HubDeviceStatus {
                    device_id: d.device_id,
                    display_name: d.display_name,
                    role: d.role,
                    node_id: d.node_id,
                    online,
                    created_at_ms: d.created_at_ms,
                    last_seen_ms: d.last_seen_ms,
                });
            }
        }
        Ok(out)
    }

    /// # Errors
    /// Returns [`HubError`] if role/node validation fails, active pairing code cap is exceeded, or SQLite fails.
    pub fn create_pairing_code(
        &self,
        role: DeviceRole,
        node_id: &str,
        ttl_ms: u64,
        cancel_existing_active: bool,
    ) -> Result<IssuedPairingCode> {
        let mut st = self.shared.lock();
        st.store
            .create_pairing_code_with_options(role, node_id, ttl_ms, unix_now_ms(), cancel_existing_active)
    }

    /// # Errors
    /// Returns [`HubError`] on SQLite failure.
    pub fn revoke_device(&self, device_id: &str) -> Result<bool> {
        let mut st = self.shared.lock();
        revoke_device_locked(&mut st, &self.shared, device_id, unix_now_ms())
    }

    /// Return the currently active away-device network share, if any.
    #[must_use]
    pub fn network_share_status(&self) -> Option<NetworkShareStatus> {
        self.shared.lock().network_share.status()
    }

    /// End the currently active away-device network share from the home and close all its streams.
    pub fn stop_network_share(&self) -> bool {
        let mut st = self.shared.lock();
        stop_network_share_locked(&mut st, "home_stopped")
    }

    /// Open a TCP stream to `(host, port)` through the currently active sharing away device.
    ///
    /// # Errors
    /// Returns [`NetworkStreamOpenError`] when no share is active, the target is invalid or out of scope,
    /// the stream limit is reached, the share ends, or the device refuses or times out the connection.
    pub fn open_network_stream(
        &self,
        host: &str,
        port: u16,
    ) -> std::result::Result<NetworkStream, NetworkStreamOpenError> {
        open_network_stream_impl(&self.shared, host, port)
    }

    /// Coalesces and broadcasts an updated `PushAlertState` to every connected
    /// away session that negotiated `push-target-v1`.
    pub fn broadcast_push_alert_state(&self, state: &horizon_sync_protocol::PushAlertState) -> usize {
        let mut st = self.shared.lock();
        crate::push_target::broadcast(&mut st, state)
    }

    pub fn stop_with_timeout(&self, timeout: Duration) -> bool {
        let started = Instant::now();
        self.signal_and_join_listeners();
        self.active_sockets.wait_zero(timeout.saturating_sub(started.elapsed()))
    }

    pub fn stop(&self) {
        let _ = self.stop_with_timeout(Duration::from_millis(100));
    }

    fn signal_and_join_listeners(&self) {
        if !self.stop.swap(true, Ordering::AcqRel) {
            let mut st = self.shared.lock();
            for slot in st.sessions.values() {
                slot.disconnect.store(true, Ordering::Release);
                slot.wake();
            }
            stop_network_share_locked(&mut st, "hub_stopped");
            self.shared.refresh_online_devices(&st);
            let _ = flush_and_distribute(&mut st, unix_now_ms());
            drop(st);
            let _ = self.accept_waker.wake();
            let _guard = self.tick_wake.0.lock().unwrap_or_else(PoisonError::into_inner);
            self.tick_wake.1.notify_all();
        }
        let joins: Vec<_> = self
            .worker_joins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect();
        for join in joins {
            let _ = join.join();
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
    let (listeners, local_addrs) = bind_hub_listeners(config)?;
    let poll = mio::Poll::new()?;
    let accept_waker = Arc::new(mio::Waker::new(poll.registry(), WAKE_TOKEN)?);
    let mut mio_listeners = Vec::with_capacity(listeners.len());
    for (idx, listener) in listeners.iter().enumerate() {
        let mut mio_listener = mio::net::TcpListener::from_std(listener.try_clone()?);
        poll.registry()
            .register(&mut mio_listener, mio::Token(idx), mio::Interest::READABLE)?;
        mio_listeners.push(mio_listener);
    }

    let stop = Arc::new(AtomicBool::new(false));
    let tick_wake = Arc::new((Mutex::new(()), Condvar::new()));
    let active_sockets = Arc::new(ActiveSockets::default());
    let shared = Arc::new(SharedHub::new(HubState {
        store,
        limiter: AuthRateLimiter::default(),
        config: config.clone(),
        next_conn_id: 1,
        sessions: HashMap::new(),
        active_node_conn: HashMap::new(),
        node_health: HashMap::new(),
        panel_heads,
        staged_logs: Vec::new(),
        staged_screens: HashMap::new(),
        browser_frames: BrowserFrameCache::default(),
        browser_demands: HashMap::new(),
        browser_key_frames: HashMap::new(),
        device_frames: DeviceFrameCache::default(),
        device_demands: HashMap::new(),
        device_key_frames: HashMap::new(),
        panel_files: PanelFileRelayState::default(),
        direct_desktops: crate::device::direct::Grants::default(),
        folder_lists: FolderListRelayState::default(),
        network_share: NetworkShareState::default(),
        conversations: ConversationRelayState::default(),
        repo_clones: RepoCloneRelayState::default(),
    }));
    let mut worker_joins = Vec::with_capacity(2);
    let (tick_hub, tick_stop, tick_cv, interval) = (
        Arc::clone(&shared),
        Arc::clone(&stop),
        Arc::clone(&tick_wake),
        config.flush_interval,
    );
    worker_joins.push(
        std::thread::Builder::new()
            .name("horizon-hub-tick".into())
            .spawn(move || {
                while !tick_stop.load(Ordering::Acquire) {
                    let g = tick_cv.0.lock().unwrap_or_else(PoisonError::into_inner);
                    if !tick_stop.load(Ordering::Acquire) {
                        let _ = tick_cv
                            .1
                            .wait_timeout(g, interval)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                    let mut st = tick_hub.lock();
                    let _ = flush_and_distribute(&mut st, unix_now_ms());
                    tick_hub.refresh_online_devices(&st);
                }
            })?,
    );
    let (acc_hub, acc_stop, acc_cnt) = (Arc::clone(&shared), Arc::clone(&stop), Arc::clone(&active_sockets));
    let accept_join = match std::thread::Builder::new()
        .name("horizon-hub-accept".into())
        .spawn(move || run_accept_loop(poll, &listeners, &mio_listeners, &acc_hub, &acc_stop, &acc_cnt))
    {
        Ok(join) => join,
        Err(err) => {
            stop.store(true, Ordering::Release);
            let guard = tick_wake.0.lock().unwrap_or_else(PoisonError::into_inner);
            tick_wake.1.notify_all();
            drop(guard);
            for join in worker_joins {
                let _ = join.join();
            }
            return Err(err.into());
        }
    };
    worker_joins.push(accept_join);
    Ok(HubHandle {
        local_addrs,
        store_id,
        stop,
        accept_waker,
        tick_wake,
        active_sockets,
        worker_joins: Mutex::new(worker_joins),
        shared,
    })
}

fn run_accept_loop(
    mut poll: mio::Poll,
    listeners: &[TcpListener],
    _mio_listeners: &[mio::net::TcpListener],
    shared: &Arc<SharedHub>,
    stop: &Arc<AtomicBool>,
    active_sockets: &Arc<ActiveSockets>,
) {
    let mut events = mio::Events::with_capacity(64);
    let mut retry_after_error = drain_all_listeners(listeners, shared, stop, active_sockets);
    while !stop.load(Ordering::Acquire) {
        let retry_due = retry_after_error;
        let timeout = retry_due.then_some(ACCEPT_RETRY_BACKOFF);
        retry_after_error = false;
        match poll.poll(&mut events, timeout) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => {
                retry_after_error = true;
                continue;
            }
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
        if retry_due && events.is_empty() {
            retry_after_error = drain_all_listeners(listeners, shared, stop, active_sockets);
            continue;
        }
        for event in &events {
            if event.token() == WAKE_TOKEN {
                continue;
            }
            if let Some(listener) = listeners.get(event.token().0)
                && !drain_listener(listener, shared, stop, active_sockets)
            {
                retry_after_error = true;
            }
        }
    }
}

fn drain_all_listeners(
    listeners: &[TcpListener],
    shared: &Arc<SharedHub>,
    stop: &Arc<AtomicBool>,
    active_sockets: &Arc<ActiveSockets>,
) -> bool {
    let mut needs_retry = false;
    for listener in listeners {
        if !drain_listener(listener, shared, stop, active_sockets) {
            needs_retry = true;
        }
    }
    needs_retry
}

fn drain_listener(
    listener: &TcpListener,
    shared: &Arc<SharedHub>,
    stop: &Arc<AtomicBool>,
    active_sockets: &Arc<ActiveSockets>,
) -> bool {
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                if stop.load(Ordering::Acquire) {
                    return true;
                }
                if stream.set_nonblocking(false).is_err() || !active_sockets.try_acquire() {
                    continue;
                }
                let (hub, stop_flag, cnt) = (Arc::clone(shared), Arc::clone(stop), Arc::clone(active_sockets));
                if std::thread::Builder::new()
                    .name("horizon-hub-conn".into())
                    .spawn(move || {
                        run_socket(stream, &hub, &stop_flag);
                        cnt.release();
                    })
                    .is_err()
                {
                    active_sockets.release();
                }
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => return true,
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::Interrupted | ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset
                ) => {}
            Err(_) => return false,
        }
    }
    true
}

fn bind_hub_listeners(config: &HubConfig) -> Result<(Vec<TcpListener>, Vec<SocketAddr>)> {
    let mut requested = Vec::new();
    if config.bind_addrs.is_empty() {
        requested.push(config.bind);
    } else {
        for &addr in &config.bind_addrs {
            if !requested.contains(&addr) {
                requested.push(addr);
            }
        }
    }
    let max_attempts = if requested.len() > 1 && requested[0].port() == 0 {
        8
    } else {
        1
    };
    for attempt in 0..max_attempts {
        let first = TcpListener::bind(requested[0])?;
        let first_addr = first.local_addr()?;
        first.set_nonblocking(true)?;
        let mut listeners = vec![first];
        let mut local_addrs = vec![first_addr];
        let mut retry = false;
        for &req in &requested[1..] {
            let target = if req.port() == 0 {
                SocketAddr::new(req.ip(), first_addr.port())
            } else {
                req
            };
            if local_addrs.contains(&target) {
                continue;
            }
            match TcpListener::bind(target) {
                Ok(listener) => {
                    let actual = listener.local_addr()?;
                    listener.set_nonblocking(true)?;
                    listeners.push(listener);
                    local_addrs.push(actual);
                }
                Err(err) if req.port() == 0 && err.kind() == ErrorKind::AddrInUse && attempt + 1 < max_attempts => {
                    retry = true;
                    break;
                }
                Err(err) => return Err(err.into()),
            }
        }
        if !retry {
            return Ok((listeners, local_addrs));
        }
    }
    Err(std::io::Error::new(ErrorKind::AddrInUse, "unable to bind matching ephemeral port").into())
}

/// Revoke `device_id` in SQLite and disconnect all of its live sessions under the hub lock.
pub(crate) fn revoke_device_locked(
    st: &mut HubState,
    shared: &SharedHub,
    device_id: &str,
    now_ms: u64,
) -> Result<bool> {
    let revoked = st.store.revoke_device(device_id, now_ms)?;
    if revoked {
        finish_revocation(st, shared, device_id);
    }
    Ok(revoked)
}

fn finish_revocation(st: &mut HubState, shared: &SharedHub, device_id: &str) {
    disconnect_device_slots(st, |id| id == device_id);
    on_repo_clone_device_revoked(st, device_id);
    shared.refresh_online_devices(st);
    broadcast_board_summary(st);
}

pub(crate) fn finish_replacement(st: &mut HubState, shared: &SharedHub, device_id: &str) {
    // Drop work still in the hub. Frames that already left for a node cannot be recalled.
    for slot in st.sessions.values_mut().filter(|slot| slot.node_id.is_some()) {
        slot.control_queue.retain(
            |env| !matches!(&env.payload, Some(EnvelopePayload::ClientInput(input)) if input.device_id == device_id),
        );
        slot.dispatched_inputs.retain(|(id, _)| id != device_id);
    }
    finish_revocation(st, shared, device_id);
}

/// Close the sessions that the earlier token of `device_id` opened, after a pairing code replaced it.
pub(crate) fn disconnect_device_sessions(st: &mut HubState, shared: &SharedHub, device_id: &str) {
    if st.sessions.values().any(|slot| slot.device_id == device_id) {
        disconnect_device_slots(st, |id| id == device_id);
        shared.refresh_online_devices(st);
    }
}

fn disconnect_device_slots(st: &mut HubState, mut is_target: impl FnMut(&str) -> bool) {
    let mut device_ids = Vec::new();
    let mut node_ids = Vec::new();
    for (&cid, slot) in &st.sessions {
        if is_target(&slot.device_id) {
            slot.disconnect.store(true, Ordering::Release);
            slot.wake();
            device_ids.push(slot.device_id.clone());
            if let Some(nid) = &slot.node_id
                && st.active_node_conn.get(nid) == Some(&cid)
            {
                st.active_node_conn.remove(nid);
                node_ids.push(nid.clone());
            }
        }
    }
    crate::device::direct::sweep(st, Instant::now());
    for dev_id in device_ids {
        on_device_revoked(st, &dev_id);
        on_folder_list_device_revoked(st, &dev_id);
        on_network_share_device_revoked(st, &dev_id);
        on_conversation_device_revoked(st, &dev_id);
        on_repo_clone_device_revoked(st, &dev_id);
    }
    // The session cleanup later skips these nodes, because they are no longer active.
    for nid in node_ids {
        crate::node_health::on_node_disconnect(st, &nid);
        on_panel_file_node_disconnect(st, &nid);
        on_folder_list_node_disconnect(st, &nid);
        on_conversation_node_disconnect(st, &nid);
        on_repo_clone_node_disconnect(st, &nid);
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
    prune_device_state(st);
    prune_conversation_state(st);
}

pub(crate) fn flush_and_distribute(st: &mut HubState, now_ms: u64) -> Result {
    if let Ok(revoked) = st.store.revoked_device_ids()
        && !revoked.is_empty()
    {
        disconnect_device_slots(st, |id| revoked.contains(id));
        for dev_id in &revoked {
            on_repo_clone_device_revoked(st, dev_id);
        }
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
        for slot in st.sessions.values() {
            if slot.node_id.is_none() && (!slot.visible_panels.is_empty() || !slot.cursors.is_empty()) {
                slot.wake();
            }
        }
    }
    for (node_id, cursors) in by_node {
        if let Some(&cid) = st.active_node_conn.get(&node_id)
            && let Some(slot) = st.sessions.get_mut(&cid)
        {
            slot.push_control(EnvelopePayload::PanelSyncRequest(PanelSyncRequest { cursors }));
        }
    }
    for expired in st.store.sweep_expired_inputs(now_ms)? {
        offer_status_to_device(st, &expired);
    }
    let now = Instant::now();
    sweep_expired_panel_files(st, now);
    crate::device::direct::sweep(st, now);
    sweep_expired_folder_lists(st, now);
    sweep_expired_repo_clones(st, now);
    sweep_expired_network_streams(st, now);
    sweep_expired_picture_relays(st, now);
    sweep_expired_file_relays(st, now);
    flush_all_pending_conversation_control(st);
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
            slot.wake();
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
    let mut cursors = req.cursors;
    cursors.retain(|cur| {
        let key = (cur.node_id.clone(), cur.panel_id.clone());
        let head = st.panel_heads.get(&key).copied();
        let known = slot.cursors.get_mut(&key);
        !known.is_some_and(|known| known.confirms(cur, head))
    });
    upsert_bounded_cursors(&st.panel_heads, slot, cursors);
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
        slot.cursors.insert(key, PanelCursor::from_request(cur));
    }
}

/// The capability that a home node must advertise before the hub forwards an
/// input to it, and the result that the device gets otherwise.
struct NodeRequirement {
    capability: &'static str,
    outcome: InputOutcome,
    detail: &'static str,
}

impl NodeRequirement {
    const fn or_refused(capability: &'static str, detail: &'static str) -> Self {
        Self {
            capability,
            outcome: InputOutcome::Refused,
            detail,
        }
    }
}

fn required_node_capability(inp: &ClientInput) -> Option<NodeRequirement> {
    let action = match inp.payload.as_ref() {
        Some(ClientInputPayload::BoardAction(BoardAction { action: Some(action) })) => action,
        Some(ClientInputPayload::OpenWaitingQuestions(_)) => {
            return Some(NodeRequirement::or_refused(
                CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1,
                UNSUPPORTED_WAITING_QUESTIONS_DETAIL,
            ));
        }
        // An older home does not know the mark. It would type the text and report it as delivered without the Enter.
        Some(ClientInputPayload::RawBytes(_)) if inp.submit => {
            return Some(NodeRequirement {
                capability: CAPABILITY_INPUT_SUBMIT_V1,
                outcome: InputOutcome::SubmitUnsupported,
                detail: UNSUPPORTED_INPUT_SUBMIT_DETAIL,
            });
        }
        _ => return None,
    };
    let (capability, detail) = match action {
        BoardActionKind::CreatePanel(action) if action.browser_engine != BrowserEngine::Unspecified as i32 => {
            (CAPABILITY_BROWSER_ENGINE_V1, UNSUPPORTED_BROWSER_ENGINE_DETAIL)
        }
        BoardActionKind::SetBrowserEngine(_) => (CAPABILITY_BROWSER_ENGINE_V1, UNSUPPORTED_BROWSER_ENGINE_DETAIL),
        BoardActionKind::RestartPanel(_) => (CAPABILITY_PANEL_RESTART_V1, UNSUPPORTED_PANEL_RESTART_DETAIL),
        _ => return None,
    };
    Some(NodeRequirement::or_refused(capability, detail))
}

pub(crate) fn dispatch_pending_inputs_to_node(st: &mut HubState, node_id: &str, now_ms: u64) {
    let _ = flush_and_distribute(st, now_ms);
    let Some(&cid) = st.active_node_conn.get(node_id) else {
        return;
    };
    let Ok(pending) = st.store.pending_inputs_for_node(node_id, now_ms) else {
        return;
    };
    for inp in pending {
        let Some(slot) = st.sessions.get_mut(&cid) else {
            return;
        };
        // Older hubs can leave unexpired desktop actions in SQLite across an upgrade.
        let refusal = if horizon_sync_protocol::is_conversation_desktop_id(&inp.target_panel_id) {
            Some((InputOutcome::Refused, "desktop sharing requires a direct connection"))
        } else {
            required_node_capability(&inp)
                .filter(|required| !slot.capabilities.contains(required.capability))
                .map(|required| (required.outcome, required.detail))
        };
        if let Some((outcome, detail)) = refusal {
            let status = InputStatus {
                device_id: inp.device_id,
                input_seq: inp.input_seq,
                outcome: outcome as i32,
                detail: detail.into(),
            };
            if let Ok(Some(recorded)) = st.store.record_input_status(node_id, &status) {
                offer_status_to_device(st, &recorded);
            }
            continue;
        }
        if slot.dispatched_inputs.insert((inp.device_id.clone(), inp.input_seq)) {
            slot.push_control(EnvelopePayload::ClientInput(inp));
        }
    }
}

pub(crate) fn offer_status_to_device(st: &mut HubState, status: &InputStatus) {
    for slot in st.sessions.values_mut() {
        if slot.device_id == status.device_id && slot.node_id.is_none() {
            slot.offer_input_status(status.input_seq);
        }
    }
}

pub(crate) fn broadcast_board_summary(st: &mut HubState) {
    let Some(summary) = crate::node_health::board_summary_with_health(st) else {
        return;
    };
    for slot in st.sessions.values_mut() {
        slot.push_board(summary.clone());
    }
}

/// The connection of a client does not change the board, so only its own session gets it.
pub(crate) fn send_board_summary(st: &mut HubState, conn_id: u64) {
    if st.sessions.contains_key(&conn_id)
        && let Some(summary) = crate::node_health::board_summary_with_health(st)
        && let Some(slot) = st.sessions.get_mut(&conn_id)
    {
        slot.push_board(summary);
    }
}

mod browser_video;
mod connection;
mod conversation;
mod conversation_file_client;
mod conversation_files;
mod conversation_history;
mod conversation_pictures;
mod dead_link;
mod folder_list;
mod home_settings;
pub use self::home_settings::{HomeSettingsError, HomeSettingsPending};
mod input_receipt;
use self::input_receipt::enqueue_mem_raw_chunks;
pub use self::input_receipt::{SyncInputDelivery, SyncInputDispatch, SyncInputReceipt};
mod message_submit;
pub use self::message_submit::SyncSubmitResult;
mod node_health;
pub use self::node_health::HomeHealthWake;
mod offline_history;
mod panel_files;
mod question_answer;
pub use self::question_answer::SyncAnswerResult;
mod queued_questions;
mod repo_clone;
mod screen_decision;
mod simulated_link;

use self::connection::{expire_records, sync_view};
pub use self::conversation_file_client::{
    CONVERSATION_FILE_CLIENT_IDLE_TIMEOUT, CONVERSATION_FILE_CLIENT_QUEUE_CAPACITY,
    CONVERSATION_FILE_CLIENT_TOTAL_TIMEOUT, ConversationFileEvent, ConversationFileFetchError,
    ConversationFileFetchHandle, ConversationFileFetchRequest, ConversationFileWake,
};
pub use self::conversation_pictures::{
    AwayPictureBoxSource, AwayPictureContent, AwayPictureContentAction, AwayPictureContentEvent,
    AwayPictureContentTransition, CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT, CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT,
    ConversationPictureAbortReason, ConversationPictureClientHandle, ConversationPictureDelivery,
    ConversationPictureFetchRequest, ConversationPictureRequestRefusal, ConversationPictureResult,
    MAX_OUTBOUND_PICTURE_FRAMES, away_picture_content_transition,
};
pub use self::dead_link::{
    DEAD_LINK_PROBE_RTT_MULTIPLIER, DEAD_LINK_REASON_MESSAGE, DeadLinkReason, MAX_ACK_PROBE_AFTER, MIN_ACK_PROBE_AFTER,
};
pub(crate) use self::simulated_link::{ActiveSimulatedLink, open_sub_tcp_stream};
pub use self::simulated_link::{
    MAX_SCHEDULE_STEPS, ScheduleStep, ScheduleStepStatus, SimulatedLinkRequest, SimulatedLinkStatus,
};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    Attention, BROWSER_ACTION_MAX_TTL_MS, BoardSummary, BrowserWatchTarget, CLIENT_INSTANCE_BYTES, ClientInput,
    ClientInputPayload, DEFAULT_DEVICE_ACTION_TTL_MS, DEFAULT_INPUT_TTL_MS, DeviceAction, DeviceFrame, DeviceRole,
    DeviceWatch, DeviceWatchTarget, EnvelopePayload, MAX_BROWSER_FPS, MAX_BROWSER_QUALITY, MAX_BROWSER_VIEWPORT_HEIGHT,
    MAX_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_WATCH_TARGETS, MAX_PENDING_INPUTS_PER_DEVICE, MAX_SCROLLBACK_PAGE_LIMIT,
    MAX_SUBSCRIBED_PANELS, MIN_BROWSER_FPS, MIN_BROWSER_QUALITY, MIN_BROWSER_VIEWPORT_HEIGHT,
    MIN_BROWSER_VIEWPORT_WIDTH, PanelMirrorState, PanelRef, ProtocolValidationError, RetentionPolicy,
    ScrollbackPageRequest, SetSubscription, validate_sync_id,
};
use zeroize::Zeroizing;

use super::browser::{SyncBrowserMirrorHandle, WeakBrowserMirrorHandle};
use super::cache::{DismissedOp, MAX_DISMISSED_PANELS, StagedInput, prepare_input};
use super::device::{
    clamp_device_watch_targets, collect_device_meta_updates, deliver_decoded_device_frame, live_device_handles,
    remote_device_meta,
};
use super::ws_poll::WsWakeSlot;
use super::{
    PubResult, SyncConnectionFailure, SyncError, SyncInputRecord, SyncMirrorHandle, SyncSubscriberAuth,
    SyncSubscriberCache, SyncSubscriberConfig, classify_protocol_error, classify_subscriber_failure, connect_sub_ws,
    next_backoff_delay, send_payload,
};
use crate::current_unix_millis;
use crate::device::{SyncDeviceMirrorHandle, WeakDeviceMirrorHandle};
use crate::terminal::{MirrorInputKind as InputKind, WeakMirrorHandle};

#[derive(Clone)]
pub(crate) struct SubConnectOpts<'a> {
    pub(crate) known: &'a str,
    pub(crate) browser_video: bool,
    pub(crate) simulated_link: Option<ActiveSimulatedLink>,
    pub(crate) client_instance: [u8; CLIENT_INSTANCE_BYTES],
    pub(crate) connect_number: u64,
}

type Ws = super::ws_poll::SyncSocket;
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
    live_board_session: Option<u64>,
    last_error: Option<String>,
    last_failure: Option<SyncConnectionFailure>,
    retry_requested: bool,
    simulated_link: simulated_link::SimulatedLinkState,
    node_publish_grant: Option<bool>,
    panel_files: panel_files::PanelFileTransfers,
    folder_list: folder_list::FolderListSubState,
    settings: home_settings::Client,
    repo_clone: repo_clone::RepoCloneSubState,
    conversation: conversation::ConversationSubState,
    node_health: node_health::NodeHealthSubState,
    hub_device_frames: bool,
    hub_panel_restart: bool,
    message_submit: message_submit::MessageSubmitState,
    /// Of the last hub. It stays after a disconnect, because the sent answers do too.
    hub_reads_answers: bool,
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
    input_generation: Arc<()>,
    outbox: (u64, VecDeque<StagedInput>, Vec<SyncInputRecord>, Option<String>),
    dismissed: HashSet<PanelKey>,
    dismissed_ops: VecDeque<DismissedOp>,
}

struct SharedSub(
    SubPolicy,
    Mutex<SubscriberMem>,
    AtomicBool,
    Condvar,
    WsWakeSlot,
    AtomicBool,
    AtomicU64,
);

impl SharedSub {
    fn new(pol: SubPolicy, mem: SubscriberMem) -> Self {
        Self(
            pol,
            Mutex::new(mem),
            AtomicBool::new(false),
            Condvar::new(),
            WsWakeSlot::default(),
            AtomicBool::new(false),
            AtomicU64::new(0),
        )
    }
    fn lock(&self) -> MutexGuard<'_, SubscriberMem> {
        self.1.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn mark_input_pending(&self) {
        self.5.store(true, Ordering::Release);
    }
    fn clear_input_pending(&self) {
        self.5.store(false, Ordering::Release);
    }
    fn is_input_pending(&self) -> bool {
        self.5.load(Ordering::Acquire)
    }
    fn record_full_mirror_clone(&self) {
        self.6.fetch_add(1, Ordering::Relaxed);
    }
    fn full_mirror_clones(&self) -> u64 {
        self.6.load(Ordering::Relaxed)
    }
    fn wake(&self, guard: MutexGuard<'_, SubscriberMem>) {
        drop(guard);
        self.wake_io();
    }
    fn wake_io(&self) {
        self.3.notify_all();
        self.4.wake();
    }
    fn signal_stop(&self) {
        self.2.store(true, Ordering::Release);
        self.3.notify_all();
        self.4.wake();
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
        let shared = Arc::new(SharedSub::new(pol, m));
        let bg = Arc::clone(&shared);
        let video_rt = browser_video::BrowserVideoRuntime::for_subscriber(
            &shared,
            config.horizon_root.clone(),
            config.allow_browser_video_h264,
        );
        let b = std::thread::Builder::new().name("horizon-sync-sub".into());
        let spawn = move || run_subscriber_worker(config, cache, &bg, &video_rt);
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
    /// A hub without this capability closes the session on a panel restart action.
    #[must_use]
    pub fn hub_supports_panel_restart(&self) -> bool {
        self.0.lock().hub_panel_restart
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
    pub fn panel_mirror_floor(&self, node_id: &str, panel_id: &str) -> Option<(u64, u64)> {
        self.0
            .lock()
            .mirrors
            .get(&(node_id.into(), panel_id.into()))
            .map(|m| (m.epoch(), m.base_line_no()))
    }

    /// Total full [`PanelMirrorState`] clones taken by `update_panel` fallback paths.
    #[doc(hidden)]
    #[must_use]
    pub fn full_mirror_clones(&self) -> u64 {
        self.0.full_mirror_clones()
    }

    #[must_use]
    pub fn board_summary(&self) -> Option<BoardSummary> {
        let st = self.0.lock();
        let mut b = st.core.3.clone()?;
        st.node_health.apply_to_board(&mut b, st.core.0);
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
        let desktop = horizon_sync_protocol::is_desktop_stream_panel(panel_id);
        if desktop {
            handle.frame_slot().clear();
        }
        let mut st = self.0.lock();
        let key = (node_id.to_string(), panel_id.to_string());
        let board = st.core.3.as_ref();
        let mut meta = board.and_then(|b| remote_device_meta(b, node_id, panel_id));
        if desktop {
            let live = st.core.0 && st.live_board_session.is_some();
            handle.bind_desktop_stream(meta.take().filter(|_| live).unwrap_or_default());
        }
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
        handle.set_receipt_sink(Arc::new(move |bytes, kind| {
            enqueue_mem_raw_chunks(&sh, (&nid, &pid), bytes, DEFAULT_INPUT_TTL_MS, kind)
                .unwrap_or(SyncInputDispatch::Refused)
        }));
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
    if matches!(&payload, ClientInputPayload::PromptAction(a) if crate::TitlePermission::recognizes_id(&a.prompt_id)) {
        return Err(SyncError::PromptUnavailable);
    }
    let mut m = sh.lock();
    expire_records(&mut m.outbox.2, now_ms());
    enqueue_locked(sh, m, dst, payload, ttl_ms, None)
}

fn enqueue_locked(
    sh: &SharedSub,
    mut m: MutexGuard<'_, SubscriberMem>,
    dst: (&str, &str),
    payload: ClientInputPayload,
    ttl_ms: u32,
    live_generation: Option<u64>,
) -> PubResult<u64> {
    if m.outbox.2.iter().filter(|r| r.outcome.is_none()).count() >= MAX_PENDING_INPUTS_PER_DEVICE {
        m.outbox.3 = Some(SyncError::OutboxFull.to_string());
        return Err(SyncError::OutboxFull);
    }
    let seq = m.outbox.0.max(1);
    let eff_role = m.granted_role.unwrap_or(sh.0.1);
    let res = prepare_input((&sh.0.0, eff_role, seq, ttl_ms, now_ms()), dst, payload);
    let clean = res.inspect_err(|e| m.outbox.3 = Some(e.to_string()))?;
    (m.outbox.0, m.outbox.3, m.dirty.1) = (seq + 1, None, true);
    connection::record_queued_input(&mut m.input_latency, &clean, seq);
    m.outbox.2.push(record_from_input(&clean));
    m.outbox.1.push_back(StagedInput::new(clean, live_generation));
    sh.mark_input_pending();
    sh.wake(m);
    Ok(seq)
}

fn flush_staged(cache: &mut SyncSubscriberCache, sh: &SharedSub, force_exp: bool) -> Result<Vec<StagedInput>, ()> {
    let (batch, dis_ops): (Vec<_>, Vec<_>) = {
        let mut m = sh.lock();
        sh.clear_input_pending();
        (m.outbox.1.drain(..).collect(), m.dismissed_ops.drain(..).collect())
    };
    if !dis_ops.is_empty() {
        let _ = cache
            .apply_dismissed_ops(&dis_ops)
            .inspect_err(|e| tracing::warn!("sync cache dismissed persist failed: {e}"));
    }
    if batch.is_empty() && !force_exp {
        return Ok(batch);
    }
    cache.persist_inputs(&batch, now_ms()).map_err(|e| {
        tracing::warn!("sync cache input persist failed: {e}");
        sh.lock().outbox.3 = Some(e.to_string());
    })?;
    sync_view(cache, sh).then_some(batch).ok_or(())
}

fn live_handles(slot: &mut Vec<WeakMirrorHandle>) -> Vec<SyncMirrorHandle> {
    let mut out = Vec::with_capacity(slot.len());
    slot.retain(|w| SyncMirrorHandle::from_weak(w).map(|h| out.push(h)).is_some());
    out
}

fn run_subscriber_worker(
    mut cfg: SyncSubscriberConfig,
    mut cache: SyncSubscriberCache,
    shared: &SharedSub,
    video_rt: &browser_video::BrowserVideoRuntime,
) {
    let fold = cfg.device_id.bytes().fold(0u64, |a, b| a.rotate_left(5) ^ u64::from(b));
    let (mut delay, mut rng) = (cfg.reconnect_min, (now_ms() ^ fold) | 1);
    // The hub ends the older connections of this run when it sees the instance with a higher number.
    let (client_instance, mut connect_number) = (uuid::Uuid::new_v4().into_bytes(), 0_u64);
    while !shared.2.load(Ordering::Acquire) {
        connect_number += 1;
        let _ = flush_staged(&mut cache, shared, false);
        let (known, sim_link, sim_gen) = {
            let mut m = shared.lock();
            m.simulated_link.advance_if_due(Instant::now());
            let (link, generation) = m.simulated_link.snapshot();
            (m.core.1.clone().unwrap_or_default(), link, generation)
        };
        let mut redeemed = None;
        let was_pairing = matches!(cfg.auth, SyncSubscriberAuth::PairingCode(_));
        let advertised_browser_video = video_rt.can_advertise();
        let conn_res = connect_sub_ws(
            &mut cfg,
            SubConnectOpts {
                known: &known,
                browser_video: advertised_browser_video,
                simulated_link: sim_link,
                client_instance,
                connect_number,
            },
            &mut redeemed,
        );
        let _ = redeemed.as_ref().map(|t| shared.lock().core.2 = Some(t.clone()));
        match conn_res {
            Ok((mut ws, welcome, welcome_after, sim_proxy)) => {
                let connected_at = Instant::now();
                let _ = flush_staged(&mut cache, shared, false);
                let args = connection::ConnectedSessionArgs {
                    cfg: &cfg,
                    video_rt,
                    known: &known,
                    connected_at,
                    welcome_after,
                    advertised_browser_video,
                    simulated_link_gen: sim_gen,
                };
                let session_end = connection::run_connected(&mut ws, welcome, &mut cache, shared, &args);
                connection::on_session_disconnected(shared);
                if matches!(session_end, connection::SessionEnd::DeadLink(_)) {
                    let _ = ws.get_ref().tcp().shutdown(std::net::Shutdown::Both);
                    drop(sim_proxy);
                    delay = cfg.reconnect_min;
                    let dl = Instant::now() + cfg.reconnect_min;
                    wait_reconnect(&mut cache, shared, &cfg, &mut delay, Some(dl));
                    continue;
                }
                let _ = ws.close(None);
                drop(sim_proxy);
                if matches!(session_end, connection::SessionEnd::ReconnectNow) && !shared.2.load(Ordering::Acquire) {
                    delay = cfg.reconnect_min;
                    continue;
                }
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
        m.invalidate_offline_history_on_failure();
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
        let now = Instant::now();
        if m.simulated_link.advance_if_due(now) {
            m.retry_requested = true;
        }
        if m.retry_requested {
            m.retry_requested = false;
            *delay = cfg.reconnect_min;
            break;
        }
        if m.outbox.1.is_empty() && m.dismissed_ops.is_empty() && !shared.2.load(Ordering::Acquire) {
            let mut wait = deadline.map_or(cfg.poll_interval, |d| {
                cfg.poll_interval.min(d.saturating_duration_since(now))
            });
            if let Some(exp) = m.simulated_link.active_next_deadline() {
                wait = wait.min(exp.saturating_duration_since(now));
            }
            let _ = shared.3.wait_timeout(m, wait);
        }
    }
}

fn flush_outbound(
    ctx: &mut SubRun<'_>,
    video_rt: &browser_video::BrowserVideoRuntime,
    sw: &mut Instant,
) -> (bool, bool) {
    let (sub_opt, br_targets_opt, br_mirrors, dev_watch_opt, due, pages, file_out) = {
        let mut m = ctx.2.lock();
        let sub = std::mem::take(&mut m.dirty.0).then(|| build_subscription(&m, ctx.3.catchup_lines));
        let need_br = std::mem::take(&mut m.dirty.2) || ctx.3.browser_video.take_watch_dirty();
        let need_pic_refresh = !need_br && ctx.3.browser_video.picture_status_library_changed(video_rt);
        let br_targets = (need_br || need_pic_refresh).then(|| (need_br, m.browser_watches.clone()));
        let br_mirrors = if br_targets.is_some() {
            browser_video::collect_browser_mirrors(&mut m.browser_mirrors)
        } else {
            Vec::new()
        };
        let dev_watch = (m.hub_device_frames && std::mem::take(&mut m.device_watches_dirty)).then(|| DeviceWatch {
            targets: m.device_watches.clone(),
        });
        let has_unacked = m.outbox.2.iter().any(|r| r.outcome.is_none() && !r.acked);
        let due = std::mem::take(&mut m.dirty.1) || (has_unacked && sw.elapsed() >= Duration::from_millis(80));
        let file_out = m.panel_files.take_outbound(Instant::now());
        (
            sub,
            br_targets,
            br_mirrors,
            dev_watch,
            due,
            m.pages.1.drain(..).collect::<Vec<_>>(),
            file_out,
        )
    };
    let br_watch_opt = br_targets_opt.and_then(|(send_watch, targets)| {
        let watch = send_watch.then(|| ctx.3.browser_video.prepare_browser_watch(video_rt, &targets));
        ctx.3.browser_video.sync_watch_pictures(video_rt, &targets, &br_mirrors);
        watch
    });
    let Ok(mut persisted) = flush_staged(ctx.1, ctx.2, false) else {
        return (false, false);
    };
    let mut sent = false;
    if let Some(s) = sub_opt {
        if send_payload(ctx.0, EnvelopePayload::SetSubscription(s)).is_err() {
            return (false, false);
        }
        sent = true;
    }
    if let Some(w) = br_watch_opt {
        if send_payload(ctx.0, EnvelopePayload::BrowserWatch(w)).is_err() {
            return (false, false);
        }
        sent = true;
    }
    if let Some(w) = dev_watch_opt {
        if send_payload(ctx.0, EnvelopePayload::DeviceWatch(w)).is_err() {
            return (false, false);
        }
        sent = true;
    }
    for p in file_out {
        if send_payload(ctx.0, p).is_err() {
            return (false, false);
        }
        sent = true;
    }
    if due || !persisted.is_empty() {
        queued_questions::check_dispatch(ctx.2, &mut persisted);
        *sw = Instant::now();
        let Ok(replay) = ctx.1.collect_unacked_replay(now_ms(), &persisted) else {
            return (false, false);
        };
        let _ = sync_view(ctx.1, ctx.2);
        let send_now = Instant::now();
        let unacked_seqs: HashSet<u64> = replay.iter().map(|i| i.input_seq).collect();
        ctx.3.dead_link.retain_unacked(|seq| unacked_seqs.contains(&seq));
        for inp in replay {
            // A hub without the mark would type the text, drop the Enter and report the message as delivered.
            if inp.submit && !ctx.2.lock().message_submit.hub_takes_enter {
                continue;
            }
            if ctx.3.sent_inputs.insert(inp.input_seq) {
                let input_seq = inp.input_seq;
                if send_payload(ctx.0, EnvelopePayload::ClientInput(inp)).is_err() {
                    return (false, false);
                }
                ctx.3.dead_link.record_input_sent(input_seq, send_now);
                sent = true;
            }
        }
    }
    for req in pages {
        if send_payload(ctx.0, EnvelopePayload::ScrollbackPageRequest(req)).is_err() {
            return (false, false);
        }
        sent = true;
    }
    (true, sent)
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
    let (device_meta_updates, stripped, health_wakes) = {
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
                browser_meta_updates.extend(
                    browser_video::live_browser_handles(hs)
                        .into_iter()
                        .map(|h| (h, m.clone())),
                );
            } else {
                let _ = browser_video::live_browser_handles(hs);
            }
        }
        st.browser_mirrors.retain(|_, hs| !hs.is_empty());
        let dev_updates = collect_device_meta_updates(&mut st.device_mirrors, summary);
        let health_wakes = st.node_health.apply_live_board(summary);
        let stripped = node_health::strip_board_health(summary);
        st.note_live_board();
        st.conversation.retain_live_held(&stripped);
        st.core.3 = Some(stripped.clone());
        (dev_updates, stripped, health_wakes)
    };
    // Invalidate disconnected desktops before a potentially slow cache write.
    for (handle, meta) in device_meta_updates.disconnected_desktops {
        handle.apply_synced_meta(meta);
    }
    let _ = cache
        .save_board_summary(&stripped, &gone)
        .inspect_err(|e| tracing::warn!("{e}"));
    node_health::fire_health_wakes(health_wakes);
    for (h, ex, hist) in mirror_updates {
        if let Some((ep, lines, lim)) = hist {
            h.set_remote_history(ep, lines, lim);
        }
        h.set_exited(ex);
    }
    for (h, m) in browser_meta_updates {
        h.apply_meta(m);
    }
    for (h, m) in device_meta_updates.remaining {
        h.apply_synced_meta(m);
    }
    true
}

#[cfg(test)]
mod tests {
    mod desktop;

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
        let sh = SharedSub::new(pol, SubscriberMem::default());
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
        let sh = SharedSub::new(pol, SubscriberMem::default());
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
        let sh = SharedSub::new(pol, SubscriberMem::default());
        // 3 chunks (40 KiB) fit in an empty outbox and enqueue in order.
        let ok_paste = vec![b'a'; horizon_sync_protocol::MAX_RAW_INPUT_BYTES * 2 + 128];
        assert!(
            enqueue_mem_raw_chunks(
                &sh,
                ("node-a", "panel-1"),
                &ok_paste,
                DEFAULT_INPUT_TTL_MS,
                InputKind::Classified
            )
            .is_ok()
        );
        assert_eq!(sh.lock().outbox.1.len(), 3);
        assert_eq!(sh.lock().outbox.2.len(), 3);

        // An oversized paste needing more chunks than free outbox slots fails atomically with 0 partial chunks added.
        let too_big = vec![b'b'; horizon_sync_protocol::MAX_RAW_INPUT_BYTES * MAX_PENDING_INPUTS_PER_DEVICE + 1];
        let res = enqueue_mem_raw_chunks(
            &sh,
            ("node-a", "panel-1"),
            &too_big,
            DEFAULT_INPUT_TTL_MS,
            InputKind::Classified,
        );
        assert!(matches!(res, Err(SyncError::OutboxFull)));
        assert_eq!(sh.lock().outbox.1.len(), 3);
        assert_eq!(sh.lock().outbox.2.len(), 3);
    }

    #[test]
    fn terminal_view_input_marks_every_raw_chunk_direct_and_classified_input_stays_unmarked() {
        let pol = ("dev-away".to_string(), DeviceRole::Full, RetentionPolicy::default());
        let sh = SharedSub::new(pol, SubscriberMem::default());
        let mut paste = b"\x1b[200~".to_vec();
        paste.extend(vec![b'c'; horizon_sync_protocol::MAX_RAW_INPUT_BYTES + 16]);
        paste.extend_from_slice(b"\x1b[201~");
        let dst = ("node-a", "panel-1");
        enqueue_mem_raw_chunks(&sh, dst, &paste, DEFAULT_INPUT_TTL_MS, InputKind::DirectTerminal)
            .expect("terminal paste");
        enqueue_mem_raw_chunks(&sh, dst, b"\r", DEFAULT_INPUT_TTL_MS, InputKind::Classified).expect("composer enter");
        let marks: Vec<bool> = sh
            .lock()
            .outbox
            .1
            .iter()
            .map(|staged| staged.input.direct_terminal_input)
            .collect();
        assert_eq!(marks, vec![true, true, false]);
    }

    #[test]
    fn simulated_link_expiry_clears_state_and_reconnects_directly() {
        use horizon_hub::{HubConfig, start_hub, unix_now_ms};
        use horizon_netsim::ProfileName;

        let dir = tempdir().expect("tempdir");
        let hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), dir.path().join("hub.sqlite"));
        let hub = start_hub(&hub_cfg).expect("start hub");
        let sub_tok = hub
            .with_store(|st| st.issue_device("dev-away", "Away", DeviceRole::Full, "", unix_now_ms()))
            .expect("issue sub")
            .bearer_token;

        let mut cfg = SyncSubscriberConfig::new(
            &format!("ws://{}/sync", hub.local_addr()),
            SyncSubscriberAuth::bearer(&sub_tok),
            dir.path().join("sub.sqlite"),
            "dev-away",
            "Away",
            DeviceRole::Full,
        );
        cfg.ping_interval = Duration::from_millis(150);
        cfg.silence_timeout = Duration::from_secs(5);
        cfg.poll_interval = Duration::from_millis(15);
        cfg.reconnect_min = Duration::from_millis(50);
        cfg.reconnect_max = Duration::from_millis(200);

        let mut sub = SyncSubscriber::start(cfg).expect("start subscriber");
        let wait_for = |timeout: Duration, mut pred: Box<dyn FnMut() -> bool>| {
            let dl = Instant::now() + timeout;
            while Instant::now() < dl {
                if pred() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            pred()
        };
        let connected_count = |s: &SyncSubscriber| {
            s.hub_latency()
                .samples()
                .iter()
                .filter(|sample| matches!(sample.event, super::super::HubLatencyEvent::Connected))
                .count()
        };

        assert!(wait_for(
            Duration::from_secs(5),
            Box::new(|| sub.is_online() && connected_count(&sub) >= 1)
        ));
        assert!(sub.simulated_link().is_none());

        // Use the crate-internal unclamped setter to test live expiry without waiting 60 seconds.
        {
            let mut st = sub.0.lock();
            st.simulated_link.set_unclamped(
                SimulatedLinkRequest::new(ProfileName::MidHaul)
                    .with_duration(Duration::from_millis(450))
                    .with_seed(1),
                Instant::now(),
            );
            st.retry_requested = true;
            sub.0.wake(st);
        }

        assert!(wait_for(
            Duration::from_secs(5),
            Box::new(|| sub.is_online() && connected_count(&sub) >= 2)
        ));
        // After expiry, the subscriber clears the simulated link and reconnects directly.
        assert!(wait_for(
            Duration::from_secs(5),
            Box::new(|| sub.simulated_link().is_none() && sub.is_online() && connected_count(&sub) >= 3)
        ));

        assert!(sub.shutdown(Duration::from_secs(2)));
        drop(hub);
    }

    #[test]
    fn panel_mirror_floor_matches_panel_mirror_and_handles_unattached_panel() {
        use horizon_hub::{HubConfig, start_hub, unix_now_ms};
        use horizon_sync_protocol::{LineLogBatch, ScreenSnapshot};

        let dir = tempdir().expect("tempdir");
        let hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), dir.path().join("hub.sqlite"));
        let hub = start_hub(&hub_cfg).expect("start hub");
        let sub_tok = hub
            .with_store(|st| st.issue_device("dev-away", "Away", DeviceRole::Full, "", unix_now_ms()))
            .expect("issue sub")
            .bearer_token;

        let mut cfg = SyncSubscriberConfig::new(
            &format!("ws://{}/sync", hub.local_addr()),
            SyncSubscriberAuth::bearer(&sub_tok),
            dir.path().join("sub.sqlite"),
            "dev-away",
            "Away",
            DeviceRole::Full,
        );
        (cfg.poll_interval, cfg.reconnect_min, cfg.reconnect_max) = (
            Duration::from_millis(15),
            Duration::from_millis(40),
            Duration::from_millis(100),
        );

        let mut sub = SyncSubscriber::start(cfg).expect("start subscriber");
        assert_eq!(sub.panel_mirror_floor("home-a", "unattached-p"), None);
        assert!(sub.panel_mirror("home-a", "unattached-p").is_none());

        // Seed state in the subscriber's mirror map for a panel that has NO attached SyncMirrorHandle.
        {
            let mut st = sub.0.lock();
            let mut mirror = PanelMirrorState::new("home-a", "unattached-p");
            let _ = mirror.apply_line_log_batch(&LineLogBatch {
                node_id: "home-a".into(),
                panel_id: "unattached-p".into(),
                epoch: 2,
                base_line_no: 15,
                start_line_no: 15,
                lines: vec!["a".into(), "b".into(), "c".into()],
            });
            let _ = mirror.apply_screen_snapshot(&ScreenSnapshot {
                node_id: "home-a".into(),
                panel_id: "unattached-p".into(),
                epoch: 2,
                screen_rev: 1,
                base_line_no: 17,
                tail_line_no: 18,
                rows: 4,
                cols: 20,
                lines: vec!["live".into()],
                ..Default::default()
            });
            st.mirrors.insert(("home-a".into(), "unattached-p".into()), mirror);
        }

        let full = sub.panel_mirror("home-a", "unattached-p").expect("mirror state");
        assert_eq!(
            sub.panel_mirror_floor("home-a", "unattached-p"),
            Some((full.epoch(), full.base_line_no()))
        );
        assert_eq!(sub.panel_mirror_floor("home-a", "unattached-p"), Some((2, 17)));
        assert_eq!(sub.panel_mirror_floor("home-a", "missing"), None);

        // Attaching a mirror later still hydrates from the unattached panel's accumulated state cleanly.
        let (term, handle) = crate::Terminal::spawn_synced_mirror(4, 20, 64);
        sub.attach_mirror("home-a", "unattached-p", &handle);
        assert_eq!(term.history_size(), 1);
        assert_eq!(term.viewport_text(), vec!["live"]);
        assert_eq!(handle.replayed_scrollback_lines(), 1);

        assert!(sub.shutdown(Duration::from_secs(2)));
        drop(hub);
    }

    fn make_stream_state(epoch: u64, rev: u64, start: u64, lines: Vec<String>, screen_line: &str) -> PanelMirrorState {
        use horizon_sync_protocol::{LineLogBatch, ScreenSnapshot};

        let tail = start + lines.len() as u64;
        let mut st = PanelMirrorState::new("home-a", "p-stream");
        let _ = st.apply_line_log_batch(&LineLogBatch {
            node_id: "home-a".into(),
            panel_id: "p-stream".into(),
            epoch,
            base_line_no: 0,
            start_line_no: start,
            lines,
        });
        let _ = st.apply_screen_snapshot(&ScreenSnapshot {
            node_id: "home-a".into(),
            panel_id: "p-stream".into(),
            epoch,
            screen_rev: rev,
            base_line_no: 0,
            tail_line_no: tail,
            rows: 4,
            cols: 32,
            lines: vec![screen_line.into()],
            ..Default::default()
        });
        st
    }

    fn start_stream_pub_and_sub(
        dir: &std::path::Path,
        src: &crate::Terminal,
    ) -> (horizon_hub::HubHandle, crate::sync::SyncPublisher, SyncSubscriber) {
        use crate::sync::{
            SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration, SyncPublisher, SyncPublisherConfig,
            SyncWorkspaceSummary,
        };
        use horizon_hub::{HubConfig, start_hub, unix_now_ms};

        let hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), dir.join("hub.sqlite"));
        let hub = start_hub(&hub_cfg).expect("start hub");
        let pub_tok = hub
            .with_store(|st| st.issue_device("dev-pub", "Home", DeviceRole::Full, "home-a", unix_now_ms()))
            .expect("issue pub")
            .bearer_token;
        let sub_tok = hub
            .with_store(|st| st.issue_device("dev-away", "Away", DeviceRole::Full, "", unix_now_ms()))
            .expect("issue sub")
            .bearer_token;

        let url = format!("ws://{}/sync", hub.local_addr());
        let mut pub_cfg = SyncPublisherConfig::new(&url, &pub_tok, "dev-pub", "home-a", "Home");
        (pub_cfg.poll_interval, pub_cfg.reconnect_min, pub_cfg.reconnect_max) = (
            Duration::from_millis(15),
            Duration::from_millis(40),
            Duration::from_millis(100),
        );
        let publisher = SyncPublisher::start(pub_cfg).expect("start publisher");
        let ws = SyncWorkspaceSummary {
            workspace_id: "ws-1".into(),
            name: "Main".into(),
            cwd: "/home/demo".into(),
            ..Default::default()
        };
        let panel = SyncPanelRegistration::new(
            "p-stream",
            "ws-1",
            "Stream",
            SyncPanelKind::Shell,
            Some(src.sync_handle()),
        );
        publisher.set_catalog(SyncNodeCatalog {
            workspaces: vec![ws],
            panels: vec![panel],
            ..Default::default()
        });

        let mut sub_cfg = SyncSubscriberConfig::new(
            &url,
            SyncSubscriberAuth::bearer(&sub_tok),
            dir.join("sub.sqlite"),
            "dev-away",
            "Away",
            DeviceRole::Full,
        );
        (
            sub_cfg.poll_interval,
            sub_cfg.reconnect_min,
            sub_cfg.reconnect_max,
            sub_cfg.initial_catchup_lines,
        ) = (
            Duration::from_millis(15),
            Duration::from_millis(40),
            Duration::from_millis(100),
            64,
        );
        let sub = SyncSubscriber::start(sub_cfg).expect("start subscriber");
        sub.set_visible_panels(vec![PanelRef {
            node_id: "home-a".into(),
            panel_id: "p-stream".into(),
        }]);
        (hub, publisher, sub)
    }

    #[test]
    fn attach_during_stream_takes_full_then_append() {
        use horizon_sync_protocol::{LineLogBatch, ScreenSnapshot};

        let dir = tempdir().expect("tempdir");
        let (src, src_mirror) = crate::Terminal::spawn_synced_mirror(4, 32, 200);
        let mut src_state = make_stream_state(
            1,
            1,
            0,
            (0..20u64).map(|i| format!("seed-row-{i:03}")).collect(),
            "screen-1",
        );
        assert!(src_mirror.apply_mirror_state(&src_state));

        let (hub, mut publisher, mut sub) = start_stream_pub_and_sub(dir.path(), &src);

        // Wait while the panel has NO attached mirror yet: subscriber updates state and reports floor.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if sub
                .panel_mirror("home-a", "p-stream")
                .is_some_and(|m| m.tail_line_no() >= 20 && m.screen().is_some())
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let pre_attach = sub
            .panel_mirror("home-a", "p-stream")
            .expect("seeded unattached mirror");
        assert_eq!(pre_attach.tail_line_no(), 20);
        assert_eq!(
            sub.panel_mirror_floor("home-a", "p-stream"),
            Some((pre_attach.epoch(), pre_attach.base_line_no()))
        );

        // Attach a mirror handle mid-stream: initial hydrate must take the full path (20 lines).
        assert_eq!(
            sub.full_mirror_clones(),
            0,
            "unattached panel updates must perform zero full mirror clones"
        );
        let (term, handle) = crate::Terminal::spawn_synced_mirror(4, 32, 200);
        sub.attach_mirror("home-a", "p-stream", &handle);
        assert_eq!(handle.replayed_scrollback_lines(), 20);
        assert_eq!(term.history_size(), 20);
        assert_eq!(term.viewport_text(), vec!["screen-1"]);
        let clones_before_live = sub.full_mirror_clones();

        // Push 3 more lines on the live home terminal; subscriber must stream them onto the append path.
        let _ = src_state.apply_line_log_batch(&LineLogBatch {
            node_id: "home-a".into(),
            panel_id: "p-stream".into(),
            epoch: 1,
            base_line_no: 0,
            start_line_no: 20,
            lines: vec!["live-20".into(), "live-21".into(), "live-22".into()],
        });
        let _ = src_state.apply_screen_snapshot(&ScreenSnapshot {
            node_id: "home-a".into(),
            panel_id: "p-stream".into(),
            epoch: 1,
            screen_rev: 2,
            base_line_no: 0,
            tail_line_no: 23,
            rows: 4,
            cols: 32,
            lines: vec!["screen-2".into()],
            ..Default::default()
        });
        assert!(src_mirror.apply_mirror_state(&src_state));

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if term.history_size() == 23 && term.viewport_text() == vec!["screen-2"] {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(term.history_size(), 23);
        assert_eq!(term.viewport_text(), vec!["screen-2"]);
        assert_eq!(
            handle.replayed_scrollback_lines(),
            23,
            "live stream after mid-stream attach must append only the 3 new lines"
        );
        assert_eq!(
            sub.full_mirror_clones(),
            clones_before_live,
            "live stream after mid-stream attach must perform zero full mirror clones"
        );

        assert!(sub.shutdown(Duration::from_secs(2)));
        assert!(publisher.shutdown(Duration::from_secs(2)));
        drop(hub);
    }
}

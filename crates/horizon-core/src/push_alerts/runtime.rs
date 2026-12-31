//! Background home runtime driving [`PushAlertScheduler`], durable `0600`
//! state persistence, `push-target-v1` call handling, and signed relay delivery.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use horizon_hub::{HubHandle, PushTargetCall, PushTargetRequest};
use horizon_sync_protocol::{
    MAX_PUSH_SNOOZE_SECS, PushAlertCommand, PushAlertCommandKind, PushAlertState, PushSnoozeScopeKind,
    PushTargetRegister, validate_sync_id,
};

use super::notice::{AgentNoticeInput, NoticeQueue, NoticeReach};
use super::relay::{
    DEFAULT_RETRY_AFTER_SECS, DEFAULT_TTL_SECS, DeliveryOutcome, PushTarget, RelayClient, RelayError, build_push_json,
};
use super::store::{PendingDelivery, PersistedPushState, PushStoreError};
use super::watch::{self, GhPullRequestListSource, PullRequestListSource, WatchChecker};
use super::{
    MAX_UNHANDLED, OutboundPush, Presence, PromptInput, PushAlertScheduler, PushHomeIdentity, QUESTION_SETTLE_SECS,
    QuietHours, SnoozeScope,
};

/// Durable `0600` push-alert state file under `<horizon_root>`.
pub const PUSH_ALERTS_FILENAME: &str = "push-alerts.json";

const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(100);
const MAX_DELIVERIES_PER_TICK: usize = 4;
const MAX_DELIVERY_ATTEMPTS: u32 = 12;
const MAX_BACKOFF_SECS: u64 = 300;

/// Errors starting the home push-alert runtime.
#[derive(Debug, thiserror::Error)]
pub enum PushRuntimeError {
    #[error("push-alert state error: {0}")]
    Store(#[from] PushStoreError),
    #[error("push-alert signing key error: {0}")]
    Relay(#[from] RelayError),
    #[error("failed to spawn push-alert worker: {0}")]
    Spawn(#[from] std::io::Error),
}

trait PushDeliveryTransport: Send {
    fn send_signed(
        &self,
        target: &PushTarget,
        signing_seed: &[u8; 32],
        home_key_id: &[u8; 16],
        body: &[u8],
        now_unix_secs: u64,
    ) -> Result<DeliveryOutcome, RelayError>;
}

impl PushDeliveryTransport for RelayClient {
    fn send_signed(
        &self,
        target: &PushTarget,
        signing_seed: &[u8; 32],
        home_key_id: &[u8; 16],
        body: &[u8],
        now_unix_secs: u64,
    ) -> Result<DeliveryOutcome, RelayError> {
        Self::send_signed(self, target, signing_seed, home_key_id, body, now_unix_secs)
    }
}

trait PushStateBroadcaster: Send {
    /// Whether a person uses `device_id` now, or any away device when it is `None`.
    fn away_device_present(&self, device_id: Option<&str>) -> bool;
    fn broadcast(&self, state: &PushAlertState);
}

impl PushStateBroadcaster for Arc<HubHandle> {
    fn away_device_present(&self, device_id: Option<&str>) -> bool {
        HubHandle::away_device_present(self, device_id)
    }

    fn broadcast(&self, state: &PushAlertState) {
        let _ = self.broadcast_push_alert_state(state);
    }
}

/// Values that the UI thread and the worker share without a lock.
struct SharedSignals {
    /// Unix seconds, `0` before the first local input.
    last_local_input_secs: AtomicU64,
    has_target: AtomicBool,
}

impl SharedSignals {
    fn last_local_input_at(&self) -> Option<u64> {
        Some(self.last_local_input_secs.load(Ordering::Acquire)).filter(|at| *at > 0)
    }
}

/// Handle to the dedicated `horizon-push-alerts` background worker thread.
pub struct PushAlertRuntime {
    prompt_inbox: Arc<Mutex<Option<Vec<PromptInput>>>>,
    notice_inbox: Arc<Mutex<Option<Vec<AgentNoticeInput>>>>,
    signals: Arc<SharedSignals>,
    shutdown: Arc<AtomicBool>,
    done: Arc<(Mutex<bool>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl PushAlertRuntime {
    /// Loads or initializes `<horizon_root>/push-alerts.json` (`0600`) with a
    /// durable home signing identity and starts the background worker thread.
    ///
    /// # Errors
    ///
    /// Returns [`PushRuntimeError`] if persisted state cannot be loaded or
    /// created atomically, if the signing key is invalid, or if spawning the
    /// worker thread fails.
    pub fn start(
        horizon_root: &Path,
        node_id: impl Into<String>,
        hub: Arc<HubHandle>,
        call_rx: Receiver<PushTargetCall>,
    ) -> Result<Self, PushRuntimeError> {
        let store_path = horizon_root.join(PUSH_ALERTS_FILENAME);
        let engine = RuntimeEngine::load_or_init(store_path, node_id.into(), hub, RelayClient::new())?;
        let prompt_inbox = Arc::new(Mutex::new(None));
        let notice_inbox = Arc::new(Mutex::new(None));
        let signals = Arc::new(SharedSignals {
            last_local_input_secs: AtomicU64::new(0),
            has_target: AtomicBool::new(engine.persisted.target.is_some()),
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let done = Arc::new((Mutex::new(false), Condvar::new()));

        let worker_inbox = Arc::clone(&prompt_inbox);
        let worker_notices = Arc::clone(&notice_inbox);
        let worker_signals = Arc::clone(&signals);
        let worker_shutdown = Arc::clone(&shutdown);
        let worker_done = Arc::clone(&done);
        let handle = thread::Builder::new()
            .name("horizon-push-alerts".into())
            .spawn(move || {
                run_worker(
                    engine,
                    &call_rx,
                    &worker_inbox,
                    &worker_notices,
                    &worker_signals,
                    &worker_shutdown,
                    &worker_done,
                );
            })?;

        Ok(Self {
            prompt_inbox,
            notice_inbox,
            signals,
            shutdown,
            done,
            worker: Some(handle),
        })
    }

    /// Publishes the latest open `NeedsYou` prompts to the coalescing inbox
    /// without blocking the UI thread. Returns `false` only if the inbox lock
    /// is momentarily contended so the caller can retry next frame.
    #[must_use]
    pub fn sync_prompts(&self, prompts: Vec<PromptInput>) -> bool {
        let Ok(mut slot) = self.prompt_inbox.try_lock() else {
            return false;
        };
        *slot = Some(prompts);
        true
    }

    /// Publishes the newest messages of the agents without blocking the UI thread. The worker ignores a message
    /// that it saw before. Returns `false` only if the inbox lock is momentarily contended.
    #[must_use]
    pub fn sync_notices(&self, notices: Vec<AgentNoticeInput>) -> bool {
        let Ok(mut slot) = self.notice_inbox.try_lock() else {
            return false;
        };
        *slot = Some(notices);
        true
    }

    /// Records the latest local keyboard/pointer input timestamp (Unix seconds).
    /// Passing `0` is ignored so headless homes never falsely suppress alerts.
    pub fn record_local_input(&self, now_unix_secs: u64) {
        if now_unix_secs > 0 {
            self.signals
                .last_local_input_secs
                .fetch_max(now_unix_secs, Ordering::Release);
        }
    }

    /// Whether a message that an agent sends now can become an alert.
    #[must_use]
    pub fn notice_reach(&self, now_unix_secs: u64) -> NoticeReach {
        let has_target = self.signals.has_target.load(Ordering::Acquire);
        NoticeReach::at(now_unix_secs, has_target, self.signals.last_local_input_at())
    }

    /// Signals the worker to exit and waits up to `timeout` for clean teardown.
    pub fn stop(&mut self, timeout: Duration) {
        self.shutdown.store(true, Ordering::Release);
        let Some(handle) = self.worker.take() else {
            return;
        };
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.done;
        let mut finished = lock.lock().unwrap_or_else(PoisonError::into_inner);
        while !*finished {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            let (next, _) = cvar.wait_timeout(finished, rem).unwrap_or_else(PoisonError::into_inner);
            finished = next;
        }
        let exited = *finished;
        drop(finished);
        if exited {
            let _ = handle.join();
        }
    }
}

impl Drop for PushAlertRuntime {
    fn drop(&mut self) {
        self.stop(Duration::from_millis(200));
    }
}

struct DoneGuard<'a>(&'a (Mutex<bool>, Condvar));

impl Drop for DoneGuard<'_> {
    fn drop(&mut self) {
        let (lock, cvar) = self.0;
        let mut finished = lock.lock().unwrap_or_else(PoisonError::into_inner);
        *finished = true;
        cvar.notify_all();
    }
}

fn run_worker<B: PushStateBroadcaster, T: PushDeliveryTransport, S: PullRequestListSource>(
    mut engine: RuntimeEngine<B, T, S>,
    call_rx: &Receiver<PushTargetCall>,
    prompt_inbox: &Mutex<Option<Vec<PromptInput>>>,
    notice_inbox: &Mutex<Option<Vec<AgentNoticeInput>>>,
    signals: &SharedSignals,
    shutdown: &AtomicBool,
    done: &(Mutex<bool>, Condvar),
) {
    let _guard = DoneGuard(done);
    while !shutdown.load(Ordering::Acquire) {
        let mut calls = Vec::new();
        let mut disconnected = false;
        match call_rx.recv_timeout(WORKER_POLL_INTERVAL) {
            Ok(call) => {
                calls.push(call);
                while let Ok(more) = call_rx.try_recv() {
                    calls.push(more);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                disconnected = true;
            }
        }
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        let prompts = prompt_inbox.lock().unwrap_or_else(PoisonError::into_inner).take();
        let last_local_input_at = signals.last_local_input_at();
        let now = current_unix_secs();
        let notices = notice_inbox.lock().unwrap_or_else(PoisonError::into_inner).take();
        engine.receive_notices(notices.unwrap_or_default(), now, last_local_input_at);
        engine.step(now, last_local_input_at, prompts, calls, shutdown);
        signals
            .has_target
            .store(engine.persisted.target.is_some(), Ordering::Release);
        if disconnected {
            break;
        }
    }
    engine.watch_checker.cancel();
}

struct RuntimeEngine<B, T, S: PullRequestListSource = GhPullRequestListSource> {
    store_path: PathBuf,
    node_id: String,
    broadcaster: B,
    transport: T,
    watch_checker: WatchChecker<S>,
    persisted: PersistedPushState,
    scheduler: PushAlertScheduler,
    home_key_id_b64u: String,
    home_signing_public_key_b64u: String,
    open_prompts: BTreeMap<String, String>,
    started_at: Option<u64>,
    received_prompt_list: bool,
    settled_reconciled: bool,
    preexisting_questions: BTreeSet<String>,
    last_broadcast_state: Option<PushAlertState>,
    notices: NoticeQueue,
    dirty: bool,
}

impl<B: PushStateBroadcaster, T: PushDeliveryTransport> RuntimeEngine<B, T, GhPullRequestListSource> {
    fn load_or_init(
        store_path: PathBuf,
        node_id: String,
        broadcaster: B,
        transport: T,
    ) -> Result<Self, PushRuntimeError> {
        Self::load_or_init_with_source(store_path, node_id, broadcaster, transport, GhPullRequestListSource)
    }
}

impl<B: PushStateBroadcaster, T: PushDeliveryTransport, S: PullRequestListSource> RuntimeEngine<B, T, S> {
    fn load_or_init_with_source(
        store_path: PathBuf,
        node_id: String,
        broadcaster: B,
        transport: T,
        pr_source: S,
    ) -> Result<Self, PushRuntimeError> {
        let persisted = match PersistedPushState::load(&store_path) {
            Ok(Some(state)) => match state.signing_public_key_b64u() {
                Ok(_) => state,
                Err(err) => {
                    tracing::warn!(%err, path = %store_path.display(), "invalid persisted push signing key; regenerating");
                    let fresh = PersistedPushState::generate()?;
                    fresh.save_atomic(&store_path)?;
                    fresh
                }
            },
            Ok(None) => {
                let fresh = PersistedPushState::generate()?;
                fresh.save_atomic(&store_path)?;
                fresh
            }
            Err(PushStoreError::Corrupt) => {
                tracing::warn!(path = %store_path.display(), "corrupt push alerts store; regenerating");
                let fresh = PersistedPushState::generate()?;
                fresh.save_atomic(&store_path)?;
                fresh
            }
            Err(err) => return Err(PushRuntimeError::Store(err)),
        };

        let home_key_id_b64u = persisted.home_key_id_b64u();
        let home_signing_public_key_b64u = persisted.signing_public_key_b64u()?;
        let scheduler = PushAlertScheduler::from_snapshot(persisted.scheduler.clone());
        let mut engine = Self {
            store_path,
            node_id,
            broadcaster,
            transport,
            watch_checker: WatchChecker::new(pr_source),
            persisted,
            scheduler,
            home_key_id_b64u,
            home_signing_public_key_b64u,
            open_prompts: BTreeMap::new(),
            started_at: None,
            received_prompt_list: false,
            settled_reconciled: false,
            preexisting_questions: BTreeSet::new(),
            last_broadcast_state: None,
            notices: NoticeQueue::default(),
            dirty: false,
        };
        engine.last_broadcast_state = Some(engine.wire_state());
        Ok(engine)
    }

    fn step(
        &mut self,
        now: u64,
        last_local_input_at: Option<u64>,
        prompts: Option<Vec<PromptInput>>,
        calls: Vec<PushTargetCall>,
        shutdown: &AtomicBool,
    ) {
        let started_at = *self.started_at.get_or_insert(now);
        let settling = now.saturating_sub(started_at) < QUESTION_SETTLE_SECS;
        if let Some(incoming) = prompts {
            self.reconcile_prompts(incoming, now, last_local_input_at, settling);
        } else if !settling && self.received_prompt_list && !self.settled_reconciled {
            self.resolve_missing_plain_questions(now);
        }
        if !settling && self.received_prompt_list {
            self.settled_reconciled = true;
        }
        for call in calls {
            self.handle_call(call, now);
        }
        // A call can change the target and its owner, so read the presence after the calls.
        let presence = self.presence(last_local_input_at);
        let pushes = self.scheduler.poll(now, presence);
        self.enqueue_pushes(pushes, now);
        self.step_watches(now);
        self.step_notices(now);
        self.deliver_due(now, shutdown);
        self.persist_if_dirty();
        self.broadcast_if_changed();
    }

    fn receive_notices(&mut self, incoming: Vec<AgentNoticeInput>, now: u64, last_local_input_at: Option<u64>) {
        if self.persisted.target.is_none() {
            return;
        }
        for notice in incoming {
            if notice.is_valid() && notice.is_fresh(now) && self.persisted.record_notice_id(&notice.call_id) {
                self.dirty = true;
                self.notices.accept(notice, now, last_local_input_at);
            }
        }
    }

    /// The presence of the away device does not hold a message: the agent decided that the person must see it now,
    /// and the device itself can hide the alert while it shows that agent.
    fn step_notices(&mut self, now: u64) {
        if self.persisted.target.is_none() {
            self.notices.clear();
        }
        if !self.notices.is_empty() {
            let pushes = self.notices.release(&mut self.scheduler, now);
            self.enqueue_pushes(pushes, now);
        }
    }

    fn step_watches(&mut self, now: u64) {
        if self.watch_checker.poll(&mut self.persisted.watched_pull_requests, now) {
            self.dirty = true;
        }
        if self.persisted.target.is_none() || self.scheduler.is_quiet_at(now) {
            return;
        }
        let ready = watch::take_ready(&mut self.persisted.watched_pull_requests);
        if ready.is_empty() {
            return;
        }
        let pushes: Vec<OutboundPush> = ready
            .into_iter()
            .map(|(entry, info)| {
                self.scheduler.emit_ready_pull_request(
                    entry.repository,
                    entry.number,
                    entry.asked_at,
                    info.title,
                    info.kind.prompt_label(),
                    now,
                )
            })
            .collect();
        self.enqueue_pushes(pushes, now);
        self.dirty = true;
    }

    /// Presence of the device that owns the target. A target of an earlier version has no owner,
    /// so each away device counts for it.
    ///
    /// While no relay target is configured, suppress outbound push emission so
    /// unconfigured homes never burn hourly alert quotas or mark unsent prompts
    /// notified, while still expiring snoozes and retaining durable `unhandled`.
    fn presence(&self, last_local_input_at: Option<u64>) -> Presence {
        let app_foreground_connected = self
            .persisted
            .target
            .as_ref()
            .is_none_or(|target| self.broadcaster.away_device_present(target.owner_device_id.as_deref()));
        Presence {
            app_foreground_connected,
            last_local_input_at,
        }
    }

    fn resolve_missing(&mut self, present: impl Fn(&str) -> bool, now: u64, settling: bool) {
        let resolved_handled: Vec<String> = self
            .persisted
            .handled_open_prompt_ids
            .iter()
            .filter(|(pid, _)| !(present(pid) || settling && pid.starts_with("question:")))
            .map(|(pid, _)| pid.clone())
            .collect();
        for pid in resolved_handled {
            self.persisted.clear_handled_open(&pid);
            self.dirty = true;
        }
        let resolved_unhandled: Vec<String> = self
            .scheduler
            .unhandled_items()
            .into_iter()
            .filter(|item| !(present(&item.prompt_id) || settling && item.is_plain_question()))
            .map(|item| item.prompt_id.clone())
            .collect();
        for pid in resolved_unhandled {
            let clears = self.scheduler.resolve_prompt(&pid, now);
            self.enqueue_pushes(clears, now);
            self.dirty = true;
        }
    }

    fn resolve_missing_plain_questions(&mut self, now: u64) {
        let open = self.open_prompts.clone();
        self.resolve_missing(|pid| open.contains_key(pid), now, false);
    }

    fn reconcile_prompts(
        &mut self,
        incoming: Vec<PromptInput>,
        now: u64,
        last_local_input_at: Option<u64>,
        settling: bool,
    ) {
        self.received_prompt_list = true;
        let valid: Vec<PromptInput> = incoming
            .into_iter()
            .filter(|input| {
                validate_sync_id(&input.prompt_id, "prompt_id").is_ok()
                    && validate_sync_id(&input.panel_id, "panel_id").is_ok()
            })
            .collect();
        let incoming_ids: BTreeSet<String> = valid.iter().map(|input| input.prompt_id.clone()).collect();
        self.preexisting_questions.retain(|pid| incoming_ids.contains(pid));
        self.resolve_missing(|pid| incoming_ids.contains(pid), now, settling);

        let stored_ids: BTreeSet<String> = self
            .scheduler
            .unhandled_items()
            .into_iter()
            .map(|item| item.prompt_id.clone())
            .collect();
        let presence = self.presence(last_local_input_at);
        let mut next_open = BTreeMap::new();
        for input in valid {
            next_open.insert(input.prompt_id.clone(), input.panel_id.clone());
            if self
                .persisted
                .handled_open_prompt_ids
                .iter()
                .any(|(pid, _)| pid == &input.prompt_id)
            {
                continue;
            }
            if input.question.is_some() {
                if self.preexisting_questions.contains(&input.prompt_id) {
                    continue;
                }
                if settling && !stored_ids.contains(&input.prompt_id) {
                    if self.preexisting_questions.len() < MAX_UNHANDLED {
                        self.preexisting_questions.insert(input.prompt_id);
                    }
                    continue;
                }
            }
            match self.scheduler.record_prompt(input, now, presence) {
                Ok(true) => self.dirty = true,
                Ok(false) => {}
                Err(err) => tracing::warn!(%err, "failed to record push alert prompt"),
            }
        }
        self.open_prompts = next_open;
    }

    fn handle_call(&mut self, call: PushTargetCall, now: u64) {
        match call.request().clone() {
            PushTargetRequest::Snapshot { .. } => {
                self.persist_if_dirty();
                call.finish(self.wire_state());
            }
            PushTargetRequest::Register(reg) => {
                self.handle_register(reg, call.device_id());
                self.persist_if_dirty();
                call.finish(self.wire_state());
            }
            PushTargetRequest::Clear(_) => {
                self.handle_clear();
                self.persist_if_dirty();
                call.finish(self.wire_state());
            }
            PushTargetRequest::Command(cmd) => {
                self.handle_command(&cmd, now);
                self.persist_if_dirty();
                call.finish(self.wire_state());
            }
        }
    }

    fn handle_register(&mut self, reg: PushTargetRegister, owner_device_id: &str) {
        if let Err(err) = reg.validate() {
            tracing::warn!(%err, "rejected invalid push target registration");
            return;
        }
        let Ok(sealing_public_key): Result<[u8; 32], _> = reg.sealing_public_key.as_slice().try_into() else {
            tracing::warn!("rejected push target registration with invalid sealing key length");
            return;
        };
        let quiet_hours = match reg.quiet_hours.as_ref() {
            Some(wire_qh) => match QuietHours::from_proto(wire_qh) {
                Ok(qh) => Some(qh),
                Err(err) => {
                    tracing::warn!(%err, "rejected push target registration with invalid quiet hours");
                    return;
                }
            },
            None => None,
        };
        if let Err(err) = self.scheduler.set_quiet_hours(quiet_hours) {
            tracing::warn!(%err, "failed to set quiet hours from push target registration");
            return;
        }
        let next_target = PushTarget {
            relay_url: reg.relay_url,
            relay_device_id: reg.relay_device_id,
            sealing_public_key,
            home_id: reg.home_id,
            owner_device_id: Some(owner_device_id.to_owned()),
        };
        let same_destination = self
            .persisted
            .target
            .as_ref()
            .is_some_and(|target| target.same_destination(&next_target));
        if !same_destination {
            self.persisted.pending_deliveries.clear();
        }
        self.persisted.target = Some(next_target);
        self.dirty = true;
    }

    fn handle_clear(&mut self) {
        if self.persisted.target.take().is_some() || !self.persisted.pending_deliveries.is_empty() {
            self.persisted.pending_deliveries.clear();
            self.dirty = true;
        }
    }

    fn handle_command(&mut self, cmd: &PushAlertCommand, now: u64) {
        if let Err(err) = cmd.validate() {
            tracing::warn!(%err, "rejected invalid push alert command");
            return;
        }
        if self.persisted.seen_command_ids.iter().any(|id| id == &cmd.request_id) {
            return;
        }
        let Ok(kind) = PushAlertCommandKind::try_from(cmd.kind) else {
            return;
        };
        if matches!(
            kind,
            PushAlertCommandKind::WatchPullRequest | PushAlertCommandKind::UnwatchPullRequest
        ) {
            if kind == PushAlertCommandKind::WatchPullRequest {
                let _ = watch::watch_pull_request(
                    &mut self.persisted.watched_pull_requests,
                    &cmd.repository,
                    cmd.number,
                    now,
                );
            } else {
                let _ =
                    watch::unwatch_pull_request(&mut self.persisted.watched_pull_requests, &cmd.repository, cmd.number);
            }
            let _ = self.persisted.record_command_id(&cmd.request_id);
            self.dirty = true;
            return;
        }
        let Ok(scope_kind) = PushSnoozeScopeKind::try_from(cmd.scope_kind) else {
            return;
        };
        let scope = match scope_kind {
            PushSnoozeScopeKind::Prompt => SnoozeScope::Prompt(cmd.scope_id.clone()),
            PushSnoozeScopeKind::Panel => SnoozeScope::Panel(cmd.scope_id.clone()),
            PushSnoozeScopeKind::Home => SnoozeScope::Home,
            PushSnoozeScopeKind::Unspecified => return,
        };

        match kind {
            PushAlertCommandKind::Snooze => {
                if cmd.until_unix_secs <= now || cmd.until_unix_secs.saturating_sub(now) > MAX_PUSH_SNOOZE_SECS {
                    tracing::warn!(
                        until = cmd.until_unix_secs,
                        now,
                        "rejected out-of-range push snooze command"
                    );
                    return;
                }
                if let Err(err) = self.scheduler.snooze_until(&scope, cmd.until_unix_secs, now) {
                    tracing::warn!(%err, "rejected push snooze command");
                    return;
                }
            }
            PushAlertCommandKind::Wake => {
                let _ = self.scheduler.wake(&scope, now);
            }
            PushAlertCommandKind::MarkHandled => {
                let SnoozeScope::Prompt(prompt_id) = scope else {
                    return;
                };
                let panel_id = self
                    .scheduler
                    .unhandled_items()
                    .into_iter()
                    .find(|item| item.prompt_id == prompt_id)
                    .map(|item| item.panel_id.clone())
                    .or_else(|| self.open_prompts.get(&prompt_id).cloned());
                let clears = self.scheduler.mark_handled(&prompt_id, now);
                self.enqueue_pushes(clears, now);
                if let Some(panel_id) = panel_id {
                    self.persisted.record_handled_open(&prompt_id, &panel_id);
                }
            }
            PushAlertCommandKind::WatchPullRequest
            | PushAlertCommandKind::UnwatchPullRequest
            | PushAlertCommandKind::Unspecified => return,
        }

        let _ = self.persisted.record_command_id(&cmd.request_id);
        self.dirty = true;
    }

    fn enqueue_pushes(&mut self, pushes: Vec<OutboundPush>, now: u64) {
        let Some(target) = self.persisted.target.as_ref() else {
            return;
        };
        let home_unhandled_count = u32::try_from(self.scheduler.unhandled_count()).unwrap_or(u32::MAX);
        let mut to_queue = Vec::with_capacity(pushes.len());
        for push in pushes {
            match build_push_json(&push, target, home_unhandled_count, DEFAULT_TTL_SECS) {
                Ok(body) => to_queue.push(PendingDelivery {
                    push_id: push.push_id,
                    body,
                    next_attempt_at: now,
                    attempts: 0,
                }),
                Err(err) => tracing::warn!(%err, "failed to seal outbound push payload"),
            }
        }
        for delivery in to_queue {
            if self.persisted.enqueue_delivery(delivery) {
                self.dirty = true;
            }
        }
    }

    fn deliver_due(&mut self, now: u64, shutdown: &AtomicBool) {
        let mut sent_this_tick = 0usize;
        let mut idx = 0usize;
        while sent_this_tick < MAX_DELIVERIES_PER_TICK && idx < self.persisted.pending_deliveries.len() {
            if shutdown.load(Ordering::Acquire) {
                break;
            }
            let Some(target) = self.persisted.target.clone() else {
                break;
            };
            if self.persisted.pending_deliveries[idx].next_attempt_at > now {
                idx += 1;
                continue;
            }
            sent_this_tick += 1;
            let body = self.persisted.pending_deliveries[idx].body.clone();
            let outcome = self.transport.send_signed(
                &target,
                &self.persisted.signing_seed,
                &self.persisted.home_key_id,
                &body,
                now,
            );
            match outcome {
                Ok(DeliveryOutcome::Delivered) => {
                    self.persisted.pending_deliveries.remove(idx);
                    self.dirty = true;
                }
                Ok(DeliveryOutcome::RetryLater { retry_after_secs }) => {
                    let entry = &mut self.persisted.pending_deliveries[idx];
                    entry.attempts = entry.attempts.saturating_add(1);
                    if entry.attempts >= MAX_DELIVERY_ATTEMPTS {
                        tracing::warn!(
                            attempts = entry.attempts,
                            "dropping push delivery after retry limit; unhandled queue preserved"
                        );
                        self.persisted.pending_deliveries.remove(idx);
                    } else {
                        let delay = retry_backoff_secs(entry.attempts, retry_after_secs);
                        entry.next_attempt_at = now.saturating_add(delay);
                        idx += 1;
                    }
                    self.dirty = true;
                }
                Ok(DeliveryOutcome::TokenGone) => {
                    tracing::warn!("push relay reported token gone; clearing registered push target");
                    self.persisted.target = None;
                    self.persisted.pending_deliveries.clear();
                    self.dirty = true;
                    break;
                }
                Ok(DeliveryOutcome::Rejected { status }) => {
                    tracing::warn!(status, "push relay rejected delivery; dropping single attempt");
                    self.persisted.pending_deliveries.remove(idx);
                    self.dirty = true;
                }
                Err(err) => {
                    tracing::warn!(%err, "failed to send signed push request; dropping single attempt");
                    self.persisted.pending_deliveries.remove(idx);
                    self.dirty = true;
                }
            }
        }
    }

    fn wire_state(&self) -> PushAlertState {
        let handled_ids: Vec<String> = self
            .persisted
            .handled_open_prompt_ids
            .iter()
            .map(|(pid, _)| pid.clone())
            .collect();
        let identity = PushHomeIdentity {
            home_key_id: &self.home_key_id_b64u,
            home_signing_public_key: &self.home_signing_public_key_b64u,
        };
        let mut state = self.scheduler.to_wire_state(
            &self.node_id,
            self.persisted.target.is_some(),
            &handled_ids,
            Some(identity),
            &self.persisted.seen_command_ids,
        );
        state.watched_pull_requests = watch::wire_watched(&self.persisted.watched_pull_requests);
        // The hub sends it only to the owner.
        state.target_device_id = self
            .persisted
            .target
            .as_ref()
            .and_then(|target| target.owner_device_id.clone())
            .unwrap_or_default();
        state
    }

    fn persist_if_dirty(&mut self) {
        let snap = self.scheduler.snapshot();
        if snap != self.persisted.scheduler {
            self.persisted.scheduler = snap;
            self.dirty = true;
        }
        if !self.dirty {
            return;
        }
        if let Err(err) = self.persisted.save_atomic(&self.store_path) {
            tracing::warn!(%err, path = %self.store_path.display(), "failed to persist push alerts state");
        }
        self.dirty = false;
    }

    fn broadcast_if_changed(&mut self) {
        let wire = self.wire_state();
        if self.last_broadcast_state.as_ref() != Some(&wire) {
            self.broadcaster.broadcast(&wire);
            self.last_broadcast_state = Some(wire);
        }
    }
}

fn retry_backoff_secs(attempts: u32, retry_after_secs: u64) -> u64 {
    let clamped_hint = retry_after_secs.clamp(1, MAX_BACKOFF_SECS);
    if attempts <= 1 {
        return clamped_hint;
    }
    let exp = DEFAULT_RETRY_AFTER_SECS.saturating_mul(1u64 << (attempts - 2).min(5));
    clamped_hint.max(exp).min(MAX_BACKOFF_SECS)
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use horizon_sync_protocol::{PushTargetClear, QuietHours as WireQuietHours};
    use ring::agreement::{EphemeralPrivateKey, X25519};
    use ring::rand::SystemRandom;
    use tempfile::tempdir;

    use super::*;
    use crate::push_alerts::{LOCAL_PRESENCE_SECS, PRESENCE_SETTLE_SECS, PromptKindLabel};

    mod notice;
    mod plain_question;
    mod presence;
    mod watch;

    const OWNER: &str = "away-1";
    const OTHER: &str = "away-2";

    #[derive(Clone)]
    struct MockBroadcaster {
        present: Arc<Mutex<Vec<String>>>,
        broadcasts: Arc<Mutex<Vec<PushAlertState>>>,
    }

    impl MockBroadcaster {
        fn new(present: &[&str]) -> Self {
            let mock = Self {
                present: Arc::new(Mutex::new(Vec::new())),
                broadcasts: Arc::new(Mutex::new(Vec::new())),
            };
            mock.set_present(present);
            mock
        }

        fn set_present(&self, device_ids: &[&str]) {
            *self.present.lock().unwrap_or_else(PoisonError::into_inner) =
                device_ids.iter().map(|id| (*id).to_owned()).collect();
        }

        fn take_broadcasts(&self) -> Vec<PushAlertState> {
            std::mem::take(&mut *self.broadcasts.lock().unwrap_or_else(PoisonError::into_inner))
        }
    }

    impl PushStateBroadcaster for MockBroadcaster {
        fn away_device_present(&self, device_id: Option<&str>) -> bool {
            let present = self.present.lock().unwrap_or_else(PoisonError::into_inner);
            device_id.map_or(!present.is_empty(), |wanted| present.iter().any(|id| id == wanted))
        }

        fn broadcast(&self, state: &PushAlertState) {
            self.broadcasts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(state.clone());
        }
    }

    type SentPushLog = Arc<Mutex<Vec<(PushTarget, Vec<u8>, u64)>>>;

    #[derive(Clone)]
    struct MockTransport {
        outcomes: Arc<Mutex<VecDeque<Result<DeliveryOutcome, RelayError>>>>,
        sent: SentPushLog,
    }

    impl MockTransport {
        fn new() -> Self {
            Self {
                outcomes: Arc::new(Mutex::new(VecDeque::new())),
                sent: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn push_outcome(&self, outcome: Result<DeliveryOutcome, RelayError>) {
            self.outcomes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push_back(outcome);
        }

        fn sent_count(&self) -> usize {
            self.sent.lock().unwrap_or_else(PoisonError::into_inner).len()
        }

        fn sent_bodies(&self) -> Vec<serde_json::Value> {
            self.sent
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .map(|(_, body, _)| serde_json::from_slice(body).expect("valid push json"))
                .collect()
        }
    }

    impl PushDeliveryTransport for MockTransport {
        fn send_signed(
            &self,
            target: &PushTarget,
            _signing_seed: &[u8; 32],
            _home_key_id: &[u8; 16],
            body: &[u8],
            now_unix_secs: u64,
        ) -> Result<DeliveryOutcome, RelayError> {
            self.sent.lock().unwrap_or_else(PoisonError::into_inner).push((
                target.clone(),
                body.to_vec(),
                now_unix_secs,
            ));
            self.outcomes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
                .unwrap_or(Ok(DeliveryOutcome::Delivered))
        }
    }

    fn valid_sealing_key() -> Vec<u8> {
        let rng = SystemRandom::new();
        let priv_key = EphemeralPrivateKey::generate(&X25519, &rng).expect("x25519");
        priv_key.compute_public_key().expect("pub").as_ref().to_vec()
    }

    fn sample_register(quiet_hours: Option<WireQuietHours>) -> PushTargetRegister {
        PushTargetRegister {
            node_id: "home-1".into(),
            relay_url: "https://relay.example".into(),
            relay_device_id: "dev_1".into(),
            sealing_public_key: valid_sealing_key(),
            home_id: "home-id-1".into(),
            quiet_hours,
        }
    }

    fn sample_prompt(prompt_id: &str, panel_id: &str) -> PromptInput {
        PromptInput {
            prompt_id: prompt_id.into(),
            panel_id: panel_id.into(),
            panel_label: "Agent One".into(),
            workspace_label: Some("Main".into()),
            kind: PromptKindLabel::Permission,
            question: None,
        }
    }

    #[test]
    fn startup_persists_stable_home_signing_identity_with_0600_mode() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join(PUSH_ALERTS_FILENAME);
        assert!(!path.exists());

        let first = RuntimeEngine::load_or_init(
            path.clone(),
            "home-1".into(),
            MockBroadcaster::new(&[]),
            MockTransport::new(),
        )
        .expect("init first");
        assert!(path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let first_state = first.wire_state();
        first_state.validate().expect("valid wire state");
        assert!(!first_state.target_configured);
        assert_eq!(first_state.home_key_id.len(), 22);
        assert_eq!(first_state.home_signing_public_key.len(), 43);

        let second =
            RuntimeEngine::load_or_init(path, "home-1".into(), MockBroadcaster::new(&[]), MockTransport::new())
                .expect("reload second");
        let second_state = second.wire_state();
        assert_eq!(second_state.home_key_id, first_state.home_key_id);
        assert_eq!(
            second_state.home_signing_public_key,
            first_state.home_signing_public_key
        );
    }

    #[test]
    fn register_and_clear_validate_and_preserve_unhandled() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join(PUSH_ALERTS_FILENAME);
        let bc = MockBroadcaster::new(&[]);
        let tx = MockTransport::new();
        let stop = AtomicBool::new(false);
        let mut engine = RuntimeEngine::load_or_init(path, "home-1".into(), bc.clone(), tx.clone()).expect("init");

        // Open prompt before target registration stays durable and emits nothing.
        engine.step(
            1_000,
            None,
            Some(vec![sample_prompt("p1", "panel-1")]),
            Vec::new(),
            &stop,
        );
        engine.step(1_050, None, None, Vec::new(), &stop);
        assert_eq!(engine.wire_state().unhandled.len(), 1);
        assert_eq!(tx.sent_count(), 0);

        // Invalid quiet hours timezone rejects registration cleanly.
        let bad_reg = sample_register(Some(WireQuietHours {
            enabled: true,
            start_minute: 60,
            end_minute: 120,
            timezone: "Mars/Olympus".into(),
        }));
        engine.handle_register(bad_reg, OWNER);
        assert!(!engine.wire_state().target_configured);

        // Valid registration preserves durable unhandled queue and sets quiet hours.
        let ok_reg = sample_register(Some(WireQuietHours {
            enabled: false,
            start_minute: 0,
            end_minute: 0,
            timezone: "UTC".into(),
        }));
        engine.handle_register(ok_reg, OWNER);
        engine.persist_if_dirty();
        engine.broadcast_if_changed();
        let state = engine.wire_state();
        assert!(state.target_configured);
        assert_eq!(state.unhandled.len(), 1);
        assert!(!bc.take_broadcasts().is_empty());

        // Clear removes target and pending deliveries while preserving durable unhandled queue.
        let _ = PushTargetClear {
            node_id: "home-1".into(),
        };
        engine.handle_clear();
        engine.persist_if_dirty();
        assert!(!engine.wire_state().target_configured);
        assert_eq!(engine.wire_state().unhandled.len(), 1);
    }

    #[test]
    fn idempotent_snooze_wake_and_mark_handled_commands_round_trip() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join(PUSH_ALERTS_FILENAME);
        let bc = MockBroadcaster::new(&[]);
        let tx = MockTransport::new();
        let stop = AtomicBool::new(false);
        let mut engine = RuntimeEngine::load_or_init(path, "home-1".into(), bc, tx.clone()).expect("init");
        engine.handle_register(sample_register(None), OWNER);
        engine.step(
            1_000,
            None,
            Some(vec![sample_prompt("p1", "panel-1")]),
            Vec::new(),
            &stop,
        );

        // Out-of-range snooze is rejected without acking.
        let bad_snooze = PushAlertCommand {
            node_id: "home-1".into(),
            request_id: "req-bad".into(),
            kind: PushAlertCommandKind::Snooze as i32,
            scope_kind: PushSnoozeScopeKind::Home as i32,
            scope_id: String::new(),
            until_unix_secs: 1_010 + MAX_PUSH_SNOOZE_SECS + 10,
            repository: String::new(),
            number: 0,
        };
        engine.handle_command(&bad_snooze, 1_010);
        assert!(engine.wire_state().snoozes.is_empty());
        assert!(engine.wire_state().acked_request_ids.is_empty());

        // Snooze applies and is idempotent on replay.
        let snooze = PushAlertCommand {
            node_id: "home-1".into(),
            request_id: "req-snooze-1".into(),
            kind: PushAlertCommandKind::Snooze as i32,
            scope_kind: PushSnoozeScopeKind::Panel as i32,
            scope_id: "panel-1".into(),
            until_unix_secs: 2_000,
            repository: String::new(),
            number: 0,
        };
        engine.handle_command(&snooze, 1_010);
        engine.handle_command(&snooze, 1_011);
        assert_eq!(engine.wire_state().snoozes.len(), 1);
        assert_eq!(engine.wire_state().acked_request_ids, vec!["req-snooze-1"]);

        // Wake clears snooze and triggers immediate delivery on next step.
        let wake = PushAlertCommand {
            node_id: "home-1".into(),
            request_id: "req-wake-1".into(),
            kind: PushAlertCommandKind::Wake as i32,
            scope_kind: PushSnoozeScopeKind::Panel as i32,
            scope_id: "panel-1".into(),
            until_unix_secs: 0,
            repository: String::new(),
            number: 0,
        };
        engine.handle_command(&wake, 1_100);
        engine.step(1_100, None, None, Vec::new(), &stop);
        assert!(engine.wire_state().snoozes.is_empty());
        assert_eq!(tx.sent_count(), 1);

        // MarkHandled removes unhandled, emits silent clear, and blocks re-open while panel stays open.
        let mark = PushAlertCommand {
            node_id: "home-1".into(),
            request_id: "req-mark-1".into(),
            kind: PushAlertCommandKind::MarkHandled as i32,
            scope_kind: PushSnoozeScopeKind::Prompt as i32,
            scope_id: "p1".into(),
            until_unix_secs: 0,
            repository: String::new(),
            number: 0,
        };
        engine.handle_command(&mark, 1_105);
        engine.step(
            1_105,
            None,
            Some(vec![sample_prompt("p1", "panel-1")]),
            Vec::new(),
            &stop,
        );
        let after_mark = engine.wire_state();
        assert!(after_mark.unhandled.is_empty());
        assert_eq!(after_mark.handled_open_prompt_ids, vec!["p1"]);
        assert_eq!(
            after_mark.acked_request_ids,
            vec!["req-snooze-1", "req-wake-1", "req-mark-1"]
        );
        let bodies = tx.sent_bodies();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[1]["remove"], true);

        // Once the prompt resolves on the panel, handled_open_prompt_ids clears.
        engine.step(1_110, None, Some(Vec::new()), Vec::new(), &stop);
        assert!(engine.wire_state().handled_open_prompt_ids.is_empty());
    }

    #[test]
    fn presence_suppression_releases_and_token_gone_clears_target_preserving_unhandled() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join(PUSH_ALERTS_FILENAME);
        let bc = MockBroadcaster::new(&[OWNER]);
        let tx = MockTransport::new();
        let stop = AtomicBool::new(false);
        let mut engine =
            RuntimeEngine::load_or_init(path.clone(), "home-1".into(), bc.clone(), tx.clone()).expect("init");
        engine.handle_register(sample_register(None), OWNER);
        engine.persist_if_dirty();
        engine.broadcast_if_changed();
        let _ = bc.take_broadcasts();

        // Connected away device suppresses delivery.
        engine.step(
            1_000,
            None,
            Some(vec![sample_prompt("p1", "panel-1")]),
            Vec::new(),
            &stop,
        );
        engine.step(1_060, None, None, Vec::new(), &stop);
        assert_eq!(tx.sent_count(), 0);
        assert_eq!(engine.wire_state().unhandled.len(), 1);

        // Disconnect away device, but local input is recent -> still suppressed.
        bc.set_present(&[]);
        engine.step(1_100, Some(1_050), None, Vec::new(), &stop);
        assert_eq!(tx.sent_count(), 0);

        // Once local input ages out (> LOCAL_PRESENCE_SECS) plus settle delay, alert delivers.
        let inactive_at = 1_050 + LOCAL_PRESENCE_SECS;
        engine.step(inactive_at, Some(1_050), None, Vec::new(), &stop);
        assert_eq!(tx.sent_count(), 0);

        // First attempt returns RetryLater(5s), second returns TokenGone.
        tx.push_outcome(Ok(DeliveryOutcome::RetryLater { retry_after_secs: 5 }));
        tx.push_outcome(Ok(DeliveryOutcome::TokenGone));

        let due_at = inactive_at + PRESENCE_SETTLE_SECS;
        engine.step(due_at, Some(1_050), None, Vec::new(), &stop);
        assert_eq!(tx.sent_count(), 1);
        assert!(engine.wire_state().target_configured);
        assert_eq!(engine.persisted.pending_deliveries.len(), 1);

        // Before 5s backoff expires, no retry is attempted.
        engine.step(due_at + 4, Some(1_050), None, Vec::new(), &stop);
        assert_eq!(tx.sent_count(), 1);

        // At due_at + 5, retry hits TokenGone -> target cleared, pending dropped, broadcast emitted, unhandled preserved!
        engine.step(due_at + 5, Some(1_050), None, Vec::new(), &stop);
        assert_eq!(tx.sent_count(), 2);
        let state = engine.wire_state();
        assert!(!state.target_configured);
        assert_eq!(state.unhandled.len(), 1);
        assert!(engine.persisted.pending_deliveries.is_empty());
        let broadcasts = bc.take_broadcasts();
        assert!(broadcasts.last().is_some_and(|s| !s.target_configured));
    }

    #[test]
    fn runtime_worker_handles_live_home_websocket_round_trip_and_clean_shutdown() {
        use std::net::TcpStream;

        use horizon_hub::{build_pairing_ws_request, ws_transport_config};
        use horizon_sync_protocol::{
            CAPABILITY_PUSH_TARGET_V1, DeviceRole, EnvelopePayload, Hello, PROTOCOL_VERSION, SyncEnvelope,
            decode_and_sanitize_envelope, encode_envelope,
        };
        use tungstenite::Message;
        use tungstenite::client::client_with_config;

        let dir = tempdir().expect("tempdir");
        let cfg = crate::sync::SyncHomeConfig::new(dir.path().to_path_buf(), "home-1", "Home One")
            .with_port(0)
            .with_tailnet_ips(Vec::new());
        let mut svc = crate::sync::SyncHomeService::start(cfg).expect("start home service");
        assert!(dir.path().join(PUSH_ALERTS_FILENAME).exists());

        let code = svc.create_code(DeviceRole::Full).expect("create pairing code");
        let ws_url = svc.loopback_ws_url();
        let addr = ws_url
            .strip_prefix("ws://")
            .and_then(|s| s.strip_suffix("/sync"))
            .expect("loopback addr");
        let req = build_pairing_ws_request(&ws_url, code.code(), "away-1", "Away").expect("pair req");
        let stream = TcpStream::connect(addr).expect("tcp");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let (mut ws, _) = client_with_config(req, stream, Some(ws_transport_config())).expect("ws handshake");

        let send_env = |ws: &mut tungstenite::WebSocket<TcpStream>, payload: EnvelopePayload| {
            let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
            ws.send(Message::Binary(bytes.into())).expect("send");
        };
        let recv_push_state_matching =
            |ws: &mut tungstenite::WebSocket<TcpStream>, pred: &dyn Fn(&PushAlertState) -> bool| -> PushAlertState {
                for _ in 0..64 {
                    let msg = ws.read().expect("ws read");
                    if let Message::Binary(bytes) = msg
                        && let Ok(env) = decode_and_sanitize_envelope(&bytes)
                        && let Some(EnvelopePayload::PushAlertState(state)) = env.payload
                        && pred(&state)
                    {
                        return state;
                    }
                }
                panic!("timed out waiting for matching PushAlertState");
            };

        send_env(
            &mut ws,
            EnvelopePayload::Hello(Hello {
                protocol_version: PROTOCOL_VERSION,
                device_id: "away-1".into(),
                display_name: "Away".into(),
                role: DeviceRole::Full as i32,
                capabilities: vec![CAPABILITY_PUSH_TARGET_V1.into()],
                ..Default::default()
            }),
        );

        let initial = recv_push_state_matching(&mut ws, &|_| true);
        initial.validate().expect("valid initial state");
        assert_eq!(initial.node_id, "home-1");
        assert!(!initial.target_configured);
        assert_eq!(initial.home_key_id.len(), 22);
        assert_eq!(initial.home_signing_public_key.len(), 43);

        // Sync a prompt through SyncHomeService and observe broadcast.
        svc.sync_push_prompts(0, || vec![sample_prompt("p-live-1", "panel-live")]);
        let with_prompt = recv_push_state_matching(&mut ws, &|s| s.unhandled.len() == 1);
        assert_eq!(with_prompt.unhandled[0].prompt_id, "p-live-1");

        // Register target over push-target-v1.
        send_env(&mut ws, EnvelopePayload::PushTargetRegister(sample_register(None)));
        let registered = recv_push_state_matching(&mut ws, &|s| s.target_configured);
        assert_eq!(registered.unhandled.len(), 1);
        assert_eq!(registered.target_device_id, "away-1");
        let stored = PersistedPushState::load(&dir.path().join(PUSH_ALERTS_FILENAME));
        let target = stored.expect("load").expect("present").target.expect("target");
        assert_eq!(target.owner_device_id.as_deref(), Some("away-1"));

        // MarkHandled over push-target-v1 acknowledges request_id and moves prompt to handled_open_prompt_ids.
        send_env(
            &mut ws,
            EnvelopePayload::PushAlertCommand(PushAlertCommand {
                node_id: "home-1".into(),
                request_id: "req-live-1".into(),
                kind: PushAlertCommandKind::MarkHandled as i32,
                scope_kind: PushSnoozeScopeKind::Prompt as i32,
                scope_id: "p-live-1".into(),
                until_unix_secs: 0,
                repository: String::new(),
                number: 0,
            }),
        );
        let handled = recv_push_state_matching(&mut ws, &|s| s.acked_request_ids.iter().any(|id| id == "req-live-1"));
        assert!(handled.unhandled.is_empty());
        assert_eq!(handled.handled_open_prompt_ids, vec!["p-live-1"]);

        // Clear over push-target-v1 resets target_configured.
        send_env(
            &mut ws,
            EnvelopePayload::PushTargetClear(PushTargetClear {
                node_id: "home-1".into(),
            }),
        );
        let cleared = recv_push_state_matching(&mut ws, &|s| !s.target_configured);
        assert!(!cleared.target_configured);
        assert!(cleared.target_device_id.is_empty());

        svc.record_local_input(0);
        svc.record_local_input(1_700_000_000);
        let _ = ws.close(None);
        svc.stop(Duration::from_millis(500));
    }
}

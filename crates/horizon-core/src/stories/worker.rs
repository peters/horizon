//! Single ordered writer worker for `stories.sqlite`, registered in
//! [`BackgroundWork`].
//!
//! The UI thread sends events with non-blocking `try_send` on a bounded channel
//! of [`STORY_CHANNEL_CAPACITY`] slots. When the channel is full, the panel is
//! marked in memory with its newest state and retried on a later pass without
//! blocking the UI thread. The publisher thread writes loaded GitHub pull
//! request lists into a shared [`PullRequestListSlot`] and wakes this worker
//! with an empty [`StoryEvent::PullRequestsUpdated`] event; a full channel
//! loses nothing because the slot stays updated.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::{BackgroundWork, WorkSource, WorkTicket, current_unix_millis};

use super::model::{MAX_STORIES, PanelStoryFacts, StoryEvent, StoryStoreError};
use super::store::StoryStore;
use super::work::{
    KnownPullRequest, MAX_CACHED_WORK_PANELS, PullRequestListSlot, SessionWorkFacts, StoryPullRequestSink,
};

/// Bounded capacity of the channel between the UI thread and the stories writer.
pub const STORY_CHANNEL_CAPACITY: usize = 256;

/// Maximum time a normal exit waits for the worker to drain queued story writes.
pub const STORY_EXIT_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

enum WorkerMsg {
    Event {
        event: StoryEvent,
        ticket: WorkTicket,
    },
    #[cfg(test)]
    Hold {
        held: SyncSender<()>,
        release: Receiver<()>,
    },
}

#[derive(Default)]
struct PendingPanelEvents {
    observed: Option<Box<PanelStoryFacts>>,
    work: Option<Box<SessionWorkFacts>>,
    ended_session: Option<(String, String, i64)>,
    closed_at_ms: Option<i64>,
}

impl PendingPanelEvents {
    const fn is_empty(&self) -> bool {
        self.observed.is_none() && self.work.is_none() && self.ended_session.is_none() && self.closed_at_ms.is_none()
    }
}

/// Non-blocking UI-thread handle to the single stories writer thread.
pub struct StoryRecorder {
    path: PathBuf,
    background: BackgroundWork,
    capacity: usize,
    max_stories: usize,
    tx: Option<SyncSender<WorkerMsg>>,
    shared_tx: Arc<Mutex<Option<SyncSender<WorkerMsg>>>>,
    pr_slot: PullRequestListSlot,
    done_rx: Option<Receiver<()>>,
    spawn_failed: bool,
    pending: HashMap<String, PendingPanelEvents>,
}

impl StoryRecorder {
    /// Creates a lazy recorder targeting `path` with the default bounded channel
    /// ([`STORY_CHANNEL_CAPACITY`]) and story cap ([`MAX_STORIES`]).
    ///
    /// No thread starts and no file opens until the first event is sent.
    #[must_use]
    pub fn new(path: PathBuf, background: BackgroundWork) -> Self {
        Self::with_limits(path, background, STORY_CHANNEL_CAPACITY, MAX_STORIES)
    }

    /// Creates a lazy recorder with explicit channel capacity and story cap.
    #[must_use]
    pub fn with_limits(path: PathBuf, background: BackgroundWork, capacity: usize, max_stories: usize) -> Self {
        Self {
            path,
            background,
            capacity: capacity.max(1),
            max_stories,
            tx: None,
            shared_tx: Arc::new(Mutex::new(None)),
            pr_slot: PullRequestListSlot::new(),
            done_rx: None,
            spawn_failed: false,
            pending: HashMap::new(),
        }
    }

    /// Returns a thread-safe sink that writes loaded pull request snapshots
    /// into the shared slot and wakes this worker without blocking.
    #[must_use]
    pub fn pull_request_sink(&self) -> StoryPullRequestSink {
        let shared_tx = Arc::clone(&self.shared_tx);
        let background = self.background.clone();
        let wake = Arc::new(move || {
            let sender = shared_tx.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let Some(tx) = sender else {
                return;
            };
            let ticket = background.begin(WorkSource::Stories);
            match tx.try_send(WorkerMsg::Event {
                event: StoryEvent::PullRequestsUpdated,
                ticket,
            }) {
                Ok(()) => {}
                Err(
                    TrySendError::Full(WorkerMsg::Event { ticket, .. })
                    | TrySendError::Disconnected(WorkerMsg::Event { ticket, .. }),
                ) => {
                    ticket.finish_quiet();
                }
                #[cfg(test)]
                Err(
                    TrySendError::Full(WorkerMsg::Hold { .. }) | TrySendError::Disconnected(WorkerMsg::Hold { .. }),
                ) => {}
            }
        });
        StoryPullRequestSink::new(self.pr_slot.clone(), wake)
    }

    /// Whether the worker thread has been started.
    #[must_use]
    pub const fn is_started(&self) -> bool {
        self.tx.is_some()
    }

    /// Whether any panels are marked for retry after a full channel.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Number of panels currently marked for retry after a full channel.
    #[must_use]
    pub fn pending_panel_count(&self) -> usize {
        self.pending.len()
    }

    /// Queues `event` with a non-blocking `try_send`. If the channel is full,
    /// marks the panel so its newest value goes out on a later pass.
    pub fn send(&mut self, event: StoryEvent) {
        self.flush_pending();
        if let Some(panel) = event.panel()
            && self.pending.contains_key(panel)
        {
            self.mark_pending(event);
            return;
        }
        if !self.ensure_started() {
            return;
        }
        if let Err(unsent) = self.try_send_one(event) {
            self.mark_pending(unsent);
        }
    }

    /// Attempts non-blocking `try_send` for all panels previously marked when
    /// the channel was full.
    pub fn flush_pending(&mut self) {
        if self.pending.is_empty() || !self.ensure_started() {
            return;
        }
        let panels: Vec<String> = self.pending.keys().cloned().collect();
        for panel in panels {
            let Some(mut entry) = self.pending.remove(&panel) else {
                continue;
            };
            let mut blocked = false;

            if let Some(facts) = entry.observed.take()
                && let Err(StoryEvent::PanelObserved(unsent)) = self.try_send_one(StoryEvent::PanelObserved(facts))
            {
                entry.observed = Some(unsent);
                blocked = true;
            }
            if !blocked
                && let Some(work) = entry.work.take()
                && let Err(StoryEvent::SessionWork(unsent)) = self.try_send_one(StoryEvent::SessionWork(work))
            {
                entry.work = Some(unsent);
                blocked = true;
            }
            if !blocked
                && let Some((agent, session_id, ended_ms)) = entry.ended_session.take()
                && let Err(StoryEvent::SessionEnded {
                    agent,
                    session_id,
                    ended_ms,
                    ..
                }) = self.try_send_one(StoryEvent::SessionEnded {
                    panel: panel.clone(),
                    agent,
                    session_id,
                    ended_ms,
                })
            {
                entry.ended_session = Some((agent, session_id, ended_ms));
                blocked = true;
            }
            if !blocked
                && let Some(ended_ms) = entry.closed_at_ms.take()
                && let Err(StoryEvent::PanelClosed { ended_ms, .. }) = self.try_send_one(StoryEvent::PanelClosed {
                    panel: panel.clone(),
                    ended_ms,
                })
            {
                entry.closed_at_ms = Some(ended_ms);
                blocked = true;
            }

            if !entry.is_empty() {
                self.pending.insert(panel, entry);
            }
            if blocked {
                break;
            }
        }
    }

    /// Closes the worker channel and waits up to `timeout` for queued writes to
    /// finish. Returns `true` when the worker drained all queued items within
    /// `timeout` (or was never started).
    pub fn shutdown(&mut self, timeout: Duration) -> bool {
        self.flush_pending();
        *self.shared_tx.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.tx = None;
        let Some(done_rx) = self.done_rx.take() else {
            return true;
        };
        let drained = done_rx.recv_timeout(timeout).is_ok();
        if !drained {
            tracing::warn!(
                pending_panels = self.pending.len(),
                "timed out waiting for stories worker to drain on exit"
            );
        }
        drained
    }

    /// Blocks the worker thread until `release` drops or sends, for deterministic
    /// full-channel and exit-timeout tests without sleeps. Returns when the worker has
    /// taken the message, so the whole channel is free for the test.
    #[cfg(test)]
    pub(crate) fn hold_for_test(&mut self, release: Receiver<()>) -> bool {
        if !self.ensure_started() {
            return false;
        }
        let (held, is_held) = mpsc::sync_channel(1);
        self.tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(WorkerMsg::Hold { held, release }).is_ok())
            && is_held.recv_timeout(Duration::from_secs(10)).is_ok()
    }

    fn ensure_started(&mut self) -> bool {
        if self.tx.is_some() {
            return true;
        }
        if self.spawn_failed {
            return false;
        }
        let (tx, rx) = mpsc::sync_channel(self.capacity);
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        let path = self.path.clone();
        let max_stories = self.max_stories;
        let pr_slot = self.pr_slot.clone();
        let spawn_result = self
            .background
            .spawn_service(WorkSource::Stories, "horizon-stories", move || {
                run_worker(&path, max_stories, &pr_slot, &rx);
                let _ = done_tx.send(());
            });
        if spawn_result.is_ok() {
            *self.shared_tx.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx.clone());
            self.tx = Some(tx);
            self.done_rx = Some(done_rx);
            true
        } else {
            self.spawn_failed = true;
            tracing::warn!("failed to start stories writer thread");
            false
        }
    }

    fn try_send_one(&mut self, event: StoryEvent) -> Result<(), StoryEvent> {
        let Some(tx) = &self.tx else {
            return Err(event);
        };
        let ticket = self.background.begin(WorkSource::Stories);
        match tx.try_send(WorkerMsg::Event { event, ticket }) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(WorkerMsg::Event { event, ticket })) => {
                ticket.finish_quiet();
                Err(event)
            }
            Err(TrySendError::Disconnected(WorkerMsg::Event { event, ticket })) => {
                ticket.finish_quiet();
                *self.shared_tx.lock().unwrap_or_else(PoisonError::into_inner) = None;
                self.tx = None;
                self.spawn_failed = true;
                let _ = event;
                Ok(())
            }
            #[cfg(test)]
            Err(TrySendError::Full(WorkerMsg::Hold { .. }) | TrySendError::Disconnected(WorkerMsg::Hold { .. })) => {
                Ok(())
            }
        }
    }

    fn mark_pending(&mut self, event: StoryEvent) {
        match event {
            StoryEvent::PanelObserved(facts) => {
                let entry = self.pending.entry(facts.panel.clone()).or_default();
                // The panel is live again, so an unsent end that is older than this value must not follow it.
                entry.closed_at_ms = None;
                if entry
                    .ended_session
                    .as_ref()
                    .is_some_and(|(agent, session_id, _)| *agent == facts.agent && *session_id == facts.session_id)
                {
                    entry.ended_session = None;
                }
                entry.observed = Some(facts);
            }
            StoryEvent::SessionWork(facts) => {
                let entry = self.pending.entry(facts.panel.clone()).or_default();
                entry.work = Some(facts);
            }
            StoryEvent::PullRequestsUpdated => {
                // Nothing to queue: the shared slot keeps the newest list.
            }
            StoryEvent::SessionEnded {
                panel,
                agent,
                session_id,
                ended_ms,
            } => {
                let entry = self.pending.entry(panel).or_default();
                entry.ended_session = Some((agent, session_id, ended_ms));
            }
            StoryEvent::PanelClosed { panel, ended_ms } => {
                let entry = self.pending.entry(panel).or_default();
                entry.closed_at_ms = Some(ended_ms);
            }
        }
    }
}

pub(super) enum WorkerStore {
    Unopened,
    Open(StoryStore),
    Disabled,
}

/// Worker-owned state across events: the open store handle, the bounded
/// in-memory `SessionWorkFacts` cache (at most 256 panels), and the latest
/// known GitHub pull request snapshot.
pub(super) struct WorkerState {
    pub(super) store: WorkerStore,
    pub(super) write_error_logged: bool,
    work_cache: HashMap<String, (u64, SessionWorkFacts)>,
    work_seq: u64,
    known_prs: Arc<Vec<KnownPullRequest>>,
}

impl Default for WorkerState {
    fn default() -> Self {
        Self {
            store: WorkerStore::Unopened,
            write_error_logged: false,
            work_cache: HashMap::new(),
            work_seq: 0,
            known_prs: Arc::new(Vec::new()),
        }
    }
}

impl WorkerState {
    #[cfg(test)]
    pub(super) fn cached_work_len(&self) -> usize {
        self.work_cache.len()
    }

    fn cache_work(&mut self, facts: SessionWorkFacts) {
        self.work_seq = self.work_seq.wrapping_add(1);
        let seq = self.work_seq;
        if !self.work_cache.contains_key(&facts.panel)
            && self.work_cache.len() >= MAX_CACHED_WORK_PANELS
            && let Some(oldest_panel) = self
                .work_cache
                .iter()
                .min_by_key(|(_, (entry_seq, _))| *entry_seq)
                .map(|(panel, _)| panel.clone())
        {
            self.work_cache.remove(&oldest_panel);
        }
        self.work_cache.insert(facts.panel.clone(), (seq, facts));
    }

    fn ensure_open(&mut self, path: &std::path::Path, max_stories: usize) -> bool {
        if matches!(self.store, WorkerStore::Disabled) {
            return false;
        }
        if matches!(self.store, WorkerStore::Unopened) {
            match StoryStore::open_with_max_stories(path, max_stories) {
                Ok(opened) => self.store = WorkerStore::Open(opened),
                Err(StoryStoreError::NewerSchemaVersion { found, supported }) => {
                    tracing::warn!(
                        schema_version = found,
                        supported_version = supported,
                        "stories store has a newer schema version; recording disabled"
                    );
                    self.store = WorkerStore::Disabled;
                    return false;
                }
                Err(_) => {
                    tracing::warn!("could not open stories store; recording disabled");
                    self.store = WorkerStore::Disabled;
                    return false;
                }
            }
        }
        matches!(self.store, WorkerStore::Open(_))
    }

    fn log_write_result(&mut self, result: &Result<bool, StoryStoreError>) -> bool {
        if let Ok(changed) = result {
            self.write_error_logged = false;
            *changed
        } else {
            if !self.write_error_logged {
                tracing::warn!("failed to write story update");
                self.write_error_logged = true;
            }
            false
        }
    }
}

fn run_worker(path: &std::path::Path, max_stories: usize, pr_slot: &PullRequestListSlot, rx: &Receiver<WorkerMsg>) {
    let mut state = WorkerState::default();

    while let Ok(msg) = rx.recv() {
        match msg {
            WorkerMsg::Event { event, ticket } => {
                handle_worker_event(path, max_stories, pr_slot, &mut state, &event);
                ticket.finish_quiet();
            }
            #[cfg(test)]
            WorkerMsg::Hold { held, release } => {
                let _ = held.send(());
                let _ = release.recv();
            }
        }
    }
}

pub(super) fn handle_worker_event(
    path: &std::path::Path,
    max_stories: usize,
    pr_slot: &PullRequestListSlot,
    state: &mut WorkerState,
    event: &StoryEvent,
) {
    if !state.ensure_open(path, max_stories) {
        return;
    }

    // Pull any newly published GitHub list before handling the event so
    // `SessionWork` and `PanelObserved` immediately see the newest list.
    let mut slot_applied = false;
    if let Some(next_prs) = pr_slot.take_if_newer() {
        state.known_prs = next_prs;
        apply_known_prs_to_state(state, event_time_ms(event));
        slot_applied = true;
    }

    match event {
        StoryEvent::PanelObserved(facts) => {
            let changed = {
                let res = match &mut state.store {
                    WorkerStore::Open(opened) => opened.record_panel_observed(facts),
                    _ => return,
                };
                state.log_write_result(&res)
            };
            if changed
                && let Some((_, cached)) = state.work_cache.get(&facts.panel).cloned()
                && cached.agent == facts.agent
                && cached.session_id == facts.session_id
            {
                let others: Vec<&SessionWorkFacts> = state.work_cache.values().map(|(_, f)| f).collect();
                let known = Arc::clone(&state.known_prs);
                let res = match &mut state.store {
                    WorkerStore::Open(opened) => {
                        opened.record_session_work_with_context(&cached, &known, &others, Some(facts.now_ms))
                    }
                    _ => return,
                };
                let _ = state.log_write_result(&res);
            }
        }
        StoryEvent::SessionWork(facts) => {
            state.cache_work((**facts).clone());
            let others: Vec<&SessionWorkFacts> = state.work_cache.values().map(|(_, f)| f).collect();
            let known = Arc::clone(&state.known_prs);
            let res = match &mut state.store {
                WorkerStore::Open(opened) => opened.record_session_work_with_context(facts, &known, &others, None),
                _ => return,
            };
            let _ = state.log_write_result(&res);
        }
        StoryEvent::PullRequestsUpdated => {
            if !slot_applied && !state.known_prs.is_empty() {
                apply_known_prs_to_state(state, current_unix_millis());
            }
        }
        StoryEvent::SessionEnded {
            panel,
            agent,
            session_id,
            ended_ms,
        } => {
            let res = match &mut state.store {
                WorkerStore::Open(opened) => opened.record_session_ended(panel, agent, session_id, *ended_ms),
                _ => return,
            };
            let _ = state.log_write_result(&res);
        }
        StoryEvent::PanelClosed { panel, ended_ms } => {
            state.work_cache.remove(panel);
            let res = match &mut state.store {
                WorkerStore::Open(opened) => opened.record_panel_closed(panel, *ended_ms),
                _ => return,
            };
            let _ = state.log_write_result(&res);
        }
    }

    // If a new PR list arrived while handling the event (for example after a
    // full-channel wake was dropped), pick it up before going back to sleep.
    if let Some(next_prs) = pr_slot.take_if_newer() {
        state.known_prs = next_prs;
        apply_known_prs_to_state(state, current_unix_millis());
    }
}

fn apply_known_prs_to_state(state: &mut WorkerState, now_ms: i64) {
    let cached: Vec<&SessionWorkFacts> = state.work_cache.values().map(|(_, f)| f).collect();
    let known = Arc::clone(&state.known_prs);
    let res = match &mut state.store {
        WorkerStore::Open(opened) => opened.apply_known_pull_requests(&known, &cached, now_ms),
        _ => return,
    };
    let _ = state.log_write_result(&res);
}

fn event_time_ms(event: &StoryEvent) -> i64 {
    match event {
        StoryEvent::PanelObserved(facts) => facts.now_ms,
        StoryEvent::SessionWork(facts) => facts.now_ms,
        StoryEvent::SessionEnded { ended_ms, .. } | StoryEvent::PanelClosed { ended_ms, .. } => *ended_ms,
        StoryEvent::PullRequestsUpdated => current_unix_millis(),
    }
}

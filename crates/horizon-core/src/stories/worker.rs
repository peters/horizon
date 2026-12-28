//! Single ordered writer worker for `stories.sqlite`, registered in
//! [`BackgroundWork`].
//!
//! The UI thread sends events with non-blocking `try_send` on a bounded channel
//! of [`STORY_CHANNEL_CAPACITY`] slots. When the channel is full, the panel is
//! marked in memory with its newest state and retried on a later pass without
//! blocking the UI thread. At a normal exit, [`StoryRecorder::shutdown`] closes
//! the channel and waits up to [`STORY_EXIT_FLUSH_TIMEOUT`] for queued writes
//! to finish.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::time::Duration;

use crate::{BackgroundWork, WorkSource, WorkTicket};

use super::model::{MAX_STORIES, PanelStoryFacts, StoryEvent, StoryStoreError};
use super::store::StoryStore;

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
    ended_session: Option<(String, String, i64)>,
    closed_at_ms: Option<i64>,
}

impl PendingPanelEvents {
    const fn is_empty(&self) -> bool {
        self.observed.is_none() && self.ended_session.is_none() && self.closed_at_ms.is_none()
    }
}

/// Non-blocking UI-thread handle to the single stories writer thread.
pub struct StoryRecorder {
    path: PathBuf,
    background: BackgroundWork,
    capacity: usize,
    max_stories: usize,
    tx: Option<SyncSender<WorkerMsg>>,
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
            done_rx: None,
            spawn_failed: false,
            pending: HashMap::new(),
        }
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
        let panel = event.panel().to_owned();
        if self.pending.contains_key(&panel) {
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
        let spawn_result = self
            .background
            .spawn_service(WorkSource::Stories, "horizon-stories", move || {
                run_worker(&path, max_stories, &rx);
                let _ = done_tx.send(());
            });
        if spawn_result.is_ok() {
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

fn run_worker(path: &std::path::Path, max_stories: usize, rx: &Receiver<WorkerMsg>) {
    let mut store = WorkerStore::Unopened;
    let mut write_error_logged = false;

    while let Ok(msg) = rx.recv() {
        match msg {
            WorkerMsg::Event { event, ticket } => {
                handle_event(path, max_stories, &mut store, &mut write_error_logged, &event);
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

pub(super) fn handle_event(
    path: &std::path::Path,
    max_stories: usize,
    store: &mut WorkerStore,
    write_error_logged: &mut bool,
    event: &StoryEvent,
) {
    if matches!(store, WorkerStore::Disabled) {
        return;
    }
    if matches!(store, WorkerStore::Unopened) {
        match StoryStore::open_with_max_stories(path, max_stories) {
            Ok(opened) => *store = WorkerStore::Open(opened),
            Err(StoryStoreError::NewerSchemaVersion { found, supported }) => {
                tracing::warn!(
                    schema_version = found,
                    supported_version = supported,
                    "stories store has a newer schema version; recording disabled"
                );
                *store = WorkerStore::Disabled;
                return;
            }
            Err(_) => {
                tracing::warn!("could not open stories store; recording disabled");
                *store = WorkerStore::Disabled;
                return;
            }
        }
    }
    let WorkerStore::Open(opened) = store else {
        return;
    };
    match opened.record_event(event) {
        Ok(_) => {
            *write_error_logged = false;
        }
        Err(_) => {
            if !*write_error_logged {
                tracing::warn!("failed to write story update");
                *write_error_logged = true;
            }
        }
    }
}

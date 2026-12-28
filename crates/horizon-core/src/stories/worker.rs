//! Single ordered writer worker for `stories.sqlite`, registered in
//! [`BackgroundWork`].
//!
//! The UI thread sends events with non-blocking `try_send` on a bounded channel
//! of [`STORY_CHANNEL_CAPACITY`] slots. When the channel is full, the panel is
//! marked in memory with its newest state and retried on a later pass without
//! blocking the UI thread. The publisher thread writes loaded GitHub pull
//! request lists into a shared [`PullRequestListSlot`] and reads wire-ready
//! story snapshots from [`StoryFeed`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use crate::{BackgroundWork, WorkSource};

use super::action_bridge::{NoteCommit, StoryActionHandle};
use super::feed::{RevisionCounter, StoryFeed, StoryFeedWriter};
use super::model::{LivePanelFacts, MAX_STORIES, PanelStoryFacts, StoryEvent};
use super::work::{PullRequestListSlot, SessionWorkFacts, StoryPullRequestSink};
use super::worker_state::{WorkerContext, WorkerMsg, run_worker};

#[cfg(test)]
pub(super) use super::worker_state::{WorkerState, handle_worker_event};

/// Bounded capacity of the channel between the UI thread and the stories writer.
pub const STORY_CHANNEL_CAPACITY: usize = 256;

/// Maximum time a normal exit waits for the worker to drain queued story writes.
pub const STORY_EXIT_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

/// Longest time that the publisher waits for the store before Enter of a first note.
const NOTE_COMMIT_TIMEOUT: Duration = Duration::from_secs(2);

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

struct WorkerLauncher {
    path: PathBuf,
    background: BackgroundWork,
    capacity: usize,
    max_stories: usize,
    pr_slot: PullRequestListSlot,
    feed_writer: StoryFeedWriter,
    actions: StoryActionHandle,
    revisions: RevisionCounter,
    tx: Option<SyncSender<WorkerMsg>>,
    done_rx: Option<Receiver<()>>,
    spawn_failed: bool,
    shut_down: bool,
}

impl WorkerLauncher {
    fn ensure_started(&mut self) -> Option<SyncSender<WorkerMsg>> {
        if let Some(tx) = &self.tx {
            return Some(tx.clone());
        }
        if self.spawn_failed || self.shut_down {
            return None;
        }
        let (tx, rx) = mpsc::sync_channel(self.capacity);
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        let path = self.path.clone();
        let max_stories = self.max_stories;
        let pr_slot = self.pr_slot.clone();
        let feed_writer = self.feed_writer.clone();
        let actions = self.actions.clone();
        let background = self.background.clone();
        let revisions = self.revisions;
        let spawn_result = self
            .background
            .spawn_service(WorkSource::Stories, "horizon-stories", move || {
                let ctx = WorkerContext {
                    path: &path,
                    max_stories,
                    pr_slot: &pr_slot,
                    feed_writer: &feed_writer,
                    actions: &actions,
                    background: &background,
                };
                run_worker(&ctx, revisions, &rx);
                let _ = done_tx.send(());
            });
        if spawn_result.is_ok() {
            self.tx = Some(tx.clone());
            self.done_rx = Some(done_rx);
            Some(tx)
        } else {
            self.spawn_failed = true;
            tracing::warn!("failed to start stories writer thread");
            None
        }
    }

    fn current_tx(&self) -> Option<SyncSender<WorkerMsg>> {
        self.tx.clone()
    }

    fn mark_disconnected(&mut self) {
        self.tx = None;
        self.spawn_failed = true;
    }

    fn begin_shutdown(&mut self) -> Option<Receiver<()>> {
        self.shut_down = true;
        self.tx = None;
        self.done_rx.take()
    }
}

/// Non-blocking UI-thread handle to the single stories writer thread.
pub struct StoryRecorder {
    background: BackgroundWork,
    pr_slot: PullRequestListSlot,
    feed: StoryFeed,
    actions: StoryActionHandle,
    launcher: Arc<Mutex<WorkerLauncher>>,
    pending: HashMap<String, PendingPanelEvents>,
    pending_live_panels: Option<Vec<LivePanelFacts>>,
}

impl StoryRecorder {
    /// Creates a lazy recorder targeting `path` with the default bounded channel
    /// ([`STORY_CHANNEL_CAPACITY`]) and story cap ([`MAX_STORIES`]).
    ///
    /// No thread starts and no file opens until the first event or snapshot
    /// request arrives.
    #[must_use]
    pub fn new(path: PathBuf, background: BackgroundWork) -> Self {
        Self::with_limits(path, background, STORY_CHANNEL_CAPACITY, MAX_STORIES)
    }

    /// Creates a lazy recorder with explicit channel capacity and story cap.
    #[must_use]
    pub fn with_limits(path: PathBuf, background: BackgroundWork, capacity: usize, max_stories: usize) -> Self {
        Self::with_limits_and_revisions(path, background, capacity, max_stories, RevisionCounter::new())
    }

    /// Creates a lazy recorder with an explicit [`RevisionCounter`] seed
    /// (for deterministic multi-process restart tests).
    #[must_use]
    pub fn with_limits_and_revisions(
        path: PathBuf,
        background: BackgroundWork,
        capacity: usize,
        max_stories: usize,
        revisions: RevisionCounter,
    ) -> Self {
        let pr_slot = PullRequestListSlot::new();
        // The launcher owns the feed writer, so its own wake callback must not keep it alive.
        let wake_slot: Arc<OnceLock<Weak<Mutex<WorkerLauncher>>>> = Arc::new(OnceLock::new());
        let wake_ref = Arc::clone(&wake_slot);
        let wake = Arc::new(move || {
            let Some(launcher) = wake_ref.get().and_then(Weak::upgrade) else {
                return;
            };
            let sender = launcher.lock().unwrap_or_else(PoisonError::into_inner).ensure_started();
            if let Some(tx) = sender {
                let _ = tx.try_send(WorkerMsg::RefreshSnapshot);
            }
        });
        let (feed, feed_writer) = StoryFeed::channel(wake);
        let action_wake_ref = Arc::clone(&wake_slot);
        let action_wake = Arc::new(move || {
            let Some(launcher) = action_wake_ref.get().and_then(Weak::upgrade) else {
                return;
            };
            let sender = launcher.lock().unwrap_or_else(PoisonError::into_inner).ensure_started();
            if let Some(tx) = sender {
                let _ = tx.try_send(WorkerMsg::ProcessActions);
            }
        });
        let commit_ref = Arc::clone(&wake_slot);
        let commit_note = Arc::new(move |panel: String, now_ms: i64| {
            let Some(launcher) = commit_ref.get().and_then(Weak::upgrade) else {
                return NoteCommit::Failed;
            };
            let sender = launcher.lock().unwrap_or_else(PoisonError::into_inner).ensure_started();
            let Some(tx) = sender else {
                return NoteCommit::Failed;
            };
            let (reply_tx, reply_rx) = mpsc::sync_channel(1);
            match tx.try_send(WorkerMsg::CommitNoteSent {
                panel,
                now_ms,
                reply_tx,
            }) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => return NoteCommit::Busy,
                Err(TrySendError::Disconnected(_)) => return NoteCommit::Failed,
            }
            match reply_rx.recv_timeout(NOTE_COMMIT_TIMEOUT) {
                Ok(true) => NoteCommit::Committed,
                Ok(false) | Err(_) => NoteCommit::Failed,
            }
        });
        let actions = StoryActionHandle::new(action_wake, commit_note);
        let launcher = Arc::new(Mutex::new(WorkerLauncher {
            path,
            background: background.clone(),
            capacity: capacity.max(1),
            max_stories,
            pr_slot: pr_slot.clone(),
            feed_writer,
            actions: actions.clone(),
            revisions,
            tx: None,
            done_rx: None,
            spawn_failed: false,
            shut_down: false,
        }));
        let _ = wake_slot.set(Arc::downgrade(&launcher));
        Self {
            background,
            pr_slot,
            feed,
            actions,
            launcher,
            pending: HashMap::new(),
            pending_live_panels: None,
        }
    }

    /// Returns a thread-safe sink that writes loaded pull request snapshots
    /// into the shared slot and wakes this worker without blocking.
    #[must_use]
    pub fn pull_request_sink(&self) -> StoryPullRequestSink {
        let launcher = Arc::clone(&self.launcher);
        let background = self.background.clone();
        let wake = Arc::new(move || {
            let sender = launcher.lock().unwrap_or_else(PoisonError::into_inner).current_tx();
            let Some(tx) = sender else {
                return;
            };
            let ticket = background.begin(WorkSource::Stories);
            if let Err(
                TrySendError::Full(WorkerMsg::Event { ticket, .. })
                | TrySendError::Disconnected(WorkerMsg::Event { ticket, .. }),
            ) = tx.try_send(WorkerMsg::Event {
                event: StoryEvent::PullRequestsUpdated,
                ticket,
            }) {
                ticket.finish_quiet();
            }
        });
        StoryPullRequestSink::new(self.pr_slot.clone(), wake)
    }

    /// Returns a cheaply cloneable [`StoryFeed`] read handle for the Device Sync
    /// home publisher.
    #[must_use]
    pub fn feed(&self) -> StoryFeed {
        self.feed.clone()
    }

    /// Returns a cheaply cloneable [`StoryActionHandle`] for `stories-v1`
    /// actions and initial note delivery.
    #[must_use]
    pub fn action_handle(&self) -> StoryActionHandle {
        self.actions.clone()
    }

    /// Whether the worker thread has been started.
    #[must_use]
    pub fn is_started(&self) -> bool {
        self.launcher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .current_tx()
            .is_some()
    }

    /// Whether any panels or live facts are marked for retry after a full channel.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty() || self.pending_live_panels.is_some()
    }

    /// Number of panels currently marked for retry after a full channel.
    #[must_use]
    pub fn pending_panel_count(&self) -> usize {
        self.pending.len()
    }

    /// Queues `event` with a non-blocking `try_send`. If the channel is full,
    /// marks the panel (or newest live panels list) so its newest value goes
    /// out on a later pass.
    pub fn send(&mut self, event: StoryEvent) {
        self.flush_pending();
        if let Some(panel) = event.panel()
            && self.pending.contains_key(panel)
        {
            self.mark_pending(event);
            return;
        }
        if matches!(event, StoryEvent::LivePanels(_)) && self.pending_live_panels.is_some() {
            self.mark_pending(event);
            return;
        }
        let Some(tx) = self.ensure_started() else {
            return;
        };
        if let Err(unsent) = self.try_send_one(&tx, event) {
            self.mark_pending(unsent);
        }
    }

    /// Attempts non-blocking `try_send` for all panels and live facts
    /// previously marked when the channel was full.
    pub fn flush_pending(&mut self) {
        if !self.has_pending() {
            return;
        }
        let Some(tx) = self.ensure_started() else {
            return;
        };
        let panels: Vec<String> = self.pending.keys().cloned().collect();
        let mut blocked = false;
        for panel in panels {
            let Some(mut entry) = self.pending.remove(&panel) else {
                continue;
            };
            blocked = self.flush_panel_entry(&tx, &panel, &mut entry);
            if !entry.is_empty() {
                self.pending.insert(panel, entry);
            }
            if blocked {
                break;
            }
        }
        if !blocked
            && let Some(live) = self.pending_live_panels.take()
            && let Err(StoryEvent::LivePanels(unsent)) = self.try_send_one(&tx, StoryEvent::LivePanels(live))
        {
            self.pending_live_panels = Some(unsent);
        }
    }

    fn flush_panel_entry(&mut self, tx: &SyncSender<WorkerMsg>, panel: &str, entry: &mut PendingPanelEvents) -> bool {
        if let Some(facts) = entry.observed.take()
            && let Err(StoryEvent::PanelObserved(unsent)) = self.try_send_one(tx, StoryEvent::PanelObserved(facts))
        {
            entry.observed = Some(unsent);
            return true;
        }
        if let Some(work) = entry.work.take()
            && let Err(StoryEvent::SessionWork(unsent)) = self.try_send_one(tx, StoryEvent::SessionWork(work))
        {
            entry.work = Some(unsent);
            return true;
        }
        if let Some((agent, session_id, ended_ms)) = entry.ended_session.take()
            && let Err(StoryEvent::SessionEnded {
                agent,
                session_id,
                ended_ms,
                ..
            }) = self.try_send_one(
                tx,
                StoryEvent::SessionEnded {
                    panel: panel.to_owned(),
                    agent,
                    session_id,
                    ended_ms,
                },
            )
        {
            entry.ended_session = Some((agent, session_id, ended_ms));
            return true;
        }
        if let Some(ended_ms) = entry.closed_at_ms.take()
            && let Err(StoryEvent::PanelClosed { ended_ms, .. }) = self.try_send_one(
                tx,
                StoryEvent::PanelClosed {
                    panel: panel.to_owned(),
                    ended_ms,
                },
            )
        {
            entry.closed_at_ms = Some(ended_ms);
            return true;
        }
        false
    }

    /// Closes the worker channel and waits up to `timeout` for queued writes to
    /// finish. Returns `true` when the worker drained all queued items within
    /// `timeout` (or was never started).
    pub fn shutdown(&mut self, timeout: Duration) -> bool {
        self.flush_pending();
        let done_rx = self
            .launcher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .begin_shutdown();
        let Some(done_rx) = done_rx else {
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
        let Some(tx) = self.ensure_started() else {
            return false;
        };
        let (held, is_held) = mpsc::sync_channel(1);
        tx.try_send(WorkerMsg::Hold { held, release }).is_ok() && is_held.recv_timeout(Duration::from_secs(10)).is_ok()
    }

    fn ensure_started(&self) -> Option<SyncSender<WorkerMsg>> {
        self.launcher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ensure_started()
    }

    fn try_send_one(&self, tx: &SyncSender<WorkerMsg>, event: StoryEvent) -> Result<(), StoryEvent> {
        let ticket = self.background.begin(WorkSource::Stories);
        match tx.try_send(WorkerMsg::Event { event, ticket }) {
            Err(TrySendError::Full(WorkerMsg::Event { event, ticket })) => {
                ticket.finish_quiet();
                Err(event)
            }
            Err(TrySendError::Disconnected(WorkerMsg::Event { event, ticket })) => {
                ticket.finish_quiet();
                self.launcher
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .mark_disconnected();
                let _ = event;
                Ok(())
            }
            Ok(()) | Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => Ok(()),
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
            StoryEvent::LivePanels(panels) => {
                self.pending_live_panels = Some(panels);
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

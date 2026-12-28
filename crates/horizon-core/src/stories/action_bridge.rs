//! Lock-isolated in-memory bridge connecting the home sync publisher, the
//! single `horizon-stories` worker thread, and the UI thread for `stories-v1`
//! actions and initial note delivery.

use std::collections::VecDeque;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use horizon_sync_protocol::{AgentModelCatalog, StoryActionReply, StoryActionRequest, StoryActionStatus};

use super::actions::{ResolvedAgentSettings, StoryAgentPreset, StoryNoteRecord};

const MAX_INCOMING_ACTIONS: usize = 64;
const MAX_UI_JOBS: usize = 64;
const MAX_OUTBOUND_REPLIES: usize = 256;
const MAX_WAITING_NOTES: usize = 64;

/// Zero-argument wakeup callback across threads.
pub type StoryActionWake = Arc<dyn Fn() + Send + Sync>;

type CommitNoteFn = Arc<dyn Fn(String, i64) -> NoteCommit + Send + Sync>;

/// Answer of the stories worker to the commit that must stand before Enter goes out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteCommit {
    /// `stories.sqlite` has the note as sent. Enter can go out.
    Committed,
    /// The queue of the worker is full and nothing was asked. The caller can ask again.
    Busy,
    /// The note was not waiting, the write failed, or no answer came in time.
    /// After a missing answer the store can still get the note as sent.
    Failed,
}

/// Inbound `StoryActionRequest` packaged by the home publisher for the stories worker.
#[derive(Clone, Debug)]
pub struct IncomingStoryAction {
    pub node_id: String,
    pub request_id: u64,
    pub device_id: String,
    pub workspace_cwd: Option<PathBuf>,
    pub active_folders: Vec<PathBuf>,
    pub granted_folders: Vec<PathBuf>,
    pub catalogs: Vec<AgentModelCatalog>,
    pub req: StoryActionRequest,
    pub now_ms: i64,
}

/// UI-thread job requested by the stories worker without blocking the worker.
#[derive(Clone, Debug)]
pub enum StoryUiJob {
    OpenPanel {
        job_id: u64,
        workspace_id: String,
        resolved: Box<ResolvedAgentSettings>,
        cwd: PathBuf,
    },
    LookupLoosePanel {
        job_id: u64,
        panel_id: String,
    },
}

/// In-memory metadata of a live loose agent panel read on the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoosePanelInfo {
    pub panel_id: String,
    pub title: String,
    pub words: String,
    pub agent: String,
    pub session_id: String,
    pub folder: String,
}

/// Completion reported by the UI thread back to the stories worker.
#[derive(Clone, Debug)]
pub enum StoryUiOutcome {
    PanelOpened {
        job_id: u64,
        result: Result<String, (StoryActionStatus, String)>,
    },
    LoosePanel {
        job_id: u64,
        info: Option<LoosePanelInfo>,
    },
}

#[derive(Default)]
struct ActionBridgeInner {
    presets: Arc<[StoryAgentPreset]>,
    incoming: VecDeque<IncomingStoryAction>,
    ui_jobs: VecDeque<StoryUiJob>,
    ui_outcomes: VecDeque<StoryUiOutcome>,
    replies: VecDeque<StoryActionReply>,
    waiting_notes: Vec<StoryNoteRecord>,
    note_not_sent: VecDeque<(String, i64)>,
    publisher_wake: Option<StoryActionWake>,
}

/// Cheaply cloneable bridge shared by `StoryRecorder`, `SyncPublisher`, and `HorizonApp`.
#[derive(Clone)]
pub struct StoryActionHandle {
    inner: Arc<Mutex<ActionBridgeInner>>,
    worker_wake: StoryActionWake,
    commit_note: CommitNoteFn,
}

impl fmt::Debug for StoryActionHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoryActionHandle").finish_non_exhaustive()
    }
}

impl StoryActionHandle {
    pub(super) fn new(worker_wake: StoryActionWake, commit_note: CommitNoteFn) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ActionBridgeInner::default())),
            worker_wake,
            commit_note,
        }
    }

    /// Publishes the home's current agent presets snapshot from the UI thread.
    pub fn publish_presets(&self, presets: Vec<StoryAgentPreset>) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.presets = presets.into();
    }

    /// Reads the latest published agent presets snapshot.
    #[must_use]
    pub fn presets(&self) -> Arc<[StoryAgentPreset]> {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&guard.presets)
    }

    /// Attaches or detaches the publisher wakeup callback. Attaching a wakeup
    /// wakes the stories worker once so persisted waiting notes resume after restart.
    pub fn set_publisher_wake(&self, wake: Option<StoryActionWake>) {
        let attached = wake.is_some();
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).publisher_wake = wake;
        if attached {
            (self.worker_wake)();
        }
    }

    /// Queues one validated inbound `StoryActionRequest` from the publisher without blocking.
    /// Returns `false` if the bounded queue is full.
    #[must_use]
    pub fn submit_action(&self, item: IncomingStoryAction) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.incoming.len() >= MAX_INCOMING_ACTIONS {
            return false;
        }
        guard.incoming.push_back(item);
        drop(guard);
        (self.worker_wake)();
        true
    }

    /// Drains ready outbound [`StoryActionReply`] frames on the publisher thread.
    #[must_use]
    pub fn take_replies(&self) -> Vec<StoryActionReply> {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.replies.drain(..).collect()
    }

    /// Whether any outbound [`StoryActionReply`] frame is waiting to flush.
    #[must_use]
    pub fn has_replies(&self) -> bool {
        !self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replies
            .is_empty()
    }

    /// Drains pending UI jobs on the UI thread without blocking.
    #[must_use]
    pub fn take_ui_jobs(&self) -> Vec<StoryUiJob> {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.ui_jobs.drain(..).collect()
    }

    /// Reports a finished UI job back to the stories worker without blocking.
    pub fn complete_ui_job(&self, outcome: StoryUiOutcome) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.ui_outcomes.len() >= MAX_UI_JOBS {
            guard.ui_outcomes.pop_front();
        }
        guard.ui_outcomes.push_back(outcome);
        drop(guard);
        (self.worker_wake)();
    }

    /// Snapshot of currently persisted `WAITING` initial notes for the publisher's deliverer.
    #[must_use]
    pub fn waiting_notes(&self) -> Vec<StoryNoteRecord> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .waiting_notes
            .clone()
    }

    /// Atomically commits `waiting -> sent` in `stories.sqlite` on the stories worker
    /// before the publisher writes Enter to the panel PTY (`SYNC-231`).
    #[must_use]
    pub fn commit_note_sent(&self, panel: &str, now_ms: i64) -> NoteCommit {
        (self.commit_note)(panel.to_owned(), now_ms)
    }

    /// Marks a note as `NOT_SENT` (for example after the 3-minute limit) without blocking. It also
    /// takes back a note that the store has as sent when its Enter did not go out.
    pub fn mark_note_not_sent(&self, panel: &str, now_ms: i64) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.waiting_notes.retain(|n| n.panel != panel);
        if guard.note_not_sent.len() < MAX_WAITING_NOTES {
            guard.note_not_sent.push_back((panel.to_owned(), now_ms));
        }
        drop(guard);
        (self.worker_wake)();
    }

    /// Whether an action, a panel result or a note that did not go out waits for the worker.
    pub(super) fn has_worker_items(&self) -> bool {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        !(guard.incoming.is_empty() && guard.ui_outcomes.is_empty() && guard.note_not_sent.is_empty())
    }

    pub(super) fn drain_incoming(&self) -> Vec<IncomingStoryAction> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .incoming
            .drain(..)
            .collect()
    }

    pub(super) fn drain_ui_outcomes(&self) -> Vec<StoryUiOutcome> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ui_outcomes
            .drain(..)
            .collect()
    }

    pub(super) fn drain_note_not_sent(&self) -> Vec<(String, i64)> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .note_not_sent
            .drain(..)
            .collect()
    }

    pub(super) fn push_ui_job(&self, job: StoryUiJob) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.ui_jobs.len() >= MAX_UI_JOBS {
            return false;
        }
        guard.ui_jobs.push_back(job);
        true
    }

    pub(super) fn push_reply(&self, reply: StoryActionReply) {
        let wake = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.replies.len() >= MAX_OUTBOUND_REPLIES {
                guard.replies.pop_front();
            }
            guard.replies.push_back(reply);
            guard.publisher_wake.clone()
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    pub(super) fn replace_waiting_notes(&self, mut notes: Vec<StoryNoteRecord>) {
        notes.truncate(MAX_WAITING_NOTES);
        let wake = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.waiting_notes = notes;
            guard.publisher_wake.clone()
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    pub(super) fn upsert_waiting_note(&self, record: StoryNoteRecord) {
        let wake = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.waiting_notes.retain(|n| n.panel != record.panel);
            if guard.waiting_notes.len() >= MAX_WAITING_NOTES {
                guard.waiting_notes.remove(0);
            }
            guard.waiting_notes.push(record);
            guard.publisher_wake.clone()
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    pub(super) fn remove_waiting_note(&self, panel: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.waiting_notes.retain(|n| n.panel != panel);
    }

    #[cfg(test)]
    pub(crate) fn noop_for_test() -> Self {
        Self::new(Arc::new(|| {}), Arc::new(|_, _| NoteCommit::Failed))
    }

    /// The same bridge, but `around` runs in place of each commit. It gets the real commit.
    #[cfg(test)]
    pub(crate) fn with_commit_for_test(
        &self,
        around: impl Fn(&dyn Fn() -> NoteCommit) -> NoteCommit + Send + Sync + 'static,
    ) -> Self {
        let commit = Arc::clone(&self.commit_note);
        Self {
            commit_note: Arc::new(move |panel, now_ms| around(&|| commit(panel.clone(), now_ms))),
            ..self.clone()
        }
    }
}

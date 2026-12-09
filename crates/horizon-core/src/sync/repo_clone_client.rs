//! Away-side client state for `repo-clone-v1` repository search, probe, and
//! clone jobs on [`crate::sync::SyncSubscriber`].
//!
//! # Disconnect and reconnect behaviour
//!
//! Running repository clones continue on the home when an away device
//! disconnects (plan decision D4). On the hub (`crates/horizon-hub/src/repo_clone/mod.rs`),
//! `on_client_disconnect` (lines 592-602) drops in-flight searches and probes
//! and sets `ActiveCloneRelay::client_conn = None` on the device's running
//! clone entry while keeping the entry active until the home emits a terminal
//! event (`handle_clone_event`, lines 451-485). The hub does not re-attach
//! `client_conn` when the away device reconnects, so all later `RepoCloneEvent`
//! frames for that detached clone are dropped by the hub while per-device and
//! per-node limits remain enforced until the home finishes. A reconnected away
//! device can still send `RepoCloneCancel` (`handle_clone_cancel`, lines 487-512),
//! which matches by `(device_id, node_id, client_request_id)`.
//!
//! Accordingly, this client:
//! - resolves open search and probe handles to `HomeOffline` on disconnect;
//! - keeps a running clone handle alive across disconnect, emitting
//!   [`RepoCloneJobEvent::ConnectionLost`] once (non-terminal);
//! - continues delivering any `RepoCloneEvent` frames for that `request_id` if
//!   a hub relays them after reconnect; and
//! - sets [`RepoCloneJobHandle::needs_probe`] to `true` after reconnect so the
//!   caller can probe the destination (`RepoCloneDestinationState::ExistingSameRepo`
//!   confirms the clone finished and the folder is ready).

mod state;
#[cfg(test)]
mod tests;
mod validate;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{RepoCloneDestinationState, RepoCloneErrorKind, RepoClonePhase};
use thiserror::Error;

pub use self::state::SubscriberRepoCloneState;

/// Default client-side time limit for one repository search (hub limit is 10 s).
pub const DEFAULT_REPO_SEARCH_CLIENT_TIMEOUT: Duration = Duration::from_secs(12);

/// Default client-side time limit for one repository clone probe (hub limit is 5 s).
pub const DEFAULT_REPO_CLONE_PROBE_CLIENT_TIMEOUT: Duration = Duration::from_secs(7);

/// Maximum concurrent open search requests across home nodes.
pub const MAX_INFLIGHT_REPO_SEARCHES: usize = 4;

/// Maximum concurrent open probe requests across home nodes.
pub const MAX_INFLIGHT_REPO_PROBES: usize = 4;

/// Callback invoked when a search, probe, or clone handle has a new update so
/// the UI can request a repaint without polling in a loop.
pub type RepoCloneWake = Arc<dyn Fn() + Send + Sync>;

/// One validated GitHub repository row returned by a home node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoSearchRow {
    pub name_with_owner: String,
    pub description: String,
    pub is_private: bool,
    pub is_fork: bool,
    pub local_path: Option<String>,
}

/// Validated repository search listing returned by a home node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoSearchListing {
    pub rows: Vec<RepoSearchRow>,
    pub truncated: bool,
}

/// Typed failure returned when a repository search cannot complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum RepoSearchError {
    #[error("home is still loading repositories")]
    Loading,
    #[error("gh CLI is not installed on home")]
    GhMissing,
    #[error("gh CLI is not signed in on home")]
    GhSignedOut,
    #[error("gh CLI failed on home")]
    GhFailed,
    #[error("home is offline")]
    HomeOffline,
    #[error("home does not support repository cloning")]
    HomeTooOld,
    #[error("device role does not allow repository search")]
    RoleDenied,
    #[error("repository search is temporarily unavailable")]
    Unavailable,
    #[error("invalid repository search request or reply")]
    Invalid,
    #[error("repository search timed out")]
    TimedOut,
    #[error("repository search was superseded by a newer request")]
    Superseded,
}

/// Non-blocking handle to one repository search request.
pub struct RepoSearchHandle {
    request_id: u64,
    rx: Receiver<Result<RepoSearchListing, RepoSearchError>>,
    cancelled: Arc<AtomicBool>,
}

impl RepoSearchHandle {
    pub(super) fn new(
        request_id: u64,
        rx: Receiver<Result<RepoSearchListing, RepoSearchError>>,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        Self {
            request_id,
            rx,
            cancelled,
        }
    }

    pub(crate) fn ready(result: Result<RepoSearchListing, RepoSearchError>) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        let _ = tx.try_send(result);
        Self {
            request_id: 0,
            rx,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    #[must_use]
    pub const fn request_id(&self) -> u64 {
        self.request_id
    }

    /// Non-blocking poll for the UI frame loop; returns `None` while still in flight.
    #[must_use]
    pub fn try_recv(&self) -> Option<Result<RepoSearchListing, RepoSearchError>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(RepoSearchError::HomeOffline)),
        }
    }

    /// Blocking wait for worker threads or tests; never call on the UI thread.
    ///
    /// # Errors
    /// Returns [`RepoSearchError`] on failure, timeout, supersede, or disconnect.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<RepoSearchListing, RepoSearchError> {
        match self.rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(RepoSearchError::TimedOut),
            Err(RecvTimeoutError::Disconnected) => Err(RepoSearchError::HomeOffline),
        }
    }
}

impl Drop for RepoSearchHandle {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

/// Validated destination probe returned by a home node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoCloneProbe {
    pub host: String,
    pub name_with_owner: String,
    pub destination: String,
    pub destination_state: RepoCloneDestinationState,
}

/// Typed failure returned when a repository clone probe cannot complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum RepoCloneProbeError {
    #[error("invalid repository source")]
    InvalidSource,
    #[error("home is offline")]
    HomeOffline,
    #[error("home does not support repository cloning")]
    HomeTooOld,
    #[error("device role does not allow repository probing")]
    RoleDenied,
    #[error("repository probe is temporarily unavailable")]
    Unavailable,
    #[error("invalid repository probe request or reply")]
    Invalid,
    #[error("repository probe timed out")]
    TimedOut,
    #[error("repository probe was superseded by a newer request")]
    Superseded,
}

/// Non-blocking handle to one repository clone probe request.
pub struct RepoCloneProbeHandle {
    request_id: u64,
    rx: Receiver<Result<RepoCloneProbe, RepoCloneProbeError>>,
    cancelled: Arc<AtomicBool>,
}

impl RepoCloneProbeHandle {
    pub(super) fn new(
        request_id: u64,
        rx: Receiver<Result<RepoCloneProbe, RepoCloneProbeError>>,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        Self {
            request_id,
            rx,
            cancelled,
        }
    }

    pub(crate) fn ready(result: Result<RepoCloneProbe, RepoCloneProbeError>) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        let _ = tx.try_send(result);
        Self {
            request_id: 0,
            rx,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    #[must_use]
    pub const fn request_id(&self) -> u64 {
        self.request_id
    }

    /// Non-blocking poll for the UI frame loop; returns `None` while still in flight.
    #[must_use]
    pub fn try_recv(&self) -> Option<Result<RepoCloneProbe, RepoCloneProbeError>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(RepoCloneProbeError::HomeOffline)),
        }
    }

    /// Blocking wait for worker threads or tests; never call on the UI thread.
    ///
    /// # Errors
    /// Returns [`RepoCloneProbeError`] on failure, timeout, supersede, or disconnect.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<RepoCloneProbe, RepoCloneProbeError> {
        match self.rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(RepoCloneProbeError::TimedOut),
            Err(RecvTimeoutError::Disconnected) => Err(RepoCloneProbeError::HomeOffline),
        }
    }
}

impl Drop for RepoCloneProbeHandle {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

/// Parameters for starting a repository clone on a home node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoCloneRequest {
    pub source: String,
    pub destination: String,
    pub workspace_name: String,
    pub color_idx: u32,
}

/// Typed refusal reason for a clone start request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum RepoCloneRefusalReason {
    #[error("home is offline")]
    HomeOffline,
    #[error("home does not support repository cloning")]
    HomeTooOld,
    #[error("device role does not allow repository cloning")]
    RoleDenied,
    #[error("a repository clone is already running")]
    Busy,
    #[error("invalid repository source")]
    InvalidSource,
    #[error("destination folder is not available for cloning")]
    Destination,
    #[error("repository cloning is temporarily unavailable")]
    Unavailable,
    #[error("invalid repository clone request or event")]
    Invalid,
}

/// Lifecycle update streamed by [`RepoCloneJobHandle::try_next`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoCloneJobEvent {
    Started {
        destination: String,
    },
    Progress {
        phase: Option<RepoClonePhase>,
        percent: Option<u32>,
        stalled: bool,
    },
    /// Non-terminal notice emitted once if the subscriber loses its hub connection
    /// while the clone is running. The clone continues on the home.
    ConnectionLost,
    Done {
        destination: String,
        workspace_id: Option<String>,
    },
    Failed {
        error: RepoCloneErrorKind,
        detail: Option<String>,
    },
    Cancelled,
    Refused {
        refusal: RepoCloneRefusalReason,
        destination_state: Option<RepoCloneDestinationState>,
    },
}

impl RepoCloneJobEvent {
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Done { .. } | Self::Failed { .. } | Self::Cancelled | Self::Refused { .. }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CoalescedProgress {
    phase: Option<RepoClonePhase>,
    percent: Option<u32>,
    stalled: bool,
}

#[derive(Default)]
pub(super) struct CloneJobQueue {
    started: Option<String>,
    started_seen: bool,
    progress: Option<CoalescedProgress>,
    connection_lost: bool,
    terminal: Option<RepoCloneJobEvent>,
    pub(super) terminal_seen: bool,
    pub(super) needs_probe: bool,
    pub(super) dropped: bool,
}

impl CloneJobQueue {
    fn pop_next(&mut self) -> Option<RepoCloneJobEvent> {
        if let Some(destination) = self.started.take() {
            return Some(RepoCloneJobEvent::Started { destination });
        }
        if let Some(p) = self.progress.take() {
            return Some(RepoCloneJobEvent::Progress {
                phase: p.phase,
                percent: p.percent,
                stalled: p.stalled,
            });
        }
        if self.connection_lost {
            self.connection_lost = false;
            return Some(RepoCloneJobEvent::ConnectionLost);
        }
        self.terminal.take()
    }

    pub(super) fn push_event(&mut self, ev: RepoCloneJobEvent) -> bool {
        if self.dropped || self.terminal_seen {
            return false;
        }
        match ev {
            RepoCloneJobEvent::Started { destination } => {
                if self.started_seen {
                    return false;
                }
                self.started_seen = true;
                self.started = Some(destination);
                true
            }
            RepoCloneJobEvent::Progress {
                phase,
                percent,
                stalled,
            } => {
                self.progress = Some(CoalescedProgress {
                    phase,
                    percent,
                    stalled,
                });
                true
            }
            RepoCloneJobEvent::ConnectionLost => {
                self.connection_lost = true;
                true
            }
            terminal => {
                self.progress = None;
                self.needs_probe = false;
                self.terminal_seen = true;
                self.terminal = Some(terminal);
                true
            }
        }
    }
}

pub(super) struct CloneJobSlot {
    queue: Mutex<CloneJobQueue>,
    pub(super) cv: Condvar,
}

impl CloneJobSlot {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(CloneJobQueue::default()),
            cv: Condvar::new(),
        })
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, CloneJobQueue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub type CloneCancelFn = Arc<dyn Fn() + Send + Sync>;

/// Non-blocking stream handle for one running repository clone job.
///
/// Progress updates are coalesced (newest wins) so a slow UI frame loop holds
/// bounded memory. Dropping the handle detaches from the local slot without
/// cancelling a clone that is already running on the home.
pub struct RepoCloneJobHandle {
    request_id: u64,
    node_id: String,
    destination: String,
    slot: Arc<CloneJobSlot>,
    cancel_fn: Option<CloneCancelFn>,
    cancel_sent: AtomicBool,
}

impl RepoCloneJobHandle {
    pub(super) fn new(request_id: u64, node_id: String, destination: String, slot: Arc<CloneJobSlot>) -> Self {
        Self {
            request_id,
            node_id,
            destination,
            slot,
            cancel_fn: None,
            cancel_sent: AtomicBool::new(false),
        }
    }

    pub(crate) fn ready(node_id: &str, destination: &str, event: RepoCloneJobEvent) -> Self {
        let slot = CloneJobSlot::new();
        {
            let mut q = slot.lock();
            let _ = q.push_event(event);
        }
        Self::new(0, node_id.to_string(), destination.to_string(), slot)
    }

    pub fn set_cancel_fn(&mut self, cancel_fn: CloneCancelFn) {
        self.cancel_fn = Some(cancel_fn);
    }

    #[must_use]
    pub const fn request_id(&self) -> u64 {
        self.request_id
    }

    #[must_use]
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    #[must_use]
    pub fn destination(&self) -> &str {
        &self.destination
    }

    /// Non-blocking poll for the UI frame loop.
    #[must_use]
    pub fn try_next(&self) -> Option<RepoCloneJobEvent> {
        self.slot.lock().pop_next()
    }

    /// Blocking wait for the next event; call only on worker threads or tests.
    #[must_use]
    pub fn recv_timeout(&self, timeout: Duration) -> Option<RepoCloneJobEvent> {
        let deadline = Instant::now() + timeout;
        let mut q = self.slot.lock();
        loop {
            if let Some(ev) = q.pop_next() {
                return Some(ev);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let (guard, wait_res) = self
                .slot
                .cv
                .wait_timeout(q, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            q = guard;
            if wait_res.timed_out() {
                return q.pop_next();
            }
        }
    }

    /// Returns `true` after reconnecting while this clone was detached without
    /// a terminal event, telling the caller to probe [`Self::destination`].
    #[must_use]
    pub fn needs_probe(&self) -> bool {
        self.slot.lock().needs_probe
    }

    /// Returns `true` once a terminal event has been recorded for this job.
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        self.slot.lock().terminal_seen
    }

    /// Request cancellation of this clone on the home node (at most once).
    pub fn cancel(&self) {
        if self.slot.lock().terminal_seen {
            return;
        }
        if !self.cancel_sent.swap(true, Ordering::AcqRel)
            && let Some(cancel_fn) = &self.cancel_fn
        {
            cancel_fn();
        }
    }
}

impl Drop for RepoCloneJobHandle {
    fn drop(&mut self) {
        let mut q = self.slot.lock();
        q.dropped = true;
        self.slot.cv.notify_all();
    }
}

#[cfg(test)]
pub(super) fn fire_wakes(wakes: impl IntoIterator<Item = RepoCloneWake>) {
    for wake in wakes {
        wake();
    }
}

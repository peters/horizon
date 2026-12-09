//! Away-side client state for `folder-list-v1` requests and untrusted replies.
//!
//! Tracks per-connection unique request IDs, per-consumer superseding, a bounded
//! in-flight table, a 5-second time limit, and defense-in-depth validation of
//! every untrusted `FolderListReply`. Never touches the local filesystem.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    FolderListOutcome, FolderListReply, FolderListRequest, MAX_FOLDER_LIST_ENTRIES, MAX_FOLDER_LIST_RECENT,
    validate_folder_abs_path, validate_folder_entry_name, validate_sync_id,
};
use thiserror::Error;

/// Default client-side time limit for one folder listing request (the home's own limit is 3 s).
pub const DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum number of concurrent open folder listing requests tracked by the away subscriber.
pub const MAX_INFLIGHT_FOLDER_LIST_REQUESTS: usize = 4;

/// Callback invoked when a [`FolderListHandle`] resolves so the UI can request a repaint
/// without polling in a loop.
pub type FolderListWake = Arc<dyn Fn() + Send + Sync>;

/// One direct subfolder returned by a home node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderListingEntry {
    pub name: String,
    pub is_git_repo: bool,
}

/// Validated folder listing returned by a home node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderListing {
    pub path: String,
    pub parent: String,
    pub home: String,
    pub entries: Vec<FolderListingEntry>,
    pub recent: Vec<String>,
    pub truncated: bool,
}

/// Typed failure returned when a folder listing request cannot start or complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum FolderListError {
    #[error("home is offline")]
    HomeOffline,
    #[error("home does not support folder listing")]
    HomeTooOld,
    #[error("folder was not found on home")]
    NotFound,
    #[error("path is not a directory on home")]
    NotADirectory,
    #[error("folder is outside the allowed home directory")]
    Denied,
    #[error("device role does not allow folder listing")]
    RoleDenied,
    #[error("invalid folder list request or reply")]
    Invalid,
    #[error("folder listing is temporarily unavailable")]
    Unavailable,
    #[error("folder listing timed out")]
    TimedOut,
    #[error("folder listing was superseded by a newer request")]
    Superseded,
}

/// Non-blocking handle to one folder listing request.
///
/// Dropping the handle marks the request cancelled so its slot is freed and
/// any late reply is discarded without invoking its wake callback.
pub struct FolderListHandle {
    request_id: u64,
    rx: Receiver<Result<FolderListing, FolderListError>>,
    cancelled: Arc<AtomicBool>,
}

impl FolderListHandle {
    /// Construct a handle that is already resolved with `result`.
    #[must_use]
    pub fn ready(result: Result<FolderListing, FolderListError>) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        let _ = tx.try_send(result);
        Self {
            request_id: 0,
            rx,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Construct an in-flight handle paired with a one-shot sender (for stand-in listers in tests).
    #[must_use]
    pub fn pair(request_id: u64) -> (Self, SyncSender<Result<FolderListing, FolderListError>>) {
        let (tx, rx) = mpsc::sync_channel(1);
        let handle = Self {
            request_id,
            rx,
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        (handle, tx)
    }

    #[must_use]
    pub const fn request_id(&self) -> u64 {
        self.request_id
    }

    /// Non-blocking poll for the UI frame loop; returns `None` while the request is still in flight.
    #[must_use]
    pub fn try_recv(&self) -> Option<Result<FolderListing, FolderListError>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(FolderListError::HomeOffline)),
        }
    }

    /// Wait up to `timeout` for completion. Call only on worker threads or tests, never on the UI thread.
    ///
    /// # Errors
    /// Returns [`FolderListError`] on refusal, timeout, superseding, invalid reply, or disconnection.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<FolderListing, FolderListError> {
        match self.rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(FolderListError::TimedOut),
            Err(RecvTimeoutError::Disconnected) => Err(FolderListError::HomeOffline),
        }
    }
}

impl Drop for FolderListHandle {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

pub(crate) fn fire_wakes(wakes: impl IntoIterator<Item = FolderListWake>) {
    for wake in wakes {
        wake();
    }
}

struct PendingFolderList {
    request_id: u64,
    consumer_id: u64,
    node_id: String,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
    wake: Option<FolderListWake>,
    tx: SyncSender<Result<FolderListing, FolderListError>>,
}

impl PendingFolderList {
    fn finish(self, result: Result<FolderListing, FolderListError>) -> Option<FolderListWake> {
        if self.cancelled.load(Ordering::Acquire) {
            return None;
        }
        let _ = self.tx.try_send(result);
        self.wake
    }
}

struct WireInFlight {
    request_id: u64,
    node_id: String,
    deadline: Instant,
}

/// Per-connection away-side folder listing state machine.
///
/// The hub permits one in-flight folder listing request per device at a time, so
/// this state serializes outbound frames onto the wire while tracking up to
/// [`MAX_INFLIGHT_FOLDER_LIST_REQUESTS`] open handles across consumers.
#[derive(Default)]
pub(crate) struct SubscriberFolderListState {
    next_request_id: u64,
    open: Vec<PendingFolderList>,
    pending_send: VecDeque<FolderListRequest>,
    wire_in_flight: Option<WireInFlight>,
}

impl SubscriberFolderListState {
    fn alloc_request_id(&mut self) -> u64 {
        loop {
            let id = self.next_request_id.wrapping_add(1).max(1);
            self.next_request_id = id;
            let in_open = self.open.iter().any(|entry| entry.request_id == id);
            let on_wire = self.wire_in_flight.as_ref().is_some_and(|w| w.request_id == id);
            if !in_open && !on_wire {
                return id;
            }
        }
    }

    fn prune_cancelled(&mut self) {
        let mut idx = 0;
        while idx < self.open.len() {
            if self.open[idx].cancelled.load(Ordering::Acquire) {
                let removed = self.open.swap_remove(idx);
                self.pending_send.retain(|req| req.request_id != removed.request_id);
            } else {
                idx += 1;
            }
        }
    }

    pub(crate) fn has_pending_outbound(&self) -> bool {
        self.wire_in_flight.is_none() && !self.pending_send.is_empty()
    }

    pub(crate) fn next_timeout_wait(&self, now: Instant) -> Option<Duration> {
        let open_wait = self
            .open
            .iter()
            .map(|entry| entry.deadline.saturating_duration_since(now))
            .min();
        let wire_wait = self
            .wire_in_flight
            .as_ref()
            .map(|wire| wire.deadline.saturating_duration_since(now));
        match (open_wait, wire_wait) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }

    #[expect(clippy::too_many_arguments, reason = "pure state transition for one request")]
    pub(crate) fn start_request(
        &mut self,
        consumer_id: u64,
        node_id: &str,
        path: &str,
        show_hidden: bool,
        now: Instant,
        timeout: Duration,
        wake: Option<FolderListWake>,
    ) -> (FolderListHandle, Vec<FolderListWake>) {
        self.prune_cancelled();
        let mut wakes = self.sweep_timeouts(now);

        let mut idx = 0;
        while idx < self.open.len() {
            if self.open[idx].consumer_id == consumer_id {
                let older = self.open.swap_remove(idx);
                self.pending_send.retain(|req| req.request_id != older.request_id);
                if let Some(w) = older.finish(Err(FolderListError::Superseded)) {
                    wakes.push(w);
                }
            } else {
                idx += 1;
            }
        }

        if self.open.len() >= MAX_INFLIGHT_FOLDER_LIST_REQUESTS {
            if let Some(w) = wake {
                wakes.push(w);
            }
            return (FolderListHandle::ready(Err(FolderListError::Unavailable)), wakes);
        }

        let request_id = self.alloc_request_id();
        let (tx, rx) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let deadline = now + timeout;

        self.open.push(PendingFolderList {
            request_id,
            consumer_id,
            node_id: node_id.to_string(),
            deadline,
            cancelled: Arc::clone(&cancelled),
            wake,
            tx,
        });
        self.pending_send.push_back(FolderListRequest {
            node_id: node_id.to_string(),
            request_id,
            path: path.to_string(),
            show_hidden,
        });

        (
            FolderListHandle {
                request_id,
                rx,
                cancelled,
            },
            wakes,
        )
    }

    pub(crate) fn take_outbound(&mut self, now: Instant) -> (Option<FolderListRequest>, Vec<FolderListWake>) {
        self.prune_cancelled();
        let wakes = self.sweep_timeouts(now);
        if self.wire_in_flight.is_some() {
            return (None, wakes);
        }
        while let Some(req) = self.pending_send.pop_front() {
            let Some(entry) = self.open.iter().find(|e| e.request_id == req.request_id) else {
                continue;
            };
            self.wire_in_flight = Some(WireInFlight {
                request_id: req.request_id,
                node_id: req.node_id.clone(),
                deadline: entry.deadline,
            });
            return (Some(req), wakes);
        }
        (None, wakes)
    }

    pub(crate) fn on_reply(&mut self, reply: &FolderListReply, now: Instant) -> Option<FolderListWake> {
        self.prune_cancelled();
        let matched_wire = self
            .wire_in_flight
            .as_ref()
            .is_some_and(|w| w.request_id == reply.request_id && w.node_id == reply.node_id);
        if matched_wire {
            self.wire_in_flight = None;
        }

        let Some(idx) = self
            .open
            .iter()
            .position(|entry| entry.request_id == reply.request_id && entry.node_id == reply.node_id)
        else {
            if matched_wire {
                tracing::debug!(
                    node_id = %reply.node_id,
                    request_id = reply.request_id,
                    "dropping late folder list reply for superseded or cancelled request"
                );
            } else {
                tracing::warn!(
                    node_id = %reply.node_id,
                    request_id = reply.request_id,
                    "dropping unmatched folder list reply"
                );
            }
            return None;
        };

        let entry = self.open.swap_remove(idx);
        self.pending_send.retain(|req| req.request_id != entry.request_id);
        if entry.cancelled.load(Ordering::Acquire) {
            return None;
        }
        if now >= entry.deadline {
            tracing::debug!(
                node_id = %reply.node_id,
                request_id = reply.request_id,
                "dropping expired folder list reply"
            );
            return entry.finish(Err(FolderListError::TimedOut));
        }

        let result = validate_and_convert_reply(reply);
        entry.finish(result)
    }

    pub(crate) fn sweep_timeouts(&mut self, now: Instant) -> Vec<FolderListWake> {
        self.prune_cancelled();
        if self.wire_in_flight.as_ref().is_some_and(|w| now >= w.deadline) {
            self.wire_in_flight = None;
        }
        let mut wakes = Vec::new();
        let mut idx = 0;
        while idx < self.open.len() {
            if now >= self.open[idx].deadline {
                let expired = self.open.swap_remove(idx);
                self.pending_send.retain(|req| req.request_id != expired.request_id);
                if let Some(w) = expired.finish(Err(FolderListError::TimedOut)) {
                    wakes.push(w);
                }
            } else {
                idx += 1;
            }
        }
        wakes
    }

    pub(crate) fn fail_all(&mut self, err: FolderListError) -> Vec<FolderListWake> {
        self.wire_in_flight = None;
        self.pending_send.clear();
        self.next_request_id = 0;
        let mut wakes = Vec::new();
        for entry in self.open.drain(..) {
            if let Some(w) = entry.finish(Err(err)) {
                wakes.push(w);
            }
        }
        wakes
    }
}

/// Defense-in-depth validation of an untrusted [`FolderListReply`] on the away device.
///
/// Never panics and never touches the local filesystem.
pub(crate) fn validate_and_convert_reply(reply: &FolderListReply) -> Result<FolderListing, FolderListError> {
    if let Err(err) = validate_sync_id(&reply.node_id, "folder_list_reply.node_id") {
        tracing::warn!(
            node_id = %reply.node_id,
            request_id = reply.request_id,
            error = %err,
            "invalid node_id in folder list reply"
        );
        return Err(FolderListError::Invalid);
    }
    if reply.request_id == 0 {
        tracing::warn!(node_id = %reply.node_id, "zero request_id in folder list reply");
        return Err(FolderListError::Invalid);
    }
    if !reply.home.is_empty()
        && let Err(err) = validate_folder_abs_path(&reply.home, "folder_list_reply.home")
    {
        tracing::warn!(
            node_id = %reply.node_id,
            request_id = reply.request_id,
            error = %err,
            "invalid home path in folder list reply"
        );
        return Err(FolderListError::Invalid);
    }

    let outcome = FolderListOutcome::try_from(reply.outcome).unwrap_or(FolderListOutcome::Unspecified);
    if outcome != FolderListOutcome::Ok {
        if !reply.path.is_empty()
            || !reply.parent.is_empty()
            || !reply.entries.is_empty()
            || reply.truncated
            || !reply.recent.is_empty()
        {
            tracing::warn!(
                node_id = %reply.node_id,
                request_id = reply.request_id,
                outcome = ?outcome,
                "non-Ok folder list reply carried unexpected listing payload"
            );
            return Err(FolderListError::Invalid);
        }
        return Err(map_outcome_error(reply, outcome));
    }

    validate_ok_reply(reply)
}

fn validate_ok_reply(reply: &FolderListReply) -> Result<FolderListing, FolderListError> {
    if let Err(err) = validate_folder_abs_path(&reply.path, "folder_list_reply.path") {
        tracing::warn!(
            node_id = %reply.node_id,
            request_id = reply.request_id,
            error = %err,
            "invalid path in folder list reply"
        );
        return Err(FolderListError::Invalid);
    }
    if !reply.parent.is_empty()
        && let Err(err) = validate_folder_abs_path(&reply.parent, "folder_list_reply.parent")
    {
        tracing::warn!(
            node_id = %reply.node_id,
            request_id = reply.request_id,
            error = %err,
            "invalid parent path in folder list reply"
        );
        return Err(FolderListError::Invalid);
    }
    if reply.entries.len() > MAX_FOLDER_LIST_ENTRIES {
        tracing::warn!(
            node_id = %reply.node_id,
            request_id = reply.request_id,
            count = reply.entries.len(),
            "folder list reply exceeded entry limit"
        );
        return Err(FolderListError::Invalid);
    }
    let mut entries = Vec::with_capacity(reply.entries.len());
    for entry in &reply.entries {
        if let Err(err) = validate_folder_entry_name(&entry.name) {
            tracing::warn!(
                node_id = %reply.node_id,
                request_id = reply.request_id,
                error = %err,
                "invalid entry name in folder list reply"
            );
            return Err(FolderListError::Invalid);
        }
        entries.push(FolderListingEntry {
            name: entry.name.clone(),
            is_git_repo: entry.is_git_repo,
        });
    }
    if reply.recent.len() > MAX_FOLDER_LIST_RECENT {
        tracing::warn!(
            node_id = %reply.node_id,
            request_id = reply.request_id,
            count = reply.recent.len(),
            "folder list reply exceeded recent folder limit"
        );
        return Err(FolderListError::Invalid);
    }
    for recent in &reply.recent {
        if let Err(err) = validate_folder_abs_path(recent, "folder_list_reply.recent") {
            tracing::warn!(
                node_id = %reply.node_id,
                request_id = reply.request_id,
                error = %err,
                "invalid recent path in folder list reply"
            );
            return Err(FolderListError::Invalid);
        }
    }

    Ok(FolderListing {
        path: reply.path.clone(),
        parent: reply.parent.clone(),
        home: reply.home.clone(),
        entries,
        recent: reply.recent.clone(),
        truncated: reply.truncated,
    })
}

fn map_outcome_error(reply: &FolderListReply, outcome: FolderListOutcome) -> FolderListError {
    match outcome {
        FolderListOutcome::NotFound => FolderListError::NotFound,
        FolderListOutcome::NotADirectory => FolderListError::NotADirectory,
        FolderListOutcome::Denied => FolderListError::Denied,
        FolderListOutcome::RoleDenied => FolderListError::RoleDenied,
        FolderListOutcome::Invalid => FolderListError::Invalid,
        FolderListOutcome::Unavailable => FolderListError::Unavailable,
        FolderListOutcome::Unspecified | FolderListOutcome::Ok => {
            tracing::warn!(
                node_id = %reply.node_id,
                request_id = reply.request_id,
                raw_outcome = reply.outcome,
                "unspecified outcome in folder list reply"
            );
            FolderListError::Invalid
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use horizon_sync_protocol::{FolderEntry, folder_list_error_reply};

    use super::*;

    fn ok_reply(node_id: &str, request_id: u64, path: &str) -> FolderListReply {
        FolderListReply {
            node_id: node_id.into(),
            request_id,
            outcome: FolderListOutcome::Ok as i32,
            path: path.into(),
            parent: "/home/user".into(),
            entries: vec![
                FolderEntry {
                    name: "alpha".into(),
                    is_git_repo: true,
                },
                FolderEntry {
                    name: "beta".into(),
                    is_git_repo: false,
                },
            ],
            truncated: false,
            recent: vec!["/home/user/alpha".into()],
            home: "/home/user".into(),
        }
    }

    fn wake_counter() -> (Arc<AtomicUsize>, FolderListWake) {
        let count = Arc::new(AtomicUsize::new(0));
        let count_cb = Arc::clone(&count);
        let wake: FolderListWake = Arc::new(move || {
            count_cb.fetch_add(1, Ordering::AcqRel);
        });
        (count, wake)
    }

    #[test]
    fn sync_folder_list_client_matches_reply_and_invokes_wake() {
        let mut state = SubscriberFolderListState::default();
        let now = Instant::now();
        let (wakes, wake) = wake_counter();

        let (handle, start_wakes) = state.start_request(
            0,
            "node-home",
            "/home/user/projects",
            true,
            now,
            DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT,
            Some(wake),
        );
        assert!(start_wakes.is_empty());
        assert_eq!(handle.request_id(), 1);
        assert!(handle.try_recv().is_none());

        let (req, out_wakes) = state.take_outbound(now);
        assert!(out_wakes.is_empty());
        let req = req.expect("outbound request");
        assert_eq!(req.request_id, 1);
        assert_eq!(req.node_id, "node-home");
        assert_eq!(req.path, "/home/user/projects");
        assert!(req.show_hidden);

        // Wrong node_id and wrong request_id are ignored.
        assert!(
            state
                .on_reply(&ok_reply("other-node", 1, "/home/user/projects"), now)
                .is_none()
        );
        assert!(
            state
                .on_reply(&ok_reply("node-home", 99, "/home/user/projects"), now)
                .is_none()
        );
        assert!(handle.try_recv().is_none());
        assert_eq!(wakes.load(Ordering::Acquire), 0);

        let done_wake = state.on_reply(&ok_reply("node-home", 1, "/home/user/projects"), now);
        fire_wakes(done_wake);
        assert_eq!(wakes.load(Ordering::Acquire), 1);

        let listing = handle.try_recv().expect("ready").expect("ok");
        assert_eq!(listing.path, "/home/user/projects");
        assert_eq!(listing.parent, "/home/user");
        assert_eq!(listing.home, "/home/user");
        assert_eq!(
            listing.entries,
            vec![
                FolderListingEntry {
                    name: "alpha".into(),
                    is_git_repo: true,
                },
                FolderListingEntry {
                    name: "beta".into(),
                    is_git_repo: false,
                },
            ]
        );
        assert_eq!(listing.recent, vec!["/home/user/alpha".to_string()]);
        assert!(!listing.truncated);
    }

    #[test]
    fn sync_folder_list_client_supersedes_same_consumer_and_drops_late_reply() {
        let mut state = SubscriberFolderListState::default();
        let now = Instant::now();
        let (w1, wake1) = wake_counter();
        let (w2, wake2) = wake_counter();

        let (h1, start_cb1) = state.start_request(
            7,
            "node-home",
            "",
            false,
            now,
            DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT,
            Some(wake1),
        );
        fire_wakes(start_cb1);
        let req1 = state.take_outbound(now).0.expect("req1");
        assert_eq!(req1.request_id, 1);

        // Second request for same consumer supersedes h1 immediately.
        let (h2, start_cb2) = state.start_request(
            7,
            "node-home",
            "/home/user/sub",
            false,
            now + Duration::from_millis(20),
            DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT,
            Some(wake2),
        );
        fire_wakes(start_cb2);
        assert_eq!(h1.try_recv(), Some(Err(FolderListError::Superseded)));
        assert_eq!(w1.load(Ordering::Acquire), 1);
        assert_eq!(h2.request_id(), 2);

        // req2 waits for req1's wire slot so the hub's 1-in-flight rule is respected.
        assert!(state.take_outbound(now + Duration::from_millis(20)).0.is_none());

        // Late reply for req1 is dropped and releases the wire slot for req2.
        assert!(
            state
                .on_reply(&ok_reply("node-home", 1, "/home/user"), now + Duration::from_millis(30))
                .is_none()
        );
        assert!(h2.try_recv().is_none());

        let req2 = state.take_outbound(now + Duration::from_millis(30)).0.expect("req2");
        assert_eq!(req2.request_id, 2);
        let done_wake = state.on_reply(
            &ok_reply("node-home", 2, "/home/user/sub"),
            now + Duration::from_millis(40),
        );
        fire_wakes(done_wake);
        assert_eq!(w2.load(Ordering::Acquire), 1);
        assert_eq!(h2.try_recv().expect("h2").expect("ok").path, "/home/user/sub");
    }

    #[test]
    fn sync_folder_list_client_enforces_timeout_and_drops_late_reply() {
        let mut state = SubscriberFolderListState::default();
        let now = Instant::now();
        let (wakes, wake) = wake_counter();

        let (handle, _) = state.start_request(
            0,
            "node-home",
            "",
            false,
            now,
            DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT,
            Some(wake),
        );
        let req = state.take_outbound(now).0.expect("req");

        let mid = now + Duration::from_secs(4);
        assert!(state.sweep_timeouts(mid).is_empty());
        assert!(handle.try_recv().is_none());

        let expired = now + DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT;
        fire_wakes(state.sweep_timeouts(expired));
        assert_eq!(handle.try_recv(), Some(Err(FolderListError::TimedOut)));
        assert_eq!(wakes.load(Ordering::Acquire), 1);

        // Late reply after timeout is dropped.
        assert!(
            state
                .on_reply(&ok_reply("node-home", req.request_id, "/home/user"), expired)
                .is_none()
        );
    }

    #[test]
    fn sync_folder_list_client_resolves_open_handles_on_disconnect() {
        let mut state = SubscriberFolderListState::default();
        let now = Instant::now();
        let (w1, wake1) = wake_counter();
        let (w2, wake2) = wake_counter();

        let (h1, _) = state.start_request(
            1,
            "node-home",
            "",
            false,
            now,
            DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT,
            Some(wake1),
        );
        let (h2, _) = state.start_request(
            2,
            "node-home",
            "/home/user/a",
            false,
            now,
            DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT,
            Some(wake2),
        );
        let _ = state.take_outbound(now);

        let disconnect_cbs = state.fail_all(FolderListError::HomeOffline);
        fire_wakes(disconnect_cbs);
        assert_eq!(h1.try_recv(), Some(Err(FolderListError::HomeOffline)));
        assert_eq!(h2.try_recv(), Some(Err(FolderListError::HomeOffline)));
        assert_eq!(w1.load(Ordering::Acquire), 1);
        assert_eq!(w2.load(Ordering::Acquire), 1);
        assert!(state.next_timeout_wait(now).is_none());

        // New connection starts fresh request IDs from 1.
        let (h3, _) = state.start_request(1, "node-home", "", false, now, DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT, None);
        assert_eq!(h3.request_id(), 1);
    }

    #[test]
    fn sync_folder_list_client_bounds_inflight_and_frees_dropped_handle_slot() {
        let mut state = SubscriberFolderListState::default();
        let now = Instant::now();
        let mut handles = Vec::new();
        for consumer in 0..MAX_INFLIGHT_FOLDER_LIST_REQUESTS as u64 {
            let (h, _) = state.start_request(
                consumer,
                "node-home",
                "",
                false,
                now,
                DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT,
                None,
            );
            assert!(h.request_id() > 0);
            handles.push(h);
        }

        // Above the in-flight bound: refused immediately with Unavailable.
        let (over_count, over_cb) = wake_counter();
        let (overflow, over_cbs) = state.start_request(
            99,
            "node-home",
            "",
            false,
            now,
            DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT,
            Some(over_cb),
        );
        fire_wakes(over_cbs);
        assert_eq!(overflow.try_recv(), Some(Err(FolderListError::Unavailable)));
        assert_eq!(over_count.load(Ordering::Acquire), 1);

        // Dropping one handle frees its slot for a new request without firing its wake.
        drop(handles.pop());
        let (accepted, _) = state.start_request(
            99,
            "node-home",
            "",
            false,
            now,
            DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT,
            None,
        );
        assert!(accepted.request_id() > 0);
        assert!(accepted.try_recv().is_none());
    }

    #[test]
    fn sync_folder_list_client_rejects_malformed_untrusted_replies_with_invalid() {
        let now = Instant::now();
        let mut bad_cases: Vec<FolderListReply> = vec![
            // Relative path on Ok reply.
            FolderListReply {
                path: "relative/path".into(),
                ..ok_reply("node-home", 1, "/home/user")
            },
            // Control character in home path.
            FolderListReply {
                home: "/home/user\0bad".into(),
                ..ok_reply("node-home", 1, "/home/user")
            },
            // Traversal entry name.
            FolderListReply {
                entries: vec![FolderEntry {
                    name: "..".into(),
                    is_git_repo: false,
                }],
                ..ok_reply("node-home", 1, "/home/user")
            },
            // Slash in entry name.
            FolderListReply {
                entries: vec![FolderEntry {
                    name: "a/b".into(),
                    is_git_repo: false,
                }],
                ..ok_reply("node-home", 1, "/home/user")
            },
            // Too many entries.
            FolderListReply {
                entries: (0..=MAX_FOLDER_LIST_ENTRIES)
                    .map(|i| FolderEntry {
                        name: format!("d{i}"),
                        is_git_repo: false,
                    })
                    .collect(),
                ..ok_reply("node-home", 1, "/home/user")
            },
            // Too many recent entries.
            FolderListReply {
                recent: (0..=MAX_FOLDER_LIST_RECENT).map(|i| format!("/home/u/r{i}")).collect(),
                ..ok_reply("node-home", 1, "/home/user")
            },
            // Relative recent path.
            FolderListReply {
                recent: vec!["relative".into()],
                ..ok_reply("node-home", 1, "/home/user")
            },
            // Non-Ok reply carrying entries.
            FolderListReply {
                entries: vec![FolderEntry {
                    name: "leak".into(),
                    is_git_repo: false,
                }],
                ..folder_list_error_reply("node-home", 1, FolderListOutcome::Denied, "")
            },
            // Unspecified outcome.
            folder_list_error_reply("node-home", 1, FolderListOutcome::Unspecified, ""),
        ];

        for bad in bad_cases.drain(..) {
            let mut state = SubscriberFolderListState::default();
            let (handle, _) =
                state.start_request(0, "node-home", "", false, now, DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT, None);
            let _ = state.take_outbound(now);
            let _ = state.on_reply(&bad, now);
            assert_eq!(handle.try_recv(), Some(Err(FolderListError::Invalid)));
        }

        // Valid error outcomes map cleanly to their typed errors.
        let outcome_cases = [
            (FolderListOutcome::NotFound, FolderListError::NotFound),
            (FolderListOutcome::NotADirectory, FolderListError::NotADirectory),
            (FolderListOutcome::Denied, FolderListError::Denied),
            (FolderListOutcome::RoleDenied, FolderListError::RoleDenied),
            (FolderListOutcome::Invalid, FolderListError::Invalid),
            (FolderListOutcome::Unavailable, FolderListError::Unavailable),
        ];
        for (outcome, expected) in outcome_cases {
            let mut state = SubscriberFolderListState::default();
            let (handle, _) =
                state.start_request(0, "node-home", "", false, now, DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT, None);
            let _ = state.take_outbound(now);
            let _ = state.on_reply(&folder_list_error_reply("node-home", 1, outcome, "/home/user"), now);
            assert_eq!(handle.try_recv(), Some(Err(expected)));
        }
    }
}

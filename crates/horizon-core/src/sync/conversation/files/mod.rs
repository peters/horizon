//! Home-side bounded stop-and-wait file service for `conversation-files-v1`.
//!
//! Opens and reads the first chunk on a bounded worker thread (`horizon-convo-file`,
//! up to [`MAX_INFLIGHT_CONVERSATION_FILE_OPENS`] concurrent opens, 15 s open timeout),
//! and reads subsequent chunks on `horizon-sync-pub` when `ConversationFileChunkAck` arrives.
//! [`PartSize`] gives the size of each chunk: small on a slow link, at most 256 KiB.

mod open;
mod part_size;

use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use horizon_conversation::AssetRef;
use horizon_sync_protocol::{
    ConversationFileCancel, ConversationFileChunk, ConversationFileChunkAck, ConversationFileOutcome, EnvelopePayload,
    MAX_CONVERSATION_FILE_CHUNK_BYTES, conversation_file_error_chunk,
};
#[cfg(unix)]
use rustix::process::getuid;

pub(crate) use self::open::refused_canonical_path_group;
#[cfg(test)]
pub(crate) use self::open::uid_matches;
use self::open::{OpenFileParams, open_and_read_first_chunk, read_exact_bounded};
use self::part_size::{PartSize, is_late, large_message_subscribers};
use crate::conversation_assets::ConversationAssetRoots;
use crate::panel::conversation::RepaintHook;

/// Maximum concurrent active + opening sent-file transfers on a home node across all subscribers.
pub(crate) const MAX_CONVERSATION_FILE_TRANSFERS: usize = 8;

/// Maximum concurrent open worker threads for sent-file transfers.
pub(crate) const MAX_INFLIGHT_CONVERSATION_FILE_OPENS: usize = 4;

/// Maximum time allowed for one worker open + first-chunk read.
pub(crate) const CONVERSATION_FILE_OPEN_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum idle time between sending a chunk and receiving its acknowledgement.
pub(crate) const CONVERSATION_FILE_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum total lifetime of one sent-file transfer on the home node.
pub(crate) const CONVERSATION_FILE_TOTAL_TIMEOUT: Duration = Duration::from_mins(30);

/// Policy controlling refuse-list home folder, expected owner uid, and largest chunk size.
#[derive(Clone, Debug)]
pub(crate) struct ConversationFilePolicy {
    pub(crate) home_dir: Option<PathBuf>,
    pub(crate) expected_uid: u32,
    pub(crate) chunk_bytes: usize,
}

impl Default for ConversationFilePolicy {
    fn default() -> Self {
        Self::from_env()
    }
}

impl ConversationFilePolicy {
    #[must_use]
    pub(crate) fn from_env() -> Self {
        #[cfg(unix)]
        let expected_uid = getuid().as_raw();
        #[cfg(not(unix))]
        let expected_uid = 0;
        Self {
            home_dir: crate::user_home_dir(),
            expected_uid,
            chunk_bytes: MAX_CONVERSATION_FILE_CHUNK_BYTES,
        }
    }

    #[must_use]
    pub(crate) fn from_panel_file_policy(policy: &crate::sync::PanelFilePolicy) -> Self {
        Self {
            home_dir: policy.home_dir.clone(),
            expected_uid: policy.expected_uid,
            chunk_bytes: MAX_CONVERSATION_FILE_CHUNK_BYTES,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_home_dir(mut self, home_dir: Option<PathBuf>) -> Self {
        self.home_dir = home_dir;
        self
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_expected_uid(mut self, expected_uid: u32) -> Self {
        self.expected_uid = expected_uid;
        self
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_chunk_bytes(mut self, chunk_bytes: usize) -> Self {
        self.chunk_bytes = chunk_bytes.clamp(1, MAX_CONVERSATION_FILE_CHUNK_BYTES);
        self
    }
}

/// Request arguments passed into [`ConversationFileService::submit_request`].
pub(crate) struct ConversationFileSubmit {
    pub(crate) node_id: String,
    pub(crate) panel_id: String,
    pub(crate) request_id: u64,
    pub(crate) subscriber_id: u64,
    pub(crate) stream_epoch: u64,
    pub(crate) asset: AssetRef,
    pub(crate) roots: ConversationAssetRoots,
    pub(crate) max_bytes: u64,
}

pub(super) struct ReadyConversationFileOpen {
    pub(super) subscriber_id: u64,
    pub(super) request_id: u64,
    pub(super) chunk: ConversationFileChunk,
    pub(super) open: Option<OpenConversationFile>,
}

pub(super) struct OpenConversationFile {
    pub(super) file: File,
    pub(super) node_id: String,
    pub(super) panel_id: String,
    pub(super) request_id: u64,
    pub(super) subscriber_id: u64,
    pub(super) stream_epoch: u64,
    pub(super) total_size: u64,
    pub(super) bytes_sent: u64,
    pub(super) next_seq: u32,
    part_size: PartSize,
    pub(super) started_at: Instant,
    pub(super) last_activity: Instant,
}

impl OpenConversationFile {
    fn refuse(&self, reason: &'static str) -> ConversationFileChunk {
        tracing::debug!(
            panel_id = %self.panel_id,
            request_id = self.request_id,
            subscriber_id = self.subscriber_id,
            reason,
            "ended conversation sent-file transfer"
        );
        conversation_file_error_chunk(
            self.node_id.clone(),
            self.panel_id.clone(),
            self.request_id,
            self.subscriber_id,
            ConversationFileOutcome::Refused,
        )
    }

    fn read_next_chunk(&mut self, ack_seq: u32, now: Instant) -> Option<ConversationFileChunk> {
        if ack_seq.saturating_add(1) != self.next_seq {
            return None;
        }
        let remaining = self.total_size.saturating_sub(self.bytes_sent);
        if remaining == 0 {
            return None;
        }
        let current_size = match self.file.metadata() {
            Ok(meta) if meta.file_type().is_file() => meta.len(),
            _ => return Some(self.refuse("stat_failed")),
        };
        if current_size != self.total_size {
            return Some(self.refuse("size_changed"));
        }

        self.part_size.record(now.saturating_duration_since(self.last_activity));
        let used = now.saturating_duration_since(self.started_at);
        let target = if is_late(self.bytes_sent, remaining, used, CONVERSATION_FILE_TOTAL_TIMEOUT) {
            self.part_size.largest_len(remaining)
        } else {
            self.part_size.next_len(remaining, self.next_seq)
        };
        let Ok(data) = read_exact_bounded(&mut self.file, target) else {
            return Some(self.refuse("read_failed"));
        };
        let after_size = match self.file.metadata() {
            Ok(meta) if meta.file_type().is_file() => meta.len(),
            _ => return Some(self.refuse("stat_failed")),
        };
        if after_size != self.total_size {
            return Some(self.refuse("size_changed"));
        }

        self.bytes_sent = self.bytes_sent.saturating_add(data.len() as u64);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.last_activity = now;
        let last = self.bytes_sent >= self.total_size;
        Some(ConversationFileChunk {
            node_id: self.node_id.clone(),
            panel_id: self.panel_id.clone(),
            request_id: self.request_id,
            subscriber_id: self.subscriber_id,
            seq,
            data,
            last,
            total_size: self.total_size,
            outcome: ConversationFileOutcome::Ok as i32,
        })
    }
}

struct PendingOpen {
    node_id: String,
    panel_id: String,
    request_id: u64,
    subscriber_id: u64,
    stream_epoch: u64,
    started_at: Instant,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
    rx: Receiver<Option<ReadyConversationFileOpen>>,
}

impl Drop for PendingOpen {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct ActiveWorkerGuard(Arc<AtomicUsize>);

impl Drop for ActiveWorkerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Home-node manager for bounded, stop-and-wait agent-sent file transfers.
pub(crate) struct ConversationFileService {
    policy: ConversationFilePolicy,
    active: HashMap<(u64, u64), OpenConversationFile>,
    pending_opens: Vec<PendingOpen>,
    active_workers: Arc<AtomicUsize>,
    idle_timeout: Duration,
    total_timeout: Duration,
    open_timeout: Duration,
}

impl Default for ConversationFileService {
    fn default() -> Self {
        Self::new(ConversationFilePolicy::from_env())
    }
}

impl ConversationFileService {
    pub(crate) fn new(policy: ConversationFilePolicy) -> Self {
        Self {
            policy,
            active: HashMap::new(),
            pending_opens: Vec::new(),
            active_workers: Arc::new(AtomicUsize::new(0)),
            idle_timeout: CONVERSATION_FILE_IDLE_TIMEOUT,
            total_timeout: CONVERSATION_FILE_TOTAL_TIMEOUT,
            open_timeout: CONVERSATION_FILE_OPEN_TIMEOUT,
        }
    }

    pub(crate) fn set_policy(&mut self, policy: ConversationFilePolicy) {
        self.policy = policy;
    }

    pub(crate) fn has_pending_work(&self) -> bool {
        !self.active.is_empty() || !self.pending_opens.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn active_count(&self) -> usize {
        self.active.len()
    }

    #[cfg(test)]
    pub(crate) fn pending_open_count(&self) -> usize {
        self.pending_opens.len()
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        let open_due = self.pending_opens.iter().map(|p| p.deadline).min();
        let active_due = self
            .active
            .values()
            .map(|t| {
                let idle = t.last_activity + self.idle_timeout;
                let total = t.started_at + self.total_timeout;
                idle.min(total)
            })
            .min();
        match (open_due, active_due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Submit one validated sent-file transfer open to a bounded worker thread.
    ///
    /// Returns `Some(chunk)` immediately when the transfer limit is reached, the request id
    /// is already active, or the worker thread cannot be spawned.
    pub(crate) fn submit_request(
        &mut self,
        req: ConversationFileSubmit,
        wake: Option<RepaintHook>,
        now: Instant,
    ) -> Option<ConversationFileChunk> {
        let key = (req.subscriber_id, req.request_id);
        if self.active.contains_key(&key)
            || self
                .pending_opens
                .iter()
                .any(|p| p.subscriber_id == req.subscriber_id && p.request_id == req.request_id)
        {
            return Some(conversation_file_error_chunk(
                req.node_id,
                req.panel_id,
                req.request_id,
                req.subscriber_id,
                ConversationFileOutcome::Refused,
            ));
        }

        if self.active.len() + self.pending_opens.len() >= MAX_CONVERSATION_FILE_TRANSFERS
            || self.pending_opens.len() >= MAX_INFLIGHT_CONVERSATION_FILE_OPENS
            || self.active_workers.load(Ordering::Acquire) >= MAX_INFLIGHT_CONVERSATION_FILE_OPENS
        {
            return Some(conversation_file_error_chunk(
                req.node_id,
                req.panel_id,
                req.request_id,
                req.subscriber_id,
                ConversationFileOutcome::RateLimited,
            ));
        }

        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel(1);
        let policy = self.policy.clone();
        let params = OpenFileParams {
            node_id: req.node_id.clone(),
            panel_id: req.panel_id.clone(),
            request_id: req.request_id,
            subscriber_id: req.subscriber_id,
            stream_epoch: req.stream_epoch,
            asset: req.asset,
            roots: req.roots,
            max_bytes: req.max_bytes,
            cancelled: Arc::clone(&cancelled),
        };

        self.active_workers.fetch_add(1, Ordering::AcqRel);
        let guard_counter = Arc::clone(&self.active_workers);
        let spawned = std::thread::Builder::new()
            .name("horizon-convo-file".into())
            .spawn(move || {
                let _guard = ActiveWorkerGuard(guard_counter);
                let ready = open_and_read_first_chunk(&params, &policy, now);
                let _ = tx.send(ready);
                if let Some(wake) = wake {
                    wake();
                }
            });

        if spawned.is_err() {
            self.active_workers.fetch_sub(1, Ordering::AcqRel);
            return Some(conversation_file_error_chunk(
                req.node_id,
                req.panel_id,
                req.request_id,
                req.subscriber_id,
                ConversationFileOutcome::Unavailable,
            ));
        }

        self.pending_opens.push(PendingOpen {
            node_id: req.node_id,
            panel_id: req.panel_id,
            request_id: req.request_id,
            subscriber_id: req.subscriber_id,
            stream_epoch: req.stream_epoch,
            started_at: now,
            deadline: now + self.open_timeout,
            cancelled,
            rx,
        });
        None
    }

    /// Handle an inbound `ConversationFileChunkAck` on `horizon-sync-pub`.
    ///
    /// Unknown requests, mismatched `(node_id, panel_id)`, and out-of-order `seq` values
    /// are ignored (matching `PanelFileNodeService::handle_ack`).
    pub(crate) fn handle_ack(&mut self, ack: &ConversationFileChunkAck, now: Instant) -> Option<ConversationFileChunk> {
        let key = (ack.subscriber_id, ack.request_id);
        let expired = {
            let transfer = self.active.get(&key)?;
            if transfer.node_id != ack.node_id || transfer.panel_id != ack.panel_id {
                return None;
            }
            now.saturating_duration_since(transfer.last_activity) >= self.idle_timeout
                || now.saturating_duration_since(transfer.started_at) >= self.total_timeout
        };
        if expired {
            let transfer = self.active.remove(&key)?;
            return Some(conversation_file_error_chunk(
                transfer.node_id,
                transfer.panel_id,
                transfer.request_id,
                transfer.subscriber_id,
                ConversationFileOutcome::TimedOut,
            ));
        }
        let chunk = {
            let transfer = self.active.get_mut(&key)?;
            transfer.read_next_chunk(ack.seq, now)?
        };
        if chunk.last {
            self.active.remove(&key);
        }
        Some(chunk)
    }

    /// Tell the size rule about the large messages in `sent` that share the link with a transfer.
    pub(crate) fn note_sent_messages(&mut self, sent: &[EnvelopePayload]) {
        if self.active.is_empty() {
            return;
        }
        for subscriber_id in large_message_subscribers(sent) {
            for transfer in self.active.values_mut().filter(|t| t.subscriber_id == subscriber_id) {
                transfer.part_size.note_large_message();
            }
        }
    }

    /// Cancel one transfer on `ConversationFileCancel` and close its open handle.
    pub(crate) fn handle_cancel(&mut self, cancel: &ConversationFileCancel) {
        let key = (cancel.subscriber_id, cancel.request_id);
        if let Some(active) = self.active.get(&key)
            && active.node_id == cancel.node_id
            && active.panel_id == cancel.panel_id
        {
            self.active.remove(&key);
        }
        self.pending_opens.retain(|p| {
            !(p.subscriber_id == cancel.subscriber_id
                && p.request_id == cancel.request_id
                && p.node_id == cancel.node_id
                && p.panel_id == cancel.panel_id)
        });
    }

    /// Cancel all transfers for one `(subscriber_id, panel_id)` (on unsubscribe).
    pub(crate) fn cancel_subscriber_panel(&mut self, subscriber_id: u64, panel_id: &str) {
        self.active
            .retain(|_, t| !(t.subscriber_id == subscriber_id && t.panel_id == panel_id));
        self.pending_opens
            .retain(|p| !(p.subscriber_id == subscriber_id && p.panel_id == panel_id));
    }

    /// Cancel all transfers for one panel (on panel close or epoch change).
    pub(crate) fn cancel_panel(&mut self, panel_id: &str) {
        self.active.retain(|_, t| t.panel_id != panel_id);
        self.pending_opens.retain(|p| p.panel_id != panel_id);
    }

    /// Cancel transfers for one panel whose stream epoch is no longer `current_epoch`.
    pub(crate) fn cancel_panel_stale_epoch(&mut self, panel_id: &str, current_epoch: u64) {
        self.active
            .retain(|_, t| !(t.panel_id == panel_id && t.stream_epoch != current_epoch));
        self.pending_opens
            .retain(|p| !(p.panel_id == panel_id && p.stream_epoch != current_epoch));
    }

    /// End all active and pending transfers and close every handle (on session end/reset).
    pub(crate) fn reset(&mut self) {
        self.active.clear();
        self.pending_opens.clear();
    }

    /// Drain completed worker opens and sweep idle or total-lifetime expired transfers.
    pub(crate) fn poll(&mut self, now: Instant) -> Vec<EnvelopePayload> {
        let mut out = Vec::new();
        let mut idx = 0;
        while idx < self.pending_opens.len() {
            let done = match self.pending_opens[idx].rx.try_recv() {
                Ok(maybe_ready) => {
                    let item = self.pending_opens.swap_remove(idx);
                    if let Some(ready) = maybe_ready {
                        if let Some(mut open) = ready.open {
                            open.started_at = item.started_at;
                            open.last_activity = now;
                            self.active.insert((ready.subscriber_id, ready.request_id), open);
                        }
                        out.push(EnvelopePayload::ConversationFileChunk(ready.chunk));
                    }
                    true
                }
                Err(TryRecvError::Disconnected) => {
                    let item = self.pending_opens.swap_remove(idx);
                    out.push(EnvelopePayload::ConversationFileChunk(conversation_file_error_chunk(
                        item.node_id.clone(),
                        item.panel_id.clone(),
                        item.request_id,
                        item.subscriber_id,
                        ConversationFileOutcome::Unavailable,
                    )));
                    true
                }
                Err(TryRecvError::Empty) if now >= self.pending_opens[idx].deadline => {
                    let item = self.pending_opens.swap_remove(idx);
                    out.push(EnvelopePayload::ConversationFileChunk(conversation_file_error_chunk(
                        item.node_id.clone(),
                        item.panel_id.clone(),
                        item.request_id,
                        item.subscriber_id,
                        ConversationFileOutcome::TimedOut,
                    )));
                    true
                }
                Err(TryRecvError::Empty) => false,
            };
            if !done {
                idx += 1;
            }
        }

        let mut expired_keys = Vec::new();
        for (&key, transfer) in &self.active {
            let idle_expired = now.saturating_duration_since(transfer.last_activity) >= self.idle_timeout;
            let total_expired = now.saturating_duration_since(transfer.started_at) >= self.total_timeout;
            if idle_expired || total_expired {
                expired_keys.push(key);
            }
        }
        for key in expired_keys {
            if let Some(transfer) = self.active.remove(&key) {
                tracing::debug!(
                    panel_id = %transfer.panel_id,
                    request_id = transfer.request_id,
                    subscriber_id = transfer.subscriber_id,
                    "timed out conversation sent-file transfer"
                );
                out.push(EnvelopePayload::ConversationFileChunk(conversation_file_error_chunk(
                    transfer.node_id,
                    transfer.panel_id,
                    transfer.request_id,
                    transfer.subscriber_id,
                    ConversationFileOutcome::TimedOut,
                )));
            }
        }

        out
    }
}

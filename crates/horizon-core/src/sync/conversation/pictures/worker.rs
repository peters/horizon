//! Lazily started background worker (`horizon-sync-convo-pic`) for conversation pictures.
//!
//! One thread runs all jobs one at a time, in the order in which they were put in the queue.
//! Results go back on one channel in that same order. The picture stamps rely on this: a job
//! with a higher sequence number looked at the file later.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::Instant;

use horizon_conversation::AssetRef;
use horizon_sync_protocol::ConversationPictureOutcome;

use super::encode::{EncodedConversationPicture, PictureEncodeCache, resolve_and_encode_picture};
use super::observe::observe_picture_dimensions;
use crate::conversation_assets::ConversationAssetRoots;
use crate::panel::conversation::RepaintHook;

/// Bytes job: resolve, decode, downscale and re-encode one picture for an away device.
pub(super) struct EncodeJob {
    pub(super) node_id: String,
    pub(super) panel_id: String,
    pub(super) request_id: u64,
    pub(super) subscriber_id: u64,
    pub(super) asset: AssetRef,
    pub(super) roots: ConversationAssetRoots,
    pub(super) max_side: u32,
    /// Sequence number under which the decoded dimensions are reported to the picture stamps.
    /// `None` when the request does not resolve under the current roots of the panel.
    pub(super) stamp_seq: Option<u64>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) wake: Option<RepaintHook>,
}

/// Observation job: read the dimensions of one picture from its file header.
pub(super) struct ObserveJob {
    pub(super) panel_id: String,
    pub(super) asset: AssetRef,
    pub(super) roots: Arc<ConversationAssetRoots>,
    pub(super) seq: u64,
    /// Publisher time when the job was put in the queue.
    pub(super) queued_at: Instant,
    pub(super) wake: Option<RepaintHook>,
}

pub(super) enum WorkerJob {
    Encode(EncodeJob),
    Observe(ObserveJob),
}

/// Result of one bytes job.
pub(super) struct EncodeDone {
    pub(super) node_id: String,
    pub(super) panel_id: String,
    pub(super) request_id: u64,
    pub(super) subscriber_id: u64,
    pub(super) asset: AssetRef,
    pub(super) stamp_seq: Option<u64>,
    pub(super) result: Result<EncodedConversationPicture, ConversationPictureOutcome>,
}

pub(super) enum WorkerResult {
    Encoded(EncodeDone),
    Observed {
        panel_id: String,
        asset: AssetRef,
        seq: u64,
        queued_at: Instant,
        dimensions: Option<[u32; 2]>,
    },
}

#[derive(Default)]
pub(super) struct WorkerQueue {
    pub(super) jobs: VecDeque<WorkerJob>,
    pub(super) running: bool,
    pub(super) shutdown: bool,
}

impl WorkerQueue {
    /// Number of bytes jobs that wait in the queue.
    pub(super) fn queued_encodes(&self) -> usize {
        self.jobs
            .iter()
            .filter(|job| match job {
                WorkerJob::Encode(_) => true,
                WorkerJob::Observe(_) => false,
            })
            .count()
    }

    /// Number of observation jobs that wait in the queue.
    pub(super) fn queued_observations(&self) -> usize {
        self.jobs.len() - self.queued_encodes()
    }
}

pub(super) struct WorkerShared {
    pub(super) queue: Mutex<WorkerQueue>,
    pub(super) changed: Condvar,
    pub(super) stop: AtomicBool,
    pub(super) reply_tx: Sender<WorkerResult>,
}

impl WorkerShared {
    pub(super) fn ensure_started(self: &Arc<Self>, state: &mut WorkerQueue) {
        if state.running || state.shutdown {
            return;
        }
        state.running = true;
        let shared = Arc::clone(self);
        let spawned = thread::Builder::new()
            .name("horizon-sync-convo-pic".to_owned())
            .spawn(move || picture_worker_loop(&shared));
        if let Err(error) = spawned {
            state.running = false;
            state.shutdown = true;
            self.stop.store(true, Ordering::Release);
            self.changed.notify_all();
            tracing::warn!(%error, "conversation picture worker thread did not start");
        }
    }
}

fn picture_worker_loop(shared: &Arc<WorkerShared>) {
    let mut cache = PictureEncodeCache::default();
    loop {
        let job = {
            let mut q = shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if q.shutdown || shared.stop.load(Ordering::Acquire) {
                    q.running = false;
                    return;
                }
                if let Some(next) = q.jobs.pop_front() {
                    break next;
                }
                q = shared.changed.wait(q).unwrap_or_else(PoisonError::into_inner);
            }
        };

        match job {
            WorkerJob::Encode(req) => {
                if req.cancel.load(Ordering::Acquire) || shared.stop.load(Ordering::Acquire) {
                    continue;
                }
                let result = resolve_and_encode_picture(&req.asset, &req.roots, req.max_side, &req.cancel, &mut cache);
                if req.cancel.load(Ordering::Acquire) || shared.stop.load(Ordering::Acquire) {
                    continue;
                }
                let _ = shared.reply_tx.send(WorkerResult::Encoded(EncodeDone {
                    node_id: req.node_id,
                    panel_id: req.panel_id,
                    request_id: req.request_id,
                    subscriber_id: req.subscriber_id,
                    asset: req.asset,
                    stamp_seq: req.stamp_seq,
                    result,
                }));
                if let Some(wake) = req.wake {
                    wake();
                }
            }
            WorkerJob::Observe(job) => {
                if shared.stop.load(Ordering::Acquire) {
                    continue;
                }
                let dimensions = observe_picture_dimensions(&job.asset, &job.roots);
                let _ = shared.reply_tx.send(WorkerResult::Observed {
                    panel_id: job.panel_id,
                    asset: job.asset,
                    seq: job.seq,
                    queued_at: job.queued_at,
                    dimensions,
                });
                if let Some(wake) = job.wake {
                    wake();
                }
            }
        }
    }
}

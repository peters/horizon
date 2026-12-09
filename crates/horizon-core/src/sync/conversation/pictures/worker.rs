//! Lazily started background worker (`horizon-sync-convo-pic`) for off-UI-thread
//! conversation picture dimension probing and bytes encoding.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;

use horizon_conversation::AssetRef;

use super::encode::{EncodePictureError, EncodedConversationPicture, PictureEncodeCache, resolve_and_encode_picture};
use super::probe::{ProbeOutcome, probe_asset_dimensions};
use super::state_machine::{JobToken, PictureIdentity};
use crate::conversation_assets::ConversationAssetRoots;
use crate::panel::conversation::RepaintHook;

pub(super) struct EncodeJob {
    pub(super) node_id: String,
    pub(super) panel_id: String,
    pub(super) request_id: u64,
    pub(super) subscriber_id: u64,
    pub(super) asset: AssetRef,
    pub(super) roots: ConversationAssetRoots,
    pub(super) roots_fp: u64,
    pub(super) max_side: u32,
    pub(super) token: JobToken,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) wake: Option<RepaintHook>,
}

pub(super) struct ProbeJob {
    pub(super) panel_id: String,
    pub(super) asset: AssetRef,
    pub(super) roots: ConversationAssetRoots,
    pub(super) roots_fp: u64,
    pub(super) token: JobToken,
    pub(super) previous_identity: Option<PictureIdentity>,
    pub(super) wake: Option<RepaintHook>,
}

pub(super) enum WorkerJob {
    Encode(EncodeJob),
    Probe(ProbeJob),
}

pub(super) enum WorkerResult {
    Encoded {
        node_id: String,
        panel_id: String,
        request_id: u64,
        subscriber_id: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        roots_fp: u64,
        token: JobToken,
        result: Result<(EncodedConversationPicture, PictureIdentity), EncodePictureError>,
    },
    Probed {
        panel_id: String,
        asset: AssetRef,
        roots_fp: u64,
        token: JobToken,
        outcome: ProbeOutcome,
    },
}

#[derive(Default)]
pub(super) struct WorkerQueue {
    pub(super) jobs: VecDeque<WorkerJob>,
    pub(super) running: bool,
    pub(super) shutdown: bool,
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
                let _ = shared.reply_tx.send(WorkerResult::Encoded {
                    node_id: req.node_id,
                    panel_id: req.panel_id,
                    request_id: req.request_id,
                    subscriber_id: req.subscriber_id,
                    asset: req.asset,
                    roots: req.roots,
                    roots_fp: req.roots_fp,
                    token: req.token,
                    result,
                });
                if let Some(wake) = req.wake {
                    wake();
                }
            }
            WorkerJob::Probe(probe) => {
                if shared.stop.load(Ordering::Acquire) {
                    continue;
                }
                let outcome = probe_asset_dimensions(&probe.asset, &probe.roots, probe.previous_identity.as_ref());
                let _ = shared.reply_tx.send(WorkerResult::Probed {
                    panel_id: probe.panel_id,
                    asset: probe.asset,
                    roots_fp: probe.roots_fp,
                    token: probe.token,
                    outcome,
                });
                if let Some(wake) = probe.wake {
                    wake();
                }
            }
        }
    }
}

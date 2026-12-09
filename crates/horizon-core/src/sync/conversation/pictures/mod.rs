//! Off-UI-thread home picture service for `conversation-pictures-v1`.
//!
//! Owns one lazily started worker thread (`horizon-sync-convo-pic`) that:
//! - probes original pixel dimensions for image embeds so published documents carry
//!   `embed.width` and `embed.height` before bytes are requested, and
//! - resolves, decodes, downscales, and re-encodes requested picture embeds using the
//!   exact same resolver and limits as the desktop conversation view.
//!
//! Enforces per-subscriber in-flight limits, per-subscriber byte-rate fairness, and
//! immediate cancellation when an away device cancels, unsubscribes, or disconnects.

mod encode;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use horizon_conversation::AssetRef;
use horizon_sync_protocol::{
    CONVERSATION_PICTURE_MAX_BYTES_PER_SEC_PER_DEVICE, CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE,
    ConversationPictureCancel, ConversationPictureChunk, ConversationPictureOutcome, EnvelopePayload,
    conversation_picture_error_chunk, split_conversation_picture_chunks,
};

use self::encode::{EncodedConversationPicture, PictureEncodeCache, resolve_and_encode_picture};
use crate::conversation_assets::{ConversationAssetRoots, open_resolved_asset};
use crate::panel::conversation::RepaintHook;
use crate::picture::probe_dimensions_from_opened_file;

/// Maximum queued jobs on the home picture worker before refusing with `Busy`.
const MAX_PICTURE_WORKER_QUEUE: usize = 64;

/// Maximum cached `(panel_id, asset) -> [w, h]` probed dimensions retained in RAM.
const MAX_PROBED_DIMENSIONS_CACHE: usize = 512;

/// Maximum queued outbound picture chunks buffered per subscriber before refusing new requests.
const MAX_OUTBOUND_CHUNKS_PER_SUBSCRIBER: usize = 32;

struct EncodeJob {
    node_id: String,
    panel_id: String,
    request_id: u64,
    subscriber_id: u64,
    asset: AssetRef,
    roots: ConversationAssetRoots,
    max_side: u32,
    cancel: Arc<AtomicBool>,
    wake: Option<RepaintHook>,
}

struct ProbeJob {
    panel_id: String,
    asset: AssetRef,
    roots: ConversationAssetRoots,
    wake: Option<RepaintHook>,
}

enum WorkerJob {
    Encode(EncodeJob),
    Probe(ProbeJob),
}

enum WorkerResult {
    Encoded {
        node_id: String,
        panel_id: String,
        request_id: u64,
        subscriber_id: u64,
        result: Result<EncodedConversationPicture, ConversationPictureOutcome>,
    },
    Probed {
        panel_id: String,
        asset: AssetRef,
        dims: Option<[u32; 2]>,
    },
}

#[derive(Default)]
struct WorkerQueue {
    jobs: VecDeque<WorkerJob>,
    running: bool,
    shutdown: bool,
}

struct WorkerShared {
    queue: Mutex<WorkerQueue>,
    changed: Condvar,
    stop: AtomicBool,
    reply_tx: Sender<WorkerResult>,
}

impl WorkerShared {
    fn ensure_started(self: &Arc<Self>, state: &mut WorkerQueue) {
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
                let dims = open_resolved_asset(&probe.asset, &probe.roots)
                    .ok()
                    .and_then(|opened| probe_dimensions_from_opened_file(opened.file, probe.roots.max_bytes).ok());
                let _ = shared.reply_tx.send(WorkerResult::Probed {
                    panel_id: probe.panel_id,
                    asset: probe.asset,
                    dims,
                });
                if let Some(wake) = probe.wake {
                    wake();
                }
            }
        }
    }
}

struct ActivePictureJob {
    panel_id: String,
    cancel: Arc<AtomicBool>,
}

struct ByteRateWindow {
    window_start: Instant,
    bytes_sent: usize,
}

impl ByteRateWindow {
    fn new(now: Instant) -> Self {
        Self {
            window_start: now,
            bytes_sent: 0,
        }
    }

    fn try_consume(&mut self, bytes: usize, now: Instant, limit: usize) -> bool {
        if now.saturating_duration_since(self.window_start) >= Duration::from_secs(1) {
            self.window_start = now;
            self.bytes_sent = 0;
        }
        if self.bytes_sent.saturating_add(bytes) > limit {
            return false;
        }
        self.bytes_sent = self.bytes_sent.saturating_add(bytes);
        true
    }
}

/// Home-side conversation picture coordinator owned by [`super::ConversationPublisher`].
#[derive(Default)]
pub(crate) struct ConversationPictureService {
    worker: Option<(Arc<WorkerShared>, Receiver<WorkerResult>)>,
    in_flight: HashMap<(u64, u64), ActivePictureJob>,
    in_flight_per_sub: HashMap<u64, usize>,
    byte_windows: HashMap<u64, ByteRateWindow>,
    outbound_chunks: VecDeque<ConversationPictureChunk>,
    outbound_per_sub: HashMap<u64, usize>,
    probed_dims: HashMap<(String, AssetRef), Option<[u32; 2]>>,
    probed_order: VecDeque<(String, AssetRef)>,
    pending_probes: HashSet<(String, AssetRef)>,
}

impl Drop for ConversationPictureService {
    fn drop(&mut self) {
        self.reset();
    }
}

impl ConversationPictureService {
    fn ensure_worker(&mut self) -> &Arc<WorkerShared> {
        let (shared, _) = self.worker.get_or_insert_with(|| {
            let (reply_tx, reply_rx) = mpsc::channel();
            let shared = Arc::new(WorkerShared {
                queue: Mutex::new(WorkerQueue::default()),
                changed: Condvar::new(),
                stop: AtomicBool::new(false),
                reply_tx,
            });
            (shared, reply_rx)
        });
        shared
    }

    /// Return cached original `[width, height]` if already probed for `(panel_id, asset)`.
    #[must_use]
    pub(crate) fn cached_dimensions(&self, panel_id: &str, asset: &AssetRef) -> Option<[u32; 2]> {
        self.probed_dims
            .get(&(panel_id.to_owned(), asset.clone()))
            .copied()
            .flatten()
    }

    /// Queue a non-blocking header probe for `(panel_id, asset)` if not already cached or pending.
    pub(crate) fn ensure_dimension_probe(
        &mut self,
        panel_id: &str,
        asset: &AssetRef,
        roots: ConversationAssetRoots,
        wake: Option<RepaintHook>,
    ) {
        let key = (panel_id.to_owned(), asset.clone());
        if self.probed_dims.contains_key(&key) || self.pending_probes.contains(&key) {
            return;
        }
        let shared = Arc::clone(self.ensure_worker());
        let mut q = shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if q.shutdown || q.jobs.len() >= MAX_PICTURE_WORKER_QUEUE {
            return;
        }
        shared.ensure_started(&mut q);
        if q.shutdown {
            return;
        }
        q.jobs.push_back(WorkerJob::Probe(ProbeJob {
            panel_id: panel_id.to_owned(),
            asset: asset.clone(),
            roots,
            wake,
        }));
        self.pending_probes.insert(key);
        shared.changed.notify_one();
    }

    /// Submit a picture request for off-UI-thread resolution, decode, downscale, and chunking.
    ///
    /// Returns an immediate terminal error chunk if per-subscriber limits or worker queue caps
    /// are exceeded.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn submit_request(
        &mut self,
        node_id: String,
        panel_id: String,
        request_id: u64,
        subscriber_id: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        max_side: u32,
        wake: Option<RepaintHook>,
    ) -> Option<ConversationPictureChunk> {
        let sub_in_flight = self.in_flight_per_sub.get(&subscriber_id).copied().unwrap_or(0);
        let sub_queued = self.outbound_per_sub.get(&subscriber_id).copied().unwrap_or(0);
        if sub_in_flight >= CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE
            || sub_queued >= MAX_OUTBOUND_CHUNKS_PER_SUBSCRIBER
            || self.in_flight.contains_key(&(subscriber_id, request_id))
        {
            return Some(conversation_picture_error_chunk(
                node_id,
                panel_id,
                request_id,
                subscriber_id,
                ConversationPictureOutcome::Busy,
            ));
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let shared = Arc::clone(self.ensure_worker());
        {
            let mut q = shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
            if q.shutdown || q.jobs.len() >= MAX_PICTURE_WORKER_QUEUE {
                return Some(conversation_picture_error_chunk(
                    node_id,
                    panel_id,
                    request_id,
                    subscriber_id,
                    ConversationPictureOutcome::Busy,
                ));
            }
            shared.ensure_started(&mut q);
            if q.shutdown {
                return Some(conversation_picture_error_chunk(
                    node_id,
                    panel_id,
                    request_id,
                    subscriber_id,
                    ConversationPictureOutcome::Busy,
                ));
            }
            q.jobs.push_back(WorkerJob::Encode(EncodeJob {
                node_id,
                panel_id: panel_id.clone(),
                request_id,
                subscriber_id,
                asset,
                roots,
                max_side,
                cancel: Arc::clone(&cancel),
                wake,
            }));
            shared.changed.notify_one();
        }

        self.in_flight
            .insert((subscriber_id, request_id), ActivePictureJob { panel_id, cancel });
        let count = self.in_flight_per_sub.entry(subscriber_id).or_insert(0);
        *count = count.saturating_add(1);
        None
    }

    /// Cancel one in-flight picture request and drop any unsent chunks for it.
    pub(crate) fn handle_cancel(&mut self, cancel: &ConversationPictureCancel) {
        let key = (cancel.subscriber_id, cancel.request_id);
        if let Some(job) = self.in_flight.remove(&key) {
            job.cancel.store(true, Ordering::Release);
            self.dec_in_flight(cancel.subscriber_id);
        }
        self.drop_outbound_matching(|c| c.subscriber_id == cancel.subscriber_id && c.request_id == cancel.request_id);
    }

    /// Cancel all in-flight picture requests for one `(subscriber_id, panel_id)`.
    pub(crate) fn cancel_subscriber_panel(&mut self, subscriber_id: u64, panel_id: &str) {
        let keys: Vec<(u64, u64)> = self
            .in_flight
            .iter()
            .filter_map(|(&k, job)| (k.0 == subscriber_id && job.panel_id == panel_id).then_some(k))
            .collect();
        for key in keys {
            if let Some(job) = self.in_flight.remove(&key) {
                job.cancel.store(true, Ordering::Release);
                self.dec_in_flight(subscriber_id);
            }
        }
        self.drop_outbound_matching(|c| c.subscriber_id == subscriber_id && c.panel_id == panel_id);
    }

    /// Cancel all in-flight picture requests and dimension probes for a closed panel.
    pub(crate) fn cancel_panel(&mut self, panel_id: &str) {
        let keys: Vec<(u64, u64)> = self
            .in_flight
            .iter()
            .filter_map(|(&k, job)| (job.panel_id == panel_id).then_some(k))
            .collect();
        for key in keys {
            if let Some(job) = self.in_flight.remove(&key) {
                job.cancel.store(true, Ordering::Release);
                self.dec_in_flight(key.0);
            }
        }
        self.drop_outbound_matching(|c| c.panel_id == panel_id);
        self.probed_dims.retain(|(pid, _), _| pid != panel_id);
        self.probed_order.retain(|(pid, _)| pid != panel_id);
        self.pending_probes.retain(|(pid, _)| pid != panel_id);
    }

    /// Poll completed worker jobs, returning `(ready_payloads, newly_probed_panels)`.
    pub(crate) fn poll(&mut self, now: Instant) -> (Vec<EnvelopePayload>, Vec<String>) {
        let mut probed_panels = Vec::new();
        let results: Vec<WorkerResult> = if let Some((_, rx)) = &self.worker {
            let mut drained = Vec::new();
            while let Ok(item) = rx.try_recv() {
                drained.push(item);
            }
            drained
        } else {
            Vec::new()
        };

        for item in results {
            match item {
                WorkerResult::Encoded {
                    node_id,
                    panel_id,
                    request_id,
                    subscriber_id,
                    result,
                } => {
                    let key = (subscriber_id, request_id);
                    if self.in_flight.remove(&key).is_none() {
                        // Cancelled while worker finished.
                        continue;
                    }
                    self.dec_in_flight(subscriber_id);
                    match result {
                        Ok(encoded) => {
                            let ok_budget = self
                                .byte_windows
                                .entry(subscriber_id)
                                .or_insert_with(|| ByteRateWindow::new(now))
                                .try_consume(
                                    encoded.bytes.len(),
                                    now,
                                    CONVERSATION_PICTURE_MAX_BYTES_PER_SEC_PER_DEVICE,
                                );
                            if !ok_budget {
                                self.push_outbound(conversation_picture_error_chunk(
                                    node_id,
                                    panel_id,
                                    request_id,
                                    subscriber_id,
                                    ConversationPictureOutcome::Busy,
                                ));
                                continue;
                            }
                            match split_conversation_picture_chunks(
                                &node_id,
                                &panel_id,
                                request_id,
                                subscriber_id,
                                encoded.original_size,
                                encoded.encoded_size,
                                encoded.format,
                                &encoded.bytes,
                            ) {
                                Ok(chunks) => {
                                    for chunk in chunks {
                                        self.push_outbound(chunk);
                                    }
                                }
                                Err(_) => {
                                    self.push_outbound(conversation_picture_error_chunk(
                                        node_id,
                                        panel_id,
                                        request_id,
                                        subscriber_id,
                                        ConversationPictureOutcome::TooLarge,
                                    ));
                                }
                            }
                        }
                        Err(outcome) => {
                            self.push_outbound(conversation_picture_error_chunk(
                                node_id,
                                panel_id,
                                request_id,
                                subscriber_id,
                                outcome,
                            ));
                        }
                    }
                }
                WorkerResult::Probed { panel_id, asset, dims } => {
                    let key = (panel_id.clone(), asset);
                    self.pending_probes.remove(&key);
                    self.record_probed_dims(key, dims);
                    if dims.is_some() && !probed_panels.contains(&panel_id) {
                        probed_panels.push(panel_id);
                    }
                }
            }
        }

        let mut payloads = Vec::with_capacity(self.outbound_chunks.len());
        while let Some(chunk) = self.outbound_chunks.pop_front() {
            self.dec_outbound(chunk.subscriber_id);
            payloads.push(EnvelopePayload::ConversationPictureChunk(chunk));
        }
        (payloads, probed_panels)
    }

    pub(crate) fn has_pending_work(&self) -> bool {
        !self.in_flight.is_empty() || !self.outbound_chunks.is_empty() || !self.pending_probes.is_empty()
    }

    pub(crate) fn reset(&mut self) {
        for job in self.in_flight.values() {
            job.cancel.store(true, Ordering::Release);
        }
        self.in_flight.clear();
        self.in_flight_per_sub.clear();
        self.byte_windows.clear();
        self.outbound_chunks.clear();
        self.outbound_per_sub.clear();
        self.probed_dims.clear();
        self.probed_order.clear();
        self.pending_probes.clear();
        if let Some((shared, _)) = self.worker.take() {
            shared.stop.store(true, Ordering::Release);
            let mut q = shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
            q.shutdown = true;
            q.jobs.clear();
            shared.changed.notify_all();
        }
    }

    fn record_probed_dims(&mut self, key: (String, AssetRef), dims: Option<[u32; 2]>) {
        if let Some(slot) = self.probed_dims.get_mut(&key) {
            *slot = dims;
            return;
        }
        while self.probed_dims.len() >= MAX_PROBED_DIMENSIONS_CACHE {
            let Some(oldest) = self.probed_order.pop_front() else {
                break;
            };
            self.probed_dims.remove(&oldest);
        }
        self.probed_dims.insert(key.clone(), dims);
        self.probed_order.push_back(key);
    }

    fn push_outbound(&mut self, chunk: ConversationPictureChunk) {
        let count = self.outbound_per_sub.entry(chunk.subscriber_id).or_insert(0);
        *count = count.saturating_add(1);
        self.outbound_chunks.push_back(chunk);
    }

    fn dec_outbound(&mut self, subscriber_id: u64) {
        if let Some(count) = self.outbound_per_sub.get_mut(&subscriber_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.outbound_per_sub.remove(&subscriber_id);
            }
        }
    }

    fn drop_outbound_matching(&mut self, mut pred: impl FnMut(&ConversationPictureChunk) -> bool) {
        let mut kept = VecDeque::with_capacity(self.outbound_chunks.len());
        while let Some(chunk) = self.outbound_chunks.pop_front() {
            if pred(&chunk) {
                self.dec_outbound(chunk.subscriber_id);
            } else {
                kept.push_back(chunk);
            }
        }
        self.outbound_chunks = kept;
    }

    fn dec_in_flight(&mut self, subscriber_id: u64) {
        if let Some(count) = self.in_flight_per_sub.get_mut(&subscriber_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.in_flight_per_sub.remove(&subscriber_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use tempfile::TempDir;

    use super::*;

    fn write_sample_png(dir: &TempDir, name: &str, w: u32, h: u32) -> AssetRef {
        let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba([30, 140, 220, 255])));
        let mut bytes = Cursor::new(Vec::new());
        img.write_to(&mut bytes, ImageFormat::Png).expect("encode");
        std::fs::write(dir.path().join(name), bytes.into_inner()).expect("write");
        AssetRef::new(name)
    }

    #[test]
    fn home_picture_enforces_in_flight_rate_limit_and_cancel() {
        let dir = TempDir::new().expect("dir");
        let asset = write_sample_png(&dir, "pic.png", 64, 48);
        let roots = ConversationAssetRoots::for_panel(Some(dir.path().to_path_buf()));
        let mut svc = ConversationPictureService::default();

        // Fill CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE slots for subscriber 1.
        for req_id in 1..=(CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE as u64) {
            assert!(
                svc.submit_request(
                    "n1".into(),
                    "p1".into(),
                    req_id,
                    1,
                    asset.clone(),
                    roots.clone(),
                    0,
                    None,
                )
                .is_none()
            );
        }
        // 5th concurrent request is refused immediately with Busy.
        let busy = svc
            .submit_request("n1".into(), "p1".into(), 99, 1, asset.clone(), roots.clone(), 0, None)
            .expect("must refuse 5th concurrent request");
        assert_eq!(busy.outcome, ConversationPictureOutcome::Busy as i32);
        assert!(busy.last);

        // Cancel request 1 and verify slot frees up.
        svc.handle_cancel(&ConversationPictureCancel {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            request_id: 1,
            subscriber_id: 1,
        });
        assert!(
            svc.submit_request("n1".into(), "p1".into(), 100, 1, asset, roots, 0, None)
                .is_none()
        );

        // Wait for results to arrive and drain cleanly.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut received = 0usize;
        while received < 4 && Instant::now() < deadline {
            let (payloads, _) = svc.poll(Instant::now());
            for p in payloads {
                if let EnvelopePayload::ConversationPictureChunk(chunk) = p {
                    assert_ne!(chunk.request_id, 1, "cancelled request must not emit chunks");
                    if chunk.last {
                        received += 1;
                    }
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(received, 4);
        svc.reset();
    }

    #[test]
    fn byte_rate_window_enforces_per_second_cap() {
        let start = Instant::now();
        let mut win = ByteRateWindow::new(start);
        assert!(win.try_consume(
            3 * 1024 * 1024,
            start,
            CONVERSATION_PICTURE_MAX_BYTES_PER_SEC_PER_DEVICE
        ));
        assert!(!win.try_consume(
            2 * 1024 * 1024,
            start,
            CONVERSATION_PICTURE_MAX_BYTES_PER_SEC_PER_DEVICE
        ));
        let later = start + Duration::from_secs(1);
        assert!(win.try_consume(
            2 * 1024 * 1024,
            later,
            CONVERSATION_PICTURE_MAX_BYTES_PER_SEC_PER_DEVICE
        ));
    }
}

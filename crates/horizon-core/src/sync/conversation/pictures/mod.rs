//! Off-UI-thread home picture service for `conversation-pictures-v1`.
//!
//! Owns one lazily started worker thread (`horizon-sync-convo-pic`) that runs two kinds of job,
//! one at a time and in queue order:
//! - A *bytes job* resolves, decodes, downscales, and re-encodes a requested picture embed using
//!   the exact same resolver and limits as the desktop conversation view.
//! - An *observation job* reads the pixel dimensions of a picture embed from the file header for
//!   the dimension stamps of the published document ([`stamps`]).
//!
//! Enforces per-subscriber in-flight limits, per-subscriber byte-rate fairness, and
//! immediate cancellation when an away device cancels, unsubscribes, or disconnects.
//! Observation jobs have their own queue limit, so they do not make a picture request `Busy`.

mod encode;
mod guesses;
mod observe;
mod stamps;
mod worker;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_conversation::AssetRef;
use horizon_sync_protocol::{
    CONVERSATION_PICTURE_MAX_BYTES_PER_SEC_PER_DEVICE, CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE,
    ConversationPictureCancel, ConversationPictureChunk, ConversationPictureOutcome, EnvelopePayload,
    conversation_picture_error_chunk, split_conversation_picture_chunks,
};

pub(crate) use self::guesses::{without_guesses, without_unfound_guesses};
#[cfg(test)]
pub(crate) use self::stamps::{PICTURE_SETTLE_WINDOW, UNSTAMPED_RETRY_OFFSETS};
pub(crate) use self::stamps::{PanelPictureStamps, StampEvent};
use self::worker::{EncodeDone, EncodeJob, ObserveJob, WorkerJob, WorkerQueue, WorkerResult, WorkerShared};
use crate::conversation_assets::ConversationAssetRoots;
use crate::panel::conversation::RepaintHook;

/// Maximum bytes jobs that wait on the home picture worker before refusing with `Busy`.
const MAX_PICTURE_WORKER_QUEUE: usize = 64;

/// Maximum observation jobs that wait on the home picture worker.
///
/// A picture that is due for an observation stays due until the queue accepts its job.
pub(crate) const MAX_QUEUED_PICTURE_OBSERVATIONS: usize = 64;

/// Maximum queued outbound picture chunks buffered per subscriber before refusing new requests.
const MAX_OUTBOUND_CHUNKS_PER_SUBSCRIBER: usize = 32;

/// Result of one job for the dimension stamps of panel `panel_id`.
pub(crate) struct PictureReport {
    pub(crate) panel_id: String,
    pub(crate) asset: AssetRef,
    /// Sequence number of the job that looked at the file.
    pub(crate) seq: u64,
    pub(crate) event: StampEvent,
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
    /// Highest sequence number given to a job. See [`stamps`] for how results are compared.
    issued_seq: u64,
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

    /// Highest sequence number given to a job up to now. Each later job gets a higher number.
    pub(crate) const fn issued_seq(&self) -> u64 {
        self.issued_seq
    }

    fn next_seq(&mut self) -> u64 {
        // The counter saturates and does not wrap, so a number is never below an earlier number.
        self.issued_seq = self.issued_seq.saturating_add(1);
        self.issued_seq
    }

    /// Put one observation job for `asset` of `panel_id` in the queue.
    ///
    /// Returns the sequence number of the job. Returns `None`, and changes nothing, when
    /// [`MAX_QUEUED_PICTURE_OBSERVATIONS`] jobs wait or the worker cannot run. `now` is the
    /// publisher time that the job result carries back as its queue time.
    pub(crate) fn submit_observation(
        &mut self,
        panel_id: &str,
        asset: &AssetRef,
        roots: &Arc<ConversationAssetRoots>,
        now: Instant,
        wake: Option<&RepaintHook>,
    ) -> Option<u64> {
        let shared = Arc::clone(self.ensure_worker());
        let mut q = shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if q.shutdown || q.queued_observations() >= MAX_QUEUED_PICTURE_OBSERVATIONS {
            return None;
        }
        shared.ensure_started(&mut q);
        if q.shutdown {
            return None;
        }
        let seq = self.next_seq();
        q.jobs.push_back(WorkerJob::Observe(ObserveJob {
            panel_id: panel_id.to_owned(),
            asset: asset.clone(),
            roots: Arc::clone(roots),
            seq,
            queued_at: now,
            wake: wake.cloned(),
        }));
        shared.changed.notify_one();
        Some(seq)
    }

    /// Submit a picture request for off-UI-thread resolution, decode, downscale, and chunking.
    ///
    /// `report_dimensions` tells that `roots` are the current roots of the panel, so the decoded
    /// original dimensions are also a result for the dimension stamps.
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
        report_dimensions: bool,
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
            if q.shutdown || q.queued_encodes() >= MAX_PICTURE_WORKER_QUEUE {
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
            let stamp_seq = report_dimensions.then(|| self.next_seq());
            q.jobs.push_back(WorkerJob::Encode(EncodeJob {
                node_id,
                panel_id: panel_id.clone(),
                request_id,
                subscriber_id,
                asset,
                roots,
                max_side,
                stamp_seq,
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

    /// Cancel all in-flight picture requests for a closed panel.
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
    }

    /// Poll completed worker jobs. Returns the ready outbound picture payloads and the job
    /// results for the dimension stamps, in the order in which the worker ran the jobs.
    ///
    /// A bytes job gives a report only when it decoded the picture and its request is still
    /// active. A bytes job that failed or was cancelled gives no report.
    pub(crate) fn poll(&mut self, now: Instant) -> (Vec<EnvelopePayload>, Vec<PictureReport>) {
        let results: Vec<WorkerResult> = if let Some((_, rx)) = &self.worker {
            let mut drained = Vec::new();
            while let Ok(item) = rx.try_recv() {
                drained.push(item);
            }
            drained
        } else {
            Vec::new()
        };

        let mut reports = Vec::new();
        for item in results {
            match item {
                WorkerResult::Observed {
                    panel_id,
                    asset,
                    seq,
                    queued_at,
                    dimensions,
                } => {
                    let event = dimensions.map_or(StampEvent::NoPicture { queued_at }, StampEvent::Picture);
                    reports.push(PictureReport {
                        panel_id,
                        asset,
                        seq,
                        event,
                    });
                }
                WorkerResult::Encoded(done) => reports.extend(self.finish_bytes_job(done, now)),
            }
        }

        let mut payloads = Vec::with_capacity(self.outbound_chunks.len());
        while let Some(chunk) = self.outbound_chunks.pop_front() {
            self.dec_outbound(chunk.subscriber_id);
            payloads.push(EnvelopePayload::ConversationPictureChunk(chunk));
        }
        (payloads, reports)
    }

    /// Take the result of one bytes job: queue its chunks or its error chunk for the away
    /// device. Returns the report for the dimension stamps, if the job gives one.
    fn finish_bytes_job(&mut self, done: EncodeDone, now: Instant) -> Option<PictureReport> {
        let EncodeDone {
            node_id,
            panel_id,
            request_id,
            subscriber_id,
            asset,
            stamp_seq,
            result,
        } = done;
        // `None`: the request was cancelled while the worker completed the job.
        self.in_flight.remove(&(subscriber_id, request_id))?;
        self.dec_in_flight(subscriber_id);
        let encoded = match result {
            Ok(encoded) => encoded,
            Err(outcome) => {
                self.push_outbound(conversation_picture_error_chunk(
                    node_id,
                    panel_id,
                    request_id,
                    subscriber_id,
                    outcome,
                ));
                return None;
            }
        };
        let report = stamp_seq.map(|seq| PictureReport {
            panel_id: panel_id.clone(),
            asset,
            seq,
            event: StampEvent::Picture(encoded.original_size),
        });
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
            return report;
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
        report
    }

    pub(crate) fn has_pending_work(&self) -> bool {
        !self.in_flight.is_empty() || !self.outbound_chunks.is_empty()
    }

    /// Stop the worker and drop all requests. `issued_seq` is kept, so a job that is put in the
    /// queue after the reset still gets a higher number than each job before it.
    pub(crate) fn reset(&mut self) {
        for job in self.in_flight.values() {
            job.cancel.store(true, Ordering::Release);
        }
        self.in_flight.clear();
        self.in_flight_per_sub.clear();
        self.byte_windows.clear();
        self.outbound_chunks.clear();
        self.outbound_per_sub.clear();
        if let Some((shared, _)) = self.worker.take() {
            shared.stop.store(true, Ordering::Release);
            let mut q = shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
            q.shutdown = true;
            q.jobs.clear();
            shared.changed.notify_all();
        }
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
                    false,
                    None,
                )
                .is_none()
            );
        }
        // 5th concurrent request is refused immediately with Busy.
        let busy = svc
            .submit_request(
                "n1".into(),
                "p1".into(),
                99,
                1,
                asset.clone(),
                roots.clone(),
                0,
                false,
                None,
            )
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
            svc.submit_request("n1".into(), "p1".into(), 100, 1, asset, roots, 0, false, None)
                .is_none()
        );

        // Wait for results to arrive and drain cleanly.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut received = 0usize;
        while received < 4 && Instant::now() < deadline {
            let (payloads, reports) = svc.poll(Instant::now());
            assert!(
                reports.is_empty(),
                "a request without `report_dimensions` gives no report"
            );
            for p in payloads {
                if let EnvelopePayload::ConversationPictureChunk(chunk) = p {
                    assert_ne!(chunk.request_id, 1, "cancelled request must not emit chunks");
                    if chunk.last {
                        received += 1;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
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

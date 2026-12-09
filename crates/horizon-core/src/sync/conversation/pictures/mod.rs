//! Off-UI-thread home picture service for `conversation-pictures-v1`.
//!
//! Owns one lazily started worker thread (`horizon-sync-convo-pic`) that:
//! - probes original pixel dimensions for image embeds bound to their opened-file
//!   [`PictureIdentity`] so published documents carry `embed.width` and `embed.height`
//!   for the current file identity before bytes are requested, and
//! - resolves, decodes, downscales, and re-encodes requested picture embeds using the
//!   exact same resolver and limits as the desktop conversation view, feeding the served
//!   `(file_identity, original_size)` back into the single probe state map so the
//!   published document stamp and served bytes agree.
//!
//! Enforces per-subscriber in-flight limits, per-subscriber byte-rate fairness, and
//! immediate cancellation when an away device cancels, unsubscribes, or disconnects.

mod encode;
mod probe;
mod state_machine;
mod types;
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

use self::encode::{EncodePictureError, EncodedConversationPicture};
#[cfg(test)]
pub(crate) use self::encode::{
    PictureEncodeCache as TestPictureEncodeCache, resolve_and_encode_picture as test_resolve_and_encode_picture,
};
#[cfg(test)]
pub(crate) use self::probe::ProbeCache as TestProbeCache;
use self::probe::{
    IdentityStatResult, ProbeCache, identity_matches_disk, probe_asset_dimensions, roots_fingerprint,
    stat_identity_on_disk,
};
pub(crate) use self::probe::{ProbeOutcome, roots_fingerprint as roots_fingerprint_for_roots};
pub(crate) use self::state_machine::StampResolution;
use self::state_machine::{
    DIMENSION_PROBE_RETRY_BASE_INTERVAL, JobToken, MAX_IDENTITY_RECHECKS_PER_DOCUMENT,
    MAX_INLINE_REPROBES_PER_DOCUMENT, PictureEvent, PictureIdentity, PictureState, ProbeAction,
};
#[cfg(test)]
pub(crate) use self::state_machine::{
    JobToken as TestJobToken, MAX_DIMENSION_PROBE_ATTEMPTS,
    MAX_IDENTITY_RECHECKS_PER_DOCUMENT as TEST_MAX_IDENTITY_RECHECKS_PER_DOCUMENT,
    MAX_INLINE_REPROBES_PER_DOCUMENT as TEST_MAX_INLINE_REPROBES_PER_DOCUMENT, MAX_PROBED_DIMENSIONS_PER_PANEL,
    MAX_PROBED_DIMENSIONS_TOTAL, PermanentProbeFailure as TestPermanentProbeFailure, PictureEvent as TestPictureEvent,
    PictureIdentity as TestPictureIdentity, PictureState as TestPictureState, ProbeAction as TestProbeAction,
    TemporaryProbeFailure as TestTemporaryProbeFailure, retry_backoff_interval,
    start_bytes_job as test_start_bytes_job, transition as test_transition,
};
use self::worker::{EncodeJob, ProbeJob, WorkerJob, WorkerQueue, WorkerResult, WorkerShared};
use crate::conversation_assets::ConversationAssetRoots;
use crate::panel::conversation::RepaintHook;

/// Maximum queued jobs on the home picture worker before refusing with `Busy`.
const MAX_PICTURE_WORKER_QUEUE: usize = 64;

/// Maximum queued outbound picture chunks buffered per subscriber before refusing new requests.
const MAX_OUTBOUND_CHUNKS_PER_SUBSCRIBER: usize = 32;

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
///
/// All per-picture dimension probe state lives in one single map (`probe_cache`).
#[derive(Default)]
pub(crate) struct ConversationPictureService {
    worker: Option<(Arc<WorkerShared>, Receiver<WorkerResult>)>,
    in_flight: HashMap<(u64, u64), ActivePictureJob>,
    in_flight_per_sub: HashMap<u64, usize>,
    byte_windows: HashMap<u64, ByteRateWindow>,
    outbound_chunks: VecDeque<ConversationPictureChunk>,
    outbound_per_sub: HashMap<u64, usize>,
    probe_cache: ProbeCache,
    identity_stat_checks: u64,
    #[cfg(test)]
    probe_submissions: u64,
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

    fn check_identity_stat(&mut self, identity: &PictureIdentity) -> IdentityStatResult {
        self.identity_stat_checks = self.identity_stat_checks.saturating_add(1);
        stat_identity_on_disk(identity)
    }

    fn check_identity_matches_disk(&mut self, identity: &PictureIdentity) -> bool {
        self.identity_stat_checks = self.identity_stat_checks.saturating_add(1);
        identity_matches_disk(identity)
    }

    /// Synchronize the active `stream_epoch` for `panel_id`, cancelling in-flight bytes
    /// requests and advancing cached state tokens whenever the panel rotates to a new epoch.
    pub(crate) fn sync_panel_epoch(&mut self, panel_id: &str, stream_epoch: u64) {
        if self.probe_cache.set_panel_epoch(panel_id, stream_epoch) {
            self.cancel_panel_requests(panel_id);
        }
    }

    /// Return whether `(panel_id, asset)` needs a scheduled probe or deferred re-check
    /// on a publisher step tick.
    #[must_use]
    pub(crate) fn needs_scheduled_check(&self, panel_id: &str, asset: &AssetRef, roots_fp: u64) -> bool {
        match self.probe_cache.state(panel_id, asset) {
            PictureState::Absent { .. } | PictureState::TemporaryFailure { .. } => true,
            PictureState::Found {
                recheck_after,
                roots_fp: cached_fp,
                ..
            } => recheck_after.is_some() || cached_fp != roots_fp,
            PictureState::Probing {
                roots_fp: cached_fp, ..
            }
            | PictureState::PermanentFailure {
                identity: Some(_),
                roots_fp: cached_fp,
                ..
            } => cached_fp != roots_fp,
            PictureState::PermanentFailure { identity: None, .. } => false,
        }
    }

    /// Resolve how `(panel_id, asset)` maps into a published `[width, height]` stamp,
    /// refreshing LRU recency on a `Found` hit.
    #[must_use]
    pub(crate) fn stamp_resolution(&mut self, panel_id: &str, asset: &AssetRef) -> StampResolution {
        self.probe_cache.stamp_resolution(panel_id, asset)
    }

    /// Return cached original `[width, height]` if the entry is in [`PictureState::Found`],
    /// refreshing its LRU recency on hit.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn cached_dimensions(&mut self, panel_id: &str, asset: &AssetRef) -> Option<[u32; 2]> {
        self.probe_cache.cached_dimensions(panel_id, asset)
    }

    #[cfg(test)]
    pub(crate) fn with_probe_cache_limits(max_per_panel: usize, max_total: usize) -> Self {
        let mut svc = Self::default();
        svc.probe_cache = ProbeCache::with_limits(max_per_panel, max_total);
        svc
    }

    #[cfg(test)]
    pub(crate) const fn probe_submissions(&self) -> u64 {
        self.probe_submissions
    }

    #[cfg(test)]
    pub(crate) const fn identity_stat_checks(&self) -> u64 {
        self.identity_stat_checks
    }

    #[cfg(test)]
    pub(crate) fn cached_probe_outcome(&self, panel_id: &str, asset: &AssetRef) -> Option<ProbeOutcome> {
        self.probe_cache.outcome(panel_id, asset)
    }

    #[cfg(test)]
    pub(crate) fn cached_probe_state(&self, panel_id: &str, asset: &AssetRef) -> PictureState {
        self.probe_cache.state(panel_id, asset)
    }

    #[cfg(test)]
    pub(crate) fn panel_roots_fp_for_test(&self, panel_id: &str) -> Option<u64> {
        self.probe_cache.panel_roots_fp(panel_id)
    }

    #[cfg(test)]
    pub(crate) fn record_probe_outcome_for_test(
        &mut self,
        panel_id: &str,
        asset: AssetRef,
        outcome: ProbeOutcome,
        roots_fp: u64,
        now: Instant,
    ) {
        let epoch = self.probe_cache.panel_epoch(panel_id);
        let token = self.probe_cache.start_bytes_job(panel_id, &asset, roots_fp, epoch);
        let _ = self
            .probe_cache
            .apply((panel_id.to_owned(), asset), outcome.into_event(token, now));
    }

    #[cfg(test)]
    pub(crate) fn start_bytes_job_for_test(
        &self,
        panel_id: &str,
        asset: &AssetRef,
        roots_fp: u64,
        stream_epoch: u64,
    ) -> JobToken {
        self.probe_cache
            .start_bytes_job(panel_id, asset, roots_fp, stream_epoch)
    }

    #[cfg(test)]
    pub(crate) fn report_event_for_test(
        &mut self,
        panel_id: &str,
        asset: AssetRef,
        event: PictureEvent,
    ) -> (PictureState, self::state_machine::TransitionEffects) {
        self.probe_cache.apply((panel_id.to_owned(), asset), event)
    }

    #[cfg(test)]
    pub(crate) fn probe_cache_len(&self) -> usize {
        self.probe_cache.len()
    }

    #[cfg(test)]
    pub(crate) fn probe_cache_panel_len(&self, panel_id: &str) -> usize {
        self.probe_cache.panel_len(panel_id)
    }

    /// Synchronize all unique image `assets` from one worker document against the single
    /// probe state map, returning the target `[width, height]` to stamp for each asset.
    ///
    /// Runs on `horizon-sync-pub` (never the UI thread). Every transition flows through
    /// [`state_machine::transition`]. Under the stale-while-revalidating invariant, entries
    /// in pending or evicted states (`StampResolution::KeepPrevious`) carry forward their
    /// non-zero stamp from `prev_dims` (the previous published document of the same epoch)
    /// until positive knowledge replaces or clears it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync_document_embeds(
        &mut self,
        panel_id: &str,
        assets: &[AssetRef],
        roots: &ConversationAssetRoots,
        prev_dims: &HashMap<AssetRef, [u32; 2]>,
        wake: Option<&RepaintHook>,
        now: Instant,
        next_wake: &mut Option<Instant>,
    ) -> HashMap<AssetRef, [u32; 2]> {
        if assets.is_empty() {
            return HashMap::new();
        }
        let roots_fp = roots_fingerprint(roots);
        self.probe_cache.set_panel_roots_fp(panel_id, roots_fp);
        let total = assets.len();
        let recheck_budget = total.min(MAX_IDENTITY_RECHECKS_PER_DOCUMENT);
        let cursor_start = self
            .probe_cache
            .take_and_advance_recheck_cursor(panel_id, total, recheck_budget);
        let mut inline_reprobes_used = 0usize;
        let mut target_dims = HashMap::with_capacity(total);

        for (idx, asset) in assets.iter().enumerate() {
            let in_window = recheck_budget == total || ((idx + total - cursor_start) % total) < recheck_budget;
            self.drive_asset_for_document(
                panel_id,
                asset,
                roots,
                roots_fp,
                in_window,
                &mut inline_reprobes_used,
                wake,
                now,
                next_wake,
            );
            let dims = match self.probe_cache.state(panel_id, asset).stamp_resolution() {
                StampResolution::Dims(d) => d,
                StampResolution::Clear => [0, 0],
                StampResolution::KeepPrevious => prev_dims.get(asset).copied().unwrap_or([0, 0]),
            };
            target_dims.insert(asset.clone(), dims);
        }
        target_dims
    }

    #[allow(clippy::too_many_arguments)]
    fn drive_asset_for_document(
        &mut self,
        panel_id: &str,
        asset: &AssetRef,
        roots: &ConversationAssetRoots,
        roots_fp: u64,
        in_window: bool,
        inline_reprobes_used: &mut usize,
        wake: Option<&RepaintHook>,
        now: Instant,
        next_wake: &mut Option<Instant>,
    ) -> bool {
        let key = (panel_id.to_owned(), asset.clone());
        let event = self.classify_document_event(panel_id, asset, roots_fp, in_window, now);
        let (_, effects) = self.probe_cache.apply(key, event);
        let mut published = effects.publish_revision;
        match effects.action {
            ProbeAction::None => {}
            ProbeAction::ScheduleRetryAt(due) => {
                *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
            }
            ProbeAction::QueueProbe {
                token,
                previous_identity,
            } => {
                self.submit_async_probe(
                    panel_id,
                    asset,
                    roots,
                    token,
                    previous_identity,
                    wake.cloned(),
                    now,
                    next_wake,
                );
            }
            ProbeAction::ReprobeChanged { token } => {
                if self.reprobe_changed_entry(
                    panel_id,
                    asset,
                    roots,
                    token,
                    inline_reprobes_used,
                    wake.cloned(),
                    now,
                    next_wake,
                ) {
                    published = true;
                }
            }
        }
        published
    }

    fn stat_to_event(&mut self, identity: &PictureIdentity, roots_fp: u64, now: Instant) -> PictureEvent {
        match self.check_identity_stat(identity) {
            IdentityStatResult::Same => PictureEvent::IdentityRecheckSame { now },
            IdentityStatResult::Changed => PictureEvent::IdentityRecheckChanged {
                roots_fp,
                now,
                settled: true,
            },
            IdentityStatResult::Missing => PictureEvent::IdentityRecheckMissing { roots_fp, now },
        }
    }

    fn classify_document_event(
        &mut self,
        panel_id: &str,
        asset: &AssetRef,
        roots_fp: u64,
        in_window: bool,
        now: Instant,
    ) -> PictureEvent {
        let doc_event = |in_recheck_window| PictureEvent::DocumentContainsPicture {
            roots_fp,
            now,
            in_recheck_window,
        };
        match self.probe_cache.state(panel_id, asset) {
            PictureState::Found {
                identity,
                roots_fp: cached_fp,
                recheck_after,
                revalidating,
                ..
            } => {
                if cached_fp != roots_fp {
                    PictureEvent::RootsChange { roots_fp, now }
                } else if recheck_after.is_some() {
                    doc_event(in_window)
                } else if revalidating.is_some() {
                    if in_window {
                        match self.check_identity_stat(&identity) {
                            IdentityStatResult::Changed => PictureEvent::IdentityRecheckChanged {
                                roots_fp,
                                now,
                                settled: true,
                            },
                            IdentityStatResult::Missing => PictureEvent::IdentityRecheckMissing { roots_fp, now },
                            IdentityStatResult::Same => doc_event(false),
                        }
                    } else {
                        doc_event(false)
                    }
                } else if in_window {
                    self.stat_to_event(&identity, roots_fp, now)
                } else {
                    doc_event(false)
                }
            }
            PictureState::PermanentFailure {
                identity: Some(identity),
                roots_fp: cached_fp,
                ..
            } => {
                if cached_fp != roots_fp {
                    PictureEvent::RootsChange { roots_fp, now }
                } else if in_window {
                    self.stat_to_event(&identity, roots_fp, now)
                } else {
                    doc_event(false)
                }
            }
            PictureState::TemporaryFailure {
                identity: Some(identity),
                roots_fp: cached_fp,
                ..
            } if cached_fp == roots_fp && in_window => match self.check_identity_stat(&identity) {
                IdentityStatResult::Changed => PictureEvent::IdentityRecheckChanged {
                    roots_fp,
                    now,
                    settled: true,
                },
                IdentityStatResult::Missing => PictureEvent::IdentityRecheckMissing { roots_fp, now },
                IdentityStatResult::Same => doc_event(in_window),
            },
            PictureState::Probing {
                roots_fp: cached_fp, ..
            } if cached_fp != roots_fp => PictureEvent::RootsChange { roots_fp, now },
            PictureState::Absent { .. }
            | PictureState::Probing { .. }
            | PictureState::PermanentFailure { identity: None, .. }
            | PictureState::TemporaryFailure { .. } => doc_event(in_window),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn reprobe_changed_entry(
        &mut self,
        panel_id: &str,
        asset: &AssetRef,
        roots: &ConversationAssetRoots,
        token: JobToken,
        inline_reprobes_used: &mut usize,
        wake: Option<RepaintHook>,
        now: Instant,
        next_wake: &mut Option<Instant>,
    ) -> bool {
        let key = (panel_id.to_owned(), asset.clone());
        if *inline_reprobes_used < MAX_INLINE_REPROBES_PER_DOCUMENT {
            *inline_reprobes_used += 1;
            let outcome = probe_asset_dimensions(asset, roots, None);
            let (_, effects) = self.probe_cache.apply(key, outcome.into_event(token, now));
            if let ProbeAction::ScheduleRetryAt(due) = effects.action {
                *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
            }
            return effects.publish_revision;
        }
        let async_token = self.probe_cache.defer_reprobe_to_async(key, token);
        self.submit_async_probe(panel_id, asset, roots, async_token, None, wake, now, next_wake);
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn submit_async_probe(
        &mut self,
        panel_id: &str,
        asset: &AssetRef,
        roots: &ConversationAssetRoots,
        token: JobToken,
        previous_identity: Option<PictureIdentity>,
        wake: Option<RepaintHook>,
        now: Instant,
        next_wake: &mut Option<Instant>,
    ) {
        let shared = Arc::clone(self.ensure_worker());
        let mut q = shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if q.shutdown {
            self.probe_cache
                .defer_retry_without_clearing_stamp((panel_id.to_owned(), asset.clone()), now);
            return;
        }
        if q.jobs.len() >= MAX_PICTURE_WORKER_QUEUE {
            // Preserve any `Found` stamp via `recheck_after`; revert non-`Found` to `Absent`.
            let due = now + DIMENSION_PROBE_RETRY_BASE_INTERVAL;
            self.probe_cache
                .defer_retry_without_clearing_stamp((panel_id.to_owned(), asset.clone()), due);
            *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
            return;
        }
        shared.ensure_started(&mut q);
        if q.shutdown {
            self.probe_cache
                .defer_retry_without_clearing_stamp((panel_id.to_owned(), asset.clone()), now);
            return;
        }
        q.jobs.push_back(WorkerJob::Probe(ProbeJob {
            panel_id: panel_id.to_owned(),
            asset: asset.clone(),
            roots: roots.clone(),
            token,
            previous_identity,
            wake,
        }));
        #[cfg(test)]
        {
            self.probe_submissions = self.probe_submissions.saturating_add(1);
        }
        shared.changed.notify_one();
    }

    /// Drive a scheduled probe or deferred re-check for `(panel_id, asset)` at `now`,
    /// sharing `inline_reprobes_used` across all assets in one document step.
    ///
    /// Returns `(dims_changed, next_due)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ensure_dimension_probe(
        &mut self,
        panel_id: &str,
        asset: &AssetRef,
        roots: &ConversationAssetRoots,
        inline_reprobes_used: &mut usize,
        wake: Option<&RepaintHook>,
        now: Instant,
    ) -> (bool, Option<Instant>) {
        let roots_fp = roots_fingerprint(roots);
        self.probe_cache.set_panel_roots_fp(panel_id, roots_fp);
        let mut due = None;
        let changed = self.drive_asset_for_document(
            panel_id,
            asset,
            roots,
            roots_fp,
            false,
            inline_reprobes_used,
            wake,
            now,
            &mut due,
        );
        (changed, due)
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
        stream_epoch: u64,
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

        let roots_fp = roots_fingerprint(&roots);
        let token = self
            .probe_cache
            .start_bytes_job(&panel_id, &asset, roots_fp, stream_epoch);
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
                token,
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

    fn cancel_panel_requests(&mut self, panel_id: &str) {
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

    /// Cancel all in-flight picture requests and dimension probes for a closed panel.
    pub(crate) fn cancel_panel(&mut self, panel_id: &str) {
        self.cancel_panel_requests(panel_id);
        self.probe_cache.remove_panel(panel_id);
    }

    /// Poll completed worker jobs, returning `(ready_payloads, updated_panels)`.
    ///
    /// Both `WorkerResult::Probed` and `WorkerResult::Encoded` update the single probe state
    /// map so published document stamps and served picture bytes agree on the current file
    /// identity.
    pub(crate) fn poll(&mut self, now: Instant) -> (Vec<EnvelopePayload>, Vec<String>) {
        let mut updated_panels = Vec::new();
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
                    asset,
                    roots,
                    token,
                    result,
                } => {
                    let probe_updated = self.report_encode_event(&panel_id, &asset, &roots, token, &result, now);
                    if probe_updated && !updated_panels.contains(&panel_id) {
                        updated_panels.push(panel_id.clone());
                    }
                    let encoded_only = result.map(|(encoded, _)| encoded).map_err(|err| err.wire_outcome);
                    self.handle_encoded_result(node_id, panel_id, request_id, subscriber_id, encoded_only, now);
                }
                WorkerResult::Probed {
                    panel_id,
                    asset,
                    token,
                    outcome,
                } => {
                    // Caller-side disk stat optimization runs only when the token is still current
                    // so a late stale probe never evicts a newer Found state. The state machine
                    // token check in `transition()` remains the structural correctness guard.
                    if self.probe_cache.is_token_current(&panel_id, &asset, &token)
                        && let ProbeOutcome::Found { ref file_identity, .. } = outcome
                        && !self.check_identity_matches_disk(file_identity)
                    {
                        self.probe_cache
                            .defer_retry_without_clearing_stamp((panel_id.clone(), asset), now);
                        if !updated_panels.contains(&panel_id) {
                            updated_panels.push(panel_id);
                        }
                        continue;
                    }
                    let key = (panel_id.clone(), asset);
                    let (_, effects) = self.probe_cache.apply(key, outcome.into_event(token, now));
                    if !effects.stale && !updated_panels.contains(&panel_id) {
                        updated_panels.push(panel_id);
                    }
                }
            }
        }

        let mut payloads = Vec::with_capacity(self.outbound_chunks.len());
        while let Some(chunk) = self.outbound_chunks.pop_front() {
            self.dec_outbound(chunk.subscriber_id);
            payloads.push(EnvelopePayload::ConversationPictureChunk(chunk));
        }
        (payloads, updated_panels)
    }

    /// Report a bytes-server outcome as a token-guarded [`PictureEvent`] to the state machine.
    ///
    /// The bytes server never writes `Found` dimensions directly: if it observes a different
    /// identity, `transition()` emits `ReprobeChanged { token }` and this method runs an
    /// immediate header-only probe so the single writer (`ProbeResultOk`) updates dimensions
    /// ahead of the outbound picture chunks.
    fn report_encode_event(
        &mut self,
        panel_id: &str,
        asset: &AssetRef,
        roots: &ConversationAssetRoots,
        token: JobToken,
        result: &Result<(EncodedConversationPicture, PictureIdentity), EncodePictureError>,
        now: Instant,
    ) -> bool {
        let event = match result {
            Ok((encoded, file_identity)) => Some(PictureEvent::BytesRequestOk {
                token,
                dims: encoded.original_size,
                identity: file_identity.clone(),
                now,
            }),
            Err(err) => err.cause.clone().into_event(token, now),
        };
        let Some(event) = event else {
            return false;
        };
        let key = (panel_id.to_owned(), asset.clone());
        let (_, effects) = self.probe_cache.apply(key.clone(), event);
        if effects.stale {
            return false;
        }
        let mut updated = effects.publish_revision || !matches!(effects.action, ProbeAction::None);
        if let ProbeAction::ReprobeChanged { token: reprobe_token } = effects.action {
            let outcome = probe_asset_dimensions(asset, roots, None);
            let (_, probe_effects) = self.probe_cache.apply(key, outcome.into_event(reprobe_token, now));
            if !probe_effects.stale
                && (probe_effects.publish_revision || !matches!(probe_effects.action, ProbeAction::None))
            {
                updated = true;
            }
        }
        updated
    }

    fn handle_encoded_result(
        &mut self,
        node_id: String,
        panel_id: String,
        request_id: u64,
        subscriber_id: u64,
        result: Result<EncodedConversationPicture, ConversationPictureOutcome>,
        now: Instant,
    ) {
        let key = (subscriber_id, request_id);
        if self.in_flight.remove(&key).is_none() {
            // Cancelled while worker finished.
            return;
        }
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
                return;
            }
        };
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
            return;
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

    pub(crate) fn has_pending_work(&self) -> bool {
        !self.in_flight.is_empty() || !self.outbound_chunks.is_empty() || self.probe_cache.has_probing()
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
        self.probe_cache.clear();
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
            .submit_request(
                "n1".into(),
                "p1".into(),
                99,
                1,
                1,
                asset.clone(),
                roots.clone(),
                0,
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
            svc.submit_request("n1".into(), "p1".into(), 100, 1, 1, asset, roots, 0, None)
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

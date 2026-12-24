//! Bounded GPU texture cache and [`EmbedPainter`] implementation for conversation images.
//!
//! Coordinates off-UI-thread header probing and decoding via
//! [`horizon_core::conversation_assets::ConversationImageWorker`], enforces a
//! strict GPU texture byte budget without ever evicting a texture drawn in the
//! current or previous frame, scales visible targets down by a quantized common
//! factor to reach a fixed point when the visible set exceeds the budget, paces
//! GPU texture uploads to at most [`MAX_TEXTURE_UPLOADS_PER_FRAME`] per frame,
//! bounds decode requests per frame and per image per time window, and cancels
//! in-flight requests when a block leaves the viewport.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use egui::{ColorImage, Context, TextureOptions, Ui};
use horizon_conversation::{AssetRef, BlockId, Embed, EmbedKind};
#[cfg(test)]
use horizon_core::conversation_assets::ConversationImageWorker;
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ConversationImageClient, ImageLoadFailure, ImageLoadPhase, ImageWorkerOutcome,
    ImageWorkerPayload, ImageWorkerSubmitRefusal,
};
use horizon_core::picture::valid_picture_dims;

#[cfg(not(test))]
use super::embed::ImageEmbedPaintState;
use super::embed::{
    EmbedOpenPolicy, embed_inner_width, measure_image_embed_height, measure_unknown_embed_height,
    paint_image_embed_with_on_visible_and_policy, paint_unknown_embed_with_policy,
};
#[cfg(test)]
pub(crate) use super::embed::{
    ImageEmbedPaintState, MAX_EMBED_DISPLAY_TEXT_CHARS, PlaceholderVisual, embed_failure_label,
    loading_placeholder_caption, sanitize_embed_display_text,
};
mod entry;
mod guesses;
mod retry;
mod schedule;
mod standard_box;
pub mod thumbnails;

use self::entry::{EntryJobState, ImageEntry, UploadedTexture, classify_failure};
#[cfg(test)]
pub(crate) use self::entry::{
    GateRepaintPolicy, LOADING_MIN_VISIBLE_SECS, LOADING_SHOW_DELAY_SECS, LoadingGateOutput, LoadingGateStage,
    MotionMode, PictureDimensions, PictureVisual, PictureVisualState, PlaceholderLoadingGate, repaint_policy_for,
    visual_for,
};
#[cfg(test)]
pub(crate) use self::entry::{MAX_MISSING_REPROBES, MAX_SELF_SCHEDULED_TRANSIENT_RETRIES};

use super::image_budget::{MAX_IMAGE_TARGET_SIDE, MIN_IMAGE_TARGET_SIDE};
use super::style::ConversationMetrics;
use super::{ConversationAction, EmbedPainter};

/// Default GPU texture memory budget for conversation image embeds (64 MiB).
pub const DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES: usize = 64 * 1024 * 1024;

/// Maximum number of live uploaded GPU textures retained simultaneously.
pub const MAX_UPLOADED_TEXTURES: usize = 128;

/// Maximum number of decoded textures uploaded to the GPU in a single frame.
pub const MAX_TEXTURE_UPLOADS_PER_FRAME: usize = 2;

/// Maximum number of in-flight probe or decode requests submitted to the worker.
pub const MAX_IN_FLIGHT_DECODES: usize = 8;

/// Maximum number of cached image metadata/failure entries retained per panel.
pub const MAX_CACHED_IMAGE_ENTRIES: usize = 512;

/// Initial backoff before a visible missing image is re-probed on a later frame
/// when the document revision has not changed.
pub const MISSING_REPROBE_BASE_INTERVAL: Duration = Duration::from_secs(2);

/// Upper bound on exponential backoff for re-probing a visible missing image.
pub const MISSING_REPROBE_MAX_INTERVAL: Duration = Duration::from_secs(30);

/// Compute the bounded backoff interval before re-probing a missing image.
pub(super) fn missing_reprobe_interval(retry_count: u8) -> Duration {
    let shift = u32::from(retry_count.min(4));
    MISSING_REPROBE_BASE_INTERVAL
        .saturating_mul(1_u32 << shift)
        .min(MISSING_REPROBE_MAX_INTERVAL)
}

/// The time of the next retry after a failure at `now` with `retry_count` earlier retries.
pub(super) fn retry_time(now: Instant, retry_count: u8) -> Instant {
    now.checked_add(missing_reprobe_interval(retry_count)).unwrap_or(now)
}

/// Class of a backend refusal when [`ImageDecodeBackend::submit`] does not
/// start a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageSubmitRefusal {
    /// Class (a): a shared limit or queue is full now and will have room once
    /// an active request finishes, cancels, or drains. Not a failure; the card
    /// stays in its waiting visual with zero repaints until woken.
    CapacityFull,
    /// Class (b): final for this stream state (missing capability, stream not
    /// ready, stopped worker, or policy refusal). Transitions the card to
    /// `SubmitRefused` with its typed failure label.
    Final(ImageLoadFailure),
}

/// Pluggable off-UI-thread probe and decode backend used by [`ConversationImageCache`].
pub trait ImageDecodeBackend {
    /// Submit a header probe or decode job without blocking.
    ///
    /// # Errors
    ///
    /// Returns [`ImageSubmitRefusal::CapacityFull`] when a shared queue or
    /// device-wide in-flight limit is full, or [`ImageSubmitRefusal::Final`]
    /// when the request is refused for this stream state.
    fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, ImageSubmitRefusal>;

    /// Poll one completed outcome without blocking.
    fn try_recv(&self) -> Option<ImageWorkerOutcome>;

    /// Flush any newly set cancellation flags to the underlying transport or worker.
    fn flush_cancellations(&self) {}

    /// Maximum side length (in pixels) that this backend can deliver.
    fn max_deliverable_side(&self) -> u32 {
        MAX_IMAGE_TARGET_SIDE
    }

    /// Whether this backend can cheaply re-decode an uploaded texture at a smaller
    /// size without a network round-trip when the cache is within budget.
    fn supports_non_budget_shrink(&self) -> bool {
        true
    }
}

const fn map_worker_submit_refusal(refusal: ImageWorkerSubmitRefusal) -> ImageSubmitRefusal {
    match refusal {
        ImageWorkerSubmitRefusal::CapacityFull => ImageSubmitRefusal::CapacityFull,
        ImageWorkerSubmitRefusal::Stopped => ImageSubmitRefusal::Final(ImageLoadFailure::RequestRefused),
    }
}

#[cfg(test)]
impl ImageDecodeBackend for ConversationImageWorker {
    fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, ImageSubmitRefusal> {
        Self::try_submit(self, generation, asset, roots, phase).map_err(map_worker_submit_refusal)
    }

    fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        Self::try_recv(self)
    }
}

impl ImageDecodeBackend for ConversationImageClient {
    fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, ImageSubmitRefusal> {
        Self::try_submit(self, generation, asset, roots, phase).map_err(map_worker_submit_refusal)
    }

    fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        Self::try_recv(self)
    }
}

/// Cumulative counters and live budget telemetry for [`ConversationImageCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageCacheStats {
    pub header_probes: u64,
    pub decode_requests: u64,
    pub decodes_completed: u64,
    pub uploads: u64,
    pub evictions: u64,
    pub cancellations: u64,
    pub repaint_requests: u64,
    pub texture_bytes_used: usize,
}

#[derive(Clone, Copy, Debug)]
struct VisibleRequest {
    hint_size: Option<[u32; 2]>,
    drawn_physical_max_side: u32,
    painted_on_screen: bool,
    /// Whether a part of the inline row (body, caption or border) is on the screen.
    row_visible: bool,
}

/// Stateful, budget-bounded image embed painter for one conversation panel.
pub struct ConversationImageCache {
    roots: ConversationAssetRoots,
    backend: Box<dyn ImageDecodeBackend + Send>,
    clock: Box<dyn Fn() -> Instant + Send>,
    frame_ctx: Option<Context>,
    frame_time_secs: f64,
    reduced_motion: bool,
    entries: HashMap<AssetRef, ImageEntry>,
    visible_this_frame: HashMap<AssetRef, VisibleRequest>,
    visible_order: Vec<AssetRef>,
    visible_prev_frame: HashSet<AssetRef>,
    budget_bytes: usize,
    max_uploaded_textures: usize,
    max_uploads_per_frame: usize,
    max_entries: usize,
    max_texture_side: u32,
    texture_bytes_used: usize,
    uploaded_texture_count: usize,
    uploads_this_frame: usize,
    decode_requests_this_frame: usize,
    frame_counter: u64,
    doc_revision: u64,
    generation: u64,
    open_policy: EmbedOpenPolicy,
    stats: ImageCacheStats,
}

impl ConversationImageCache {
    /// Create a cache backed by a per-panel [`ConversationImageClient`] of the
    /// shared application [`horizon_core::conversation_assets::ConversationImageWorker`],
    /// using [`DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES`], [`MAX_UPLOADED_TEXTURES`],
    /// [`MAX_TEXTURE_UPLOADS_PER_FRAME`], and [`MAX_CACHED_IMAGE_ENTRIES`].
    #[must_use]
    pub fn with_shared_worker(roots: ConversationAssetRoots, client: ConversationImageClient) -> Self {
        Self::with_backend(roots, Box::new(client))
    }

    /// Create a cache backed by an arbitrary off-UI-thread [`ImageDecodeBackend`].
    #[must_use]
    pub fn with_backend(roots: ConversationAssetRoots, backend: Box<dyn ImageDecodeBackend + Send>) -> Self {
        Self::with_backend_and_clock(
            roots,
            backend,
            Box::new(Instant::now),
            DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES,
            MAX_UPLOADED_TEXTURES,
            MAX_TEXTURE_UPLOADS_PER_FRAME,
            MAX_CACHED_IMAGE_ENTRIES,
        )
    }

    /// Create a cache using [`DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES`],
    /// [`MAX_UPLOADED_TEXTURES`], [`MAX_TEXTURE_UPLOADS_PER_FRAME`], and
    /// [`MAX_CACHED_IMAGE_ENTRIES`].
    ///
    /// Pass `Some(ctx.clone())` so the worker thread wakes egui only when a probe
    /// or decode completes.
    #[cfg(test)]
    #[must_use]
    pub fn new(roots: ConversationAssetRoots, ctx: Option<Context>) -> Self {
        Self::with_limits(
            roots,
            ctx,
            DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES,
            MAX_UPLOADED_TEXTURES,
            MAX_TEXTURE_UPLOADS_PER_FRAME,
            MAX_CACHED_IMAGE_ENTRIES,
        )
    }

    /// Create a cache with an explicit GPU texture byte budget and per-frame upload cap.
    #[cfg(test)]
    #[must_use]
    pub fn with_budget(
        roots: ConversationAssetRoots,
        ctx: Option<Context>,
        budget_bytes: usize,
        max_uploads_per_frame: usize,
    ) -> Self {
        Self::with_limits(
            roots,
            ctx,
            budget_bytes,
            MAX_UPLOADED_TEXTURES,
            max_uploads_per_frame,
            MAX_CACHED_IMAGE_ENTRIES,
        )
    }

    /// Create a cache with explicit byte, texture-count, per-frame upload, and entry caps.
    #[cfg(test)]
    #[must_use]
    pub fn with_limits(
        roots: ConversationAssetRoots,
        ctx: Option<Context>,
        budget_bytes: usize,
        max_uploaded_textures: usize,
        max_uploads_per_frame: usize,
        max_entries: usize,
    ) -> Self {
        let wake: Option<Arc<dyn Fn() + Send + Sync>> = ctx.map(|c| {
            let f: Arc<dyn Fn() + Send + Sync> = Arc::new(move || c.request_repaint());
            f
        });
        Self::with_backend_and_clock(
            roots,
            Box::new(ConversationImageWorker::spawn(wake)),
            Box::new(Instant::now),
            budget_bytes,
            max_uploaded_textures,
            max_uploads_per_frame,
            max_entries,
        )
    }

    /// Hold the clock of the retry waits. A test that counts frames with a synthetic time must
    /// not meet the end of a real wait, for example the next probe of a missing picture.
    #[cfg(test)]
    pub(crate) fn hold_clock(&mut self) {
        let now = (self.clock)();
        self.clock = Box::new(move || now);
    }

    /// Create a cache with an injected decode backend and monotonic clock.
    #[must_use]
    pub fn with_backend_and_clock(
        roots: ConversationAssetRoots,
        backend: Box<dyn ImageDecodeBackend + Send>,
        clock: Box<dyn Fn() -> Instant + Send>,
        budget_bytes: usize,
        max_uploaded_textures: usize,
        max_uploads_per_frame: usize,
        max_entries: usize,
    ) -> Self {
        Self {
            roots,
            backend,
            clock,
            frame_ctx: None,
            frame_time_secs: 0.0,
            reduced_motion: false,
            entries: HashMap::new(),
            visible_this_frame: HashMap::new(),
            visible_order: Vec::new(),
            visible_prev_frame: HashSet::new(),
            budget_bytes: budget_bytes.max(1),
            max_uploaded_textures: max_uploaded_textures.max(1),
            max_uploads_per_frame: max_uploads_per_frame.max(1),
            max_entries: max_entries.max(1),
            max_texture_side: MAX_IMAGE_TARGET_SIDE,
            texture_bytes_used: 0,
            uploaded_texture_count: 0,
            uploads_this_frame: 0,
            decode_requests_this_frame: 0,
            frame_counter: 0,
            doc_revision: 0,
            generation: 1,
            open_policy: EmbedOpenPolicy::Local,
            stats: ImageCacheStats::default(),
        }
    }

    /// Set whether **Open** on embed cards opens locally or is disabled for a
    /// mirrored away panel.
    pub const fn set_open_policy(&mut self, open_policy: EmbedOpenPolicy) {
        self.open_policy = open_policy;
    }

    /// Update allowed roots (for example when panel CWD or attached files change).
    ///
    /// Bumps the request generation so stale worker results are ignored, cancels
    /// in-flight work, and clears cached entries if the roots changed.
    pub fn set_roots(&mut self, roots: ConversationAssetRoots) {
        if self.roots == roots {
            return;
        }
        self.cancel_all_in_flight();
        self.entries.clear();
        self.texture_bytes_used = 0;
        self.uploaded_texture_count = 0;
        self.stats.texture_bytes_used = 0;
        self.generation = self.generation.saturating_add(1);
        self.roots = roots;
    }

    /// Return the current allowed asset roots for this panel.
    #[must_use]
    pub const fn roots(&self) -> &ConversationAssetRoots {
        &self.roots
    }

    /// `Refetch`: the content of one picture changed (for example its remote dimension stamp).
    ///
    /// Cancels the request in flight, releases the uploaded GPU texture and sets the box size
    /// to `size`. The entry goes to `Idle`, so the picture is requested again when it is visible.
    pub fn refetch_asset(&mut self, asset: &AssetRef, size: [u32; 2]) {
        let Some(entry) = self.entries.get_mut(asset) else {
            return;
        };
        let cancelled = entry.in_flight_cancel().is_some_and(|cancel| {
            cancel.store(true, Ordering::Release);
            true
        });
        let freed = entry.uploaded.take();
        entry.learn_size(size, (self.clock)());
        entry.byte_len = None;
        entry.job = EntryJobState::Idle;
        entry.loading_gate.reset();
        entry.reset_request_rate();
        if cancelled {
            self.stats.cancellations = self.stats.cancellations.saturating_add(1);
            self.backend.flush_cancellations();
        }
        if let Some(old) = freed {
            self.release_texture_accounting(&old);
            self.stats.evictions = self.stats.evictions.saturating_add(1);
            self.wake_waiting_for_budget();
        }
    }

    /// Remove one asset that left the document: cancel its request in flight and release its
    /// uploaded GPU texture.
    pub fn forget_asset(&mut self, asset: &AssetRef) {
        let Some(entry) = self.entries.remove(asset) else {
            return;
        };
        if let Some(cancel) = entry.in_flight_cancel() {
            cancel.store(true, Ordering::Release);
            self.stats.cancellations = self.stats.cancellations.saturating_add(1);
            self.backend.flush_cancellations();
        }
        if let Some(old) = entry.uploaded {
            self.release_texture_accounting(&old);
            self.stats.evictions = self.stats.evictions.saturating_add(1);
            self.wake_waiting_for_budget();
        }
    }

    /// Set the box size of one entry. The phase, the request in flight and the texture stay.
    pub fn set_box_size(&mut self, asset: &AssetRef, size: [u32; 2]) {
        let now = (self.clock)();
        if let Some(entry) = self.entries.get_mut(asset) {
            entry.learn_size(size, now);
        }
    }

    /// `Wake` (for example after a sync reconnect): a transient failure goes to `Idle` and a
    /// missing picture becomes due for its re-probe immediately, without the wait.
    pub fn wake_transient_retries(&mut self) {
        let now = (self.clock)();
        for entry in self.entries.values_mut() {
            match entry.job {
                EntryJobState::RetryWait { .. }
                | EntryJobState::SubmitRefused { .. }
                | EntryJobState::WaitingForCapacity => {
                    entry.job = EntryJobState::Idle;
                    entry.reset_request_rate();
                }
                EntryJobState::Missing { failed_at_revision, .. } => {
                    entry.job = EntryJobState::Missing {
                        retry_at: now,
                        failed_at_revision,
                        missing_retries: 0,
                    };
                    entry.reset_request_rate();
                }
                EntryJobState::Idle
                | EntryJobState::Probing { .. }
                | EntryJobState::ReprobingMissing { .. }
                | EntryJobState::RetryingDecode { .. }
                | EntryJobState::Decoding { .. }
                | EntryJobState::ReadyToUpload { .. }
                | EntryJobState::WaitingForBudget
                | EntryJobState::DecodeFailed { .. }
                | EntryJobState::Failed(_) => {}
            }
        }
    }

    fn release_texture_accounting(&mut self, old: &UploadedTexture) {
        self.texture_bytes_used = self.texture_bytes_used.saturating_sub(old.texture_bytes);
        self.uploaded_texture_count = self.uploaded_texture_count.saturating_sub(1);
        self.stats.texture_bytes_used = self.texture_bytes_used;
    }

    /// Release uploaded GPU textures and cancel all in-flight jobs when the
    /// panel is off-screen (empty visible set), while keeping probed dimensions
    /// so layout does not jump when the panel returns to view.
    pub fn mark_offscreen(&mut self) {
        let has_active_work = self.texture_bytes_used > 0
            || !self.visible_this_frame.is_empty()
            || !self.visible_prev_frame.is_empty()
            || self
                .entries
                .values()
                .any(|e| e.is_in_flight() || matches!(e.job, EntryJobState::ReadyToUpload { .. }));
        if !has_active_work {
            return;
        }
        self.visible_this_frame.clear();
        self.visible_order.clear();
        self.visible_prev_frame.clear();
        self.cancel_all_in_flight();
        for entry in self.entries.values_mut() {
            if entry.uploaded.take().is_some() {
                self.stats.evictions = self.stats.evictions.saturating_add(1);
            }
            if !entry.is_failure_phase() || matches!(entry.job, EntryJobState::SubmitRefused { .. }) {
                entry.job = EntryJobState::Idle;
            }
            entry.loading_gate.reset();
        }
        self.texture_bytes_used = 0;
        self.uploaded_texture_count = 0;
        self.stats.texture_bytes_used = 0;
        let stats = self.stats();
        tracing::debug!(
            header_probes = stats.header_probes,
            decode_requests = stats.decode_requests,
            decodes_completed = stats.decodes_completed,
            uploads = stats.uploads,
            evictions = stats.evictions,
            cancellations = stats.cancellations,
            texture_bytes_used = stats.texture_bytes_used,
            "released offscreen conversation image cache"
        );
    }

    /// Return current statistics and texture memory usage.
    #[must_use]
    pub const fn stats(&self) -> ImageCacheStats {
        self.stats
    }

    /// Current GPU texture memory accounted by this cache, in bytes.
    #[cfg(test)]
    #[must_use]
    pub const fn texture_bytes_used(&self) -> usize {
        self.texture_bytes_used
    }

    /// Number of live uploaded GPU textures currently held by this cache.
    #[cfg(test)]
    #[must_use]
    pub const fn uploaded_texture_count(&self) -> usize {
        self.uploaded_texture_count
    }

    /// Number of tracked entries (uploaded, evicted, pending, and remembered failures).
    #[cfg(test)]
    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Configured GPU texture memory budget, in bytes.
    #[cfg(test)]
    #[must_use]
    pub const fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    /// Return the known intrinsic `[width, height]` of `asset`, if probed or decoded.
    #[cfg(test)]
    #[must_use]
    pub fn known_size(&self, asset: &AssetRef) -> Option<[u32; 2]> {
        self.entries.get(asset).and_then(|e| e.known_size)
    }

    /// Return `true` when `asset` currently has a live uploaded GPU texture.
    #[cfg(test)]
    #[must_use]
    pub fn has_uploaded_texture(&self, asset: &AssetRef) -> bool {
        self.entries.get(asset).is_some_and(|e| e.uploaded.is_some())
    }

    /// Return the decoded max side (pixels) of `asset`'s currently uploaded texture, if any.
    #[cfg(test)]
    #[must_use]
    pub fn uploaded_max_side(&self, asset: &AssetRef) -> Option<u32> {
        self.entries
            .get(asset)
            .and_then(|e| e.uploaded.as_ref().map(|u| u.decoded_max_side))
    }

    /// Return `true` when `asset` is waiting as a placeholder because the budget is full.
    #[cfg(test)]
    #[must_use]
    pub fn is_waiting_for_budget(&self, asset: &AssetRef) -> bool {
        self.entries
            .get(asset)
            .is_some_and(|e| matches!(e.job, EntryJobState::WaitingForBudget))
    }

    /// Return the recorded failure state for `asset`, if resolution or decoding failed.
    #[cfg(test)]
    #[must_use]
    pub fn failure(&self, asset: &AssetRef) -> Option<ImageLoadFailure> {
        self.entries.get(asset).and_then(|e| match e.job {
            EntryJobState::Failed(failure) => Some(failure.as_load_failure()),
            EntryJobState::Missing { .. } => Some(ImageLoadFailure::Missing),
            EntryJobState::DecodeFailed { .. } | EntryJobState::RetryingDecode { .. } => {
                Some(ImageLoadFailure::DecodeError)
            }
            EntryJobState::RetryWait { .. } => Some(ImageLoadFailure::Transient),
            EntryJobState::SubmitRefused { failure, .. } => Some(failure),
            EntryJobState::Idle
            | EntryJobState::Probing { .. }
            | EntryJobState::ReprobingMissing { .. }
            | EntryJobState::Decoding { .. }
            | EntryJobState::ReadyToUpload { .. }
            | EntryJobState::WaitingForBudget
            | EntryJobState::WaitingForCapacity => None,
        })
    }

    /// Number of currently in-flight probe/decode jobs tracked by this cache.
    #[must_use]
    pub fn in_flight_count(&self) -> usize {
        self.entries.values().filter(|e| e.is_in_flight()).count()
    }

    /// Drain completed worker outcomes without blocking.
    pub fn poll_worker(&mut self) {
        while let Some(outcome) = self.backend.try_recv() {
            self.apply_outcome(outcome);
        }
    }

    fn is_protected_visible(&self, asset: &AssetRef) -> bool {
        self.visible_this_frame.contains_key(asset) || self.visible_prev_frame.contains(asset)
    }

    fn has_visible_shrink_pending(&self) -> bool {
        self.visible_this_frame.keys().any(|asset| {
            self.entries.get(asset).is_some_and(|entry| {
                entry.is_shrinking()
                    || matches!(
                        (&entry.uploaded, &entry.job),
                        (Some(uploaded), EntryJobState::ReadyToUpload { preview, .. })
                            if preview.rgba.len() < uploaded.texture_bytes
                    )
            })
        })
    }

    fn wake_waiting_for_budget(&mut self) {
        for entry in self.entries.values_mut() {
            if matches!(entry.job, EntryJobState::WaitingForBudget) {
                entry.job = EntryJobState::Idle;
            }
        }
    }

    fn apply_outcome(&mut self, outcome: ImageWorkerOutcome) {
        if outcome.generation != self.generation {
            return;
        }
        let now = (self.clock)();
        let doc_revision = self.doc_revision;
        let Some(entry) = self.entries.get_mut(&outcome.asset) else {
            return;
        };
        let freed = match outcome.result {
            Ok(ImageWorkerPayload::Header { file_size, byte_len }) => {
                entry.learn_size(file_size, now);
                entry.byte_len = Some(byte_len);
                if matches!(
                    entry.job,
                    EntryJobState::Probing { .. }
                        | EntryJobState::ReprobingMissing { .. }
                        | EntryJobState::RetryingDecode { .. }
                ) {
                    entry.job = EntryJobState::Idle;
                }
                None
            }
            Ok(ImageWorkerPayload::Decoded { preview, byte_len }) => {
                entry.learn_size(preview.file_size, now);
                entry.byte_len = Some(byte_len);
                self.stats.decodes_completed = self.stats.decodes_completed.saturating_add(1);
                // A backend without a cheap header probe answers a probe with the decoded
                // picture, so one request gives both the size and the texture.
                if let EntryJobState::Decoding { requested_max_side, .. }
                | EntryJobState::Probing { requested_max_side, .. }
                | EntryJobState::ReprobingMissing { requested_max_side, .. }
                | EntryJobState::RetryingDecode { requested_max_side, .. } = entry.job
                {
                    entry.transient_attempts = 0;
                    entry.job = EntryJobState::ReadyToUpload {
                        preview,
                        requested_max_side,
                    };
                }
                None
            }
            Err(failure) => entry.apply_failure(classify_failure(failure), now, doc_revision),
        };
        if let Some(old) = freed {
            self.release_texture_accounting(&old);
            self.wake_waiting_for_budget();
        }
    }

    fn cancel_all_in_flight(&mut self) {
        let mut any = false;
        for entry in self.entries.values() {
            if let Some(cancel) = entry.in_flight_cancel() {
                cancel.store(true, Ordering::Release);
                self.stats.cancellations = self.stats.cancellations.saturating_add(1);
                any = true;
            }
        }
        if any {
            self.backend.flush_cancellations();
        }
    }

    pub(super) fn maybe_upload_ready(&mut self, ctx: &Context, asset: &AssetRef) -> bool {
        let is_ready = self
            .entries
            .get(asset)
            .is_some_and(|e| matches!(e.job, EntryJobState::ReadyToUpload { .. }));
        if !is_ready {
            return false;
        }

        if self.uploads_this_frame >= self.max_uploads_per_frame {
            // Defer upload to the next frame so texture uploads never burst.
            self.stats.repaint_requests = self.stats.repaint_requests.saturating_add(1);
            ctx.request_repaint();
            return false;
        }

        let (preview, requested_max_side, old_bytes, has_old) = {
            let Some(entry) = self.entries.get_mut(asset) else {
                return false;
            };
            let (preview, requested_max_side) = match std::mem::replace(&mut entry.job, EntryJobState::Idle) {
                EntryJobState::ReadyToUpload {
                    preview,
                    requested_max_side,
                } => (preview, requested_max_side),
                other => {
                    entry.job = other;
                    return false;
                }
            };
            let old_bytes = entry.uploaded.as_ref().map_or(0, |u| u.texture_bytes);
            (preview, requested_max_side, old_bytes, entry.uploaded.is_some())
        };

        let w = preview.size[0] as usize;
        let h = preview.size[1] as usize;
        let texture_bytes = w.saturating_mul(h).saturating_mul(4);
        if w == 0 || h == 0 || preview.rgba.len() != texture_bytes {
            let failed_at_revision = self.doc_revision;
            if let Some(entry) = self.entries.get_mut(asset) {
                entry.job = EntryJobState::DecodeFailed { failed_at_revision };
            }
            return false;
        }
        if preview.size[0] > self.max_texture_side || preview.size[1] > self.max_texture_side {
            // Decoded texture exceeds the active GPU/egui texture side limit; drop and let
            // `end_frame` re-schedule at `<= self.max_texture_side` without panicking.
            return false;
        }

        let needed_bytes = texture_bytes.saturating_sub(old_bytes);
        let needed_slots = usize::from(!has_old);
        let fits = texture_bytes <= self.budget_bytes && self.try_evict_lru_for(needed_bytes, needed_slots, asset);
        if !fits {
            let keep_waiting_preview = self.has_visible_shrink_pending();
            if let Some(entry) = self.entries.get_mut(asset) {
                if keep_waiting_preview {
                    entry.job = EntryJobState::ReadyToUpload {
                        preview,
                        requested_max_side,
                    };
                } else if entry.uploaded.is_none() {
                    entry.job = EntryJobState::WaitingForBudget;
                } else {
                    entry.job = EntryJobState::Idle;
                }
            }
            return false;
        }

        let color_image = ColorImage::from_rgba_unmultiplied([w, h], &preview.rgba);
        let tex_name = format!("conv_embed_{}", asset.as_str());
        let texture = ctx.load_texture(tex_name, color_image, TextureOptions::LINEAR);
        let decoded_max_side = preview.size[0].max(preview.size[1]);

        if let Some(entry) = self.entries.get_mut(asset) {
            entry.learn_size(preview.file_size, (self.clock)());
            entry.uploaded = Some(UploadedTexture {
                texture,
                texture_bytes,
                decoded_max_side,
                requested_max_side,
            });
            entry.job = EntryJobState::Idle;
            entry.last_used_frame = self.frame_counter;
            self.texture_bytes_used = self
                .texture_bytes_used
                .saturating_sub(old_bytes)
                .saturating_add(texture_bytes);
            if !has_old {
                self.uploaded_texture_count = self.uploaded_texture_count.saturating_add(1);
            }
            self.uploads_this_frame = self.uploads_this_frame.saturating_add(1);
            self.stats.uploads = self.stats.uploads.saturating_add(1);
            self.stats.texture_bytes_used = self.texture_bytes_used;
        }
        if texture_bytes < old_bytes {
            self.wake_waiting_for_budget();
        }
        // Request one repaint so the newly uploaded texture paints on the next
        // frame, unless the loading placeholder is still finishing its 250 ms
        // minimum dwell (in which case `sync_visible_loading_gates` schedules
        // the exact dwell-end wake).
        let still_dwelling = self.entries.get(asset).is_some_and(|entry| {
            matches!(
                entry.paint_state(None, self.frame_time_secs, self.reduced_motion),
                ImageEmbedPaintState::Placeholder { .. }
            )
        });
        if !still_dwelling {
            self.stats.repaint_requests = self.stats.repaint_requests.saturating_add(1);
            ctx.request_repaint();
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn paint_state_for_embed(&self, embed: &Embed) -> ImageEmbedPaintState {
        self.paint_state_for(&embed.asset, embed)
    }

    pub(super) fn paint_state_for(&self, asset: &AssetRef, embed: &Embed) -> ImageEmbedPaintState {
        let hint_size = valid_picture_dims(embed.width, embed.height);
        let Some(entry) = self.entries.get(asset) else {
            return entry::missing_paint_state(hint_size, self.reduced_motion);
        };
        entry.paint_state(hint_size, self.frame_time_secs, self.reduced_motion)
    }
}

impl Drop for ConversationImageCache {
    fn drop(&mut self) {
        self.cancel_all_in_flight();
    }
}

impl EmbedPainter for ConversationImageCache {
    fn begin_frame(&mut self, ctx: &Context) {
        self.frame_counter = self.frame_counter.saturating_add(1);
        self.uploads_this_frame = 0;
        self.decode_requests_this_frame = 0;
        self.frame_time_secs = ctx.input(|i| i.time);
        self.reduced_motion = ctx.global_style().animation_time <= 0.0;
        self.frame_ctx = Some(ctx.clone());
        let ctx_max = u32::try_from(ctx.input(|i| i.max_texture_side)).unwrap_or(MAX_IMAGE_TARGET_SIDE);
        let backend_cap = self
            .backend
            .max_deliverable_side()
            .clamp(MIN_IMAGE_TARGET_SIDE, MAX_IMAGE_TARGET_SIDE);
        self.max_texture_side = ctx_max.clamp(MIN_IMAGE_TARGET_SIDE, backend_cap);
        self.visible_prev_frame.clear();
        self.visible_prev_frame.extend(self.visible_this_frame.keys().cloned());
        self.visible_this_frame.clear();
        self.visible_order.clear();
        self.poll_worker();
    }

    fn set_document_revision(&mut self, revision: u64) {
        self.doc_revision = revision;
    }

    fn known_image_size(&self, asset: &AssetRef) -> Option<[u32; 2]> {
        self.entries.get(asset).and_then(|e| e.box_size(None))
    }

    fn measure_embed_height(
        &self,
        ui: &mut Ui,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<f32> {
        let height = match &embed.kind {
            EmbedKind::Other(kind_name) => measure_unknown_embed_height(ui, embed, kind_name, max_width, metrics),
            EmbedKind::Image if self.is_unfound_guess(embed) => 0.0,
            EmbedKind::Image => {
                let paint_state = self.paint_state_for(&embed.asset, embed);
                measure_image_embed_height(ui, embed, max_width, metrics, paint_state)
            }
        };
        Some(height)
    }

    fn paint_embed(
        &mut self,
        ui: &mut Ui,
        block_id: BlockId,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<ConversationAction> {
        match &embed.kind {
            EmbedKind::Other(kind_name) => {
                paint_unknown_embed_with_policy(ui, block_id, embed, kind_name, max_width, metrics, self.open_policy)
            }
            EmbedKind::Image if self.is_unfound_guess(embed) => {
                self.request_unfound_guess(embed);
                None
            }
            EmbedKind::Image => {
                let inner_width = embed_inner_width(max_width);
                let ppp = ui.ctx().pixels_per_point().clamp(1.0, 4.0);
                let hint_size = valid_picture_dims(embed.width, embed.height);
                let dims = self.entries.get(&embed.asset).and_then(|e| e.known_size).or(hint_size);
                let drawn_physical_max_side = if let Some([w, h]) = dims {
                    let (_, fitted) = metrics.embed_image_box_size(w, h, inner_width);
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let phys = (fitted.x.max(fitted.y) * ppp).ceil().clamp(1.0, f32::from(u16::MAX)) as u32;
                    phys.min(w.max(h))
                } else {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    {
                        (inner_width * ppp).ceil().clamp(1.0, f32::from(u16::MAX)) as u32
                    }
                };

                if let Some(entry) = self.entries.get_mut(&embed.asset) {
                    entry.last_used_frame = self.frame_counter;
                }

                let paint_state = self.paint_state_for(&embed.asset, embed);
                let out = paint_image_embed_with_on_visible_and_policy(
                    ui,
                    block_id,
                    embed,
                    max_width,
                    metrics,
                    paint_state,
                    self.open_policy,
                    || self.prepare_visible_placeholder_visual(&embed.asset, embed),
                );

                self.visible_this_frame
                    .entry(embed.asset.clone())
                    .and_modify(|existing| {
                        existing.drawn_physical_max_side =
                            existing.drawn_physical_max_side.max(drawn_physical_max_side);
                        if existing.hint_size.is_none() {
                            existing.hint_size = hint_size;
                        }
                        existing.painted_on_screen |= out.body_visible;
                        existing.row_visible |= out.row_visible;
                    })
                    .or_insert_with(|| {
                        self.visible_order.push(embed.asset.clone());
                        VisibleRequest {
                            hint_size,
                            drawn_physical_max_side,
                            painted_on_screen: out.body_visible,
                            row_visible: out.row_visible,
                        }
                    });

                out.action
            }
        }
    }

    fn end_frame(&mut self) {
        self.cancel_offscreen_jobs();
        self.upload_ready_visible();
        let mut in_flight = self.in_flight_count();
        self.ensure_visible_entries_and_probes(&mut in_flight);
        self.schedule_visible_decodes(&mut in_flight);
        self.sync_visible_loading_gates();
        self.sync_standard_boxes();
    }
}

#[cfg(test)]
mod phase_tests;

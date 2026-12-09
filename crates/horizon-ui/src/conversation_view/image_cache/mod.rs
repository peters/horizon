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

use egui::{ColorImage, Context, TextureHandle, TextureOptions, Ui};
use horizon_conversation::{AssetRef, BlockId, Embed, EmbedKind};
#[cfg(test)]
use horizon_core::conversation_assets::ConversationImageWorker;
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ConversationImageClient, ImageLoadFailure, ImageLoadPhase, ImageWorkerOutcome,
    ImageWorkerPayload,
};
use horizon_core::picture::{PreviewPicture, valid_picture_dims};

use super::embed::{ImageEmbedPaintState, paint_image_embed, paint_unknown_embed};
mod schedule;

use super::image_budget::{
    MAX_IMAGE_TARGET_SIDE, MAX_REDECODES_PER_IMAGE_PER_WINDOW, MIN_IMAGE_TARGET_SIDE, REDECODE_WINDOW,
};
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

/// Pluggable off-UI-thread probe and decode backend used by [`ConversationImageCache`].
pub trait ImageDecodeBackend {
    /// Submit a header probe or decode job without blocking.
    fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Option<Arc<AtomicBool>>;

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

#[cfg(test)]
impl ImageDecodeBackend for ConversationImageWorker {
    fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Option<Arc<AtomicBool>> {
        Self::submit(self, generation, asset, roots, phase)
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
    ) -> Option<Arc<AtomicBool>> {
        Self::submit(self, generation, asset, roots, phase)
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

struct UploadedTexture {
    texture: TextureHandle,
    texture_bytes: usize,
    decoded_max_side: u32,
    requested_max_side: u32,
}

enum EntryJobState {
    Idle,
    PendingHeader {
        cancel: Arc<AtomicBool>,
        missing_retries: u8,
        requested_max_side: u32,
    },
    Decoding {
        cancel: Arc<AtomicBool>,
        is_shrink: bool,
        requested_max_side: u32,
    },
    ReadyToUpload {
        preview: PreviewPicture,
        requested_max_side: u32,
    },
    WaitingForBudget,
    Failed {
        failure: ImageLoadFailure,
        failed_at: Instant,
        failed_at_revision: u64,
        missing_retries: u8,
    },
}

struct ImageEntry {
    known_size: Option<[u32; 2]>,
    byte_len: Option<u64>,
    uploaded: Option<UploadedTexture>,
    job: EntryJobState,
    last_used_frame: u64,
    transient_retries: u8,
    recent_decodes: [Option<Instant>; MAX_REDECODES_PER_IMAGE_PER_WINDOW as usize],
}

impl ImageEntry {
    const fn is_in_flight(&self) -> bool {
        matches!(
            self.job,
            EntryJobState::PendingHeader { .. } | EntryJobState::Decoding { .. }
        )
    }

    const fn is_shrinking(&self) -> bool {
        matches!(self.job, EntryJobState::Decoding { is_shrink: true, .. })
    }

    fn prune_expired_decodes(&mut self, now: Instant) {
        for slot in &mut self.recent_decodes {
            if let Some(t) = *slot
                && now.saturating_duration_since(t) >= REDECODE_WINDOW
            {
                *slot = None;
            }
        }
    }

    fn can_start_decode(&mut self, now: Instant) -> bool {
        self.prune_expired_decodes(now);
        self.recent_decodes.iter().any(Option::is_none)
    }

    fn record_decode_started(&mut self, now: Instant) {
        self.prune_expired_decodes(now);
        if let Some(slot) = self.recent_decodes.iter_mut().find(|s| s.is_none()) {
            *slot = Some(now);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct VisibleRequest {
    hint_size: Option<[u32; 2]>,
    drawn_physical_max_side: u32,
}

/// Stateful, budget-bounded image embed painter for one conversation panel.
pub struct ConversationImageCache {
    roots: ConversationAssetRoots,
    backend: Box<dyn ImageDecodeBackend + Send>,
    clock: Box<dyn Fn() -> Instant + Send>,
    frame_ctx: Option<Context>,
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
            stats: ImageCacheStats::default(),
        }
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

    /// Invalidate one cached asset (for example when its remote dimension stamp changes),
    /// cancelling any in-flight job, releasing its uploaded GPU texture, and updating
    /// `known_size` to `new_known_size`.
    pub fn invalidate_asset(&mut self, asset: &AssetRef, new_known_size: Option<[u32; 2]>) {
        let mut cancelled = false;
        let mut freed_budget = false;
        if let Some(entry) = self.entries.get_mut(asset) {
            match &entry.job {
                EntryJobState::PendingHeader { cancel, .. } | EntryJobState::Decoding { cancel, .. } => {
                    cancel.store(true, Ordering::Release);
                    self.stats.cancellations = self.stats.cancellations.saturating_add(1);
                    cancelled = true;
                }
                _ => {}
            }
            if let Some(old) = entry.uploaded.take() {
                self.texture_bytes_used = self.texture_bytes_used.saturating_sub(old.texture_bytes);
                self.uploaded_texture_count = self.uploaded_texture_count.saturating_sub(1);
                self.stats.evictions = self.stats.evictions.saturating_add(1);
                self.stats.texture_bytes_used = self.texture_bytes_used;
                freed_budget = true;
            }
            entry.known_size = new_known_size;
            entry.byte_len = None;
            entry.job = EntryJobState::Idle;
            entry.transient_retries = 0;
            entry.recent_decodes = [None; MAX_REDECODES_PER_IMAGE_PER_WINDOW as usize];
        }
        if new_known_size.is_none() {
            self.entries.remove(asset);
        }
        if cancelled {
            self.backend.flush_cancellations();
        }
        if freed_budget {
            self.wake_waiting_for_budget();
        }
    }

    /// Wake transient and missing failure entries (for example after a sync reconnect) so
    /// visible pictures retry immediately without waiting for exponential backoff.
    pub fn wake_transient_retries(&mut self) {
        for entry in self.entries.values_mut() {
            if matches!(
                entry.job,
                EntryJobState::Failed {
                    failure: ImageLoadFailure::Transient | ImageLoadFailure::Missing,
                    ..
                }
            ) {
                entry.job = EntryJobState::Idle;
                entry.transient_retries = 0;
                entry.recent_decodes = [None; MAX_REDECODES_PER_IMAGE_PER_WINDOW as usize];
            }
        }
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
            if !matches!(entry.job, EntryJobState::Failed { .. }) {
                entry.job = EntryJobState::Idle;
            }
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
            EntryJobState::Failed { failure, .. } => Some(failure),
            _ => None,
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
        let mut freed_budget = false;
        {
            let Some(entry) = self.entries.get_mut(&outcome.asset) else {
                return;
            };
            match outcome.result {
                Ok(ImageWorkerPayload::Header { file_size, byte_len }) => {
                    if matches!(entry.job, EntryJobState::PendingHeader { .. }) {
                        entry.known_size = Some(file_size);
                        entry.byte_len = Some(byte_len);
                        entry.job = EntryJobState::Idle;
                    }
                }
                Ok(ImageWorkerPayload::Decoded { preview, byte_len }) => {
                    let requested_max_side = match entry.job {
                        EntryJobState::Decoding { requested_max_side, .. }
                        | EntryJobState::PendingHeader { requested_max_side, .. } => Some(requested_max_side),
                        _ => None,
                    };
                    if let Some(requested_max_side) = requested_max_side {
                        entry.known_size = Some(preview.file_size);
                        entry.byte_len = Some(byte_len);
                        entry.transient_retries = 0;
                        self.stats.decodes_completed = self.stats.decodes_completed.saturating_add(1);
                        entry.job = EntryJobState::ReadyToUpload {
                            preview,
                            requested_max_side,
                        };
                    }
                }
                Err(failure) => {
                    if !entry.is_in_flight() {
                        return;
                    }
                    let missing_retries = if failure == ImageLoadFailure::Transient {
                        entry.transient_retries = entry.transient_retries.saturating_add(1);
                        entry.transient_retries
                    } else {
                        match entry.job {
                            EntryJobState::PendingHeader { missing_retries, .. }
                            | EntryJobState::Failed { missing_retries, .. } => missing_retries,
                            _ => 0,
                        }
                    };
                    if failure != ImageLoadFailure::Transient
                        && let Some(old) = entry.uploaded.take()
                    {
                        self.texture_bytes_used = self.texture_bytes_used.saturating_sub(old.texture_bytes);
                        self.uploaded_texture_count = self.uploaded_texture_count.saturating_sub(1);
                        self.stats.texture_bytes_used = self.texture_bytes_used;
                        freed_budget = true;
                    }
                    entry.job = EntryJobState::Failed {
                        failure,
                        failed_at: (self.clock)(),
                        failed_at_revision: self.doc_revision,
                        missing_retries,
                    };
                }
            }
        }
        if freed_budget {
            self.wake_waiting_for_budget();
        }
    }

    fn cancel_all_in_flight(&mut self) {
        let mut any = false;
        for entry in self.entries.values() {
            match &entry.job {
                EntryJobState::PendingHeader { cancel, .. } | EntryJobState::Decoding { cancel, .. } => {
                    cancel.store(true, Ordering::Release);
                    self.stats.cancellations = self.stats.cancellations.saturating_add(1);
                    any = true;
                }
                _ => {}
            }
        }
        if any {
            self.backend.flush_cancellations();
        }
    }

    /// Evict only non-visible LRU textures until `needed_bytes` and `needed_slots` fit.
    ///
    /// Never evicts a texture drawn in the current or previous frame.
    fn try_evict_lru_for(&mut self, needed_bytes: usize, needed_slots: usize, protect: &AssetRef) -> bool {
        while self.texture_bytes_used.saturating_add(needed_bytes) > self.budget_bytes
            || self.uploaded_texture_count.saturating_add(needed_slots) > self.max_uploaded_textures
        {
            let candidate = self
                .entries
                .iter()
                .filter(|(k, e)| *k != protect && e.uploaded.is_some() && !self.is_protected_visible(k))
                .min_by_key(|(_, e)| e.last_used_frame)
                .map(|(k, _)| k.clone());

            let Some(evict_key) = candidate else {
                return false;
            };
            if let Some(entry) = self.entries.get_mut(&evict_key)
                && let Some(old) = entry.uploaded.take()
            {
                self.texture_bytes_used = self.texture_bytes_used.saturating_sub(old.texture_bytes);
                self.uploaded_texture_count = self.uploaded_texture_count.saturating_sub(1);
                self.stats.evictions = self.stats.evictions.saturating_add(1);
                self.stats.texture_bytes_used = self.texture_bytes_used;
            }
        }
        true
    }

    fn evict_entry_if_full(&mut self) {
        while self.entries.len() >= self.max_entries {
            let candidate = self
                .entries
                .iter()
                .filter(|(k, e)| !self.is_protected_visible(k) && !e.is_in_flight())
                .min_by_key(|(_, e)| (e.uploaded.is_some(), e.last_used_frame))
                .map(|(k, _)| k.clone());

            let Some(evict_key) = candidate else {
                break;
            };
            if let Some(removed) = self.entries.remove(&evict_key)
                && let Some(old) = removed.uploaded
            {
                self.texture_bytes_used = self.texture_bytes_used.saturating_sub(old.texture_bytes);
                self.uploaded_texture_count = self.uploaded_texture_count.saturating_sub(1);
                self.stats.evictions = self.stats.evictions.saturating_add(1);
                self.stats.texture_bytes_used = self.texture_bytes_used;
            }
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
            if let Some(entry) = self.entries.get_mut(asset) {
                entry.job = EntryJobState::Failed {
                    failure: ImageLoadFailure::DecodeError,
                    failed_at: (self.clock)(),
                    failed_at_revision: self.doc_revision,
                    missing_retries: 0,
                };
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
            entry.known_size = Some(preview.file_size);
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
        // Request one repaint so the newly uploaded texture paints on the next frame.
        self.stats.repaint_requests = self.stats.repaint_requests.saturating_add(1);
        ctx.request_repaint();
        true
    }

    fn paint_state_for(&self, asset: &AssetRef, embed: &Embed) -> ImageEmbedPaintState {
        let hint_size = valid_picture_dims(embed.width, embed.height);
        let Some(entry) = self.entries.get(asset) else {
            return ImageEmbedPaintState::Placeholder {
                known_size: hint_size,
                byte_len: None,
            };
        };
        match entry.job {
            EntryJobState::Failed {
                failure: ImageLoadFailure::Transient,
                ..
            } => {}
            EntryJobState::Failed { failure, .. } => return ImageEmbedPaintState::Failed(failure),
            EntryJobState::PendingHeader { missing_retries, .. } if missing_retries > 0 => {
                return ImageEmbedPaintState::Failed(ImageLoadFailure::Missing);
            }
            _ => {}
        }
        if let Some(uploaded) = &entry.uploaded {
            return ImageEmbedPaintState::Ready {
                texture_id: uploaded.texture.id(),
                file_size: entry.known_size.or(hint_size).unwrap_or([1, 1]),
                byte_len: entry.byte_len,
            };
        }
        ImageEmbedPaintState::Placeholder {
            known_size: entry.known_size.or(hint_size),
            byte_len: entry.byte_len,
        }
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

    fn paint_embed(
        &mut self,
        ui: &mut Ui,
        block_id: BlockId,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<ConversationAction> {
        match &embed.kind {
            EmbedKind::Other(kind_name) => paint_unknown_embed(ui, block_id, embed, kind_name, max_width, metrics),
            EmbedKind::Image => {
                let inner_width = (max_width - 2.0).max(40.0);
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

                self.visible_this_frame
                    .entry(embed.asset.clone())
                    .and_modify(|existing| {
                        existing.drawn_physical_max_side =
                            existing.drawn_physical_max_side.max(drawn_physical_max_side);
                        if existing.hint_size.is_none() {
                            existing.hint_size = hint_size;
                        }
                    })
                    .or_insert_with(|| {
                        self.visible_order.push(embed.asset.clone());
                        VisibleRequest {
                            hint_size,
                            drawn_physical_max_side,
                        }
                    });

                if let Some(entry) = self.entries.get_mut(&embed.asset) {
                    entry.last_used_frame = self.frame_counter;
                }

                let paint_state = self.paint_state_for(&embed.asset, embed);
                paint_image_embed(ui, block_id, embed, max_width, metrics, paint_state)
            }
        }
    }

    fn end_frame(&mut self) {
        self.cancel_offscreen_jobs();
        self.upload_ready_visible();
        let mut in_flight = self.in_flight_count();
        self.ensure_visible_entries_and_probes(&mut in_flight);
        self.schedule_visible_decodes(&mut in_flight);
    }
}

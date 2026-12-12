//! End-of-frame cancellation, header probing, and three-tier fixed-point decode
//! scheduling for [`ConversationImageCache`].

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_conversation::{AssetRef, Embed};
use horizon_core::conversation_assets::{ImageLoadFailure, ImageLoadPhase};
use horizon_core::picture::valid_picture_dims;

use super::super::embed::{ImageEmbedPaintState, PlaceholderVisual};
use super::super::image_budget::{
    MAX_DECODE_REQUESTS_PER_FRAME, PlannedImageTarget, VisibleImageDemand, plan_visible_targets,
    should_redecode_for_target,
};
use super::entry::{MAX_SELF_SCHEDULED_TRANSIENT_RETRIES, MotionMode, PictureDimensions, repaint_policy_for};
use super::retry::{RetryCause, RetryDecision, retry_decision};
use super::{ConversationImageCache, EntryJobState, ImageEntry, ImageSubmitRefusal, MAX_IN_FLIGHT_DECODES};

/// Ask for one repaint at the time when the per-picture rate permits the next request.
fn repaint_at_request_slot(ctx: Option<&egui::Context>, entry: &ImageEntry, now: Instant) {
    if let Some(ctx) = ctx
        && let Some(slot_at) = entry.next_request_slot_at()
    {
        ctx.request_repaint_after(slot_at.saturating_duration_since(now));
    }
}

/// The request that a due retry sends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RetryRequest {
    /// The retry of a transient failure.
    Transient,
    /// A re-probe of a missing picture, with its position in the sequence.
    Missing(u8),
    /// The retry of a decode error.
    Decode,
}

impl ConversationImageCache {
    /// Upload ready decoded textures for visible assets after the full visible set
    /// for this frame is known, so eviction can never touch any texture visible in
    /// the current or previous frame. Shrinking replacements run before new uploads
    /// so freed budget is available immediately.
    pub(super) fn upload_ready_visible(&mut self) {
        let Some(ctx) = self.frame_ctx.clone() else {
            return;
        };
        let order = self.visible_order.clone();
        // Pass 1: upload shrinking replacements first to free GPU memory immediately.
        for asset in &order {
            let is_ready_shrink = self.entries.get(asset).is_some_and(|entry| {
                matches!(
                    (&entry.uploaded, &entry.job),
                    (Some(uploaded), EntryJobState::ReadyToUpload { preview, .. })
                        if preview.rgba.len() < uploaded.texture_bytes
                )
            });
            if is_ready_shrink {
                let _ = self.maybe_upload_ready(&ctx, asset);
            }
        }
        // Pass 2: upload remaining ready visible textures in paint order.
        for asset in &order {
            let _ = self.maybe_upload_ready(&ctx, asset);
        }
    }

    /// `ScrolledOut`: cancel the request of each entry that is not visible in this frame and
    /// drop its decoded preview.
    pub(super) fn cancel_offscreen_jobs(&mut self) {
        let mut to_remove = Vec::new();
        let mut cancelled = false;
        for (asset, entry) in &mut self.entries {
            if self.visible_this_frame.contains_key(asset) {
                continue;
            }
            entry.loading_gate.reset();
            match &entry.job {
                EntryJobState::Probing { cancel, .. }
                | EntryJobState::ReprobingMissing { cancel, .. }
                | EntryJobState::RetryingDecode { cancel, .. }
                | EntryJobState::Decoding { cancel, .. } => {
                    cancel.store(true, Ordering::Release);
                    self.stats.cancellations = self.stats.cancellations.saturating_add(1);
                    cancelled = true;
                    entry.job = EntryJobState::Idle;
                    if entry.uploaded.is_none() && entry.known_size.is_none() {
                        to_remove.push(asset.clone());
                    }
                }
                EntryJobState::ReadyToUpload { .. }
                | EntryJobState::WaitingForBudget
                | EntryJobState::WaitingForCapacity
                | EntryJobState::SubmitRefused { .. } => {
                    entry.job = EntryJobState::Idle;
                }
                EntryJobState::Idle => {
                    if entry.uploaded.is_none() && entry.known_size.is_none() {
                        to_remove.push(asset.clone());
                    }
                }
                EntryJobState::RetryWait { .. }
                | EntryJobState::Missing { .. }
                | EntryJobState::DecodeFailed { .. }
                | EntryJobState::Failed(_) => {}
            }
        }
        for key in to_remove {
            self.entries.remove(&key);
        }
        if cancelled {
            self.backend.flush_cancellations();
        }
    }

    fn ready_to_upload_usage(&self) -> (usize, usize) {
        let mut count = 0usize;
        let mut bytes = 0usize;
        for entry in self.entries.values() {
            if let EntryJobState::ReadyToUpload { preview, .. } = &entry.job {
                count = count.saturating_add(1);
                bytes = bytes.saturating_add(preview.rgba.len());
            }
        }
        (count, bytes)
    }

    fn probe_budget_allows(&self, in_flight: usize) -> bool {
        if in_flight >= MAX_IN_FLIGHT_DECODES || self.decode_requests_this_frame >= MAX_DECODE_REQUESTS_PER_FRAME {
            return false;
        }
        if self.backend.supports_non_budget_shrink() {
            return true;
        }
        let (ready_count, ready_bytes) = self.ready_to_upload_usage();
        in_flight.saturating_add(ready_count) < MAX_IN_FLIGHT_DECODES && ready_bytes < self.budget_bytes
    }

    pub(super) fn ensure_visible_entries_and_probes(&mut self, in_flight: &mut usize) {
        let frame = self.frame_counter;
        let now = (self.clock)();
        let doc_revision = self.doc_revision;
        let order = self.visible_order.clone();
        for asset in order {
            let Some(req) = self.visible_this_frame.get(&asset).copied() else {
                continue;
            };
            if let Some(entry) = self.entries.get_mut(&asset) {
                entry.last_used_frame = frame;
                if entry.known_size.is_none()
                    && let Some(hint) = req.hint_size
                {
                    entry.learn_size(hint, now);
                }
                let can_probe = self.probe_budget_allows(*in_flight);
                let entry_needs_probe = self.entries.get(&asset).is_some_and(|e| {
                    e.known_size.is_none() && matches!(e.job, EntryJobState::Idle | EntryJobState::WaitingForCapacity)
                });
                if entry_needs_probe && can_probe {
                    match self.backend.submit(
                        self.generation,
                        asset.clone(),
                        self.roots.clone(),
                        ImageLoadPhase::ProbeHeader,
                    ) {
                        Ok(cancel) => {
                            if let Some(entry) = self.entries.get_mut(&asset) {
                                entry.job = EntryJobState::Probing {
                                    cancel,
                                    requested_max_side: self.backend.max_deliverable_side(),
                                };
                            }
                            self.stats.header_probes = self.stats.header_probes.saturating_add(1);
                            self.decode_requests_this_frame = self.decode_requests_this_frame.saturating_add(1);
                            *in_flight = in_flight.saturating_add(1);
                        }
                        Err(ImageSubmitRefusal::CapacityFull) => {
                            if let Some(entry) = self.entries.get_mut(&asset) {
                                entry.job = EntryJobState::WaitingForCapacity;
                            }
                        }
                        Err(ImageSubmitRefusal::Final(failure)) => {
                            self.mark_submit_refused(&asset, failure, doc_revision, req.painted_on_screen);
                        }
                    }
                } else {
                    self.retry_failed_entry_if_due(&asset, now, doc_revision, in_flight);
                }
                continue;
            }

            if req.hint_size.is_some() {
                self.evict_entry_if_full();
                if self.entries.len() < self.max_entries {
                    self.entries
                        .insert(asset, ImageEntry::new(req.hint_size, EntryJobState::Idle, frame));
                }
            } else {
                self.evict_entry_if_full();
                if self.entries.len() < self.max_entries {
                    let mut refused = false;
                    let job = if self.probe_budget_allows(*in_flight) {
                        match self.backend.submit(
                            self.generation,
                            asset.clone(),
                            self.roots.clone(),
                            ImageLoadPhase::ProbeHeader,
                        ) {
                            Ok(cancel) => {
                                self.stats.header_probes = self.stats.header_probes.saturating_add(1);
                                self.decode_requests_this_frame = self.decode_requests_this_frame.saturating_add(1);
                                *in_flight = in_flight.saturating_add(1);
                                EntryJobState::Probing {
                                    cancel,
                                    requested_max_side: self.backend.max_deliverable_side(),
                                }
                            }
                            Err(ImageSubmitRefusal::CapacityFull) => EntryJobState::WaitingForCapacity,
                            Err(ImageSubmitRefusal::Final(failure)) => {
                                refused = true;
                                EntryJobState::SubmitRefused {
                                    failure,
                                    failed_at_revision: doc_revision,
                                }
                            }
                        }
                    } else {
                        // No probe slot free yet: keep an entry queued for probe
                        // so the anti-flash gate starts immediately instead of
                        // leaving the picture entry-less.
                        EntryJobState::Idle
                    };
                    self.entries.insert(asset, ImageEntry::new(None, job, frame));
                    if refused && req.painted_on_screen {
                        self.request_settle_repaint();
                    }
                }
            }
        }
    }

    fn request_settle_repaint(&mut self) {
        if let Some(ctx) = &self.frame_ctx {
            self.stats.repaint_requests = self.stats.repaint_requests.saturating_add(1);
            ctx.request_repaint();
        }
    }

    fn mark_submit_refused(
        &mut self,
        asset: &AssetRef,
        failure: ImageLoadFailure,
        doc_revision: u64,
        painted_on_screen: bool,
    ) {
        let transitioned = if let Some(entry) = self.entries.get_mut(asset) {
            let was_refused = matches!(
                entry.job,
                EntryJobState::SubmitRefused { failure: prev, .. } if prev == failure
            );
            entry.job = EntryJobState::SubmitRefused {
                failure,
                failed_at_revision: doc_revision,
            };
            entry.loading_gate.reset();
            !was_refused
        } else {
            false
        };
        if transitioned && painted_on_screen {
            self.request_settle_repaint();
        }
    }

    /// The decode size for the retry of a decode error, when the size of the picture is known.
    /// With no size, the retry is a probe.
    fn decode_retry_max_side(&self, asset: &AssetRef) -> Option<u32> {
        let intrinsic_size = self.entries.get(asset)?.known_size?;
        let demand = VisibleImageDemand {
            intrinsic_size,
            drawn_physical_max_side: self.visible_this_frame.get(asset)?.drawn_physical_max_side,
        };
        let planned = plan_visible_targets(&[demand], self.budget_bytes, self.max_texture_side);
        planned.first().map(|target| target.target_max_side)
    }

    /// `RetryDue`: retry a visible `RetryWait`, `Missing`, `SubmitRefused` or `DecodeFailed`
    /// entry when [`retry_decision`] says so and the request limits permit it.
    fn retry_failed_entry_if_due(&mut self, asset: &AssetRef, now: Instant, doc_revision: u64, in_flight: &mut usize) {
        if !self.probe_budget_allows(*in_flight) {
            return;
        }
        let decode_max_side = self.decode_retry_max_side(asset);
        let Some(entry) = self.entries.get_mut(asset) else {
            return;
        };
        let (cause, retry) = match retry_decision(&entry.job, doc_revision, now) {
            RetryDecision::Rest => return,
            RetryDecision::TransientWait { until } => {
                if entry.transient_attempts < MAX_SELF_SCHEDULED_TRANSIENT_RETRIES
                    && let Some(ctx) = &self.frame_ctx
                {
                    ctx.request_repaint_after(until.saturating_duration_since(now));
                }
                return;
            }
            RetryDecision::Resubmit => {
                entry.job = EntryJobState::Idle;
                return;
            }
            RetryDecision::ResendTransient { cause } => (cause, RetryRequest::Transient),
            RetryDecision::ReprobeMissing { cause, sequence } => (cause, RetryRequest::Missing(sequence)),
            RetryDecision::RetryDecode => (RetryCause::NewRevision, RetryRequest::Decode),
        };
        if !entry.can_start_decode(now) {
            // The retry stays due. A new revision must not wait for an unrelated frame.
            if cause == RetryCause::NewRevision {
                repaint_at_request_slot(self.frame_ctx.as_ref(), entry, now);
            }
            return;
        }
        if retry == RetryRequest::Transient && entry.known_size.is_some() {
            // The size is known: the decode scheduling of this frame sends the retry.
            entry.job = EntryJobState::Idle;
            return;
        }
        // The failure tile stays while a decode error is retried, thus the retry decodes
        // immediately when the size is known. A probe first would show the loading box.
        let decode_max_side = decode_max_side.filter(|_| retry == RetryRequest::Decode);
        let phase = decode_max_side.map_or(ImageLoadPhase::ProbeHeader, |max_side| ImageLoadPhase::Decode {
            max_side,
        });
        let cancel = match self
            .backend
            .submit(self.generation, asset.clone(), self.roots.clone(), phase)
        {
            Ok(cancel) => cancel,
            Err(ImageSubmitRefusal::CapacityFull) => {
                if retry == RetryRequest::Transient {
                    entry.job = EntryJobState::WaitingForCapacity;
                }
                return;
            }
            Err(ImageSubmitRefusal::Final(failure)) => {
                if retry == RetryRequest::Transient {
                    let on_screen = self
                        .visible_this_frame
                        .get(asset)
                        .is_some_and(|req| req.painted_on_screen);
                    self.mark_submit_refused(asset, failure, doc_revision, on_screen);
                }
                return;
            }
        };
        entry.record_decode_started(now);
        let requested_max_side = decode_max_side.unwrap_or_else(|| self.backend.max_deliverable_side());
        entry.job = match retry {
            RetryRequest::Missing(missing_retries) => EntryJobState::ReprobingMissing {
                cancel,
                missing_retries,
                requested_max_side,
            },
            RetryRequest::Decode => EntryJobState::RetryingDecode {
                cancel,
                sent_at_revision: doc_revision,
                requested_max_side,
            },
            RetryRequest::Transient => EntryJobState::Probing {
                cancel,
                requested_max_side,
            },
        };
        if decode_max_side.is_some() {
            self.stats.decode_requests = self.stats.decode_requests.saturating_add(1);
        } else {
            self.stats.header_probes = self.stats.header_probes.saturating_add(1);
        }
        self.decode_requests_this_frame = self.decode_requests_this_frame.saturating_add(1);
        *in_flight = in_flight.saturating_add(1);
    }

    pub(super) fn schedule_visible_decodes(&mut self, in_flight: &mut usize) {
        let now = (self.clock)();
        let mut candidates: Vec<(AssetRef, VisibleImageDemand)> = Vec::new();
        for asset in &self.visible_order {
            let Some(req) = self.visible_this_frame.get(asset) else {
                continue;
            };
            let Some(entry) = self.entries.get(asset) else {
                continue;
            };
            if entry.is_failure_phase() {
                continue;
            }
            if let Some(intrinsic_size) = entry.known_size {
                candidates.push((
                    asset.clone(),
                    VisibleImageDemand {
                        intrinsic_size,
                        drawn_physical_max_side: req.drawn_physical_max_side,
                    },
                ));
            }
        }
        if candidates.is_empty() {
            return;
        }

        let demands: Vec<VisibleImageDemand> = candidates.iter().map(|(_, d)| *d).collect();
        let planned: Vec<PlannedImageTarget> = plan_visible_targets(&demands, self.budget_bytes, self.max_texture_side);
        let budget_pressure = self.visible_has_budget_pressure(&candidates, &planned);

        self.schedule_visible_shrinks(&candidates, &planned, budget_pressure, now, in_flight);
        let (mut projected_bytes, mut projected_slots) = self.projected_visible_usage(&candidates, &planned);
        self.schedule_visible_initial_decodes(
            &candidates,
            &planned,
            now,
            in_flight,
            &mut projected_bytes,
            &mut projected_slots,
        );
        self.schedule_visible_upgrades(
            &candidates,
            &planned,
            budget_pressure,
            now,
            in_flight,
            &mut projected_bytes,
        );
    }

    fn schedule_visible_shrinks(
        &mut self,
        candidates: &[(AssetRef, VisibleImageDemand)],
        planned: &[PlannedImageTarget],
        budget_pressure: bool,
        now: Instant,
        in_flight: &mut usize,
    ) {
        if !budget_pressure && !self.backend.supports_non_budget_shrink() {
            return;
        }
        for ((asset, demand), target) in candidates.iter().zip(planned) {
            if *in_flight >= MAX_IN_FLIGHT_DECODES || self.decode_requests_this_frame >= MAX_DECODE_REQUESTS_PER_FRAME {
                return;
            }
            let intrinsic_max = demand.intrinsic_size[0].max(demand.intrinsic_size[1]);
            let Some(entry) = self.entries.get(asset) else {
                continue;
            };
            let Some(uploaded) = &entry.uploaded else {
                continue;
            };
            if !matches!(
                entry.job,
                EntryJobState::Idle | EntryJobState::WaitingForBudget | EntryJobState::WaitingForCapacity
            ) {
                continue;
            }
            if target.target_max_side < uploaded.decoded_max_side
                && should_redecode_for_target(
                    uploaded.decoded_max_side,
                    target.target_max_side,
                    intrinsic_max,
                    budget_pressure,
                )
            {
                self.try_submit_decode(asset, target.target_max_side, true, now, in_flight);
            }
        }
    }

    fn schedule_visible_initial_decodes(
        &mut self,
        candidates: &[(AssetRef, VisibleImageDemand)],
        planned: &[PlannedImageTarget],
        now: Instant,
        in_flight: &mut usize,
        projected_bytes: &mut usize,
        projected_slots: &mut usize,
    ) {
        for ((asset, _), target) in candidates.iter().zip(planned) {
            let Some(entry) = self.entries.get_mut(asset) else {
                continue;
            };
            if entry.uploaded.is_some()
                || !matches!(
                    entry.job,
                    EntryJobState::Idle | EntryJobState::WaitingForBudget | EntryJobState::WaitingForCapacity
                )
            {
                continue;
            }
            let fits_projected = projected_bytes.saturating_add(target.estimated_bytes) <= self.budget_bytes
                && projected_slots.saturating_add(1) <= self.max_uploaded_textures;
            if !fits_projected {
                let transitioned = !matches!(entry.job, EntryJobState::WaitingForBudget);
                entry.job = EntryJobState::WaitingForBudget;
                let on_screen = self
                    .visible_this_frame
                    .get(asset)
                    .is_some_and(|req| req.painted_on_screen);
                if transitioned
                    && on_screen
                    && let Some(ctx) = &self.frame_ctx
                {
                    // Replace a first-frame anti-flash delay box with the static
                    // placeholder on the next frame, then stay idle.
                    self.stats.repaint_requests = self.stats.repaint_requests.saturating_add(1);
                    ctx.request_repaint_after(Duration::from_millis(16));
                }
                continue;
            }
            if *in_flight >= MAX_IN_FLIGHT_DECODES || self.decode_requests_this_frame >= MAX_DECODE_REQUESTS_PER_FRAME {
                continue;
            }
            if self.try_submit_decode(asset, target.target_max_side, false, now, in_flight) {
                *projected_bytes = projected_bytes.saturating_add(target.estimated_bytes);
                *projected_slots = projected_slots.saturating_add(1);
            }
        }
    }

    fn schedule_visible_upgrades(
        &mut self,
        candidates: &[(AssetRef, VisibleImageDemand)],
        planned: &[PlannedImageTarget],
        budget_pressure: bool,
        now: Instant,
        in_flight: &mut usize,
        projected_bytes: &mut usize,
    ) {
        for ((asset, demand), target) in candidates.iter().zip(planned) {
            if *in_flight >= MAX_IN_FLIGHT_DECODES || self.decode_requests_this_frame >= MAX_DECODE_REQUESTS_PER_FRAME {
                return;
            }
            let intrinsic_max = demand.intrinsic_size[0].max(demand.intrinsic_size[1]);
            let Some(entry) = self.entries.get(asset) else {
                continue;
            };
            let Some(uploaded) = &entry.uploaded else {
                continue;
            };
            if !matches!(entry.job, EntryJobState::Idle | EntryJobState::WaitingForCapacity) {
                continue;
            }
            if target.target_max_side > uploaded.decoded_max_side
                && target.target_max_side > uploaded.requested_max_side
                && should_redecode_for_target(
                    uploaded.decoded_max_side,
                    target.target_max_side,
                    intrinsic_max,
                    budget_pressure,
                )
            {
                let growth = target.estimated_bytes.saturating_sub(uploaded.texture_bytes);
                if projected_bytes.saturating_add(growth) <= self.budget_bytes
                    && self.try_submit_decode(asset, target.target_max_side, false, now, in_flight)
                {
                    *projected_bytes = projected_bytes.saturating_add(growth);
                }
            }
        }
    }

    fn visible_has_budget_pressure(
        &self,
        candidates: &[(AssetRef, VisibleImageDemand)],
        planned: &[PlannedImageTarget],
    ) -> bool {
        let mut uploaded_bytes = 0usize;
        let mut missing_planned_bytes = 0usize;
        for ((asset, _), target) in candidates.iter().zip(planned) {
            let Some(entry) = self.entries.get(asset) else {
                continue;
            };
            if matches!(entry.job, EntryJobState::WaitingForBudget) {
                return true;
            }
            if let Some(uploaded) = &entry.uploaded {
                uploaded_bytes = uploaded_bytes.saturating_add(uploaded.texture_bytes);
            } else {
                missing_planned_bytes = missing_planned_bytes.saturating_add(target.estimated_bytes);
            }
        }
        uploaded_bytes.saturating_add(missing_planned_bytes) > self.budget_bytes
    }

    fn projected_visible_usage(
        &self,
        candidates: &[(AssetRef, VisibleImageDemand)],
        planned: &[PlannedImageTarget],
    ) -> (usize, usize) {
        let mut projected_bytes = 0usize;
        let mut projected_slots = 0usize;

        for ((asset, _), target) in candidates.iter().zip(planned) {
            let Some(entry) = self.entries.get(asset) else {
                continue;
            };
            if let Some(uploaded) = &entry.uploaded {
                let bytes = if entry.is_shrinking() {
                    uploaded.texture_bytes.min(target.estimated_bytes)
                } else {
                    uploaded.texture_bytes
                };
                projected_bytes = projected_bytes.saturating_add(bytes);
                projected_slots = projected_slots.saturating_add(1);
            } else if matches!(
                entry.job,
                EntryJobState::Decoding { .. } | EntryJobState::ReadyToUpload { .. }
            ) {
                projected_bytes = projected_bytes.saturating_add(target.estimated_bytes);
                projected_slots = projected_slots.saturating_add(1);
            }
        }

        (projected_bytes, projected_slots)
    }

    fn try_submit_decode(
        &mut self,
        asset: &AssetRef,
        target_max_side: u32,
        is_shrink: bool,
        now: Instant,
        in_flight: &mut usize,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(asset) else {
            return false;
        };
        if !entry.can_start_decode(now) {
            // The first decode stays due. It must not wait for an unrelated frame.
            if entry.uploaded.is_none() {
                repaint_at_request_slot(self.frame_ctx.as_ref(), entry, now);
            }
            return false;
        }
        let cancel = match self.backend.submit(
            self.generation,
            asset.clone(),
            self.roots.clone(),
            ImageLoadPhase::Decode {
                max_side: target_max_side,
            },
        ) {
            Ok(cancel) => cancel,
            Err(ImageSubmitRefusal::CapacityFull) => {
                entry.job = EntryJobState::WaitingForCapacity;
                return false;
            }
            Err(ImageSubmitRefusal::Final(failure)) => {
                let on_screen = self
                    .visible_this_frame
                    .get(asset)
                    .is_some_and(|req| req.painted_on_screen);
                self.mark_submit_refused(asset, failure, self.doc_revision, on_screen);
                return false;
            }
        };
        entry.record_decode_started(now);
        entry.job = EntryJobState::Decoding {
            cancel,
            is_shrink,
            requested_max_side: target_max_side,
        };
        self.stats.decode_requests = self.stats.decode_requests.saturating_add(1);
        self.decode_requests_this_frame = self.decode_requests_this_frame.saturating_add(1);
        *in_flight = in_flight.saturating_add(1);
        true
    }

    /// Evict only non-visible LRU textures until `needed_bytes` and `needed_slots` fit.
    ///
    /// Never evicts a texture drawn in the current or previous frame.
    pub(super) fn try_evict_lru_for(&mut self, needed_bytes: usize, needed_slots: usize, protect: &AssetRef) -> bool {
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

    pub(super) fn evict_entry_if_full(&mut self) {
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

    /// Ensure an on-screen placeholder has a tracked entry (when capacity
    /// allows) and arm its anti-flash gate before deciding this frame's
    /// [`PlaceholderVisual`] through [`super::entry::visual_for`].
    pub(super) fn prepare_visible_placeholder_visual(&mut self, asset: &AssetRef, embed: &Embed) -> PlaceholderVisual {
        let hint_size = valid_picture_dims(embed.width, embed.height);
        let now = (self.clock)();
        if !self.entries.contains_key(asset) && self.entries.len() < self.max_entries {
            self.entries.insert(
                asset.clone(),
                ImageEntry::new(hint_size, EntryJobState::Idle, self.frame_counter),
            );
        }
        if let Some(entry) = self.entries.get_mut(asset) {
            if entry.known_size.is_none()
                && let Some(hint) = hint_size
            {
                entry.learn_size(hint, now);
            }
            if entry.wants_loading_gate() {
                let _ = entry
                    .loading_gate
                    .update(true, self.frame_time_secs, self.reduced_motion);
            }
        }
        match self.paint_state_for(asset, embed) {
            ImageEmbedPaintState::Placeholder { visual, .. } => visual,
            ImageEmbedPaintState::Ready { .. } | ImageEmbedPaintState::Failed { .. } => PlaceholderVisual::Static,
        }
    }

    /// Advance the anti-flash loading gate for each visible on-screen picture
    /// entry and schedule at most one `request_repaint_after` derived from
    /// [`repaint_policy_for`] when a delay, active shimmer (without reduced
    /// motion), or minimum dwell wake is due.
    pub(super) fn sync_visible_loading_gates(&mut self) {
        let now_secs = self.frame_time_secs;
        let reduced_motion = self.reduced_motion;
        let motion = if reduced_motion {
            MotionMode::Reduced
        } else {
            MotionMode::Normal
        };
        let mut min_wake: Option<Duration> = None;

        for asset in &self.visible_order {
            let painted_on_screen = self
                .visible_this_frame
                .get(asset)
                .is_some_and(|req| req.painted_on_screen);
            let Some(entry) = self.entries.get_mut(asset) else {
                continue;
            };
            if !painted_on_screen || entry.is_failed_visual() {
                entry.loading_gate.reset();
                continue;
            }
            let loading = entry.wants_loading_gate();
            let _ = entry.loading_gate.update(loading, now_secs, reduced_motion);
            let dims = if entry.known_size.is_some() {
                PictureDimensions::Known
            } else {
                PictureDimensions::Unknown
            };
            let policy = repaint_policy_for(entry.visual_state(entry.loading_gate.stage(), dims, motion), true);
            if let Some(delay) = entry.loading_gate.wake_for_policy(policy, now_secs) {
                min_wake = Some(min_wake.map_or(delay, |prev| prev.min(delay)));
            }
        }

        if let Some(delay) = min_wake
            && let Some(ctx) = &self.frame_ctx
        {
            self.stats.repaint_requests = self.stats.repaint_requests.saturating_add(1);
            ctx.request_repaint_after(delay);
        }
    }
}

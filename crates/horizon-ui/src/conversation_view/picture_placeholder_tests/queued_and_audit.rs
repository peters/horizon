//! Exhaustive 160-cell audit table test for [`visual_for`] and
//! [`repaint_policy_for`], time-stepped multi-picture queue tests (9, 12, and
//! 40 visible pictures with and without document dimensions under full decode
//! and probe budgets), S3 scroll-anchor zero-shift checks, and queued-picture
//! repaint bounds (normal, reduced motion, off-screen, and overscan).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Context, Vec2};
use horizon_conversation::{AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, Node};
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ImageLoadPhase, ImageWorkerOutcome, ImageWorkerPayload,
};

use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

use super::super::ConversationView;
use super::super::anchor_tests::{
    assert_exact_y, find_text_y as anchor_find_text_y, make_block, marker, pick_visible_marker,
};
use super::super::embed::{ImageEmbedPaintState, PlaceholderVisual, SHIMMER_REPAINT_INTERVAL};
use super::super::image_cache::{
    ConversationImageCache, GateRepaintPolicy, ImageDecodeBackend, LOADING_MIN_VISIBLE_SECS, LOADING_SHOW_DELAY_SECS,
    LoadingGateStage, MAX_IN_FLIGHT_DECODES, MotionMode, PictureDimensions, PictureVisual, PictureVisualState,
    PlaceholderLoadingGate, repaint_policy_for, visual_for,
};
use super::super::tests::plain;
use super::{decoded_payload, find_text_y, image_embed, make_manual_cache, run_view_frame, warm_up_view};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuditEntryKind {
    Missing,
    QueuedForProbe,
    QueuedForDecode,
    Probing,
    Decoding,
    HandoffFrame,
    WaitingForBudget,
    WaitingForCapacity,
    RetryWait,
    Ready,
    Failed,
}

const ALL_ENTRY_KINDS: [AuditEntryKind; 11] = [
    AuditEntryKind::Missing,
    AuditEntryKind::QueuedForProbe,
    AuditEntryKind::QueuedForDecode,
    AuditEntryKind::Probing,
    AuditEntryKind::Decoding,
    AuditEntryKind::HandoffFrame,
    AuditEntryKind::WaitingForBudget,
    AuditEntryKind::WaitingForCapacity,
    AuditEntryKind::RetryWait,
    AuditEntryKind::Ready,
    AuditEntryKind::Failed,
];

const ALL_GATE_STAGES: [LoadingGateStage; 4] = [
    LoadingGateStage::Idle,
    LoadingGateStage::Pending,
    LoadingGateStage::Visible,
    LoadingGateStage::MinVisibleHold,
];

const ALL_DIMS: [PictureDimensions; 2] = [PictureDimensions::Known, PictureDimensions::Unknown];
const ALL_MOTIONS: [MotionMode; 2] = [MotionMode::Normal, MotionMode::Reduced];

const fn build_state(
    kind: AuditEntryKind,
    gate: LoadingGateStage,
    dims: PictureDimensions,
    motion: MotionMode,
) -> PictureVisualState {
    match kind {
        AuditEntryKind::Missing => PictureVisualState::Missing { gate, dims, motion },
        AuditEntryKind::QueuedForProbe => PictureVisualState::QueuedForProbe { gate, dims, motion },
        AuditEntryKind::QueuedForDecode => PictureVisualState::QueuedForDecode { gate, dims, motion },
        AuditEntryKind::Probing => PictureVisualState::Probing { gate, dims, motion },
        AuditEntryKind::Decoding => PictureVisualState::Decoding { gate, dims, motion },
        AuditEntryKind::HandoffFrame => PictureVisualState::HandoffFrame { gate, dims, motion },
        AuditEntryKind::WaitingForBudget => PictureVisualState::WaitingForBudget { gate, dims, motion },
        AuditEntryKind::WaitingForCapacity => PictureVisualState::WaitingForCapacity { gate, dims, motion },
        AuditEntryKind::RetryWait => PictureVisualState::RetryWait { gate, dims, motion },
        AuditEntryKind::Ready => PictureVisualState::Ready {
            texture: (),
            gate,
            dims,
            motion,
        },
        AuditEntryKind::Failed => PictureVisualState::Failed {
            failure: (),
            gate,
            dims,
            motion,
        },
    }
}

const fn is_loading_kind(kind: AuditEntryKind) -> bool {
    matches!(
        kind,
        AuditEntryKind::QueuedForProbe
            | AuditEntryKind::QueuedForDecode
            | AuditEntryKind::Probing
            | AuditEntryKind::Decoding
            | AuditEntryKind::HandoffFrame
            | AuditEntryKind::WaitingForCapacity
    )
}

const fn expected_audit_cell(
    kind: AuditEntryKind,
    gate: LoadingGateStage,
    motion: MotionMode,
) -> (PictureVisual, GateRepaintPolicy) {
    let shimmer = matches!(motion, MotionMode::Normal);
    match (kind, gate) {
        (AuditEntryKind::Missing, _)
        | (
            AuditEntryKind::QueuedForProbe
            | AuditEntryKind::QueuedForDecode
            | AuditEntryKind::Probing
            | AuditEntryKind::Decoding,
            LoadingGateStage::Idle,
        )
        | (
            AuditEntryKind::WaitingForBudget | AuditEntryKind::RetryWait,
            LoadingGateStage::Idle | LoadingGateStage::Pending | LoadingGateStage::Visible,
        ) => (
            PictureVisual::Placeholder(PlaceholderVisual::Static),
            GateRepaintPolicy::None,
        ),
        (AuditEntryKind::HandoffFrame, LoadingGateStage::Idle) => (
            PictureVisual::Placeholder(PlaceholderVisual::AntiFlashDelay),
            GateRepaintPolicy::None,
        ),
        (
            AuditEntryKind::QueuedForProbe
            | AuditEntryKind::QueuedForDecode
            | AuditEntryKind::Probing
            | AuditEntryKind::Decoding
            | AuditEntryKind::HandoffFrame
            | AuditEntryKind::WaitingForCapacity,
            LoadingGateStage::Pending,
        ) => (
            PictureVisual::Placeholder(PlaceholderVisual::AntiFlashDelay),
            GateRepaintPolicy::UntilShowDelay,
        ),
        (AuditEntryKind::WaitingForCapacity, LoadingGateStage::Idle | LoadingGateStage::Visible) => (
            PictureVisual::Placeholder(PlaceholderVisual::Loading { shimmer: false }),
            GateRepaintPolicy::None,
        ),
        (
            AuditEntryKind::QueuedForProbe
            | AuditEntryKind::QueuedForDecode
            | AuditEntryKind::Probing
            | AuditEntryKind::Decoding
            | AuditEntryKind::HandoffFrame,
            LoadingGateStage::Visible,
        ) => (
            PictureVisual::Placeholder(PlaceholderVisual::Loading { shimmer }),
            if shimmer {
                GateRepaintPolicy::ShimmerInterval
            } else {
                GateRepaintPolicy::None
            },
        ),
        (
            AuditEntryKind::QueuedForProbe
            | AuditEntryKind::QueuedForDecode
            | AuditEntryKind::Probing
            | AuditEntryKind::Decoding
            | AuditEntryKind::HandoffFrame
            | AuditEntryKind::WaitingForBudget
            | AuditEntryKind::WaitingForCapacity
            | AuditEntryKind::RetryWait
            | AuditEntryKind::Ready,
            LoadingGateStage::MinVisibleHold,
        ) => (
            PictureVisual::Placeholder(PlaceholderVisual::Loading { shimmer: false }),
            GateRepaintPolicy::UntilMinVisibleEnd,
        ),
        (AuditEntryKind::Ready, LoadingGateStage::Idle | LoadingGateStage::Pending | LoadingGateStage::Visible) => {
            (PictureVisual::Ready(()), GateRepaintPolicy::None)
        }
        (AuditEntryKind::Failed, _) => (PictureVisual::Failed(()), GateRepaintPolicy::None),
    }
}

fn gate_in_stage(stage: LoadingGateStage) -> (PlaceholderLoadingGate, f64) {
    let mut gate = PlaceholderLoadingGate::default();
    match stage {
        LoadingGateStage::Idle => (gate, 1.000),
        LoadingGateStage::Pending => {
            let _ = gate.update(true, 1.000, false);
            (gate, 1.050)
        }
        LoadingGateStage::Visible => {
            let _ = gate.update(true, 1.000, false);
            let _ = gate.update(true, 1.120, false);
            (gate, 1.400)
        }
        LoadingGateStage::MinVisibleHold => {
            let _ = gate.update(true, 1.000, false);
            let _ = gate.update(true, 1.120, false);
            let _ = gate.update(false, 1.150, false);
            (gate, 1.200)
        }
    }
}

#[test]
fn visual_for_and_repaint_policy_cover_every_audit_table_cell() {
    let mut visited = 0usize;
    for kind in ALL_ENTRY_KINDS {
        for gate in ALL_GATE_STAGES {
            for dims in ALL_DIMS {
                for motion in ALL_MOTIONS {
                    visited += 1;
                    let state = build_state(kind, gate, dims, motion);
                    let (expected_visual, expected_policy) = expected_audit_cell(kind, gate, motion);
                    let actual_visual = visual_for(state);
                    let actual_on = repaint_policy_for(state, true);
                    let actual_off = repaint_policy_for(state, false);

                    assert_eq!(
                        actual_visual, expected_visual,
                        "visual mismatch for ({kind:?}, {gate:?}, {dims:?}, {motion:?})"
                    );
                    assert_eq!(
                        actual_on, expected_policy,
                        "on-screen repaint mismatch for ({kind:?}, {gate:?}, {dims:?}, {motion:?})"
                    );
                    assert_eq!(
                        actual_off,
                        GateRepaintPolicy::None,
                        "off-screen must request zero repaints for ({kind:?}, {gate:?}, {dims:?}, {motion:?})"
                    );

                    // Contract invariants across the entire 160-cell table.
                    if actual_visual == PictureVisual::Placeholder(PlaceholderVisual::AntiFlashDelay) {
                        assert!(
                            (is_loading_kind(kind) && gate == LoadingGateStage::Pending)
                                || (kind == AuditEntryKind::HandoffFrame && gate == LoadingGateStage::Idle),
                            "AntiFlashDelay allowed only for Pending loading or HandoffFrame: ({kind:?}, {gate:?})"
                        );
                    }
                    if matches!(motion, MotionMode::Reduced) {
                        assert_ne!(
                            actual_visual,
                            PictureVisual::Placeholder(PlaceholderVisual::Loading { shimmer: true }),
                            "reduced motion must never shimmer: ({kind:?}, {gate:?})"
                        );
                        assert_ne!(
                            actual_on,
                            GateRepaintPolicy::ShimmerInterval,
                            "reduced motion must never schedule shimmer wakes: ({kind:?}, {gate:?})"
                        );
                    }

                    // Verify live gate stepping matches `repaint_policy_for` after transition.
                    if !matches!(kind, AuditEntryKind::Missing | AuditEntryKind::Failed) {
                        let (mut live_gate, now) = gate_in_stage(gate);
                        let loading = matches!(
                            visual_for(build_state(
                                kind,
                                LoadingGateStage::Pending,
                                PictureDimensions::Unknown,
                                MotionMode::Normal,
                            )),
                            PictureVisual::Placeholder(PlaceholderVisual::AntiFlashDelay)
                        );
                        assert_eq!(loading, is_loading_kind(kind));
                        let _ = live_gate.update(loading, now, matches!(motion, MotionMode::Reduced));
                        let post_state = build_state(kind, live_gate.stage(), dims, motion);
                        let post_policy = repaint_policy_for(post_state, true);
                        let wake = live_gate.wake_for_policy(post_policy, now);
                        match post_policy {
                            GateRepaintPolicy::None => {
                                assert_eq!(wake, None, "unexpected wake for ({kind:?}, {gate:?}, {motion:?})");
                            }
                            GateRepaintPolicy::UntilShowDelay => {
                                let d = wake.expect("show-delay wake");
                                assert!(d <= Duration::from_secs_f64(LOADING_SHOW_DELAY_SECS));
                            }
                            GateRepaintPolicy::ShimmerInterval => {
                                assert_eq!(wake, Some(SHIMMER_REPAINT_INTERVAL));
                            }
                            GateRepaintPolicy::UntilMinVisibleEnd => {
                                let d = wake.expect("min-visible wake");
                                assert!(d <= Duration::from_secs_f64(LOADING_MIN_VISIBLE_SECS));
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(visited, 176, "audit table must cover all 11x4x2x2 = 176 cells");
}

struct PendingJob {
    generation: u64,
    asset: AssetRef,
    phase: ImageLoadPhase,
    cancel: Arc<AtomicBool>,
    ready_at: f64,
}

struct TimedQueueState {
    now_secs: f64,
    probe_latency: f64,
    decode_latency: f64,
    file_size: [u32; 2],
    jobs: Vec<PendingJob>,
}

struct TimedQueueBackend(Arc<Mutex<TimedQueueState>>);

impl ImageDecodeBackend for TimedQueueBackend {
    fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        _roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, super::super::image_cache::ImageSubmitRefusal> {
        let mut guard = self.0.lock().expect("timed queue");
        let latency = match phase {
            ImageLoadPhase::ProbeHeader => guard.probe_latency,
            ImageLoadPhase::Decode { .. } => guard.decode_latency,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let ready_at = guard.now_secs + latency;
        guard.jobs.push(PendingJob {
            generation,
            asset,
            phase,
            cancel: Arc::clone(&cancel),
            ready_at,
        });
        Ok(cancel)
    }

    fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        let mut guard = self.0.lock().expect("timed queue");
        let now = guard.now_secs;
        let file_size = guard.file_size;
        guard.jobs.retain(|job| !job.cancel.load(Ordering::Acquire));
        let idx = guard.jobs.iter().position(|job| now + 1e-9 >= job.ready_at)?;
        let job = guard.jobs.remove(idx);
        let payload = match job.phase {
            ImageLoadPhase::ProbeHeader => ImageWorkerPayload::Header {
                file_size,
                byte_len: 4_096,
            },
            ImageLoadPhase::Decode { .. } => decoded_payload(file_size),
        };
        Some(ImageWorkerOutcome {
            generation: job.generation,
            asset: job.asset,
            result: Ok(payload),
        })
    }
}

fn make_timed_queue_cache(
    probe_latency: f64,
    decode_latency: f64,
    file_size: [u32; 2],
) -> (ConversationImageCache, Arc<Mutex<TimedQueueState>>) {
    let state = Arc::new(Mutex::new(TimedQueueState {
        now_secs: 0.0,
        probe_latency,
        decode_latency,
        file_size,
        jobs: Vec::new(),
    }));
    let clock = Instant::now();
    let cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        Box::new(TimedQueueBackend(Arc::clone(&state))),
        Box::new(move || clock),
        64 * 1024 * 1024,
        128,
        2,
        256,
    );
    (cache, state)
}

#[derive(Default)]
struct PictureTimeline {
    first_loading_at: Option<f64>,
    first_ready_at: Option<f64>,
    max_empty_elapsed: f64,
}

struct QueueRunMetrics {
    saw_queued_loading: bool,
    saw_min_visible_hold: bool,
}

#[allow(clippy::too_many_arguments)]
fn check_batch_frame_states(
    cache: &ConversationImageCache,
    embeds: &[Embed],
    timelines: &mut [PictureTimeline],
    metrics: &mut QueueRunMetrics,
    count: usize,
    with_doc_dims: bool,
    step: u32,
    t0: f64,
    t: f64,
    max_empty_limit: f64,
) -> bool {
    let mut all_ready = true;
    for (i, embed) in embeds.iter().enumerate() {
        let state = cache.paint_state_for_embed(embed);
        let tl = &mut timelines[i];
        match state {
            ImageEmbedPaintState::Placeholder {
                visual: PlaceholderVisual::AntiFlashDelay,
                ..
            } => {
                all_ready = false;
                let elapsed = t - t0;
                tl.max_empty_elapsed = tl.max_empty_elapsed.max(elapsed);
                assert!(
                    tl.first_loading_at.is_none(),
                    "count={count} dims={with_doc_dims} pic={i} t={t:.3}: reverted from Loading back to empty AntiFlashDelay"
                );
                assert!(
                    tl.first_ready_at.is_none(),
                    "count={count} dims={with_doc_dims} pic={i} t={t:.3}: reverted from Ready to AntiFlashDelay"
                );
                assert!(
                    elapsed <= max_empty_limit,
                    "count={count} dims={with_doc_dims} pic={i} t={t:.3}: empty body lasted {elapsed:.3} s > {max_empty_limit:.3} s"
                );
            }
            ImageEmbedPaintState::Placeholder {
                visual: PlaceholderVisual::Loading { shimmer },
                ..
            } => {
                all_ready = false;
                tl.first_loading_at.get_or_insert(t);
                assert!(
                    tl.first_ready_at.is_none(),
                    "count={count} dims={with_doc_dims} pic={i} t={t:.3}: reverted from Ready to Loading"
                );
                if i >= MAX_IN_FLIGHT_DECODES && step <= 8 {
                    metrics.saw_queued_loading = true;
                }
                if !shimmer && cache.has_uploaded_texture(&embed.asset) {
                    metrics.saw_min_visible_hold = true;
                }
            }
            ImageEmbedPaintState::Placeholder {
                visual: PlaceholderVisual::Static,
                ..
            } => {
                panic!(
                    "count={count} dims={with_doc_dims} pic={i} t={t:.3}: visible queued/loading picture painted Static"
                );
            }
            ImageEmbedPaintState::Ready { .. } => {
                let first_ready = *tl.first_ready_at.get_or_insert(t);
                if let Some(first_loading) = tl.first_loading_at {
                    assert!(
                        first_ready - first_loading + 1e-6 >= LOADING_MIN_VISIBLE_SECS,
                        "count={count} dims={with_doc_dims} pic={i}: minimum visible hold violated ({:.3} s < {:.3} s)",
                        first_ready - first_loading,
                        LOADING_MIN_VISIBLE_SECS
                    );
                }
            }
            ImageEmbedPaintState::Failed { failure, .. } => {
                panic!("count={count} dims={with_doc_dims} pic={i} t={t:.3}: unexpected failure {failure:?}");
            }
        }
    }
    all_ready
}

fn assert_settled_idle_window(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    cache: &mut ConversationImageCache,
    vp: Vec2,
    t: f64,
    label: &str,
) {
    let settle_t = t + 0.5;
    let _ = run_view_frame(ctx, view, doc, cache, vp, 1.0, settle_t);
    let before_repaints = cache.stats().repaint_requests;
    for idle_step in 1..=5u32 {
        let idle_t = settle_t + f64::from(idle_step) * 0.25;
        let (_, delay) = run_view_frame(ctx, view, doc, cache, vp, 1.0, idle_t);
        assert_eq!(
            delay,
            Duration::MAX,
            "{label}: idle step {idle_step} requested repaint ({delay:?})"
        );
        assert_eq!(
            cache.stats().repaint_requests,
            before_repaints,
            "{label}: idle cache incremented repaint_requests"
        );
    }
}

fn assert_multi_picture_queue_case(count: usize, with_doc_dims: bool) {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let dims = [120, 72];
    let (probe_lat, decode_lat) = if with_doc_dims { (0.0, 0.280) } else { (0.220, 0.220) };
    let (mut cache, queue) = make_timed_queue_cache(probe_lat, decode_lat, dims);
    let mut view = ConversationView::new(1000 + count as u64 + u64::from(with_doc_dims) * 100);
    let vp_height = if with_doc_dims { 6_000.0 } else { 9_000.0 };
    let vp = Vec2::new(760.0, vp_height);
    warm_up_view(&ctx, &mut view, &mut cache, vp, 0.100);

    let (doc_w, doc_h) = if with_doc_dims { (dims[0], dims[1]) } else { (0, 0) };
    let embeds: Vec<Embed> = (0..count)
        .map(|i| image_embed(&format!("batch-{count}-{i:02}.png"), doc_w, doc_h))
        .collect();
    let mut blocks: Vec<Block> = embeds
        .iter()
        .enumerate()
        .map(|(i, embed)| Block {
            id: BlockId::new(i as u64 + 1),
            body: BlockBody::Agent(vec![Node::Embed(embed.clone())]),
        })
        .collect();
    let anchor_id = count as u64 + 100;
    let anchor_tag = marker(anchor_id);
    blocks.push(make_block(anchor_id, 0));
    let doc = ConversationDocument::from_parts(true, blocks, None, 1, Vec::new());

    let t0 = 1.000_f64;
    let dt = 0.020_f64;
    let max_empty_limit = LOADING_SHOW_DELAY_SECS + dt + 1e-6;
    let mut timelines: Vec<PictureTimeline> = (0..count).map(|_| PictureTimeline::default()).collect();
    let mut baseline_anchor_y: Option<f32> = None;
    let mut peak_in_flight = 0usize;
    let mut metrics = QueueRunMetrics {
        saw_queued_loading: false,
        saw_min_visible_hold: false,
    };

    for step in 0..600u32 {
        let t = t0 + f64::from(step) * dt;
        queue.lock().expect("queue").now_secs = t;
        let (shapes, _) = run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, t);

        assert!(
            cache.in_flight_count() <= MAX_IN_FLIGHT_DECODES,
            "count={count} dims={with_doc_dims} t={t:.3}: in_flight {} exceeded cap",
            cache.in_flight_count()
        );
        peak_in_flight = peak_in_flight.max(cache.in_flight_count());
        assert_eq!(
            cache.entry_count(),
            count,
            "count={count} dims={with_doc_dims} t={t:.3}: every visible picture must have a tracked entry (queued, not missing)"
        );

        if with_doc_dims {
            let y = anchor_find_text_y(&shapes, &anchor_tag).expect("anchor line below pictures");
            let expected = *baseline_anchor_y.get_or_insert(y);
            assert_exact_y(y, expected, &format!("count={count} step={step} t={t:.3}"));
        }

        let all_ready = check_batch_frame_states(
            &cache,
            &embeds,
            &mut timelines,
            &mut metrics,
            count,
            with_doc_dims,
            step,
            t0,
            t,
            max_empty_limit,
        );
        if all_ready && cache.in_flight_count() == 0 {
            let label = format!("count={count} dims={with_doc_dims}");
            assert_settled_idle_window(&ctx, &mut view, &doc, &mut cache, vp, t, &label);
            break;
        }
    }

    assert_batch_completed(
        &cache,
        &embeds,
        &timelines,
        &metrics,
        count,
        with_doc_dims,
        peak_in_flight,
        t0,
        max_empty_limit,
    );
}

#[allow(clippy::too_many_arguments)]
fn assert_batch_completed(
    cache: &ConversationImageCache,
    embeds: &[Embed],
    timelines: &[PictureTimeline],
    metrics: &QueueRunMetrics,
    count: usize,
    with_doc_dims: bool,
    peak_in_flight: usize,
    t0: f64,
    max_empty_limit: f64,
) {
    assert_eq!(
        peak_in_flight, MAX_IN_FLIGHT_DECODES,
        "count={count} dims={with_doc_dims}: test must saturate MAX_IN_FLIGHT_DECODES"
    );
    assert!(
        metrics.saw_queued_loading,
        "count={count} dims={with_doc_dims}: queued picture (>= 9th) must show Loading placeholder while waiting"
    );
    if with_doc_dims {
        assert!(
            metrics.saw_min_visible_hold,
            "count={count}: fast-finishing picture after 120 ms must exercise 250 ms minimum visible hold"
        );
    }
    for (i, (embed, tl)) in embeds.iter().zip(timelines).enumerate() {
        assert!(
            cache.has_uploaded_texture(&embed.asset),
            "count={count} dims={with_doc_dims} pic={i}: did not become Ready"
        );
        let first_loading = tl
            .first_loading_at
            .unwrap_or_else(|| panic!("count={count} dims={with_doc_dims} pic={i}: never showed Loading placeholder"));
        assert!(
            first_loading - t0 <= max_empty_limit,
            "count={count} dims={with_doc_dims} pic={i}: Loading appeared late at +{:.3} s",
            first_loading - t0
        );
        assert!(
            tl.first_ready_at.is_some(),
            "count={count} dims={with_doc_dims} pic={i}: never painted Ready"
        );
    }
}

#[test]
fn queued_pictures_with_dimensions_9_12_and_40_show_loading_hold_dwell_zero_shift_and_idle() {
    for count in [9usize, 12, 40] {
        assert_multi_picture_queue_case(count, true);
    }
}

#[test]
fn queued_pictures_without_dimensions_9_12_and_40_probe_queue_loading_dwell_anchor_and_ready() {
    for count in [9usize, 12, 40] {
        assert_multi_picture_queue_case(count, false);
    }

    // S3 scroll-anchor stability when unknown-size pictures above the visible
    // anchor grow from the fixed 188 pt placeholder to 1200x800 (448 pt) while
    // queued under a full probe budget.
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let (mut cache, queue) = make_timed_queue_cache(0.180, 0.180, [1200, 800]);
    let mut view = ConversationView::new(1300);
    let vp = Vec2::new(760.0, 520.0);
    warm_up_view(&ctx, &mut view, &mut cache, vp, 0.100);

    let mut blocks: Vec<Block> = (0..12u64)
        .map(|i| Block {
            id: BlockId::new(i + 1),
            body: BlockBody::Agent(vec![Node::Embed(image_embed(&format!("above-unk-{i:02}.png"), 0, 0))]),
        })
        .collect();
    for id in 20..=50u64 {
        blocks.push(make_block(id, 0));
    }
    let doc = ConversationDocument::from_parts(true, blocks, None, 1, Vec::new());

    // Position the scroll offset inside Block 20 (strictly below the 12th
    // unknown-size picture, keeping it in the 120 px top overscan band so its
    // probe resolves) while anchoring on a visible marker block below it.
    queue.lock().expect("queue").now_secs = 1.000;
    view.set_scroll_offset_y(0.0);
    let (shapes_init, _) = run_view_frame(&ctx, &mut view, &doc, &mut cache, Vec2::new(760.0, 3200.0), 1.0, 1.000);
    let block20_content_y =
        anchor_find_text_y(&shapes_init, &marker(20)).expect("block 20 y") - view.last_scroll_rect().min.y;
    view.set_scroll_offset_y(block20_content_y + 16.0);
    let (shapes0, _) = run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, 1.040);
    let (_, anchor_tag, expected_y) = pick_visible_marker(&shapes0, &doc, view.last_scroll_rect());
    let mut grew_above_anchor = false;
    for step in 1..=25u32 {
        let t = 1.040 + f64::from(step) * 0.040;
        queue.lock().expect("queue").now_secs = t;
        let (shapes, _) = run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, t);
        let actual_y = anchor_find_text_y(&shapes, &anchor_tag).expect("anchor visible");
        assert_exact_y(
            actual_y,
            expected_y,
            &format!("above-viewport unknown queue step {step}"),
        );
        if cache.known_size(&AssetRef::new("above-unk-11.png")) == Some([1200, 800]) {
            grew_above_anchor = true;
        }
    }
    assert!(
        grew_above_anchor,
        "above-anchor unknown-size picture must resolve its header size during the anchor check"
    );
}

#[test]
fn queued_pictures_repaint_bounds_normal_reduced_motion_and_offscreen() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let (mut cache, _script) = make_manual_cache();
    let mut view = ConversationView::new(1400);
    let vp = Vec2::new(760.0, 2400.0);
    warm_up_view(&ctx, &mut view, &mut cache, vp, 0.100);

    let embeds: Vec<Embed> = (0..12)
        .map(|i| image_embed(&format!("rep-{i:02}.png"), 120, 72))
        .collect();
    let pic_blocks: Vec<Block> = embeds
        .iter()
        .enumerate()
        .map(|(i, e)| Block {
            id: BlockId::new(i as u64 + 1),
            body: BlockBody::Agent(vec![Node::Embed(e.clone())]),
        })
        .collect();
    let doc = ConversationDocument::from_parts(true, pic_blocks.clone(), None, 1, Vec::new());

    // Pending (0..120 ms): wakes only at the remaining show delay, never faster.
    let (shapes0, d0) = run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, 1.000);
    assert_eq!(d0, Duration::from_millis(120));
    assert!(find_text_y(&shapes0, "Loading picture").is_none());

    let (_, d1) = run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, 1.060);
    assert_eq!(d1, Duration::from_millis(60));
    assert_eq!(cache.in_flight_count(), MAX_IN_FLIGHT_DECODES);

    // Past 120 ms (normal motion): all 12 (including queued 9..12) show shimmering
    // Loading placeholder and request repaints no faster than SHIMMER_REPAINT_INTERVAL.
    let (shapes2, d2) = run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, 1.120);
    assert_eq!(d2, SHIMMER_REPAINT_INTERVAL);
    assert!(find_text_y(&shapes2, "Loading picture · 120 × 72").is_some());
    for (i, embed) in embeds.iter().enumerate() {
        assert_eq!(
            cache.paint_state_for_embed(embed),
            ImageEmbedPaintState::Placeholder {
                known_size: Some([120, 72]),
                byte_len: None,
                visual: PlaceholderVisual::Loading { shimmer: true },
            },
            "pic {i} must show shimmering Loading at +120 ms"
        );
    }

    // Reduced motion: all 12 queued/decoding pictures show static Loading and request zero repaints.
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let (_, d_rm) = run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, 1.200);
    assert_eq!(d_rm, Duration::MAX, "reduced motion must request zero repaints");
    for (i, embed) in embeds.iter().enumerate() {
        assert_eq!(
            cache.paint_state_for_embed(embed),
            ImageEmbedPaintState::Placeholder {
                known_size: Some([120, 72]),
                byte_len: None,
                visual: PlaceholderVisual::Loading { shimmer: false },
            },
            "pic {i} must show static Loading under reduced motion"
        );
    }
    ctx.all_styles_mut(|s| s.animation_time = 0.2);

    // Off-screen and overscan-clipped queued pictures request zero repaints.
    let mut long_blocks = pic_blocks;
    for id in 20..=90u64 {
        long_blocks.push(Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!("Spacer line {id}."))])]),
        });
    }
    let long_doc = ConversationDocument::from_parts(true, long_blocks, None, 2, Vec::new());
    let small_vp = Vec2::new(760.0, 420.0);
    let _ = run_view_frame(&ctx, &mut view, &long_doc, &mut cache, small_vp, 1.0, 1.350);
    let small_metrics =
        crate::conversation_view::style::ConversationMetrics::for_view(small_vp.x, 1.0, ResolvedTheme::Dark);
    let pics_bottom =
        small_metrics.scroll_pad_top + view.virtual_list.slots()[11].y_start + view.virtual_list.slots()[11].height;
    let overscan_y = pics_bottom + 40.0;
    let offscreen_y = pics_bottom + small_metrics.overscan + 400.0;
    for (label, scroll_y, t_base) in [("offscreen", offscreen_y, 1.400), ("overscan", overscan_y, 2.200)] {
        view.set_scroll_offset_y(scroll_y);
        let _ = run_view_frame(&ctx, &mut view, &long_doc, &mut cache, small_vp, 1.0, t_base);
        let _ = run_view_frame(&ctx, &mut view, &long_doc, &mut cache, small_vp, 1.0, t_base + 0.2);
        let (_, d_off) = run_view_frame(&ctx, &mut view, &long_doc, &mut cache, small_vp, 1.0, t_base + 0.5);
        assert_eq!(
            d_off,
            Duration::MAX,
            "{label} queued pictures must request zero repaints"
        );
    }
}

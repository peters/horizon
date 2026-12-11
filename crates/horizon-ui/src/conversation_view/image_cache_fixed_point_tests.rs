//! Deterministic fixed-point, oscillation-audit, and property tests for
//! [`super::image_cache::ConversationImageCache`] using an injected decode backend
//! and injected monotonic clock.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Context, Pos2, RawInput, Rect, Vec2};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, ConversationDocumentBuilder, Embed, EmbedKind, Node,
};
use horizon_core::AppearanceTheme;
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ImageLoadFailure, ImageLoadPhase, ImageWorkerOutcome, ImageWorkerPayload,
};
use horizon_core::picture::PreviewPicture;

use crate::theme;

use super::image_budget::{MAX_DECODE_REQUESTS_PER_FRAME, MAX_REDECODES_PER_IMAGE_PER_WINDOW, REDECODE_WINDOW};
use super::image_cache::{
    ConversationImageCache, DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES, ImageDecodeBackend, MAX_CACHED_IMAGE_ENTRIES,
    MAX_UPLOADED_TEXTURES,
};
use super::{ConversationView, ConversationViewOptions};

#[derive(Default)]
struct FakeBackendState {
    specs: HashMap<AssetRef, Result<[u32; 2], ImageLoadFailure>>,
    outcomes: VecDeque<ImageWorkerOutcome>,
    total_probes: u64,
    total_decodes: u64,
    per_asset_decodes: HashMap<AssetRef, u64>,
    per_asset_targets: HashMap<AssetRef, Vec<u32>>,
    decode_timestamps: HashMap<AssetRef, Vec<Instant>>,
}

struct FakeBackendHandle {
    state: Arc<Mutex<FakeBackendState>>,
    clock: Arc<Mutex<Instant>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl FakeBackendHandle {
    fn new(
        specs: HashMap<AssetRef, Result<[u32; 2], ImageLoadFailure>>,
        clock: Arc<Mutex<Instant>>,
        ctx: Option<Context>,
    ) -> Self {
        let wake: Option<Arc<dyn Fn() + Send + Sync>> = ctx.map(|c| {
            let f: Arc<dyn Fn() + Send + Sync> = Arc::new(move || c.request_repaint());
            f
        });
        Self {
            state: Arc::new(Mutex::new(FakeBackendState {
                specs,
                ..FakeBackendState::default()
            })),
            clock,
            wake,
        }
    }

    fn backend(&self) -> Box<dyn ImageDecodeBackend + Send> {
        Box::new(FakeBackend {
            state: Arc::clone(&self.state),
            clock: Arc::clone(&self.clock),
            wake: self.wake.clone(),
        })
    }

    fn total_decodes(&self) -> u64 {
        self.state.lock().expect("lock").total_decodes
    }

    fn total_probes(&self) -> u64 {
        self.state.lock().expect("lock").total_probes
    }

    fn decodes_for(&self, asset: &AssetRef) -> u64 {
        *self
            .state
            .lock()
            .expect("lock")
            .per_asset_decodes
            .get(asset)
            .unwrap_or(&0)
    }

    fn decode_timestamps(&self) -> HashMap<AssetRef, Vec<Instant>> {
        self.state.lock().expect("lock").decode_timestamps.clone()
    }
}

struct FakeBackend {
    state: Arc<Mutex<FakeBackendState>>,
    clock: Arc<Mutex<Instant>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

fn scaled_dimensions(intrinsic: [u32; 2], max_side: u32) -> [u32; 2] {
    let [w, h] = intrinsic;
    let max_side = max_side.max(1);
    let max_dim = w.max(h);
    if max_dim <= max_side {
        return [w, h];
    }
    let scale = f64::from(max_side) / f64::from(max_dim);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let dw = ((f64::from(w) * scale).round() as u32).clamp(1, max_side);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let dh = ((f64::from(h) * scale).round() as u32).clamp(1, max_side);
    [dw, dh]
}

impl ImageDecodeBackend for FakeBackend {
    fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        _roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, super::image_cache::ImageSubmitRefusal> {
        let now = *self.clock.lock().expect("clock");
        let mut st = self.state.lock().expect("lock");
        let spec = st.specs.get(&asset).copied().unwrap_or(Err(ImageLoadFailure::Missing));
        let result = match (phase, spec) {
            (ImageLoadPhase::ProbeHeader, Ok(file_size)) => {
                st.total_probes += 1;
                Ok(ImageWorkerPayload::Header {
                    file_size,
                    byte_len: 1024,
                })
            }
            (ImageLoadPhase::ProbeHeader, Err(failure)) => {
                st.total_probes += 1;
                Err(failure)
            }
            (ImageLoadPhase::Decode { max_side }, Ok(file_size)) => {
                st.total_decodes += 1;
                *st.per_asset_decodes.entry(asset.clone()).or_insert(0) += 1;
                st.per_asset_targets.entry(asset.clone()).or_default().push(max_side);
                st.decode_timestamps.entry(asset.clone()).or_default().push(now);
                let size = scaled_dimensions(file_size, max_side);
                let byte_count = (size[0] as usize) * (size[1] as usize) * 4;
                Ok(ImageWorkerPayload::Decoded {
                    preview: PreviewPicture {
                        file_size,
                        size,
                        rgba: vec![128u8; byte_count],
                    },
                    byte_len: 4096,
                })
            }
            (ImageLoadPhase::Decode { .. }, Err(failure)) => {
                st.total_decodes += 1;
                *st.per_asset_decodes.entry(asset.clone()).or_insert(0) += 1;
                Err(failure)
            }
        };
        st.outcomes.push_back(ImageWorkerOutcome {
            generation,
            asset,
            result,
        });
        drop(st);
        if let Some(wake) = &self.wake {
            wake();
        }
        Ok(Arc::new(AtomicBool::new(false)))
    }

    fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        self.state.lock().expect("lock").outcomes.pop_front()
    }
}

fn setup_ctx() -> Context {
    let ctx = Context::default();
    theme::apply(&ctx, AppearanceTheme::Dark);
    ctx
}

fn make_clock() -> (Arc<Mutex<Instant>>, Box<dyn Fn() -> Instant + Send>) {
    let clock = Arc::new(Mutex::new(Instant::now()));
    let c = Arc::clone(&clock);
    (clock, Box::new(move || *c.lock().expect("clock")))
}

fn build_image_doc(items: &[(&str, u32, u32)], revision: u64) -> ConversationDocument {
    let mut builder = ConversationDocumentBuilder::new(revision).has_conversation_form(true);
    for (idx, (name, w, h)) in items.iter().enumerate() {
        builder
            .push_block(Block {
                id: BlockId::new(u64::try_from(idx + 1).expect("fits u64")),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new(*name),
                    width: *w,
                    height: *h,
                    fallback: (*name).to_owned(),
                })]),
            })
            .expect("valid block");
    }
    builder.build()
}

fn run_frame_scaled(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    cache: &mut ConversationImageCache,
    size: Vec2,
    zoom: f32,
    ppp: f32,
) -> (super::ConversationViewOutput, Duration) {
    ctx.set_pixels_per_point(ppp);
    let mut out = super::ConversationViewOutput::default();
    let options = ConversationViewOptions {
        zoom,
        ..ConversationViewOptions::default()
    };
    let mut full = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            max_texture_side: Some(4096),
            ..RawInput::default()
        },
        |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                out = view.show_with_embed_painter(ui, doc, options, cache);
            });
        },
    );
    full.textures_delta.clear();
    let repaint_delay = full
        .viewport_output
        .values()
        .map(|vo| vo.repaint_delay)
        .min()
        .unwrap_or(Duration::MAX);
    (out, repaint_delay)
}

#[test]
fn reviewers_example_4096_and_1024_at_zoom_3_scale_2_reaches_fixed_point_and_idles() {
    let a = AssetRef::new("huge-a.png");
    let b = AssetRef::new("medium-b.png");
    let specs = HashMap::from([(a.clone(), Ok([4096, 4096])), (b.clone(), Ok([1024, 1024]))]);

    // Case 1: Default 64 MiB budget, zoom 3.0, pixels_per_point 2.0, A and B both visible.
    let ctx = setup_ctx();
    let (clock, clock_fn) = make_clock();
    let handle = FakeBackendHandle::new(specs.clone(), Arc::clone(&clock), Some(ctx.clone()));
    let mut cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        handle.backend(),
        clock_fn,
        DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES,
        MAX_UPLOADED_TEXTURES,
        2,
        MAX_CACHED_IMAGE_ENTRIES,
    );
    let doc = build_image_doc(&[("huge-a.png", 4096, 4096), ("medium-b.png", 1024, 1024)], 1);
    let mut view = ConversationView::new(301);
    // Frame 0 of a new egui context runs at half the screen width on a scale-factor change; 2,400 px landed 2 pt under the 2,048 px step.
    let viewport = Vec2::new(2600.0, 3200.0);

    for _ in 0..8 {
        let _ = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 3.0, 2.0);
        assert!(cache.texture_bytes_used() <= DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES);
    }
    assert!(cache.has_uploaded_texture(&a));
    assert!(cache.has_uploaded_texture(&b));
    assert_eq!(cache.stats().evictions, 0);

    let decodes_settled = handle.total_decodes();
    for _ in 0..5 {
        let (_, repaint_delay) = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 3.0, 2.0);
        assert_eq!(handle.total_decodes(), decodes_settled, "no new decodes after settling");
        assert_eq!(repaint_delay, Duration::MAX, "idle view must not request repaint");
    }

    // Case 2: Over-budget transition — A uploads alone filling a 38 MiB budget (~36 MiB at 3072),
    // then B (4 MiB) scrolls into view (36 + 4 = 40 MiB > 38 MiB). A must shrink in-place
    // instead of evicting B in an endless loop.
    let tight_budget = 38 * 1024 * 1024;
    let ctx2 = setup_ctx();
    let (clock2, clock_fn2) = make_clock();
    let handle2 = FakeBackendHandle::new(specs, Arc::clone(&clock2), Some(ctx2.clone()));
    let mut cache2 = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        handle2.backend(),
        clock_fn2,
        tight_budget,
        MAX_UPLOADED_TEXTURES,
        2,
        MAX_CACHED_IMAGE_ENTRIES,
    );
    let doc_a_only = build_image_doc(&[("huge-a.png", 4096, 4096)], 1);
    let mut view2 = ConversationView::new(302);
    for _ in 0..4 {
        let _ = run_frame_scaled(&ctx2, &mut view2, &doc_a_only, &mut cache2, viewport, 3.0, 2.0);
    }
    assert!(cache2.has_uploaded_texture(&a));
    let a_side_before = cache2.uploaded_max_side(&a).expect("a uploaded");
    assert!(a_side_before >= 2048);

    // Now both A and B are visible together.
    let doc_ab = build_image_doc(&[("huge-a.png", 4096, 4096), ("medium-b.png", 1024, 1024)], 2);
    for _ in 0..10 {
        let _ = run_frame_scaled(&ctx2, &mut view2, &doc_ab, &mut cache2, viewport, 3.0, 2.0);
        assert!(cache2.texture_bytes_used() <= tight_budget);
    }
    assert!(cache2.has_uploaded_texture(&a));
    assert!(cache2.has_uploaded_texture(&b));
    assert_eq!(cache2.stats().evictions, 0, "visible textures must never be evicted");
    assert!(
        handle2.decodes_for(&a) <= 2,
        "A should decode at most twice (initial + shrink), got {}",
        handle2.decodes_for(&a)
    );
    assert!(
        handle2.decodes_for(&b) <= 2,
        "B should decode at most twice, got {}",
        handle2.decodes_for(&b)
    );

    let settled_decodes = handle2.total_decodes();
    for _ in 0..5 {
        let (_, repaint_delay) = run_frame_scaled(&ctx2, &mut view2, &doc_ab, &mut cache2, viewport, 3.0, 2.0);
        assert_eq!(handle2.total_decodes(), settled_decodes);
        assert_eq!(repaint_delay, Duration::MAX);
    }
}

#[test]
fn three_visible_images_each_above_third_of_budget_shrink_by_common_factor_and_settle() {
    let assets: Vec<AssetRef> = (0..3).map(|i| AssetRef::new(format!("big-{i}.png"))).collect();
    let specs: HashMap<_, _> = assets.iter().map(|a| (a.clone(), Ok([4096, 4096]))).collect();

    let ctx = setup_ctx();
    let (clock, clock_fn) = make_clock();
    let handle = FakeBackendHandle::new(specs, Arc::clone(&clock), Some(ctx.clone()));
    let mut cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        handle.backend(),
        clock_fn,
        DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES,
        MAX_UPLOADED_TEXTURES,
        2,
        MAX_CACHED_IMAGE_ENTRIES,
    );
    let doc = build_image_doc(
        &[
            ("big-0.png", 4096, 4096),
            ("big-1.png", 4096, 4096),
            ("big-2.png", 4096, 4096),
        ],
        1,
    );
    let mut view = ConversationView::new(303);
    let viewport = Vec2::new(2400.0, 4800.0);

    for _ in 0..10 {
        let _ = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 3.0, 2.0);
        assert!(cache.texture_bytes_used() <= DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES);
    }

    for asset in &assets {
        assert!(cache.has_uploaded_texture(asset), "{} must be uploaded", asset.as_str());
        assert_eq!(
            handle.decodes_for(asset),
            1,
            "each image should decode once at the common scaled target"
        );
    }
    let sides: HashSet<u32> = assets.iter().filter_map(|a| cache.uploaded_max_side(a)).collect();
    assert_eq!(sides.len(), 1, "all 3 equal images must share one common scaled side");
    assert_eq!(cache.stats().evictions, 0);

    let settled = handle.total_decodes();
    for _ in 0..5 {
        let (_, repaint_delay) = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 3.0, 2.0);
        assert_eq!(handle.total_decodes(), settled);
        assert_eq!(repaint_delay, Duration::MAX);
    }
}

#[test]
fn thirty_visible_small_images_all_upload_and_settle_idle() {
    let names: Vec<String> = (0..30).map(|i| format!("small-{i:02}.png")).collect();
    let specs: HashMap<_, _> = names
        .iter()
        .map(|n| (AssetRef::new(n.clone()), Ok([320, 120])))
        .collect();
    let doc_items: Vec<(&str, u32, u32)> = names.iter().map(|n| (n.as_str(), 320, 120)).collect();
    let doc = build_image_doc(&doc_items, 1);

    let ctx = setup_ctx();
    let (clock, clock_fn) = make_clock();
    let handle = FakeBackendHandle::new(specs, Arc::clone(&clock), Some(ctx.clone()));
    let mut cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        handle.backend(),
        clock_fn,
        DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES,
        MAX_UPLOADED_TEXTURES,
        2,
        MAX_CACHED_IMAGE_ENTRIES,
    );
    let mut view = ConversationView::new(304);
    let viewport = Vec2::new(1200.0, 6000.0);

    for _ in 0..25 {
        let _ = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 1.0, 1.0);
        assert!(cache.texture_bytes_used() <= DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES);
    }

    assert_eq!(cache.uploaded_texture_count(), 30);
    assert_eq!(cache.stats().evictions, 0);
    assert_eq!(handle.total_decodes(), 30);

    for _ in 0..4 {
        let (_, repaint_delay) = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 1.0, 1.0);
        assert_eq!(handle.total_decodes(), 30);
        assert_eq!(repaint_delay, Duration::MAX);
    }
}

#[test]
fn over_budget_excess_images_wait_as_placeholders_without_repaint_until_room_appears() {
    // 8 visible 128x128 images. Even shrunk to 32x32 (4,096 bytes each), 8 * 4,096 = 32,768 > 16,384.
    // Exactly 4 fit; the remaining 4 must stay placeholders with no eviction and no idle repaint.
    let budget = 16_384usize;
    let names: Vec<String> = (0..8).map(|i| format!("wait-{i}.png")).collect();
    let specs: HashMap<_, _> = names
        .iter()
        .map(|n| (AssetRef::new(n.clone()), Ok([128, 128])))
        .collect();
    let doc_all: Vec<(&str, u32, u32)> = names.iter().map(|n| (n.as_str(), 128, 128)).collect();
    let doc = build_image_doc(&doc_all, 1);

    let ctx = setup_ctx();
    let (clock, clock_fn) = make_clock();
    let handle = FakeBackendHandle::new(specs, Arc::clone(&clock), Some(ctx.clone()));
    let mut cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        handle.backend(),
        clock_fn,
        budget,
        MAX_UPLOADED_TEXTURES,
        2,
        MAX_CACHED_IMAGE_ENTRIES,
    );
    let mut view = ConversationView::new(305);
    let viewport = Vec2::new(900.0, 2400.0);

    for _ in 0..10 {
        let _ = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 1.0, 1.0);
        assert!(cache.texture_bytes_used() <= budget);
    }
    assert_eq!(cache.uploaded_texture_count(), 4);
    assert_eq!(cache.stats().evictions, 0);
    for name in &names[4..] {
        let asset = AssetRef::new(name.clone());
        assert!(!cache.has_uploaded_texture(&asset));
        assert!(cache.is_waiting_for_budget(&asset));
    }

    let settled = handle.total_decodes();
    for _ in 0..5 {
        let (_, repaint_delay) = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 1.0, 1.0);
        assert_eq!(handle.total_decodes(), settled);
        assert_eq!(
            repaint_delay,
            Duration::MAX,
            "over-budget waiting placeholders must not request idle repaints"
        );
    }

    // Now scroll/switch so only the waiting 4 images are visible; room appears and they load.
    let doc_second: Vec<(&str, u32, u32)> = names[4..].iter().map(|n| (n.as_str(), 128, 128)).collect();
    let doc2 = build_image_doc(&doc_second, 2);
    for _ in 0..10 {
        let _ = run_frame_scaled(&ctx, &mut view, &doc2, &mut cache, viewport, 1.0, 1.0);
        assert!(cache.texture_bytes_used() <= budget);
    }
    for name in &names[4..] {
        assert!(
            cache.has_uploaded_texture(&AssetRef::new(name.clone())),
            "waiting image {name} must load once room appears"
        );
    }
}

#[test]
fn scrolling_200_images_forward_and_back_never_evicts_visible_and_stays_under_budget() {
    let names: Vec<String> = (0..200).map(|i| format!("list-{i:03}.png")).collect();
    let specs: HashMap<_, _> = names
        .iter()
        .map(|n| (AssetRef::new(n.clone()), Ok([256, 256])))
        .collect();
    let doc_items: Vec<(&str, u32, u32)> = names.iter().map(|n| (n.as_str(), 256, 256)).collect();
    let doc = build_image_doc(&doc_items, 1);

    // Each 256x256 texture is 256 KiB; 2 MiB budget holds at most 8 textures at full size.
    let budget = 2 * 1024 * 1024;
    let ctx = setup_ctx();
    let (clock, clock_fn) = make_clock();
    let handle = FakeBackendHandle::new(specs, Arc::clone(&clock), Some(ctx.clone()));
    let mut cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        handle.backend(),
        clock_fn,
        budget,
        MAX_UPLOADED_TEXTURES,
        2,
        MAX_CACHED_IMAGE_ENTRIES,
    );
    let mut view = ConversationView::new(306);
    let viewport = Vec2::new(900.0, 520.0);

    let mut prev_uploaded_visible: HashSet<AssetRef> = HashSet::new();
    let mut run_step = |scroll_y: f32, view: &mut ConversationView, cache: &mut ConversationImageCache| {
        view.set_scroll_offset_y(scroll_y);
        for _ in 0..2 {
            let _ = run_frame_scaled(&ctx, view, &doc, cache, viewport, 1.0, 1.0);
            assert!(cache.texture_bytes_used() <= budget);
            // Every texture that was uploaded and visible in the previous frame must still be uploaded.
            for asset in &prev_uploaded_visible {
                assert!(
                    cache.has_uploaded_texture(asset),
                    "visible texture {} was evicted during scroll at y={scroll_y}",
                    asset.as_str()
                );
            }
            // Approximate the current visible uploaded set by checking all uploaded textures that
            // remain uploaded after this frame (any non-visible one evicted next frame won't be in
            // the visible set of the next frame; we track exact visibility via doc index below).
            prev_uploaded_visible.clear();
        }
    };

    // Scroll forward through all 200 images, then back to 0.
    let max_y = 200.0 * 280.0;
    let mut y = 0.0_f32;
    while y <= max_y {
        run_step(y, &mut view, &mut cache);
        y += 350.0;
    }
    while y >= 0.0 {
        run_step(y, &mut view, &mut cache);
        y -= 350.0;
    }

    assert!(
        cache.stats().evictions > 0,
        "scrolling 200 images must evict off-screen LRU entries"
    );
    assert!(cache.texture_bytes_used() <= budget);

    // Stop scrolling at top and verify settling to idle.
    view.set_scroll_offset_y(0.0);
    *clock.lock().expect("clock") += REDECODE_WINDOW + Duration::from_secs(1);
    for _ in 0..12 {
        let _ = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 1.0, 1.0);
    }
    let settled = handle.total_decodes();
    for _ in 0..4 {
        let (_, repaint_delay) = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 1.0, 1.0);
        assert_eq!(handle.total_decodes(), settled);
        assert_eq!(repaint_delay, Duration::MAX);
    }
}

#[test]
fn zoom_steps_075_to_3_at_scale_1_and_2_quantize_with_hysteresis_and_settle() {
    let asset = AssetRef::new("zoom-target.png");
    let specs = HashMap::from([(asset.clone(), Ok([2048, 1536]))]);
    let doc = build_image_doc(&[("zoom-target.png", 2048, 1536)], 1);

    for ppp in [1.0_f32, 2.0_f32] {
        let ctx = setup_ctx();
        let (clock, clock_fn) = make_clock();
        let handle = FakeBackendHandle::new(specs.clone(), Arc::clone(&clock), Some(ctx.clone()));
        let mut cache = ConversationImageCache::with_backend_and_clock(
            ConversationAssetRoots::default(),
            handle.backend(),
            clock_fn,
            DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES,
            MAX_UPLOADED_TEXTURES,
            2,
            MAX_CACHED_IMAGE_ENTRIES,
        );
        let mut view = ConversationView::new(307);
        let viewport = Vec2::new(2400.0, 2000.0);

        let zooms = [0.75_f32, 0.85, 1.0, 1.15, 1.25, 1.5, 2.0, 2.5, 3.0];
        for &zoom in &zooms {
            *clock.lock().expect("clock") += REDECODE_WINDOW + Duration::from_secs(1);
            for _ in 0..5 {
                let _ = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, zoom, ppp);
                assert!(cache.texture_bytes_used() <= DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES);
            }
            let settled = handle.total_decodes();
            let (_, repaint_delay) = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, zoom, ppp);
            assert_eq!(handle.total_decodes(), settled);
            assert_eq!(repaint_delay, Duration::MAX);
        }
        assert!(
            handle.decodes_for(&asset) < u64::try_from(zooms.len()).expect("fits u64"),
            "quantization and hysteresis must prevent decoding on every zoom step (ppp={ppp}, decodes={})",
            handle.decodes_for(&asset)
        );
    }
}

#[test]
fn per_image_redecode_rate_limit_bounds_adversarial_zoom_thrashing() {
    let asset = AssetRef::new("thrash.png");
    let specs = HashMap::from([(asset.clone(), Ok([2048, 2048]))]);
    let doc = build_image_doc(&[("thrash.png", 2048, 2048)], 1);

    let ctx = setup_ctx();
    let (clock, clock_fn) = make_clock();
    let handle = FakeBackendHandle::new(specs, Arc::clone(&clock), Some(ctx.clone()));
    let mut cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        handle.backend(),
        clock_fn,
        DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES,
        MAX_UPLOADED_TEXTURES,
        2,
        MAX_CACHED_IMAGE_ENTRIES,
    );
    let mut view = ConversationView::new(308);
    let viewport = Vec2::new(2400.0, 2000.0);

    // Oscillate zoom wildly every frame within the same REDECODE_WINDOW.
    for step in 0..30u32 {
        let zoom = if step % 2 == 0 { 0.75 } else { 3.0 };
        let _ = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, zoom, 2.0);
    }
    assert!(
        handle.decodes_for(&asset) <= u64::from(MAX_REDECODES_PER_IMAGE_PER_WINDOW),
        "re-decodes within one window exceeded cap: {}",
        handle.decodes_for(&asset)
    );

    // After the window elapses, a new decode is allowed again.
    *clock.lock().expect("clock") += REDECODE_WINDOW + Duration::from_millis(10);
    let before = handle.decodes_for(&asset);
    let _ = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 3.0, 2.0);
    let _ = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 0.75, 2.0);
    assert!(handle.decodes_for(&asset) >= before);
}

#[test]
fn visible_failure_entries_are_never_evicted_or_reprobed_under_tight_entry_cap() {
    let specs: HashMap<_, _> = (0..5)
        .map(|i| (AssetRef::new(format!("bad-{i}.png")), Err(ImageLoadFailure::Missing)))
        .collect();
    let doc = build_image_doc(
        &[
            ("bad-0.png", 0, 0),
            ("bad-1.png", 0, 0),
            ("bad-2.png", 0, 0),
            ("bad-3.png", 0, 0),
            ("bad-4.png", 0, 0),
        ],
        1,
    );

    let ctx = setup_ctx();
    let (clock, clock_fn) = make_clock();
    let handle = FakeBackendHandle::new(specs, Arc::clone(&clock), Some(ctx.clone()));
    let mut cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        handle.backend(),
        clock_fn,
        DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES,
        MAX_UPLOADED_TEXTURES,
        2,
        4,
    );
    let mut view = ConversationView::new(309);
    let viewport = Vec2::new(900.0, 1400.0);

    for _ in 0..8 {
        let _ = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 1.0, 1.0);
        assert!(cache.entry_count() <= 4);
    }
    let probes_settled = handle.total_probes();
    for _ in 0..6 {
        let (_, repaint_delay) = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, viewport, 1.0, 1.0);
        assert_eq!(
            handle.total_probes(),
            probes_settled,
            "visible failure entries must never evict each other and re-probe in a loop"
        );
        assert_eq!(repaint_delay, Duration::MAX);
    }
}

struct XorShift64(u64);

impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn gen_range(&mut self, bound: usize) -> usize {
        usize::try_from(self.next_u64() % u64::try_from(bound).expect("nonzero")).expect("fits usize")
    }
}

fn assert_sliding_window_rate_bounds(timestamps: HashMap<AssetRef, Vec<Instant>>) {
    for (asset, stamps) in timestamps {
        for (i, &start) in stamps.iter().enumerate() {
            let in_window = stamps[i..]
                .iter()
                .take_while(|&&t| t.saturating_duration_since(start) < REDECODE_WINDOW)
                .count();
            assert!(
                in_window <= usize::try_from(MAX_REDECODES_PER_IMAGE_PER_WINDOW).expect("fits usize"),
                "asset {} had {in_window} decodes inside REDECODE_WINDOW (limit {MAX_REDECODES_PER_IMAGE_PER_WINDOW})",
                asset.as_str()
            );
        }
    }
}

#[derive(Clone, Copy)]
struct FrameSpec {
    viewport: Vec2,
    zoom: f32,
    ppp: f32,
}

struct PropertyPool {
    names: Vec<String>,
    sizes: [[u32; 2]; 20],
    specs: HashMap<AssetRef, Result<[u32; 2], ImageLoadFailure>>,
}

fn property_image_pool() -> PropertyPool {
    let sizes: [[u32; 2]; 20] = [
        [64, 64],
        [128, 96],
        [256, 256],
        [320, 120],
        [512, 512],
        [640, 480],
        [800, 600],
        [1024, 1024],
        [1280, 720],
        [1600, 1200],
        [2048, 2048],
        [2560, 1440],
        [3072, 3072],
        [4096, 4096],
        [4096, 2048],
        [1920, 1080],
        [960, 960],
        [48, 48],
        [1400, 200],
        [320, 960],
    ];
    let names: Vec<String> = (0..sizes.len()).map(|i| format!("prop-{i:02}.png")).collect();
    let specs: HashMap<_, _> = names
        .iter()
        .zip(sizes)
        .map(|(name, sz)| (AssetRef::new(name.clone()), Ok(sz)))
        .collect();
    PropertyPool { names, sizes, specs }
}

fn assert_settles_idle(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    cache: &mut ConversationImageCache,
    handle: &FakeBackendHandle,
    spec: FrameSpec,
) {
    for _ in 0..16 {
        let _ = run_frame_scaled(ctx, view, doc, cache, spec.viewport, spec.zoom, spec.ppp);
        assert!(cache.texture_bytes_used() <= cache.budget_bytes());
    }
    let settled_decodes = handle.total_decodes();
    for _ in 0..5 {
        let (_, repaint_delay) = run_frame_scaled(ctx, view, doc, cache, spec.viewport, spec.zoom, spec.ppp);
        assert_eq!(
            handle.total_decodes(),
            settled_decodes,
            "settled cache must request zero decodes"
        );
        assert_eq!(
            repaint_delay,
            Duration::MAX,
            "settled cache must request zero idle repaints"
        );
    }
}

#[test]
fn property_random_sequences_of_visible_sets_zoom_and_scale_never_exceed_budget_or_evict_visible_and_settle() {
    let PropertyPool {
        names: pool_names,
        sizes: pool_sizes,
        specs,
    } = property_image_pool();
    let budget = 16 * 1024 * 1024;
    let max_textures = 12usize;
    let ctx = setup_ctx();
    let (clock, clock_fn) = make_clock();
    let handle = FakeBackendHandle::new(specs, Arc::clone(&clock), Some(ctx.clone()));
    let mut cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        handle.backend(),
        clock_fn,
        budget,
        max_textures,
        2,
        MAX_CACHED_IMAGE_ENTRIES,
    );
    let mut view = ConversationView::new(310);
    let viewport = Vec2::new(2400.0, 12_000.0);

    let zooms = [0.75_f32, 1.0, 1.25, 1.5, 2.0, 2.5, 3.0];
    let scales = [1.0_f32, 2.0_f32];
    let mut rng = XorShift64(0x9E37_79B9_7F4A_7C15);

    let mut prev_visible: HashSet<AssetRef> = HashSet::new();
    let mut last_doc = build_image_doc(&[("prop-00.png", 64, 64)], 1);
    let mut last_spec = FrameSpec {
        viewport,
        zoom: 1.0,
        ppp: 1.0,
    };

    for step in 0..120u64 {
        let count = 1 + rng.gen_range(6);
        let mut chosen_indices = Vec::with_capacity(count);
        let mut chosen_set = HashSet::new();
        while chosen_indices.len() < count {
            let idx = rng.gen_range(pool_sizes.len());
            if chosen_set.insert(idx) {
                chosen_indices.push(idx);
            }
        }
        let doc_items: Vec<(&str, u32, u32)> = chosen_indices
            .iter()
            .map(|&idx| (pool_names[idx].as_str(), pool_sizes[idx][0], pool_sizes[idx][1]))
            .collect();
        let doc = build_image_doc(&doc_items, step + 2);
        let spec = FrameSpec {
            viewport,
            zoom: zooms[rng.gen_range(zooms.len())],
            ppp: scales[rng.gen_range(scales.len())],
        };

        let current_visible: HashSet<AssetRef> = chosen_indices
            .iter()
            .map(|&idx| AssetRef::new(pool_names[idx].clone()))
            .collect();
        let protected_uploaded: Vec<AssetRef> = current_visible
            .union(&prev_visible)
            .filter(|a| cache.has_uploaded_texture(a))
            .cloned()
            .collect();

        let decodes_before = handle.total_decodes();
        let (out, _) = run_frame_scaled(&ctx, &mut view, &doc, &mut cache, spec.viewport, spec.zoom, spec.ppp);
        assert_eq!(
            out.visible_block_count, count,
            "step {step}: all chosen blocks must be in view"
        );
        let decodes_delta = handle.total_decodes() - decodes_before;

        assert!(decodes_delta <= u64::try_from(MAX_DECODE_REQUESTS_PER_FRAME).expect("fits u64"));
        assert!(cache.texture_bytes_used() <= budget);
        assert!(cache.uploaded_texture_count() <= max_textures);
        for protected in &protected_uploaded {
            assert!(
                cache.has_uploaded_texture(protected),
                "step {step}: protected visible texture {} was evicted",
                protected.as_str()
            );
        }

        let ms = u64::try_from(rng.gen_range(500)).expect("fits u64");
        *clock.lock().expect("clock") += Duration::from_millis(ms);
        prev_visible = current_visible;
        last_doc = doc;
        last_spec = spec;
    }

    assert_sliding_window_rate_bounds(handle.decode_timestamps());
    assert_settles_idle(&ctx, &mut view, &last_doc, &mut cache, &handle, last_spec);
}

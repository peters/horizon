//! Deterministic tests for S8 picture placeholders: exact height equality across
//! estimate, probe, placeholder, and decoded picture (wide, narrow, wider-than-
//! column, tiny, unknown size, nested containers, cache-known size, and zooms);
//! F13 phase mapping; shimmer cadence and offscreen/idle/reduced-motion repaint
//! gating; stepped-clock 120 ms / 250 ms anti-flash gate; dual-theme rendering;
//! and WCAG AA contrast.

mod guessed_picture;
mod queued_and_audit;
mod reserved_box;

use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::epaint::{ClippedShape, Shape};
use egui::{Color32, Context, CornerRadius, Pos2, RawInput, Rect, TextureId, Vec2, ViewportId};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, EmbedKind, ListItem, Node,
};
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ImageLoadFailure, ImageLoadPhase, ImageWorkerOutcome, ImageWorkerPayload,
};
use horizon_core::picture::PreviewPicture;

use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::{self, ResolvedTheme};

use super::embed::{
    EMBED_CARD_RADIUS, EMBED_FRAME_BORDER_WIDTH, IMAGE_CAPTION_HEIGHT, ImageEmbedPaintState, PlaceholderVisual,
    SHIMMER_PERIOD_SECS, SHIMMER_REPAINT_INTERVAL, SKELETON_SHIMMER_MAX_BLEND, SKELETON_SHIMMER_MIN_BLEND,
    SKELETON_STATIC_BLEND, image_embed_total_height, loading_placeholder_caption, measure_image_embed_height,
    paint_image_embed, shimmer_fill,
};
use super::image_cache::{
    ConversationImageCache, ImageDecodeBackend, LOADING_MIN_VISIBLE_SECS, LOADING_SHOW_DELAY_SECS, LoadingGateOutput,
    PlaceholderLoadingGate,
};
use super::style::ConversationMetrics;
use super::tests::plain;
use super::viewport::block_layout_cache_key;
use super::virtual_list::VirtualListState;
use super::{ConversationView, ConversationViewOptions, EmbedPainter};

#[derive(Default)]
struct ManualScript {
    outcomes: VecDeque<ImageWorkerOutcome>,
}

struct ManualBackend(Arc<Mutex<ManualScript>>);

impl ImageDecodeBackend for ManualBackend {
    fn submit(
        &self,
        _generation: u64,
        _asset: AssetRef,
        _roots: ConversationAssetRoots,
        _phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, super::image_cache::ImageSubmitRefusal> {
        Ok(Arc::new(AtomicBool::new(false)))
    }

    fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        self.0.lock().expect("manual script").outcomes.pop_front()
    }
}

fn make_manual_cache_with_budget(budget_bytes: usize) -> (ConversationImageCache, Arc<Mutex<ManualScript>>) {
    let script = Arc::new(Mutex::new(ManualScript::default()));
    let clock = Instant::now();
    let cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        Box::new(ManualBackend(Arc::clone(&script))),
        Box::new(move || clock),
        budget_bytes,
        64,
        2,
        256,
    );
    (cache, script)
}

fn make_manual_cache() -> (ConversationImageCache, Arc<Mutex<ManualScript>>) {
    make_manual_cache_with_budget(64 * 1024 * 1024)
}

fn push_outcome(script: &Arc<Mutex<ManualScript>>, asset: &str, result: Result<ImageWorkerPayload, ImageLoadFailure>) {
    script.lock().expect("script").outcomes.push_back(ImageWorkerOutcome {
        generation: 1,
        asset: AssetRef::new(asset),
        result,
    });
}

fn decoded_payload(file_size: [u32; 2]) -> ImageWorkerPayload {
    ImageWorkerPayload::Decoded {
        preview: PreviewPicture {
            file_size,
            size: [8, 8],
            rgba: vec![120; 8 * 8 * 4],
        },
        byte_len: 12_345,
    }
}

fn image_embed(name: &str, width: u32, height: u32) -> Embed {
    Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new(name),
        width,
        height,
        fallback: format!("Chart {name}"),
    }
}

fn doc_with_picture_and_below(embed: Embed, revision: u64) -> ConversationDocument {
    ConversationDocument::from_parts(
        true,
        vec![
            Block {
                id: BlockId::new(1),
                body: BlockBody::Agent(vec![Node::Embed(embed)]),
            },
            Block {
                id: BlockId::new(2),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain("BELOW_PICTURE_ANCHOR_LINE")])]),
            },
        ],
        None,
        revision,
        Vec::new(),
    )
}

fn warm_up_view(ctx: &Context, view: &mut ConversationView, cache: &mut ConversationImageCache, size: Vec2, t0: f64) {
    let intro = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId::new(100),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain("Harbour session ready.")])]),
        }],
        None,
        0,
        Vec::new(),
    );
    let mut delay = Duration::ZERO;
    for step in 0..6 {
        delay = run_view_frame(ctx, view, &intro, cache, size, 1.0, t0 + f64::from(step) * 0.15).1;
        if delay == Duration::MAX {
            return;
        }
    }
    assert_eq!(
        delay,
        Duration::MAX,
        "warm-up failed (causes={:?})",
        ctx.repaint_causes()
    );
}

fn run_view_frame(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    painter: &mut dyn EmbedPainter,
    size: Vec2,
    zoom: f32,
    time_secs: f64,
) -> (Vec<ClippedShape>, Duration) {
    let options = ConversationViewOptions {
        zoom,
        ..ConversationViewOptions::default()
    };
    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(time_secs),
                predicted_dt: 1.0 / 60.0,
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = view.show_with_embed_painter(ui, doc, options, painter);
                });
            },
        )
        .discard_textures();
    let delay = full
        .viewport_output
        .get(&ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay);
    (full.shapes, delay)
}

fn collect_texts_with_colors(shapes: &[ClippedShape]) -> Vec<(String, Rect, Color32)> {
    fn visit(shape: &Shape, out: &mut Vec<(String, Rect, Color32)>) {
        match shape {
            Shape::Text(text) => {
                let color = text
                    .galley
                    .job
                    .sections
                    .first()
                    .map_or(text.fallback_color, |s| s.format.color);
                out.push((
                    text.galley.text().to_owned(),
                    text.galley.rect.translate(text.pos.to_vec2()),
                    color,
                ));
            }
            Shape::Vec(children) => {
                for child in children {
                    visit(child, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        visit(&clipped.shape, &mut out);
    }
    out
}

fn collect_rects(shapes: &[ClippedShape]) -> Vec<(Rect, CornerRadius, Color32, egui::Stroke)> {
    fn visit(shape: &Shape, out: &mut Vec<(Rect, CornerRadius, Color32, egui::Stroke)>) {
        match shape {
            Shape::Rect(r) => out.push((r.rect, r.corner_radius, r.fill, r.stroke)),
            Shape::Vec(children) => {
                for child in children {
                    visit(child, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        visit(&clipped.shape, &mut out);
    }
    out
}

fn find_text_y(shapes: &[ClippedShape], needle: &str) -> Option<f32> {
    collect_texts_with_colors(shapes)
        .into_iter()
        .find(|(text, _, _)| text.contains(needle))
        .map(|(_, rect, _)| rect.min.y)
}

fn measure_direct_painted_height(
    ctx: &Context,
    embed: &Embed,
    col_w: f32,
    metrics: &ConversationMetrics,
    state: ImageEmbedPaintState,
) -> (f32, f32) {
    let (mut measured_h, mut painted_h) = (0.0_f32, 0.0_f32);
    let _ = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(col_w + 100.0, 2000.0))),
                time: Some(1.0),
                ..RawInput::default()
            },
            |ui| {
                measured_h = measure_image_embed_height(ui, embed, col_w, metrics, state);
                painted_h = ui
                    .vertical(|ui| {
                        ui.set_width(col_w);
                        let _ = paint_image_embed(ui, BlockId::new(1), embed, col_w, metrics, state);
                    })
                    .response
                    .rect
                    .height();
            },
        )
        .discard_textures();
    (measured_h, painted_h)
}

fn assert_known_size_case(ctx: &Context, label: &str, dims: [u32; 2], viewport_w: f32, zoom: f32) {
    let [w, h] = dims;
    let metrics = ConversationMetrics::for_view(viewport_w, zoom, ResolvedTheme::Dark);
    let col_w = metrics.column_width;
    let embed = image_embed("tide-chart.png", w, h);
    let doc = doc_with_picture_and_below(embed.clone(), 1);

    let mut vlist = VirtualListState::default();
    let inputs = block_layout_cache_key(BlockId::new(0), 0, col_w, 1.0, false, true, &metrics).inputs;
    vlist.sync_document(&doc, inputs, false, &metrics);
    let est_h = vlist.slots()[0].height;
    assert_eq!(est_h, image_embed_total_height(Some(dims), col_w, &metrics), "{label}");

    let states = [
        ImageEmbedPaintState::Placeholder {
            known_size: Some(dims),
            byte_len: Some(12_345),
            visual: PlaceholderVisual::AntiFlashDelay,
        },
        ImageEmbedPaintState::Placeholder {
            known_size: Some(dims),
            byte_len: Some(12_345),
            visual: PlaceholderVisual::Static,
        },
        ImageEmbedPaintState::Placeholder {
            known_size: Some(dims),
            byte_len: Some(12_345),
            visual: PlaceholderVisual::Loading { shimmer: true },
        },
        ImageEmbedPaintState::Placeholder {
            known_size: Some(dims),
            byte_len: Some(12_345),
            visual: PlaceholderVisual::Loading { shimmer: false },
        },
        ImageEmbedPaintState::Ready {
            texture_id: TextureId::default(),
            file_size: dims,
            byte_len: Some(12_345),
            standard_box: false,
        },
    ];
    for state in states {
        let (measured_h, painted_h) = measure_direct_painted_height(ctx, &embed, col_w, &metrics, state);
        assert_eq!((measured_h, painted_h), (est_h, est_h), "{label}: {state:?}");
    }

    // End-to-end: anti-flash -> loading -> decoded shifts line below by exact 0.0 px.
    let (mut cache, script) = make_manual_cache();
    let mut view = ConversationView::new(100);
    let vp = Vec2::new(viewport_w, 1800.0);
    let y_delay = find_text_y(
        &run_view_frame(ctx, &mut view, &doc, &mut cache, vp, zoom, 1.0).0,
        "BELOW_PICTURE_ANCHOR_LINE",
    )
    .expect("delay y");
    let y_load = find_text_y(
        &run_view_frame(ctx, &mut view, &doc, &mut cache, vp, zoom, 1.2).0,
        "BELOW_PICTURE_ANCHOR_LINE",
    )
    .expect("load y");
    push_outcome(&script, "tide-chart.png", Ok(decoded_payload(dims)));
    let _ = run_view_frame(ctx, &mut view, &doc, &mut cache, vp, zoom, 1.6);
    let y_ready = find_text_y(
        &run_view_frame(ctx, &mut view, &doc, &mut cache, vp, zoom, 1.65).0,
        "BELOW_PICTURE_ANCHOR_LINE",
    )
    .expect("ready y");
    assert_eq!((y_delay, y_load), (y_ready, y_ready), "{label}: below line shifted");
}

fn assert_nested_container_heights(ctx: &Context) {
    let view_w = 476.0_f32;
    let metrics = ConversationMetrics::for_view(view_w, 1.0, ResolvedTheme::Dark);
    let col_w = metrics.column_width;
    let containers: [(&str, BlockBody); 4] = [
        (
            "person_bubble",
            BlockBody::Person(vec![Node::Embed(image_embed("p.png", 1200, 800))]),
        ),
        (
            "quote",
            BlockBody::Agent(vec![Node::Quote(vec![Node::Embed(image_embed("q.png", 1200, 800))])]),
        ),
        (
            "unordered_list",
            BlockBody::Agent(vec![Node::List {
                ordered: false,
                start: 1,
                items: vec![ListItem {
                    task: None,
                    nodes: vec![Node::Embed(image_embed("ul.png", 1200, 800))],
                }],
            }]),
        ),
        (
            "task_list",
            BlockBody::Agent(vec![Node::List {
                ordered: false,
                start: 1,
                items: vec![ListItem {
                    task: Some(false),
                    nodes: vec![Node::Embed(image_embed("t.png", 1200, 800))],
                }],
            }]),
        ),
    ];
    for (name, body) in containers {
        let doc = ConversationDocument::from_parts(
            true,
            vec![Block {
                id: BlockId::new(1),
                body,
            }],
            None,
            1,
            Vec::new(),
        );
        let mut vlist = VirtualListState::default();
        let inputs = block_layout_cache_key(BlockId::new(0), 0, col_w, 1.0, false, true, &metrics).inputs;
        vlist.sync_document(&doc, inputs, false, &metrics);
        let est_h = vlist.slots()[0].height;
        let mut view = ConversationView::new(200);
        let _ = ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(view_w, 1200.0))),
                    time: Some(1.0),
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                        let out = view.show(ui, &doc, ConversationViewOptions::default());
                        assert_eq!(out.total_height, est_h, "{name}: estimate vs painted height");
                    });
                },
            )
            .discard_textures();
    }
}

#[test]
fn known_size_height_equality_exact_across_widths_sizes_zooms_and_containers() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();

    let cases: &[(&str, [u32; 2], f32, f32)] = &[
        ("wide_640x320_z1", [640, 320], 900.0, 1.0),
        ("wide_1200x800_z1", [1200, 800], 900.0, 1.0),
        ("wide_800x400_z1", [800, 400], 900.0, 1.0),
        ("narrow_1200x800_z1", [1200, 800], 384.0, 1.0),
        ("narrow_640x320_z1", [640, 320], 384.0, 1.0),
        ("wider_than_col_wide_1600x600_z1", [1600, 600], 900.0, 1.0),
        ("wider_than_col_narrow_1600x600_z1", [1600, 600], 384.0, 1.0),
        ("tiny_wide_32x24_z1", [32, 24], 900.0, 1.0),
        ("tiny_narrow_32x24_z1", [32, 24], 384.0, 1.0),
        ("wide_1200x800_z1.5", [1200, 800], 1200.0, 1.5),
        ("narrow_1200x800_z1.5", [1200, 800], 484.0, 1.5),
        ("narrow_1200x800_z0.75", [1200, 800], 360.0, 0.75),
        ("wide_1200x800_z2", [1200, 800], 1600.0, 2.0),
    ];

    for &(label, dims, viewport_w, zoom) in cases {
        assert_known_size_case(&ctx, label, dims, viewport_w, zoom);
    }
    assert_nested_container_heights(&ctx);
}

#[test]
fn cache_known_size_feeds_estimate_after_header_probe_and_panel_resize() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let (mut cache, script) = make_manual_cache();
    let mut view = ConversationView::new(301);

    let doc = doc_with_picture_and_below(image_embed("probed.png", 0, 0), 1);
    let _ = run_view_frame(&ctx, &mut view, &doc, &mut cache, Vec2::new(900.0, 1000.0), 1.0, 1.0);
    push_outcome(
        &script,
        "probed.png",
        Ok(ImageWorkerPayload::Header {
            file_size: [1200, 800],
            byte_len: 8_000,
        }),
    );
    let _ = run_view_frame(&ctx, &mut view, &doc, &mut cache, Vec2::new(900.0, 1000.0), 1.0, 1.05);
    assert_eq!(cache.known_size(&AssetRef::new("probed.png")), Some([1200, 800]));

    let metrics = ConversationMetrics::for_view(384.0, 1.0, ResolvedTheme::Dark);
    let mut vlist = VirtualListState::default();
    let inputs = block_layout_cache_key(BlockId::new(0), 0, metrics.column_width, 1.0, false, true, &metrics).inputs;
    vlist.sync_document_with_embed_sizes(&doc, inputs, false, &metrics, |asset| cache.known_size(asset));
    assert_eq!(
        vlist.slots()[0].height,
        image_embed_total_height(Some([1200, 800]), metrics.column_width, &metrics)
    );

    let narrow_vp = Vec2::new(384.0, 1000.0);
    let y_before = find_text_y(
        &run_view_frame(&ctx, &mut view, &doc, &mut cache, narrow_vp, 1.0, 1.25).0,
        "BELOW_PICTURE_ANCHOR_LINE",
    )
    .expect("before");
    push_outcome(&script, "probed.png", Ok(decoded_payload([1200, 800])));
    let _ = run_view_frame(&ctx, &mut view, &doc, &mut cache, narrow_vp, 1.0, 1.70);
    let y_after = find_text_y(
        &run_view_frame(&ctx, &mut view, &doc, &mut cache, narrow_vp, 1.0, 1.75).0,
        "BELOW_PICTURE_ANCHOR_LINE",
    )
    .expect("after");
    assert_eq!(y_before, y_after, "probed narrow picture must have 0 px decode shift");
}

#[test]
fn unknown_size_picture_uses_fixed_placeholder_with_bounded_shift_and_zero_anchor_drift() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let metrics = super::metrics_for_test(1.0, ResolvedTheme::Dark);
    let fixed_h =
        160.0 * metrics.picture_scale + (IMAGE_CAPTION_HEIGHT * metrics.zoom).round() + EMBED_FRAME_BORDER_WIDTH * 2.0;

    for (col_w, dims) in [(720.0, [1200, 800]), (344.0, [1200, 800]), (720.0, [32, 24])] {
        assert_eq!(image_embed_total_height(None, col_w, &metrics), fixed_h);
        let shift = image_embed_total_height(Some(dims), col_w, &metrics) - fixed_h;
        assert!((-96.0..=260.0).contains(&shift), "shift {shift} outside [-96, +260]");
    }

    let (mut cache, script) = make_manual_cache();
    let mut blocks = vec![Block {
        id: BlockId::new(1),
        body: BlockBody::Agent(vec![Node::Embed(image_embed("unknown-above.png", 0, 0))]),
    }];
    for id in 2..=30u64 {
        blocks.push(Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                "ANCHOR_ROW_{id:02}: steady."
            ))])]),
        });
    }
    let doc = ConversationDocument::from_parts(true, blocks, None, 1, Vec::new());
    let mut view = ConversationView::new(302);
    let vp = Vec2::new(760.0, 320.0);
    let _ = run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, 1.0);
    view.set_scroll_offset_y(256.5);
    let y_before = find_text_y(
        &run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, 1.05).0,
        "ANCHOR_ROW_05",
    )
    .expect("anchor before");
    push_outcome(&script, "unknown-above.png", Ok(decoded_payload([1200, 800])));
    let y_after = find_text_y(
        &run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, 1.10).0,
        "ANCHOR_ROW_05",
    )
    .expect("anchor after");
    assert_eq!(
        y_before, y_after,
        "unknown-size growth above viewport must not drift anchor"
    );
}

#[test]
fn anti_flash_gate_stepped_clock_enforces_120ms_delay_and_250ms_dwell() {
    let mut gate = PlaceholderLoadingGate::default();
    let out = |visible, next_wake| LoadingGateOutput { visible, next_wake };

    // Fast load (< 120 ms) never shows and idles with zero wake.
    assert_eq!(
        gate.update(true, 1.000, false),
        out(false, Some(Duration::from_secs_f64(LOADING_SHOW_DELAY_SECS)))
    );
    assert_eq!(
        gate.update(true, 1.100, false),
        out(false, Some(Duration::from_millis(20)))
    );
    assert_eq!(gate.update(false, 1.115, false), out(false, None));
    assert!(!gate.is_visible());

    // Load crossing 120 ms becomes visible and dwells at least 250 ms with one-shot wake.
    let _ = gate.update(true, 5.000, false);
    assert_eq!(
        gate.update(true, 5.120, false),
        out(true, Some(SHIMMER_REPAINT_INTERVAL))
    );
    assert!(gate.is_visible());
    assert_eq!(
        gate.update(false, 5.150, false),
        out(true, Some(Duration::from_millis(220)))
    );
    assert_eq!(
        gate.update(false, 5.350, false),
        out(true, Some(Duration::from_millis(20)))
    );
    assert_eq!(
        gate.update(false, 5.120 + LOADING_MIN_VISIBLE_SECS, false),
        out(false, None)
    );
    assert!(!gate.is_visible());

    // Reduced motion keeps 120 ms / 250 ms gate with zero shimmer repaints.
    let _ = gate.update(true, 10.000, true);
    assert_eq!(gate.update(true, 10.120, true), out(true, None));
    assert_eq!(gate.update(true, 10.500, true), out(true, None));
    assert_eq!(gate.update(false, 10.500, true), out(false, None));
}

#[test]
fn shimmer_repaints_only_when_loading_and_visible_and_respects_reduced_motion() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let (mut cache, script) = make_manual_cache();
    let mut view = ConversationView::new(303);
    let vp = Vec2::new(760.0, 500.0);

    warm_up_view(&ctx, &mut view, &mut cache, vp, 0.100);
    let embed = image_embed("shimmer.png", 640, 320);
    let doc = doc_with_picture_and_below(embed.clone(), 1);

    let (shapes0, delay0) = run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, 1.000);
    assert_eq!(delay0, Duration::from_millis(120), "causes={:?}", ctx.repaint_causes());
    assert!(find_text_y(&shapes0, "Loading picture").is_none());

    let (shapes1, delay1) = run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, 1.120);
    assert_eq!(delay1, SHIMMER_REPAINT_INTERVAL);
    assert!(find_text_y(&shapes1, "Loading picture · 640 × 320").is_some());
    assert!(matches!(
        cache.paint_state_for_embed(&embed),
        ImageEmbedPaintState::Placeholder {
            visual: PlaceholderVisual::Loading { shimmer: true },
            ..
        }
    ));
    assert_eq!(
        run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, 1.160).1,
        SHIMMER_REPAINT_INTERVAL
    );

    // Reduced motion: static loading caption and zero shimmer repaints.
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let (shapes_rm, delay_rm) = run_view_frame(&ctx, &mut view, &doc, &mut cache, vp, 1.0, 1.200);
    assert_eq!(delay_rm, Duration::MAX);
    assert!(find_text_y(&shapes_rm, "Loading picture · 640 × 320").is_some());
    assert!(matches!(
        cache.paint_state_for_embed(&embed),
        ImageEmbedPaintState::Placeholder {
            visual: PlaceholderVisual::Loading { shimmer: false },
            ..
        }
    ));
    ctx.all_styles_mut(|s| s.animation_time = 0.2);

    // Off-screen and overscan-clipped loading pictures request zero repaints.
    let mut long_blocks = vec![Block {
        id: BlockId::new(1),
        body: BlockBody::Agent(vec![Node::Embed(embed.clone())]),
    }];
    for id in 2..=60u64 {
        long_blocks.push(Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!("Spacer paragraph {id}."))])]),
        });
    }
    let long_doc = ConversationDocument::from_parts(true, long_blocks, None, 2, Vec::new());
    for (label, scroll_y, t_base) in [("offscreen", 900.0, 1.300), ("overscan", 410.0, 1.800)] {
        view.set_scroll_offset_y(scroll_y);
        let _ = run_view_frame(&ctx, &mut view, &long_doc, &mut cache, vp, 1.0, t_base);
        let _ = run_view_frame(&ctx, &mut view, &long_doc, &mut cache, vp, 1.0, t_base + 0.2);
        let delay = run_view_frame(&ctx, &mut view, &long_doc, &mut cache, vp, 1.0, t_base + 0.4).1;
        assert_eq!(delay, Duration::MAX, "{label} causes={:?}", ctx.repaint_causes());
    }

    // Return to top -> shimmer resumes -> Ready settles to zero repaints.
    view.set_scroll_offset_y(0.0);
    let _ = run_view_frame(&ctx, &mut view, &long_doc, &mut cache, vp, 1.0, 2.400);
    assert_eq!(
        run_view_frame(&ctx, &mut view, &long_doc, &mut cache, vp, 1.0, 2.550).1,
        SHIMMER_REPAINT_INTERVAL
    );
    push_outcome(&script, "shimmer.png", Ok(decoded_payload([640, 320])));
    let _ = run_view_frame(&ctx, &mut view, &long_doc, &mut cache, vp, 1.0, 2.900);
    let _ = run_view_frame(&ctx, &mut view, &long_doc, &mut cache, vp, 1.0, 3.100);
    assert_eq!(
        run_view_frame(&ctx, &mut view, &long_doc, &mut cache, vp, 1.0, 3.300).1,
        Duration::MAX
    );

    assert_non_loading_states_request_zero_repaints(&ctx, vp);
}

fn assert_non_loading_states_request_zero_repaints(ctx: &Context, vp: Vec2) {
    // Failed (Missing / Refused / TooLarge / DecodeError) and WaitingForBudget request zero repaints.
    for (idx, failure) in [
        ImageLoadFailure::Missing,
        ImageLoadFailure::Refused,
        ImageLoadFailure::TooLarge,
        ImageLoadFailure::DecodeError,
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("fail-{idx}.png");
        let (mut fcache, fscript) = make_manual_cache();
        let mut fview = ConversationView::new(400 + idx as u64);
        warm_up_view(ctx, &mut fview, &mut fcache, vp, 0.100);
        let fdoc = doc_with_picture_and_below(image_embed(&name, 640, 320), 1);
        let _ = run_view_frame(ctx, &mut fview, &fdoc, &mut fcache, vp, 1.0, 1.000);
        push_outcome(&fscript, &name, Err(failure));
        let _ = run_view_frame(ctx, &mut fview, &fdoc, &mut fcache, vp, 1.0, 1.200);
        let _ = run_view_frame(ctx, &mut fview, &fdoc, &mut fcache, vp, 1.0, 1.450);
        let before = fcache.stats().repaint_requests;
        let delay = run_view_frame(ctx, &mut fview, &fdoc, &mut fcache, vp, 1.0, 1.700).1;
        assert_eq!(
            (fcache.stats().repaint_requests, delay),
            (before, Duration::MAX),
            "{failure:?}"
        );
    }

    let (mut ob_cache, _) = make_manual_cache_with_budget(1);
    let mut ob_view = ConversationView::new(450);
    warm_up_view(ctx, &mut ob_view, &mut ob_cache, vp, 0.100);
    let ob_doc = doc_with_picture_and_below(image_embed("overbudget.png", 640, 320), 1);
    let _ = run_view_frame(ctx, &mut ob_view, &ob_doc, &mut ob_cache, vp, 1.0, 1.000);
    let before_ob = ob_cache.stats().repaint_requests;
    let delay_ob = run_view_frame(ctx, &mut ob_view, &ob_doc, &mut ob_cache, vp, 1.0, 1.500).1;
    assert_eq!(
        (ob_cache.stats().repaint_requests, delay_ob),
        (before_ob, Duration::MAX)
    );
}

#[test]
fn shimmer_wave_period_is_1400ms_and_static_under_reduced_motion() {
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let at_start = shimmer_fill(0.0, false);
        let at_half = shimmer_fill(SHIMMER_PERIOD_SECS * 0.5, false);
        assert_eq!(
            at_start,
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), SKELETON_SHIMMER_MIN_BLEND)
        );
        assert_eq!(
            at_half,
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), SKELETON_SHIMMER_MAX_BLEND)
        );
        assert_eq!(at_start, shimmer_fill(SHIMMER_PERIOD_SECS, false));
        assert_ne!(at_start, at_half);
        assert_eq!(
            shimmer_fill(0.0, true),
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), SKELETON_STATIC_BLEND)
        );
        assert_eq!(shimmer_fill(0.0, true), shimmer_fill(SHIMMER_PERIOD_SECS * 0.5, true));
    }
}

#[test]
fn placeholder_renders_approved_design_in_both_themes_with_wcag_aa_contrast() {
    let ctx = Context::default();
    let embed = image_embed("tide-chart.png", 640, 320);

    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let metrics = super::metrics_for_test(1.0, resolved);
        let (fg_soft, fg_dim) = (theme::FG_SOFT(), theme::FG_DIM());

        for (name, bg) in [
            ("BG_ELEVATED", theme::BG_ELEVATED()),
            ("PANEL_BG_ALT", theme::PANEL_BG_ALT()),
            ("skeleton_min", shimmer_fill(0.0, false)),
            ("skeleton_static", shimmer_fill(0.0, true)),
            ("skeleton_peak", shimmer_fill(SHIMMER_PERIOD_SECS * 0.5, false)),
        ] {
            let soft = theme::contrast_ratio(fg_soft, bg);
            assert!(soft >= 4.5, "{resolved:?} FG_SOFT on {name}: {soft:.2}:1");
            if resolved == ResolvedTheme::Light {
                let dim = theme::contrast_ratio(fg_dim, bg);
                assert!(dim < 4.5, "Light FG_DIM on {name}: {dim:.2}:1");
            }
        }

        let full = ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 600.0))),
                    time: Some(SHIMMER_PERIOD_SECS * 0.5),
                    ..RawInput::default()
                },
                |ui| {
                    let _ = paint_image_embed(
                        ui,
                        BlockId::new(1),
                        &embed,
                        680.0,
                        &metrics,
                        ImageEmbedPaintState::Placeholder {
                            known_size: Some([640, 320]),
                            byte_len: Some(42_000),
                            visual: PlaceholderVisual::Loading { shimmer: true },
                        },
                    );
                },
            )
            .discard_textures();

        let texts = collect_texts_with_colors(&full.shapes);
        assert_eq!(
            texts
                .iter()
                .find(|(t, _, _)| t == "Loading picture · 640 × 320")
                .expect("caption")
                .2,
            fg_soft
        );
        assert_eq!(
            texts
                .iter()
                .find(|(t, _, _)| t.contains("tide-chart.png") && t.contains("640 × 320"))
                .expect("bar")
                .2,
            fg_soft
        );

        let rects = collect_rects(&full.shapes);
        let r8 = super::style::scale_u8(EMBED_CARD_RADIUS, metrics.zoom);
        assert!(rects.iter().any(|(_, r, f, s)| *r == CornerRadius::same(r8)
            && *f == theme::BG_ELEVATED()
            && s.color == theme::BORDER_SUBTLE()));
        let peak = shimmer_fill(SHIMMER_PERIOD_SECS * 0.5, false);
        assert!(rects.iter().any(|(_, r, f, _)| *r
            == CornerRadius {
                nw: r8,
                ne: r8,
                sw: 0,
                se: 0
            }
            && *f == peak));
        assert_eq!(loading_placeholder_caption(None), "Loading picture");
        assert_eq!(
            loading_placeholder_caption(Some([640, 320])),
            "Loading picture · 640 × 320"
        );
    }
}

#[test]
fn end_to_end_anti_flash_fast_load_dwell_and_header_to_decode_handoff() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = Context::default();
    let vp = Vec2::new(760.0, 500.0);

    // Case A: Fast load (< 120 ms) never shows loading caption and settles to Ready.
    let (mut cache, script) = make_manual_cache();
    let mut view = ConversationView::new(501);
    warm_up_view(&ctx, &mut view, &mut cache, vp, 0.100);
    let embed_a = image_embed("fast.png", 640, 320);
    let doc_a = doc_with_picture_and_below(embed_a.clone(), 1);
    let (s0, d0) = run_view_frame(&ctx, &mut view, &doc_a, &mut cache, vp, 1.0, 1.000);
    assert_eq!(d0, Duration::from_millis(120));
    assert!(find_text_y(&s0, "Loading picture").is_none());
    push_outcome(&script, "fast.png", Ok(decoded_payload([640, 320])));
    let _ = run_view_frame(&ctx, &mut view, &doc_a, &mut cache, vp, 1.0, 1.080);
    let repaints_a = cache.stats().repaint_requests;
    let (s_ready, _) = run_view_frame(&ctx, &mut view, &doc_a, &mut cache, vp, 1.0, 1.090);
    assert!(find_text_y(&s_ready, "Loading picture").is_none());
    assert!(matches!(
        cache.paint_state_for_embed(&embed_a),
        ImageEmbedPaintState::Ready {
            file_size: [640, 320],
            ..
        }
    ));
    assert_eq!(cache.stats().repaint_requests, repaints_a);
    assert_eq!(
        run_view_frame(&ctx, &mut view, &doc_a, &mut cache, vp, 1.0, 1.300).1,
        Duration::MAX
    );

    // Case B: Medium load crossing 120 ms holds placeholder through 250 ms dwell with one-shot wake.
    let (mut cache, script) = make_manual_cache();
    let mut view = ConversationView::new(502);
    warm_up_view(&ctx, &mut view, &mut cache, vp, 1.100);
    let embed_b = image_embed("medium.png", 640, 320);
    let doc_b = doc_with_picture_and_below(embed_b.clone(), 1);
    let _ = run_view_frame(&ctx, &mut view, &doc_b, &mut cache, vp, 1.0, 2.000);
    let (s_show, d_show) = run_view_frame(&ctx, &mut view, &doc_b, &mut cache, vp, 1.0, 2.120);
    assert!(find_text_y(&s_show, "Loading picture · 640 × 320").is_some());
    assert_eq!(d_show, SHIMMER_REPAINT_INTERVAL);
    push_outcome(&script, "medium.png", Ok(decoded_payload([640, 320])));
    assert_eq!(
        run_view_frame(&ctx, &mut view, &doc_b, &mut cache, vp, 1.0, 2.150).1,
        Duration::from_millis(220)
    );
    assert!(cache.has_uploaded_texture(&embed_b.asset));
    let (s_mid, d_mid) = run_view_frame(&ctx, &mut view, &doc_b, &mut cache, vp, 1.0, 2.300);
    assert!(find_text_y(&s_mid, "Loading picture · 640 × 320").is_some());
    assert_eq!(d_mid, Duration::from_millis(70));
    let (s_done, d_done) = run_view_frame(&ctx, &mut view, &doc_b, &mut cache, vp, 1.0, 2.370);
    assert!(find_text_y(&s_done, "Loading picture").is_none());
    assert!(matches!(
        cache.paint_state_for_embed(&embed_b),
        ImageEmbedPaintState::Ready {
            file_size: [640, 320],
            ..
        }
    ));
    assert_eq!(d_done, Duration::MAX);

    // Case C: Probing -> Header -> Decoding handoff keeps loading skeleton without flicker.
    let (mut cache, script) = make_manual_cache();
    let mut view = ConversationView::new(503);
    warm_up_view(&ctx, &mut view, &mut cache, vp, 2.100);
    let doc_c = doc_with_picture_and_below(image_embed("probe-handoff.png", 0, 0), 1);
    let _ = run_view_frame(&ctx, &mut view, &doc_c, &mut cache, vp, 1.0, 3.000);
    let (s_probe, d_probe) = run_view_frame(&ctx, &mut view, &doc_c, &mut cache, vp, 1.0, 3.130);
    assert!(find_text_y(&s_probe, "Loading picture").is_some());
    assert_eq!(d_probe, SHIMMER_REPAINT_INTERVAL);
    push_outcome(
        &script,
        "probe-handoff.png",
        Ok(ImageWorkerPayload::Header {
            file_size: [640, 320],
            byte_len: 9_000,
        }),
    );
    let (s_ho, d_ho) = run_view_frame(&ctx, &mut view, &doc_c, &mut cache, vp, 1.0, 3.500);
    assert!(find_text_y(&s_ho, "Loading picture · 640 × 320").is_some());
    assert_eq!(d_ho, SHIMMER_REPAINT_INTERVAL);
}

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, ConversationDocumentBuilder, Embed, EmbedKind, Node,
};
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ImageLoadFailure, ImageLoadPhase, ImageWorkerOutcome, ImageWorkerPayload,
};
use horizon_core::picture::PreviewPicture;

use super::embed::{
    EmbedOpenPolicy, ImageEmbedPaintState, UnavailableEmbedPainter, embed_failure_label, embed_open_disabled_reason,
    paint_image_embed_with_policy, paint_unknown_embed_with_policy,
};
use super::image_cache::{
    ConversationImageCache, ImageDecodeBackend, ImageSubmitRefusal, MAX_MISSING_REPROBES,
    MAX_SELF_SCHEDULED_TRANSIENT_RETRIES, PlaceholderVisual, missing_reprobe_interval,
};
use super::style::ConversationMetrics;
use super::{ConversationAction, ConversationView, ConversationViewOptions, ConversationViewOutput, EmbedPainter};

fn setup_ctx() -> Context {
    let ctx = Context::default();
    let mut out = ctx.run_ui(RawInput::default(), |_| {});
    out.textures_delta.clear();
    ctx
}

fn raw_input(size: Vec2) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        ..RawInput::default()
    }
}

fn single_image_doc(asset: &AssetRef, width: u32, height: u32) -> ConversationDocument {
    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    builder
        .push_block(Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: asset.clone(),
                width,
                height,
                fallback: asset.as_str().to_owned(),
            })]),
        })
        .expect("valid block");
    builder.build()
}

fn run_frame_with_output(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    painter: &mut dyn EmbedPainter,
    viewport: Vec2,
) -> (ConversationViewOutput, egui::FullOutput) {
    let mut out = ConversationViewOutput::default();
    let mut full = ctx.run_ui(raw_input(viewport), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            out = view.show_with_embed_painter(ui, doc, ConversationViewOptions::default(), painter);
        });
    });
    full.textures_delta.clear();
    (out, full)
}

fn collect_painted_text(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack: Vec<&Shape> = shapes.iter().map(|s| &s.shape).collect();
    while let Some(shape) = stack.pop() {
        match shape {
            Shape::Text(text) => out.push(text.galley.text().to_owned()),
            Shape::Vec(children) => stack.extend(children.iter()),
            _ => {}
        }
    }
    out
}

fn assert_idle_repaint_delay(full: &egui::FullOutput, context: &str) {
    let delay = full
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay);
    assert!(delay >= Duration::from_secs(60), "{context}: got {delay:?}");
}

struct ScriptedBackend {
    accept_submits: AtomicBool,
    refusal: Mutex<ImageSubmitRefusal>,
    submits: AtomicUsize,
    outcomes: Mutex<VecDeque<ImageWorkerOutcome>>,
}

impl ScriptedBackend {
    fn new(accept_submits: bool, refusal_reason: ImageLoadFailure) -> Arc<Self> {
        Self::with_refusal(accept_submits, ImageSubmitRefusal::Final(refusal_reason))
    }

    fn with_refusal(accept_submits: bool, refusal: ImageSubmitRefusal) -> Arc<Self> {
        Arc::new(Self {
            accept_submits: AtomicBool::new(accept_submits),
            refusal: Mutex::new(refusal),
            submits: AtomicUsize::new(0),
            outcomes: Mutex::new(VecDeque::new()),
        })
    }

    fn push_outcome(&self, outcome: ImageWorkerOutcome) {
        self.outcomes.lock().expect("outcomes").push_back(outcome);
    }

    fn submit_count(&self) -> usize {
        self.submits.load(Ordering::SeqCst)
    }
}

struct ScriptedBackendHandle(Arc<ScriptedBackend>);

impl ImageDecodeBackend for ScriptedBackendHandle {
    fn submit(
        &self,
        _generation: u64,
        _asset: AssetRef,
        _roots: ConversationAssetRoots,
        _phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, ImageSubmitRefusal> {
        if !self.0.accept_submits.load(Ordering::SeqCst) {
            return Err(*self.0.refusal.lock().expect("refusal"));
        }
        self.0.submits.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(AtomicBool::new(false)))
    }

    fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        self.0.outcomes.lock().expect("outcomes").pop_front()
    }
}

fn synthetic_preview_4x4() -> PreviewPicture {
    PreviewPicture {
        file_size: [4, 4],
        size: [4, 4],
        rgba: vec![200u8; 4 * 4 * 4],
    }
}

fn scripted_cache(backend: &Arc<ScriptedBackend>, clock: &Arc<Mutex<Instant>>) -> ConversationImageCache {
    let clock_clone = Arc::clone(clock);
    ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        Box::new(ScriptedBackendHandle(Arc::clone(backend))),
        Box::new(move || *clock_clone.lock().expect("clock")),
        64 * 1024 * 1024,
        16,
        2,
        64,
    )
}

fn assert_exhausted_transient_recovers_on_wake(ctx: &Context, clock: &Arc<Mutex<Instant>>, viewport: Vec2) {
    let asset = AssetRef::new("busy-clip.gif");
    let embed = Embed {
        kind: EmbedKind::Image,
        asset: asset.clone(),
        width: 0,
        height: 0,
        fallback: "busy-clip.gif".to_owned(),
    };
    let doc = single_image_doc(&asset, 0, 0);
    let backend = ScriptedBackend::new(true, ImageLoadFailure::RequestRefused);
    let mut cache = scripted_cache(&backend, clock);
    let mut view = ConversationView::new(9301);

    for attempt in 1..=MAX_SELF_SCHEDULED_TRANSIENT_RETRIES {
        let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
        backend.push_outcome(ImageWorkerOutcome {
            generation: 1,
            asset: asset.clone(),
            result: Err(ImageLoadFailure::Transient),
        });
        let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
        if attempt < MAX_SELF_SCHEDULED_TRANSIENT_RETRIES {
            *clock.lock().expect("clock") += missing_reprobe_interval(attempt) + Duration::from_secs(1);
        }
    }
    assert_eq!(
        cache.paint_state_for_embed(&embed),
        ImageEmbedPaintState::Failed(ImageLoadFailure::Transient),
        "exhausted transient retries must paint Failed(Transient), never bare Static placeholder"
    );
    let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    let (_, rest_out) = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    let labels = collect_painted_text(&rest_out.shapes);
    assert!(
        labels.iter().any(|t| t.contains("Picture not loaded: home is busy")),
        "resting exhausted card must show typed busy reason, got {labels:?}"
    );
    assert_idle_repaint_delay(&rest_out, "exhausted card at rest must request zero repaints");

    cache.wake_transient_retries();
    let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    backend.push_outcome(ImageWorkerOutcome {
        generation: 1,
        asset: asset.clone(),
        result: Ok(ImageWorkerPayload::Decoded {
            preview: synthetic_preview_4x4(),
            byte_len: 128,
        }),
    });
    let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    assert!(
        cache.has_uploaded_texture(&asset),
        "a later successful request after wake must replace the failed row"
    );
}

fn assert_refused_submit_recovers_on_scroll_back(ctx: &Context, clock: &Arc<Mutex<Instant>>, viewport: Vec2) {
    let asset = AssetRef::new("refused-clip.gif");
    let embed = Embed {
        kind: EmbedKind::Image,
        asset: asset.clone(),
        width: 0,
        height: 0,
        fallback: "refused-clip.gif".to_owned(),
    };
    let doc = single_image_doc(&asset, 0, 0);
    let empty_doc = ConversationDocumentBuilder::new(2).has_conversation_form(true).build();
    let backend = ScriptedBackend::new(false, ImageLoadFailure::RequestRefused);
    let mut cache = scripted_cache(&backend, clock);
    let mut view = ConversationView::new(9302);

    let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    assert_eq!(
        cache.paint_state_for_embed(&embed),
        ImageEmbedPaintState::Failed(ImageLoadFailure::RequestRefused)
    );
    let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    let (_, refused_out) = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    let refused_text = collect_painted_text(&refused_out.shapes);
    assert!(
        refused_text
            .iter()
            .any(|t| t.contains("Picture not loaded: request refused")),
        "refused submit must render typed reason, got {refused_text:?}"
    );
    assert_idle_repaint_delay(&refused_out, "refused submit at rest must request zero repaints");

    let _ = run_frame_with_output(ctx, &mut view, &empty_doc, &mut cache, viewport);
    backend.accept_submits.store(true, Ordering::SeqCst);
    let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    backend.push_outcome(ImageWorkerOutcome {
        generation: 1,
        asset: asset.clone(),
        result: Ok(ImageWorkerPayload::Decoded {
            preview: synthetic_preview_4x4(),
            byte_len: 128,
        }),
    });
    let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    assert!(cache.has_uploaded_texture(&asset));
}

#[test]
fn typed_failure_labels_and_resting_states_cover_every_reason_with_zero_idle_repaints() {
    let expected_labels: [(ImageLoadFailure, &str, bool); 8] = [
        (ImageLoadFailure::Missing, "Image unavailable", false),
        (ImageLoadFailure::Refused, "Image unavailable", false),
        (ImageLoadFailure::TooLarge, "Image too large", true),
        (ImageLoadFailure::DecodeError, "Could not decode image", true),
        (ImageLoadFailure::Transient, "Picture not loaded: home is busy", false),
        (
            ImageLoadFailure::RequestRefused,
            "Picture not loaded: request refused",
            false,
        ),
        (
            ImageLoadFailure::UnsupportedByHome,
            "Picture not loaded: home does not send pictures",
            false,
        ),
        (
            ImageLoadFailure::StreamNotReady,
            "Picture not loaded: stream not ready",
            false,
        ),
    ];
    for (failure, expected_text, expected_open) in expected_labels {
        assert_eq!(embed_failure_label(failure), expected_text);
        assert_eq!(failure.allows_open(), expected_open);
    }

    let ctx = setup_ctx();
    let viewport = Vec2::new(720.0, 520.0);
    let clock = Arc::new(Mutex::new(Instant::now()));
    assert_exhausted_transient_recovers_on_wake(&ctx, &clock, viewport);
    assert_refused_submit_recovers_on_scroll_back(&ctx, &clock, viewport);

    let doc = single_image_doc(&AssetRef::new("unavail-clip.gif"), 0, 0);
    for (reason, expected) in [
        (
            ImageLoadFailure::UnsupportedByHome,
            "Picture not loaded: home does not send pictures",
        ),
        (ImageLoadFailure::StreamNotReady, "Picture not loaded: stream not ready"),
    ] {
        let mut unavail_view = ConversationView::new(9303);
        let mut unavail_painter = UnavailableEmbedPainter::new(reason, EmbedOpenPolicy::RemoteHomeOnly);
        let _ = run_frame_with_output(&ctx, &mut unavail_view, &doc, &mut unavail_painter, viewport);
        let _ = run_frame_with_output(&ctx, &mut unavail_view, &doc, &mut unavail_painter, viewport);
        let (_, full) = run_frame_with_output(&ctx, &mut unavail_view, &doc, &mut unavail_painter, viewport);
        let texts = collect_painted_text(&full.shapes);
        assert!(
            texts.iter().any(|t| t.contains(expected)),
            "expected '{expected}', got {texts:?}"
        );
        assert_idle_repaint_delay(&full, "unavailable painter at rest must request zero repaints");
    }
}

#[test]
fn missing_wait_reprobes_stop_at_max_missing_reprobes_until_wake_or_new_revision() {
    let asset = AssetRef::new("missing-bare-clip.gif");
    let backend = ScriptedBackend::new(true, ImageLoadFailure::RequestRefused);
    let clock = Arc::new(Mutex::new(Instant::now()));
    let mut cache = scripted_cache(&backend, &clock);
    let ctx = setup_ctx();
    let mut view = ConversationView::new(9304);
    let viewport = Vec2::new(720.0, 520.0);
    let series = usize::from(MAX_MISSING_REPROBES);
    let fail_missing = |backend: &ScriptedBackend| {
        backend.push_outcome(ImageWorkerOutcome {
            generation: 1,
            asset: asset.clone(),
            result: Err(ImageLoadFailure::Missing),
        });
    };

    // The document does not change: the initial probe, then one sequence of re-probes.
    let doc = single_image_doc(&asset, 0, 0);
    for _ in 0..=series {
        let _ = run_frame_with_output(&ctx, &mut view, &doc, &mut cache, viewport);
        fail_missing(&backend);
        let _ = run_frame_with_output(&ctx, &mut view, &doc, &mut cache, viewport);
        *clock.lock().expect("clock") += missing_reprobe_interval(4) + Duration::from_secs(60);
    }
    assert_eq!(
        backend.submit_count(),
        series + 1,
        "missing bare-name file must run initial probe plus MAX_MISSING_REPROBES re-probes"
    );
    for _ in 0..5 {
        *clock.lock().expect("clock") += Duration::from_secs(300);
        let (_, out) = run_frame_with_output(&ctx, &mut view, &doc, &mut cache, viewport);
        assert_idle_repaint_delay(&out, "capped missing entry must rest idle");
    }
    assert_eq!(
        backend.submit_count(),
        series + 1,
        "the end of a wait must not re-probe after MAX_MISSING_REPROBES"
    );

    // A wake starts the sequence again: one probe now, then the rest of the sequence.
    cache.wake_transient_retries();
    for _ in 0..series + 2 {
        let _ = run_frame_with_output(&ctx, &mut view, &doc, &mut cache, viewport);
        fail_missing(&backend);
        let _ = run_frame_with_output(&ctx, &mut view, &doc, &mut cache, viewport);
        *clock.lock().expect("clock") += missing_reprobe_interval(4) + Duration::from_secs(60);
    }
    assert_eq!(
        backend.submit_count(),
        2 * series + 1,
        "a wake must permit one new sequence of re-probes"
    );

    // A new document revision does the same, also after the limit.
    let mut next_doc = single_image_doc(&asset, 0, 0);
    next_doc.revision = doc.revision + 1;
    for _ in 0..series + 2 {
        let _ = run_frame_with_output(&ctx, &mut view, &next_doc, &mut cache, viewport);
        fail_missing(&backend);
        let _ = run_frame_with_output(&ctx, &mut view, &next_doc, &mut cache, viewport);
        *clock.lock().expect("clock") += missing_reprobe_interval(4) + Duration::from_secs(60);
    }
    assert_eq!(
        backend.submit_count(),
        3 * series + 1,
        "a new document revision must permit one new sequence of re-probes"
    );
    let (_, out) = run_frame_with_output(&ctx, &mut view, &next_doc, &mut cache, viewport);
    assert_idle_repaint_delay(&out, "capped missing entry must rest idle after a new revision");
}

struct ThreeEmbedFixture {
    tex: egui::TextureHandle,
    img_embed: Embed,
    big_embed: Embed,
    pdf_embed: Embed,
    metrics: ConversationMetrics,
}

impl ThreeEmbedFixture {
    fn new(ctx: &Context) -> Self {
        Self {
            tex: ctx.load_texture(
                "away_open_test_tex",
                egui::ColorImage::filled([32, 32], egui::Color32::from_rgb(40, 120, 200)),
                egui::TextureOptions::LINEAR,
            ),
            img_embed: Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("tide-ready.gif"),
                width: 32,
                height: 32,
                fallback: "tide-ready.gif".to_owned(),
            },
            big_embed: Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("tide-huge.gif"),
                width: 0,
                height: 0,
                fallback: "tide-huge.gif".to_owned(),
            },
            pdf_embed: Embed {
                kind: EmbedKind::Other("pdf".to_owned()),
                asset: AssetRef::new("harbour-notes.pdf"),
                width: 0,
                height: 0,
                fallback: "18 KB".to_owned(),
            },
            metrics: ConversationMetrics::for_view(640.0, 1.0, crate::theme::ResolvedTheme::Dark),
        }
    }

    fn render(
        &self,
        ctx: &Context,
        policy: EmbedOpenPolicy,
        input: RawInput,
    ) -> (Vec<ConversationAction>, egui::FullOutput) {
        let mut actions = Vec::new();
        let mut full = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                if let Some(a) = paint_image_embed_with_policy(
                    ui,
                    BlockId::new(1),
                    &self.img_embed,
                    600.0,
                    &self.metrics,
                    ImageEmbedPaintState::Ready {
                        texture_id: self.tex.id(),
                        file_size: [32, 32],
                        byte_len: Some(1_024),
                    },
                    policy,
                ) {
                    actions.push(a);
                }
                if let Some(a) = paint_image_embed_with_policy(
                    ui,
                    BlockId::new(2),
                    &self.big_embed,
                    600.0,
                    &self.metrics,
                    ImageEmbedPaintState::Failed(ImageLoadFailure::TooLarge),
                    policy,
                ) {
                    actions.push(a);
                }
                if let Some(a) = paint_unknown_embed_with_policy(
                    ui,
                    BlockId::new(3),
                    &self.pdf_embed,
                    "pdf",
                    600.0,
                    &self.metrics,
                    policy,
                ) {
                    actions.push(a);
                }
            });
        });
        full.textures_delta.clear();
        (actions, full)
    }
}

fn find_open_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<Rect> {
    let mut rects = Vec::new();
    let mut stack: Vec<&Shape> = shapes.iter().map(|s| &s.shape).collect();
    while let Some(shape) = stack.pop() {
        match shape {
            Shape::Text(text) if text.galley.text() == "Open" => rects.push(text.visual_bounding_rect()),
            Shape::Vec(children) => stack.extend(children.iter()),
            _ => {}
        }
    }
    rects.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
    rects
}

/// The card, the name and **Open** of one unknown-kind file card painted alone in a panel.
struct FileCardRects {
    card: Rect,
    name: Rect,
    name_elided: bool,
    open: Rect,
}

fn paint_file_card(ctx: &Context, file_name: &str, panel_width: f32) -> FileCardRects {
    let embed = Embed {
        kind: EmbedKind::Other("pdf".to_owned()),
        asset: AssetRef::new(file_name),
        width: 0,
        height: 0,
        fallback: file_name.to_owned(),
    };
    let metrics = ConversationMetrics::for_view(panel_width, 1.0, crate::theme::ResolvedTheme::Dark);
    let mut full = ctx.run_ui(raw_input(Vec2::new(panel_width, 400.0)), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            let max_width = ui.available_width();
            let _ = paint_unknown_embed_with_policy(
                ui,
                BlockId::new(1),
                &embed,
                "pdf",
                max_width,
                &metrics,
                EmbedOpenPolicy::Local,
            );
        });
    });
    full.textures_delta.clear();
    let open = *find_open_rects(&full.shapes).first().expect("Open must be painted");
    let prefix: String = file_name.chars().take(8).collect();
    let mut name = None;
    // The card frame is the smallest painted rectangle with the card fill.
    let mut card: Option<Rect> = None;
    let mut stack: Vec<&Shape> = full.shapes.iter().map(|s| &s.shape).collect();
    while let Some(shape) = stack.pop() {
        match shape {
            Shape::Text(text) if text.galley.text().starts_with(&prefix) => {
                name = Some((text.visual_bounding_rect(), text.galley.elided));
            }
            Shape::Rect(rect)
                if rect.fill == crate::theme::PANEL_BG_ALT()
                    && card.is_none_or(|known| rect.rect.area() < known.area()) =>
            {
                card = Some(rect.rect);
            }
            Shape::Vec(children) => stack.extend(children.iter()),
            _ => {}
        }
    }
    let card = card.expect("the card frame must be painted");
    let (name, name_elided) = name.expect("the file name must be painted");
    FileCardRects {
        card,
        name,
        name_elided,
        open,
    }
}

/// A name that is wider than the card ends with an ellipsis. **Open** stays whole in the card.
#[test]
fn long_file_name_is_elided_and_open_stays_whole_in_the_card() {
    let ctx = setup_ctx();
    let long_name = format!("{}notes1.pdf", "tide-pool-".repeat(11));
    assert_eq!(long_name.chars().count(), 120);

    for panel_width in [380.0_f32, 620.0, 900.0] {
        let rects = paint_file_card(&ctx, &long_name, panel_width);
        assert!(
            rects.card.width() <= panel_width,
            "the card must stay in the {panel_width} pt panel, got {:?}",
            rects.card
        );
        assert!(
            rects.card.contains_rect(rects.open),
            "Open {:?} must be fully in the card {:?} at {panel_width} pt",
            rects.open,
            rects.card
        );
        assert!(
            rects.card.contains_rect(rects.name),
            "the name {:?} must be in the card {:?} at {panel_width} pt",
            rects.name,
            rects.card
        );
        assert!(
            rects.name.max.x <= rects.open.min.x,
            "the name {:?} must end before Open {:?} at {panel_width} pt",
            rects.name,
            rects.open
        );
        assert!(rects.name_elided, "the long name must be elided at {panel_width} pt");
    }
}

/// A name that fits is painted in full, at the left edge, with **Open** at the right edge.
#[test]
fn short_file_name_is_not_elided_and_keeps_its_place() {
    let ctx = setup_ctx();
    for panel_width in [380.0_f32, 620.0, 900.0] {
        let rects = paint_file_card(&ctx, "harbour-notes.pdf", panel_width);
        assert!(
            !rects.name_elided,
            "a short name must not be elided at {panel_width} pt"
        );
        assert!(rects.card.contains_rect(rects.open) && rects.card.contains_rect(rects.name));
        // The inner margin is 12 pt times the zoom of the metrics, the same on the two sides.
        let left_gap = rects.name.min.x - rects.card.min.x;
        let right_gap = rects.card.max.x - rects.open.max.x;
        assert!(
            (10.0..=20.0).contains(&left_gap),
            "the name must start at the left padding, got {left_gap} at {panel_width} pt"
        );
        assert!(
            (left_gap - right_gap).abs() <= 1.5,
            "Open must end at the right padding, got {right_gap} against {left_gap} at {panel_width} pt"
        );
        assert!(
            (rects.name.center().y - rects.open.center().y).abs() <= 2.0,
            "the name and Open must stay on one line"
        );
    }
}

fn click_point(
    ctx: &Context,
    fixture: &ThreeEmbedFixture,
    policy: EmbedOpenPolicy,
    viewport: Vec2,
    pos: Pos2,
) -> Vec<ConversationAction> {
    let mut down = raw_input(viewport);
    down.events.push(Event::PointerMoved(pos));
    down.events.push(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    let _ = fixture.render(ctx, policy, down);

    let mut up = raw_input(viewport);
    up.events.push(Event::PointerMoved(pos));
    up.events.push(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    fixture.render(ctx, policy, up).0
}

#[test]
fn away_open_control_is_disabled_with_reason_across_all_embed_cards_and_local_still_opens() {
    assert_eq!(embed_open_disabled_reason(EmbedOpenPolicy::Local), None);
    assert_eq!(
        embed_open_disabled_reason(EmbedOpenPolicy::RemoteHomeOnly),
        Some("This file is on the home device")
    );

    let ctx = setup_ctx();
    ctx.enable_accesskit();
    let viewport = Vec2::new(720.0, 520.0);
    let fixture = ThreeEmbedFixture::new(&ctx);

    let _ = fixture.render(&ctx, EmbedOpenPolicy::RemoteHomeOnly, raw_input(viewport));
    let (_, away_rest) = fixture.render(&ctx, EmbedOpenPolicy::RemoteHomeOnly, raw_input(viewport));
    let away_open_rects = find_open_rects(&away_rest.shapes);
    assert_eq!(away_open_rects.len(), 3, "all three cards must render Open");
    assert_idle_repaint_delay(&away_rest, "away cards at rest must not repaint");

    if let Some(update) = &away_rest.platform_output.accesskit_update {
        let disabled_open_nodes = update
            .nodes
            .iter()
            .filter(|(_, node)| node.label() == Some("Open: This file is on the home device") && node.is_disabled())
            .count();
        assert_eq!(
            disabled_open_nodes, 3,
            "all three away Open controls must expose disabled assistive text"
        );
    }

    let mut hover_t = 1.0_f64;
    for rect in &away_open_rects {
        let center = rect.center();
        let mut hover_start = raw_input(viewport);
        hover_start.time = Some(hover_t);
        hover_start.events.push(Event::PointerMoved(center));
        let _ = fixture.render(&ctx, EmbedOpenPolicy::RemoteHomeOnly, hover_start);

        hover_t += 1.0;
        let mut hover_in = raw_input(viewport);
        hover_in.time = Some(hover_t);
        let _ = fixture.render(&ctx, EmbedOpenPolicy::RemoteHomeOnly, hover_in);

        hover_t += 0.1;
        let mut hover_settled = raw_input(viewport);
        hover_settled.time = Some(hover_t);
        let (_, hover_out) = fixture.render(&ctx, EmbedOpenPolicy::RemoteHomeOnly, hover_settled);
        hover_t += 1.0;
        let hover_texts = collect_painted_text(&hover_out.shapes);
        assert!(
            hover_texts
                .iter()
                .any(|t| t.contains("This file is on the home device")),
            "hovering disabled away Open must show the reason tooltip, got {hover_texts:?}"
        );
        let actions = click_point(&ctx, &fixture, EmbedOpenPolicy::RemoteHomeOnly, viewport, center);
        assert!(
            actions.is_empty(),
            "clicking disabled away Open must emit zero actions, got {actions:?}"
        );
    }

    let (_, local_rest) = fixture.render(&ctx, EmbedOpenPolicy::Local, raw_input(viewport));
    let local_open_rects = find_open_rects(&local_rest.shapes);
    assert_eq!(local_open_rects.len(), 3);
    let expected_assets = [
        AssetRef::new("tide-ready.gif"),
        AssetRef::new("tide-huge.gif"),
        AssetRef::new("harbour-notes.pdf"),
    ];
    for (rect, expected_asset) in local_open_rects.iter().zip(expected_assets) {
        let actions = click_point(&ctx, &fixture, EmbedOpenPolicy::Local, viewport, rect.center());
        assert_eq!(actions.len(), 1, "local Open must emit EmbedOpenRequested");
        assert!(
            matches!(&actions[0], ConversationAction::EmbedOpenRequested { asset, .. } if *asset == expected_asset),
            "unexpected local Open action: {actions:?}"
        );
    }
}

fn run_frame_at_time(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    painter: &mut dyn EmbedPainter,
    viewport: Vec2,
    time_secs: f64,
) -> (ConversationViewOutput, egui::FullOutput) {
    let mut out = ConversationViewOutput::default();
    let mut input = raw_input(viewport);
    input.time = Some(time_secs);
    let mut full = ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            out = view.show_with_embed_painter(ui, doc, ConversationViewOptions::default(), painter);
        });
    });
    full.textures_delta.clear();
    (out, full)
}

#[test]
fn capacity_refusal_draws_waiting_visual_with_zero_idle_repaints_and_loads_when_room_returns() {
    let ctx = setup_ctx();
    let clock = Arc::new(Mutex::new(Instant::now()));
    let viewport = Vec2::new(720.0, 520.0);
    let asset = AssetRef::new("queued-tide.gif");
    let embed = Embed {
        kind: EmbedKind::Image,
        asset: asset.clone(),
        width: 320,
        height: 200,
        fallback: "queued-tide.gif".to_owned(),
    };
    let doc = single_image_doc(&asset, 320, 200);
    let backend = ScriptedBackend::with_refusal(false, ImageSubmitRefusal::CapacityFull);
    let mut cache = scripted_cache(&backend, &clock);
    let mut view = ConversationView::new(9310);

    // Frame 1 at t = 0.0: capacity full -> enters WaitingForCapacity (anti-flash delay).
    let _ = run_frame_at_time(&ctx, &mut view, &doc, &mut cache, viewport, 0.0);
    // Frame 2 past 120 ms delay: paints the waiting loading skeleton; frame 3 verifies rest.
    let _ = run_frame_at_time(&ctx, &mut view, &doc, &mut cache, viewport, 0.20);
    let (_, waiting_out) = run_frame_at_time(&ctx, &mut view, &doc, &mut cache, viewport, 0.25);
    assert_eq!(
        cache.paint_state_for_embed(&embed),
        ImageEmbedPaintState::Placeholder {
            known_size: Some([320, 200]),
            byte_len: None,
            visual: PlaceholderVisual::Loading { shimmer: false },
        }
    );
    assert_eq!(cache.failure(&asset), None);
    let waiting_text = collect_painted_text(&waiting_out.shapes);
    assert!(
        waiting_text.iter().any(|t| t.contains("Loading picture")),
        "capacity-waiting card must paint the queued loading caption, got {waiting_text:?}"
    );
    assert!(
        !waiting_text.iter().any(|t| t.contains("Picture not loaded")),
        "capacity-waiting card must never paint a failure label, got {waiting_text:?}"
    );
    assert_idle_repaint_delay(&waiting_out, "capacity-waiting card at rest must request zero repaints");

    // Room returns on the same document revision without reconnect or scroll.
    backend.accept_submits.store(true, Ordering::SeqCst);
    let _ = run_frame_at_time(&ctx, &mut view, &doc, &mut cache, viewport, 0.30);
    assert_eq!(
        backend.submit_count(),
        1,
        "waiting card must submit once capacity frees"
    );
    backend.push_outcome(ImageWorkerOutcome {
        generation: 1,
        asset: asset.clone(),
        result: Ok(ImageWorkerPayload::Decoded {
            preview: synthetic_preview_4x4(),
            byte_len: 128,
        }),
    });
    let _ = run_frame_at_time(&ctx, &mut view, &doc, &mut cache, viewport, 0.50);
    assert!(
        cache.has_uploaded_texture(&asset),
        "picture must upload once capacity frees and decode completes"
    );
}

fn assert_unsupported_by_home_recovers_on_wake(ctx: &Context, clock: &Arc<Mutex<Instant>>, viewport: Vec2) {
    let asset = AssetRef::new("unsupported-tide.gif");
    let doc = single_image_doc(&asset, 0, 0);
    let backend = ScriptedBackend::new(false, ImageLoadFailure::UnsupportedByHome);
    let mut cache = scripted_cache(&backend, clock);
    let mut view = ConversationView::new(9311);

    for _ in 0..3 {
        let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    }
    let (_, out) = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    let texts = collect_painted_text(&out.shapes);
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Picture not loaded: home does not send pictures")),
        "expected UnsupportedByHome label, got {texts:?}"
    );
    assert_idle_repaint_delay(&out, "UnsupportedByHome at rest must request zero repaints");

    backend.accept_submits.store(true, Ordering::SeqCst);
    cache.wake_transient_retries();
    let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    backend.push_outcome(ImageWorkerOutcome {
        generation: 1,
        asset: asset.clone(),
        result: Ok(ImageWorkerPayload::Decoded {
            preview: synthetic_preview_4x4(),
            byte_len: 128,
        }),
    });
    let _ = run_frame_with_output(ctx, &mut view, &doc, &mut cache, viewport);
    assert!(cache.has_uploaded_texture(&asset));
}

fn assert_stream_not_ready_recovers_on_revision(ctx: &Context, clock: &Arc<Mutex<Instant>>, viewport: Vec2) {
    let asset = AssetRef::new("stream-tide.gif");
    let doc_r1 = single_image_doc(&asset, 0, 0);
    let mut builder_r2 = ConversationDocumentBuilder::new(2).has_conversation_form(true);
    builder_r2
        .push_block(Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: asset.clone(),
                width: 0,
                height: 0,
                fallback: asset.as_str().to_owned(),
            })]),
        })
        .expect("valid block");
    let doc_r2 = builder_r2.build();
    let backend = ScriptedBackend::new(false, ImageLoadFailure::StreamNotReady);
    let mut cache = scripted_cache(&backend, clock);
    let mut view = ConversationView::new(9312);

    for _ in 0..3 {
        let _ = run_frame_with_output(ctx, &mut view, &doc_r1, &mut cache, viewport);
    }
    let (_, out) = run_frame_with_output(ctx, &mut view, &doc_r1, &mut cache, viewport);
    let texts = collect_painted_text(&out.shapes);
    assert!(
        texts.iter().any(|t| t.contains("Picture not loaded: stream not ready")),
        "expected StreamNotReady label, got {texts:?}"
    );
    assert_idle_repaint_delay(&out, "StreamNotReady at rest must request zero repaints");

    backend.accept_submits.store(true, Ordering::SeqCst);
    let _ = run_frame_with_output(ctx, &mut view, &doc_r2, &mut cache, viewport);
    let _ = run_frame_with_output(ctx, &mut view, &doc_r2, &mut cache, viewport);
    backend.push_outcome(ImageWorkerOutcome {
        generation: 1,
        asset: asset.clone(),
        result: Ok(ImageWorkerPayload::Decoded {
            preview: synthetic_preview_4x4(),
            byte_len: 128,
        }),
    });
    let _ = run_frame_with_output(ctx, &mut view, &doc_r2, &mut cache, viewport);
    assert!(cache.has_uploaded_texture(&asset));
}

#[test]
fn final_submit_refusals_show_typed_reasons_and_recover_on_wake_or_revision() {
    let ctx = setup_ctx();
    let clock = Arc::new(Mutex::new(Instant::now()));
    let viewport = Vec2::new(720.0, 520.0);
    assert_unsupported_by_home_recovers_on_wake(&ctx, &clock, viewport);
    assert_stream_not_ready_recovers_on_revision(&ctx, &clock, viewport);
}

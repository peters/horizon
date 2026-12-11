//! Focused regression tests for conversation view rendering and missing-image
//! re-probing details.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Context, Pos2, RawInput, Rect, Vec2};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, EmbedKind, Inline, InlineStyle, Node,
};
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ImageLoadFailure, ImageLoadPhase, ImageWorkerOutcome, ImageWorkerPayload,
};
use horizon_core::picture::PreviewPicture;

use super::blocks::{ORDERED_MARKER_GAP, ordered_marker_col_width};
use super::image_budget::{MAX_REDECODES_PER_IMAGE_PER_WINDOW, REDECODE_WINDOW};
use super::image_cache::{
    ConversationImageCache, DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES, ImageDecodeBackend, MAX_CACHED_IMAGE_ENTRIES,
    MAX_MISSING_REPROBES, MAX_UPLOADED_TEXTURES,
};
use super::inline::build_inlines_job;
use super::{ConversationView, ConversationViewOptions};
use crate::test_egui::DiscardTextures as _;
use crate::theme::{self, ResolvedTheme};

fn test_ctx() -> Context {
    super::tests::test_ctx()
}

fn plain(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }
}

struct StubState {
    specs: HashMap<AssetRef, Result<[u32; 2], ImageLoadFailure>>,
    outcomes: VecDeque<ImageWorkerOutcome>,
    probes: u64,
}

struct StubBackend {
    state: Arc<Mutex<StubState>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ImageDecodeBackend for StubBackend {
    fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        _roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, super::image_cache::ImageSubmitRefusal> {
        let mut st = self.state.lock().expect("lock");
        let spec = st.specs.get(&asset).copied().unwrap_or(Err(ImageLoadFailure::Missing));
        let outcome = match phase {
            ImageLoadPhase::ProbeHeader => {
                st.probes += 1;
                let result = spec.map(|file_size| ImageWorkerPayload::Header {
                    file_size,
                    byte_len: 205,
                });
                ImageWorkerOutcome {
                    generation,
                    asset,
                    result,
                }
            }
            ImageLoadPhase::Decode { max_side } => {
                let result = spec.map(|file_size| {
                    let w = file_size[0].min(max_side).max(1);
                    let h = file_size[1].min(max_side).max(1);
                    let rgba = vec![128_u8; (w as usize) * (h as usize) * 4];
                    ImageWorkerOutcome {
                        generation,
                        asset: asset.clone(),
                        result: Ok(ImageWorkerPayload::Decoded {
                            preview: PreviewPicture {
                                rgba,
                                size: [w, h],
                                file_size,
                            },
                            byte_len: 205,
                        }),
                    }
                    .result
                    .expect("ok")
                });
                ImageWorkerOutcome {
                    generation,
                    asset,
                    result,
                }
            }
        };
        st.outcomes.push_back(outcome);
        drop(st);
        if let Some(w) = &self.wake {
            w();
        }
        Ok(Arc::new(AtomicBool::new(false)))
    }

    fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        self.state.lock().expect("lock").outcomes.pop_front()
    }
}

fn image_doc(assets: &[&str], revision: u64) -> ConversationDocument {
    let blocks = assets
        .iter()
        .enumerate()
        .map(|(idx, asset)| Block {
            id: BlockId::new(u64::try_from(idx + 1).expect("fits")),
            body: BlockBody::Agent(vec![Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new((*asset).to_owned()),
                width: 0,
                height: 0,
                fallback: (*asset).to_owned(),
            })]),
        })
        .collect();
    ConversationDocument::from_parts(true, blocks, None, revision, Vec::new())
}

fn run_frame(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    cache: &mut ConversationImageCache,
) -> Duration {
    let output = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = view.show_with_embed_painter(ui, doc, ConversationViewOptions::default(), cache);
                });
            },
        )
        .discard_textures();
    output
        .viewport_output
        .values()
        .map(|vp| vp.repaint_delay)
        .min()
        .unwrap_or(Duration::MAX)
}

#[test]
fn missing_image_reprobes_on_document_revision_and_loads_once_created() {
    let asset = AssetRef::new("tide_chart.png");
    let state = Arc::new(Mutex::new(StubState {
        specs: [(asset.clone(), Err(ImageLoadFailure::Missing))].into_iter().collect(),
        outcomes: VecDeque::new(),
        probes: 0,
    }));
    let ctx = test_ctx();
    let wake_ctx = ctx.clone();
    let backend = StubBackend {
        state: Arc::clone(&state),
        wake: Some(Arc::new(move || wake_ctx.request_repaint())),
    };
    let now = Arc::new(Mutex::new(Instant::now()));
    let clock_ref = Arc::clone(&now);
    let mut cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        Box::new(backend),
        Box::new(move || *clock_ref.lock().expect("clock")),
        DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES,
        MAX_UPLOADED_TEXTURES,
        2,
        MAX_CACHED_IMAGE_ENTRIES,
    );
    let mut view = ConversationView::new(411);
    let doc_rev1 = image_doc(&["tide_chart.png"], 1);

    for _ in 0..4 {
        let _ = run_frame(&ctx, &mut view, &doc_rev1, &mut cache);
    }
    assert_eq!(cache.failure(&asset), Some(ImageLoadFailure::Missing));
    assert!(!cache.has_uploaded_texture(&asset));
    let probes_after_rev1 = state.lock().expect("lock").probes;
    let delay = run_frame(&ctx, &mut view, &doc_rev1, &mut cache);
    assert_eq!(state.lock().expect("lock").probes, probes_after_rev1);
    assert_eq!(delay, Duration::MAX);

    state.lock().expect("lock").specs.insert(asset.clone(), Ok([64, 48]));
    let doc_rev2 = image_doc(&["tide_chart.png"], 2);
    for _ in 0..4 {
        let _ = run_frame(&ctx, &mut view, &doc_rev2, &mut cache);
    }
    assert!(
        cache.has_uploaded_texture(&asset),
        "newly created picture must load when document revision advances"
    );
    assert_eq!(cache.failure(&asset), None);
}

#[test]
fn missing_image_reprobes_on_bounded_schedule_and_refused_never_reprobes() {
    let missing_asset = AssetRef::new("delayed.png");
    let refused_asset = AssetRef::new("../outside.png");
    let state = Arc::new(Mutex::new(StubState {
        specs: [
            (missing_asset.clone(), Err(ImageLoadFailure::Missing)),
            (refused_asset.clone(), Err(ImageLoadFailure::Refused)),
        ]
        .into_iter()
        .collect(),
        outcomes: VecDeque::new(),
        probes: 0,
    }));
    let ctx = test_ctx();
    let wake_ctx = ctx.clone();
    let backend = StubBackend {
        state: Arc::clone(&state),
        wake: Some(Arc::new(move || wake_ctx.request_repaint())),
    };
    let now = Arc::new(Mutex::new(Instant::now()));
    let clock_ref = Arc::clone(&now);
    let mut cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        Box::new(backend),
        Box::new(move || *clock_ref.lock().expect("clock")),
        DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES,
        MAX_UPLOADED_TEXTURES,
        2,
        MAX_CACHED_IMAGE_ENTRIES,
    );
    let mut view = ConversationView::new(412);
    let doc = image_doc(&["delayed.png", "../outside.png"], 1);

    for _ in 0..4 {
        let _ = run_frame(&ctx, &mut view, &doc, &mut cache);
    }
    assert_eq!(cache.failure(&missing_asset), Some(ImageLoadFailure::Missing));
    assert_eq!(cache.failure(&refused_asset), Some(ImageLoadFailure::Refused));
    let probes_initial = state.lock().expect("lock").probes;

    // 1 s is below the 2 s base interval: neither entry re-probes.
    *now.lock().expect("clock") += Duration::from_secs(1);
    let delay = run_frame(&ctx, &mut view, &doc, &mut cache);
    assert_eq!(state.lock().expect("lock").probes, probes_initial);
    assert_eq!(delay, Duration::MAX);

    // File appears on disk without any document revision change; after 2 s total it loads.
    state
        .lock()
        .expect("lock")
        .specs
        .insert(missing_asset.clone(), Ok([64, 48]));
    *now.lock().expect("clock") += Duration::from_secs(1);
    for _ in 0..4 {
        let _ = run_frame(&ctx, &mut view, &doc, &mut cache);
    }
    assert!(
        cache.has_uploaded_texture(&missing_asset),
        "missing image must recover after bounded backoff interval elapses"
    );

    // Negative check: Refused stays refused even after advancing 60 s and bumping revision.
    let probes_before_refused = state.lock().expect("lock").probes;
    *now.lock().expect("clock") += Duration::from_secs(60);
    let doc_rev2 = image_doc(&["delayed.png", "../outside.png"], 2);
    for _ in 0..3 {
        let _ = run_frame(&ctx, &mut view, &doc_rev2, &mut cache);
    }
    assert_eq!(
        state.lock().expect("lock").probes,
        probes_before_refused,
        "Refused paths must never re-probe on timer or document revision"
    );
    assert_eq!(cache.failure(&refused_asset), Some(ImageLoadFailure::Refused));
}

fn missing_picture_fixture(
    name: &str,
    ctx: &Context,
) -> (
    AssetRef,
    Arc<Mutex<StubState>>,
    Arc<Mutex<Instant>>,
    ConversationImageCache,
) {
    let asset = AssetRef::new(name);
    let state = Arc::new(Mutex::new(StubState {
        specs: [(asset.clone(), Err(ImageLoadFailure::Missing))].into_iter().collect(),
        outcomes: VecDeque::new(),
        probes: 0,
    }));
    let wake_ctx = ctx.clone();
    let backend = StubBackend {
        state: Arc::clone(&state),
        wake: Some(Arc::new(move || wake_ctx.request_repaint())),
    };
    let now = Arc::new(Mutex::new(Instant::now()));
    let clock_ref = Arc::clone(&now);
    let cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        Box::new(backend),
        Box::new(move || *clock_ref.lock().expect("clock")),
        DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES,
        MAX_UPLOADED_TEXTURES,
        2,
        MAX_CACHED_IMAGE_ENTRIES,
    );
    (asset, state, now, cache)
}

/// An agent names a picture in a streamed reply before it writes the file. Each streamed
/// part is a new document revision. The number of revisions must not stop the re-probes.
#[test]
fn missing_image_loads_after_more_revision_advances_than_the_reprobe_limit() {
    let ctx = test_ctx();
    let (asset, state, now, mut cache) = missing_picture_fixture("tide_chart.png", &ctx);
    let mut view = ConversationView::new(413);

    let mut revision = 1_u64;
    for _ in 0..4 {
        let _ = run_frame(&ctx, &mut view, &image_doc(&["tide_chart.png"], revision), &mut cache);
    }
    assert_eq!(cache.failure(&asset), Some(ImageLoadFailure::Missing));
    assert_eq!(state.lock().expect("lock").probes, 1);

    let streamed_parts = u64::from(MAX_MISSING_REPROBES) * 3;
    for part in 1..=streamed_parts {
        *now.lock().expect("clock") += Duration::from_millis(700);
        revision += 1;
        let doc = image_doc(&["tide_chart.png"], revision);
        for _ in 0..3 {
            let _ = run_frame(&ctx, &mut view, &doc, &mut cache);
        }
        assert_eq!(
            state.lock().expect("lock").probes,
            1 + part,
            "each new document revision sends one re-probe"
        );
        assert_eq!(cache.failure(&asset), Some(ImageLoadFailure::Missing));
    }

    state.lock().expect("lock").specs.insert(asset.clone(), Ok([64, 48]));
    *now.lock().expect("clock") += Duration::from_millis(700);
    let doc = image_doc(&["tide_chart.png"], revision + 1);
    let mut delay = Duration::MAX;
    for _ in 0..4 {
        delay = run_frame(&ctx, &mut view, &doc, &mut cache);
    }
    assert_eq!(cache.failure(&asset), None, "the re-probe must find the file");
    // The re-probes filled the rate window, so the decode waits for the next slot. Until
    // then each frame must ask for the next one: no frame from a different cause is necessary.
    let mut waited = Duration::ZERO;
    while !cache.has_uploaded_texture(&asset) && waited <= REDECODE_WINDOW {
        assert!(
            delay > Duration::ZERO && delay <= REDECODE_WINDOW,
            "the cache must ask for a repaint while the decode waits for the rate, got {delay:?}"
        );
        *now.lock().expect("clock") += delay;
        waited += delay;
        for _ in 0..4 {
            delay = run_frame(&ctx, &mut view, &doc, &mut cache);
        }
    }
    assert!(
        cache.has_uploaded_texture(&asset),
        "the picture must load on the first revision after the file exists"
    );
    assert_eq!(cache.failure(&asset), None);
}

/// The per-picture rate refuses the re-probe of the last revision. The cache must send it
/// when the rate permits, without a frame from a different cause.
#[test]
fn missing_image_probes_the_last_revision_after_the_rate_limit_delay() {
    let ctx = test_ctx();
    let (asset, state, now, mut cache) = missing_picture_fixture("tide_map.png", &ctx);
    let mut view = ConversationView::new(414);

    // All revisions arrive at one time. The rate does not count the initial probe, so the
    // re-probes of the subsequent revisions fill the rate window.
    let mut revision = 0_u64;
    for _ in 0..=MAX_REDECODES_PER_IMAGE_PER_WINDOW {
        revision += 1;
        let doc = image_doc(&["tide_map.png"], revision);
        for _ in 0..3 {
            let _ = run_frame(&ctx, &mut view, &doc, &mut cache);
        }
    }
    let probes_in_window = 1 + u64::from(MAX_REDECODES_PER_IMAGE_PER_WINDOW);
    assert_eq!(state.lock().expect("lock").probes, probes_in_window);

    // The file is written, then the last revision arrives while the rate window is full.
    state.lock().expect("lock").specs.insert(asset.clone(), Ok([64, 48]));
    let last_doc = image_doc(&["tide_map.png"], revision + 1);
    let mut delay = Duration::MAX;
    for _ in 0..4 {
        delay = run_frame(&ctx, &mut view, &last_doc, &mut cache);
    }
    assert_eq!(
        state.lock().expect("lock").probes,
        probes_in_window,
        "the rate limit must refuse the re-probe now"
    );
    assert_eq!(cache.failure(&asset), Some(ImageLoadFailure::Missing));
    assert!(
        delay > Duration::ZERO && delay <= REDECODE_WINDOW,
        "the cache must ask for one repaint at the end of the rate window, got {delay:?}"
    );

    *now.lock().expect("clock") += delay;
    for _ in 0..4 {
        let _ = run_frame(&ctx, &mut view, &last_doc, &mut cache);
    }
    assert!(
        cache.has_uploaded_texture(&asset),
        "the last revision must be probed when the rate permits"
    );
}

fn run_frame_at(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    cache: &mut ConversationImageCache,
    time_secs: f64,
) -> Duration {
    let output = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
                time: Some(time_secs),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = view.show_with_embed_painter(ui, doc, ConversationViewOptions::default(), cache);
                });
            },
        )
        .discard_textures();
    output
        .viewport_output
        .values()
        .map(|vp| vp.repaint_delay)
        .min()
        .unwrap_or(Duration::MAX)
}

/// With reduced motion the loading placeholder comes to rest. When the re-probes filled the
/// rate window, the first decode must not wait for a frame from a different cause.
#[test]
fn found_image_decodes_after_the_rate_limit_delay_with_reduced_motion() {
    let ctx = test_ctx();
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let (asset, state, now, mut cache) = missing_picture_fixture("tide_gauge.png", &ctx);
    let mut view = ConversationView::new(416);

    // The file is written before the last of the revisions that fill the rate window.
    let mut time_secs = 0.0_f64;
    for revision in 1..=1 + u64::from(MAX_REDECODES_PER_IMAGE_PER_WINDOW) {
        if revision == 1 + u64::from(MAX_REDECODES_PER_IMAGE_PER_WINDOW) {
            state.lock().expect("lock").specs.insert(asset.clone(), Ok([64, 48]));
        }
        let doc = image_doc(&["tide_gauge.png"], revision);
        for _ in 0..3 {
            time_secs += 0.01;
            let _ = run_frame_at(&ctx, &mut view, &doc, &mut cache, time_secs);
        }
    }
    assert_eq!(cache.failure(&asset), None, "the last re-probe must find the file");
    assert!(
        !cache.has_uploaded_texture(&asset),
        "the rate limit must delay the decode"
    );

    // Let the loading placeholder come to rest, then read the repaint that stays.
    let doc = image_doc(&["tide_gauge.png"], 1 + u64::from(MAX_REDECODES_PER_IMAGE_PER_WINDOW));
    let mut delay = Duration::ZERO;
    for _ in 0..8 {
        time_secs += 0.2;
        delay = run_frame_at(&ctx, &mut view, &doc, &mut cache, time_secs);
    }
    assert!(!cache.has_uploaded_texture(&asset));
    assert!(
        delay > Duration::from_millis(500) && delay <= REDECODE_WINDOW,
        "only the repaint at the end of the rate window must stay, got {delay:?}"
    );

    *now.lock().expect("clock") += delay;
    for _ in 0..4 {
        time_secs += 0.2;
        let _ = run_frame_at(&ctx, &mut view, &doc, &mut cache, time_secs);
    }
    assert!(
        cache.has_uploaded_texture(&asset),
        "the picture must be decoded when the rate permits"
    );
}

/// A document that does not change, with a file that never exists, does bounded work:
/// the re-probes stop at the limit and no frame asks for a repaint.
#[test]
fn missing_image_with_unchanged_document_does_bounded_work() {
    let ctx = test_ctx();
    let (asset, state, now, mut cache) = missing_picture_fixture("never_written.png", &ctx);
    let mut view = ConversationView::new(415);
    let doc = image_doc(&["never_written.png"], 1);

    for _ in 0..4 {
        let _ = run_frame(&ctx, &mut view, &doc, &mut cache);
    }
    for round in 0..u64::from(MAX_MISSING_REPROBES) * 4 {
        *now.lock().expect("clock") += Duration::from_secs(120);
        let mut delay = Duration::ZERO;
        for _ in 0..4 {
            delay = run_frame(&ctx, &mut view, &doc, &mut cache);
        }
        assert_eq!(
            delay,
            Duration::MAX,
            "round {round}: a missing picture asks for no repaint"
        );
        let expected = 1 + (round + 1).min(u64::from(MAX_MISSING_REPROBES));
        assert_eq!(state.lock().expect("lock").probes, expected, "round {round}");
    }
    assert_eq!(cache.failure(&asset), Some(ImageLoadFailure::Missing));

    // The limit does not make the failure permanent: a new revision probes again.
    state.lock().expect("lock").specs.insert(asset.clone(), Ok([64, 48]));
    let doc_rev2 = image_doc(&["never_written.png"], 2);
    for _ in 0..4 {
        let _ = run_frame(&ctx, &mut view, &doc_rev2, &mut cache);
    }
    assert!(cache.has_uploaded_texture(&asset));
}

#[test]
fn ordered_list_marker_column_keeps_clear_gap_for_multi_digit_numbers() {
    let ctx = test_ctx();
    let metrics = super::metrics_for_test(1.0, ResolvedTheme::Dark);
    let mut single_col = 0.0_f32;
    let mut two_digit_col = 0.0_f32;
    let mut three_digit_col = 0.0_f32;
    let mut two_digit_marker_w = 0.0_f32;
    let mut three_digit_marker_w = 0.0_f32;

    let _ = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 400.0))),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    single_col = ordered_marker_col_width(ui, 1, 9, 600.0, &metrics);
                    two_digit_col = ordered_marker_col_width(ui, 1, 35, 600.0, &metrics);
                    three_digit_col = ordered_marker_col_width(ui, 1, 120, 600.0, &metrics);
                    two_digit_marker_w = ui
                        .painter()
                        .layout_no_wrap("20.".to_owned(), metrics.body_font(), theme::FG_SOFT())
                        .size()
                        .x;
                    three_digit_marker_w = ui
                        .painter()
                        .layout_no_wrap("120.".to_owned(), metrics.body_font(), theme::FG_SOFT())
                        .size()
                        .x;
                });
            },
        )
        .discard_textures();

    assert!(
        (single_col - metrics.list_indent).abs() < 0.01,
        "1-digit ordered lists keep default list_indent"
    );
    assert!(
        two_digit_col >= two_digit_marker_w + ORDERED_MARKER_GAP - 0.1,
        "2-digit ordered list column ({two_digit_col}) must leave {ORDERED_MARKER_GAP} pt gap after '20.' ({two_digit_marker_w})"
    );
    assert!(
        three_digit_col >= three_digit_marker_w + ORDERED_MARKER_GAP - 0.1,
        "3-digit ordered list column ({three_digit_col}) must leave {ORDERED_MARKER_GAP} pt gap after '120.' ({three_digit_marker_w})"
    );
    assert!(three_digit_col > two_digit_col);
}

#[test]
fn parenthesized_link_underlines_only_link_text_never_brackets() {
    let metrics = super::metrics_for_test(1.0, ResolvedTheme::Dark);
    let url = "https://example.com/tides".to_owned();
    let inlines = vec![
        plain("tracks its depth ("),
        Inline {
            text: "tide guide".to_owned(),
            style: InlineStyle::NONE,
            link: Some(url.clone()),
        },
        plain(" ("),
        Inline {
            text: url.clone(),
            style: InlineStyle::NONE,
            link: Some(url),
        },
        plain("))."),
    ];

    let (job, links) = build_inlines_job(
        &inlines,
        &metrics.body_font(),
        theme::FG(),
        crate::typeface::Weight::Regular,
        metrics.body_line_height,
        600.0,
        &metrics,
    );

    assert_eq!(links.len(), 2);
    let text_chars: Vec<char> = job.text.chars().collect();
    let link_texts: Vec<String> = links
        .iter()
        .map(|span| text_chars[span.char_start..span.char_end].iter().collect())
        .collect();
    assert_eq!(link_texts, vec!["tide guide", "https://example.com/tides"]);

    let underlined_sections: Vec<&str> = job
        .sections
        .iter()
        .filter(|s| s.format.underline != egui::Stroke::NONE)
        .map(|s| &job.text[usize::from(s.byte_range.start)..usize::from(s.byte_range.end)])
        .collect();
    assert_eq!(
        underlined_sections,
        vec!["tide guide", "https://example.com/tides"],
        "opening and closing brackets must never be underlined"
    );
    for section in job.sections.iter().filter(|s| s.format.underline != egui::Stroke::NONE) {
        assert_eq!(
            section.format.background,
            egui::Color32::TRANSPARENT,
            "plain link must not carry inline-code background pill"
        );
    }
}

#[test]
fn emphasised_paragraph_uses_italic_face_with_matching_row_height_and_y() {
    let ctx = super::tests::test_ctx();
    let size = Vec2::new(936.0, 400.0);
    let options = ConversationViewOptions::default();

    let render_para = |inlines: Vec<Inline>| {
        let doc = ConversationDocument::from_parts(
            true,
            vec![Block {
                id: BlockId(1),
                body: BlockBody::Agent(vec![Node::Paragraph(inlines)]),
            }],
            None,
            1,
            Vec::new(),
        );
        let mut view = ConversationView::new(73);
        let output = ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = view.show(ui, &doc, options);
                    });
                },
            )
            .discard_textures();
        super::tests::find_painted_galley(&output.shapes, "Plain ").expect("painted galley")
    };

    let plain_galley = render_para(vec![plain("Plain emphasised text.")]);
    let italic_galley = render_para(vec![
        plain("Plain "),
        Inline {
            text: "emphasised".to_owned(),
            style: InlineStyle::ITALIC,
            link: None,
        },
        plain(" text."),
    ]);

    assert_eq!(
        italic_galley.job.sections[1].format.font_id.family,
        crate::typeface::italic_family()
    );
    assert!(!italic_galley.job.sections[1].format.italics);
    assert_eq!(italic_galley.rows.len(), 1);
    assert_eq!(plain_galley.rows.len(), 1);
    assert!(
        (italic_galley.rows[0].rect().height() - plain_galley.rows[0].rect().height()).abs() < 1e-3,
        "row height must match upright paragraph: {} vs {}",
        italic_galley.rows[0].rect().height(),
        plain_galley.rows[0].rect().height()
    );
    assert!(
        (italic_galley.rows[0].rect().min.y - plain_galley.rows[0].rect().min.y).abs() < 1e-3,
        "row y position must match upright paragraph: {} vs {}",
        italic_galley.rows[0].rect().min.y,
        plain_galley.rows[0].rect().min.y
    );
}

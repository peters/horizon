//! A picture row keeps one reserved box while a part of it is on the screen: the line below
//! the row does not move when the row changes between loading, failed, arrived and retried.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Context, Vec2};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Node};
use horizon_core::conversation_assets::{ConversationAssetRoots, ImageLoadFailure, ImageWorkerPayload};

use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

use super::super::ConversationView;
use super::super::embed::{EMBED_FRAME_BORDER_WIDTH, IMAGE_CAPTION_HEIGHT, image_embed_total_height};
use super::super::image_cache::ConversationImageCache;
use super::super::tests::plain;
use super::{
    ManualBackend, ManualScript, collect_texts_with_colors, decoded_payload, doc_with_picture_and_below, find_text_y,
    image_embed, push_outcome, run_view_frame,
};

pub(super) const BELOW: &str = "BELOW_PICTURE_ANCHOR_LINE";
const NATURAL: [u32; 2] = [1200, 800];
const VIEWPORT: Vec2 = Vec2::new(760.0, 900.0);

/// A manual cache with a clock that the test moves.
pub(super) struct Rig {
    ctx: Context,
    view: ConversationView,
    cache: ConversationImageCache,
    pub(super) script: Arc<Mutex<ManualScript>>,
    clock: Arc<Mutex<Instant>>,
    frame_time: f64,
}

impl Rig {
    pub(super) fn new(view_id: u64) -> Self {
        let script = Arc::new(Mutex::new(ManualScript::default()));
        let clock = Arc::new(Mutex::new(Instant::now()));
        let cache_clock = Arc::clone(&clock);
        let cache = ConversationImageCache::with_backend_and_clock(
            ConversationAssetRoots::default(),
            Box::new(ManualBackend(Arc::clone(&script))),
            Box::new(move || *cache_clock.lock().expect("clock")),
            64 * 1024 * 1024,
            64,
            2,
            256,
        );
        Self {
            ctx: Context::default(),
            view: ConversationView::new(view_id),
            cache,
            script,
            clock,
            frame_time: 1.0,
        }
    }

    pub(super) fn advance(&mut self, by: Duration) {
        *self.clock.lock().expect("clock") += by;
        self.frame_time += by.as_secs_f64();
    }

    /// Paint one frame and return the y of `needle` with the painted texts.
    pub(super) fn frame(&mut self, doc: &ConversationDocument, needle: &str) -> (Option<f32>, Vec<String>) {
        self.advance(Duration::from_millis(16));
        let (shapes, _) = run_view_frame(
            &self.ctx,
            &mut self.view,
            doc,
            &mut self.cache,
            VIEWPORT,
            1.0,
            self.frame_time,
        );
        let texts = collect_texts_with_colors(&shapes)
            .into_iter()
            .map(|(text, _, _)| text)
            .collect();
        (find_text_y(&shapes, needle), texts)
    }

    pub(super) fn below_y(&mut self, doc: &ConversationDocument, state: &str) -> f32 {
        let (y, texts) = self.frame(doc, BELOW);
        y.unwrap_or_else(|| panic!("line below the picture must be painted in state '{state}' (texts={texts:?})"))
    }
}

pub(super) fn header_payload(file_size: [u32; 2]) -> ImageWorkerPayload {
    ImageWorkerPayload::Header {
        file_size,
        byte_len: 12_345,
    }
}

#[test]
fn line_below_visible_picture_does_not_move_through_loading_failed_retried_and_arrived() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut rig = Rig::new(911);
    let asset = "late-chart.png";
    let doc = doc_with_picture_and_below(image_embed(asset, 0, 0), 1);

    let loading_y = rig.below_y(&doc, "loading");
    rig.advance(Duration::from_millis(400));
    assert_eq!(rig.below_y(&doc, "loading after the delay"), loading_y);

    push_outcome(&rig.script, asset, Err(ImageLoadFailure::Missing));
    let (failed_y, failed_texts) = rig.frame(&doc, BELOW);
    assert!(
        failed_texts.iter().any(|text| text.contains("Image unavailable")),
        "the failed row must show its reason (texts={failed_texts:?})"
    );
    assert_eq!(
        failed_y,
        Some(loading_y),
        "failed: the line below a visible picture row must not move"
    );

    // A new document revision starts the retry. The size and the picture then arrive.
    let retried = doc_with_picture_and_below(image_embed(asset, 0, 0), 2);
    rig.advance(Duration::from_millis(400));
    assert_eq!(
        rig.below_y(&retried, "retried"),
        loading_y,
        "retried: the line below a visible picture row must not move"
    );
    push_outcome(&rig.script, asset, Ok(header_payload(NATURAL)));
    assert_eq!(
        rig.below_y(&retried, "size arrived"),
        loading_y,
        "size arrived: the line below a visible picture row must not move"
    );
    push_outcome(&rig.script, asset, Ok(decoded_payload(NATURAL)));
    for _ in 0..3 {
        assert_eq!(
            rig.below_y(&retried, "picture arrived"),
            loading_y,
            "picture arrived: the line below a visible picture row must not move"
        );
    }
    assert_eq!(
        rig.cache.known_size(&horizon_conversation::AssetRef::new(asset)),
        Some(NATURAL)
    );
}

#[test]
fn size_inside_the_delay_gives_the_row_the_box_of_its_size() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut rig = Rig::new(912);
    let asset = "fast-chart.png";
    let doc = doc_with_picture_and_below(image_embed(asset, 0, 0), 1);
    let metrics = super::super::metrics_for_test(1.0, ResolvedTheme::Dark);

    let standard_y = rig.below_y(&doc, "loading");
    rig.advance(Duration::from_millis(40));
    push_outcome(&rig.script, asset, Ok(header_payload(NATURAL)));
    let _ = rig.below_y(&doc, "size arrived");
    let natural_y = rig.below_y(&doc, "settled");
    let col_w = 720.0;
    let grow =
        image_embed_total_height(Some(NATURAL), col_w, &metrics) - image_embed_total_height(None, col_w, &metrics);
    assert!(grow > 1.0, "the box of the size is taller than the standard box");
    assert!(
        natural_y > standard_y + 1.0,
        "a size inside the delay must give the box of the size (standard {standard_y}, now {natural_y})"
    );
}

#[test]
fn kept_standard_box_takes_the_box_of_its_size_only_when_the_row_is_off_screen() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut rig = Rig::new(913);
    let asset = "kept-chart.png";
    let metrics = super::super::metrics_for_test(1.0, ResolvedTheme::Dark);
    let standard_h =
        160.0 * metrics.picture_scale + (IMAGE_CAPTION_HEIGHT * metrics.zoom).round() + EMBED_FRAME_BORDER_WIDTH * 2.0;

    let mut blocks = vec![Block {
        id: BlockId::new(1),
        body: BlockBody::Agent(vec![Node::Embed(image_embed(asset, 0, 0))]),
    }];
    for id in 2..=120u64 {
        blocks.push(Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!("ROW_{id:03}: steady."))])]),
        });
    }
    let doc = ConversationDocument::from_parts(true, blocks, None, 1, Vec::new());
    let asset_ref = horizon_conversation::AssetRef::new(asset);

    let _ = rig.frame(&doc, "ROW_002");
    rig.view.set_scroll_offset_y(0.0);
    let (first_y, _) = rig.frame(&doc, "ROW_002");
    let first_y = first_y.expect("row below the picture at the top");
    rig.advance(Duration::from_millis(400));
    let _ = rig.frame(&doc, "ROW_002");
    push_outcome(&rig.script, asset, Ok(decoded_payload(NATURAL)));
    for _ in 0..3 {
        let (y, _) = rig.frame(&doc, "ROW_002");
        assert_eq!(y, Some(first_y), "a visible row keeps the standard box");
    }
    assert_eq!(
        crate::conversation_view::EmbedPainter::known_image_size(&rig.cache, &asset_ref),
        None,
        "the estimate of a kept row uses the standard box"
    );

    // A part of the row is on the screen: the row keeps the standard box.
    rig.view.set_scroll_offset_y(standard_h - 20.0);
    let (partial_y, _) = rig.frame(&doc, "ROW_002");
    let (partial_again, _) = rig.frame(&doc, "ROW_002");
    assert_eq!(partial_y, partial_again, "a partly visible row keeps its box");
    assert_eq!(
        crate::conversation_view::EmbedPainter::known_image_size(&rig.cache, &asset_ref),
        None
    );

    // The row is fully above the viewport: it takes the box of its size, and the visible
    // lines do not move.
    rig.view.set_scroll_offset_y(2_400.0);
    let (_, texts) = rig.frame(&doc, "ROW_002");
    let marker = texts
        .iter()
        .find(|text| text.starts_with("ROW_"))
        .cloned()
        .expect("a visible row marker");
    let (before, _) = rig.frame(&doc, &marker);
    for _ in 0..3 {
        let (after, _) = rig.frame(&doc, &marker);
        assert_eq!(
            after, before,
            "visible lines must not move when an off-screen row changes its box"
        );
    }
    assert_eq!(
        crate::conversation_view::EmbedPainter::known_image_size(&rig.cache, &asset_ref),
        Some(NATURAL),
        "a row that is off the screen takes the box of its size"
    );
}

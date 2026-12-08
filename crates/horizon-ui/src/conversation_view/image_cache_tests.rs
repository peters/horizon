//! Automated tests for conversation image embeds: budget/eviction, upload pacing,
//! only-in-view decoding, zero layout jump, cancel-on-leave, failure states,
//! and unknown embed kinds.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use egui::{Context, Pos2, RawInput, Rect, Vec2};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, ConversationDocumentBuilder, Embed, EmbedKind, Inline,
    InlineStyle, Node,
};
use horizon_core::AppearanceTheme;
use horizon_core::conversation_assets::{ConversationAssetRoots, ImageLoadFailure, MAX_CONVERSATION_ASSET_BYTES};

use crate::theme;

use super::embed::{MAX_EMBED_DISPLAY_TEXT_CHARS, embed_failure_label, sanitize_embed_display_text};
use super::image_budget::MAX_DECODE_REQUESTS_PER_FRAME;
use super::image_cache::{ConversationImageCache, MAX_IN_FLIGHT_DECODES};
use super::{ConversationAction, ConversationView, ConversationViewOptions};

fn write_synthetic_png(path: &Path, width: u32, height: u32, rgba_fill: [u8; 4]) {
    let file = fs::File::create(path).expect("create png");
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    let pixel_count = (width as usize) * (height as usize);
    let mut data = Vec::with_capacity(pixel_count * 4);
    for _ in 0..pixel_count {
        data.extend_from_slice(&rgba_fill);
    }
    writer.write_image_data(&data).expect("png data");
}

fn plain(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }
}

fn setup_ctx() -> Context {
    let ctx = Context::default();
    theme::apply(&ctx, AppearanceTheme::Dark);
    ctx
}

fn run_frame_with_output(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    cache: &mut ConversationImageCache,
    size: Vec2,
) -> (super::ConversationViewOutput, egui::FullOutput) {
    let mut out = super::ConversationViewOutput::default();
    let full = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..RawInput::default()
        },
        |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                out = view.show_with_embed_painter(ui, doc, ConversationViewOptions::default(), cache);
            });
        },
    );
    (out, full)
}

fn run_frame(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    cache: &mut ConversationImageCache,
    size: Vec2,
) -> super::ConversationViewOutput {
    let (out, mut full) = run_frame_with_output(ctx, view, doc, cache, size);
    full.textures_delta.clear();
    out
}

fn collect_painted_text(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
    fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
            egui::Shape::Vec(list) => {
                for item in list {
                    walk(item, out);
                }
            }
            _ => {}
        }
    }
    let mut texts = Vec::new();
    for clipped in shapes {
        walk(&clipped.shape, &mut texts);
    }
    texts
}

fn wait_until_uploaded(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    cache: &mut ConversationImageCache,
    asset: &AssetRef,
    size: Vec2,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cache.has_uploaded_texture(asset) {
        let _ = run_frame(ctx, view, doc, cache, size);
        if cache.has_uploaded_texture(asset) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for texture upload of {}",
            asset.as_str()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn aspect_ratio_and_reserved_box_do_not_jump_when_pixels_arrive() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    write_synthetic_png(&tmp.path().join("tide.png"), 640, 320, [50, 140, 220, 255]);

    let asset = AssetRef::new("tide.png");
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: asset.clone(),
                width: 640,
                height: 320,
                fallback: "Tide chart".to_owned(),
            })]),
        }],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let ctx = setup_ctx();
    let mut view = ConversationView::new(101);
    let mut cache =
        ConversationImageCache::new(ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())), None);
    let viewport = Vec2::new(900.0, 600.0);

    // Frame 1: placeholder before decode completes.
    let before = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
    let height_before = before.total_height;
    assert!(height_before > 100.0);

    // Wait for worker decode and GPU upload.
    wait_until_uploaded(&ctx, &mut view, &doc, &mut cache, &asset, viewport);
    let after = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
    let height_after = after.total_height;

    assert!(
        (height_before - height_after).abs() < 0.5,
        "block height jumped when pixels arrived: before={height_before}, after={height_after}"
    );
}

#[test]
fn texture_budget_evicts_lru_keeps_reserved_box_and_reloads_in_view() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    for i in 0..4u8 {
        write_synthetic_png(
            &tmp.path().join(format!("img-{i}.png")),
            128,
            128,
            [30 * (i + 1), 100, 180, 255],
        );
    }

    // Each 128x128 RGBA texture is 65,536 bytes. Budget of 140,000 bytes fits at most 2 textures.
    // Place the images in a scrollable list so 0..1 are visible at top and 2..3 are visible
    // after scrolling down; off-screen textures are LRU-evicted while retaining `known_size`.
    let budget = 140_000usize;
    let ctx = setup_ctx();
    let mut cache = ConversationImageCache::with_budget(
        ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())),
        None,
        budget,
        2,
    );
    let viewport = Vec2::new(900.0, 260.0);

    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    for i in 0..4u64 {
        builder
            .push_block(Block {
                id: BlockId::new(i + 1),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new(format!("img-{i}.png")),
                    width: 128,
                    height: 128,
                    fallback: format!("img-{i}.png"),
                })]),
            })
            .expect("valid block");
        for pad in 0..6u64 {
            builder
                .push_block(Block {
                    id: BlockId::new(100 + i * 10 + pad),
                    body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(
                        "Spacer paragraph between images so earlier images leave the viewport.",
                    )])]),
                })
                .expect("valid block");
        }
    }
    let doc = builder.build();
    let mut view = ConversationView::new(102);

    // Load top image first.
    view.set_scroll_offset_y(0.0);
    wait_until_uploaded(&ctx, &mut view, &doc, &mut cache, &AssetRef::new("img-0.png"), viewport);
    assert!(cache.texture_bytes_used() <= budget);

    // Scroll progressively down so img-0 leaves view and later images force LRU eviction.
    // Wait for visible decodes to finish at each scroll stop before advancing so CPU
    // load never cancels an in-flight decode before it uploads.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut scroll_y = 0.0_f32;
    while cache.stats().evictions == 0 {
        scroll_y = (scroll_y + 180.0).min(2_400.0);
        view.set_scroll_offset_y(scroll_y);
        let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
        while cache.in_flight_count() > 0 {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for off-screen LRU eviction"
            );
            std::thread::sleep(Duration::from_millis(5));
            let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
            assert!(
                cache.texture_bytes_used() <= budget,
                "texture bytes {} exceeded budget {budget}",
                cache.texture_bytes_used()
            );
        }
        for _ in 0..3 {
            let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
            assert!(
                cache.texture_bytes_used() <= budget,
                "texture bytes {} exceeded budget {budget}",
                cache.texture_bytes_used()
            );
        }
        if cache.stats().evictions > 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for off-screen LRU eviction"
        );
    }

    assert!(cache.stats().evictions >= 1);
    assert!(cache.texture_bytes_used() <= budget);
    // Evicted img-0 still retains its known dimensions so layout never jumps, and reloads in view.
    let img0 = AssetRef::new("img-0.png");
    assert_eq!(cache.known_size(&img0), Some([128, 128]));
    view.set_scroll_offset_y(0.0);
    wait_until_uploaded(&ctx, &mut view, &doc, &mut cache, &img0, viewport);
    assert!(cache.texture_bytes_used() <= budget);
}

#[test]
fn scrolling_2000_blocks_with_300_images_bounds_decodes_to_visible_window() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    // Create 10 distinct files reused across 300 unique AssetRef paths (via relative `./` or distinct files).
    for i in 0..300 {
        write_synthetic_png(&tmp.path().join(format!("pic-{i:03}.png")), 64, 48, [80, 160, 120, 255]);
    }

    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    let mut img_idx = 0usize;
    for i in 0..2_000u64 {
        let nodes = if i % 6 == 0 && img_idx < 300 {
            let asset = AssetRef::new(format!("pic-{img_idx:03}.png"));
            img_idx += 1;
            vec![Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset,
                width: 64,
                height: 48,
                fallback: "synthetic".to_owned(),
            })]
        } else {
            vec![Node::Paragraph(vec![plain(&format!("Turn {i} synthetic text."))])]
        };
        builder
            .push_block(Block {
                id: BlockId::new(i + 1),
                body: BlockBody::Agent(nodes),
            })
            .expect("valid block");
    }
    assert_eq!(img_idx, 300);
    let doc = builder.build();

    let ctx = setup_ctx();
    let mut view = ConversationView::new(103);
    view.set_scroll_offset_y(0.0);
    let mut cache =
        ConversationImageCache::new(ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())), None);
    let viewport = Vec2::new(900.0, 600.0);

    // Render top of document only.
    for _ in 0..6 {
        let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
        std::thread::sleep(Duration::from_millis(5));
    }

    let stats_at_top = cache.stats();
    assert!(
        stats_at_top.decode_requests > 0 && stats_at_top.decode_requests < 25,
        "only visible images should decode at top of 2,000-block doc, got {}",
        stats_at_top.decode_requests
    );

    // Jump to middle of document; off-screen images from top should not trigger all 300.
    let block_count = u16::try_from(doc.blocks.len()).expect("block count fits u16");
    view.set_scroll_offset_y(f32::from(block_count) * 20.0);
    for _ in 0..6 {
        let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
        std::thread::sleep(Duration::from_millis(5));
    }

    let stats_after_jump = cache.stats();
    assert!(
        stats_after_jump.decode_requests < 50,
        "total decodes across 300-image doc must stay bounded, got {}",
        stats_after_jump.decode_requests
    );
}

#[test]
fn cancel_on_leave_cancels_in_flight_requests_when_scrolled_out_of_view() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    for i in 0..20 {
        write_synthetic_png(&tmp.path().join(format!("c-{i}.png")), 256, 256, [120, 90, 200, 255]);
    }

    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    for i in 0..20u64 {
        builder
            .push_block(Block {
                id: BlockId::new(i + 1),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new(format!("c-{i}.png")),
                    width: 256,
                    height: 256,
                    fallback: format!("c-{i}.png"),
                })]),
            })
            .expect("valid");
    }
    for i in 20..200u64 {
        builder
            .push_block(Block {
                id: BlockId::new(i + 1),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain("Filler line below images.")])]),
            })
            .expect("valid");
    }
    let doc = builder.build();

    let ctx = setup_ctx();
    let mut view = ConversationView::new(104);
    view.set_scroll_offset_y(0.0);
    let mut cache =
        ConversationImageCache::new(ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())), None);
    let viewport = Vec2::new(900.0, 600.0);

    // Frame 1 at top schedules image decodes.
    let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
    let scheduled = cache.stats().decode_requests;
    assert!(scheduled > 0);

    // Immediately scroll far away on Frame 2; any still-in-flight jobs must be cancelled.
    view.set_scroll_offset_y(10_000.0);
    let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
    assert_eq!(
        cache.in_flight_count(),
        0,
        "leaving view must leave zero in-flight requests for off-screen blocks"
    );
}

fn image_embed_node(asset: &AssetRef, fallback: &str) -> Node {
    Node::Embed(Embed {
        kind: EmbedKind::Image,
        asset: asset.clone(),
        width: 0,
        height: 0,
        fallback: fallback.to_owned(),
    })
}

#[test]
fn failure_states_and_unknown_kind_render_cleanly_with_correct_open_rules() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    fs::write(tmp.path().join("corrupt.png"), b"\x89PNG\r\n\x1a\nnot-valid-png").expect("corrupt");
    let f = fs::File::create(tmp.path().join("huge.png")).expect("huge");
    f.set_len(MAX_CONVERSATION_ASSET_BYTES + 1).expect("set_len");
    drop(f);

    let missing_ref = AssetRef::new("missing.png");
    let refused_ref = AssetRef::new("https://example.com/remote.png");
    let huge_ref = AssetRef::new("huge.png");
    let corrupt_ref = AssetRef::new("corrupt.png");
    let unknown_ref = AssetRef::new("harbours.gpkg");

    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![
                image_embed_node(&missing_ref, "missing"),
                image_embed_node(&refused_ref, "refused"),
                image_embed_node(&huge_ref, "huge"),
                image_embed_node(&corrupt_ref, "corrupt"),
                Node::Embed(Embed {
                    kind: EmbedKind::Other("gpkg".to_owned()),
                    asset: unknown_ref.clone(),
                    width: 0,
                    height: 0,
                    fallback: "2.4 MB".to_owned(),
                }),
            ]),
        }],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let ctx = setup_ctx();
    let mut view = ConversationView::new(105);
    let mut cache =
        ConversationImageCache::new(ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())), None);
    let viewport = Vec2::new(900.0, 900.0);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
        if cache.failure(&missing_ref).is_some()
            && cache.failure(&refused_ref).is_some()
            && cache.failure(&huge_ref).is_some()
            && cache.failure(&corrupt_ref).is_some()
        {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for failure states");
        std::thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(cache.failure(&missing_ref), Some(ImageLoadFailure::Missing));
    assert!(!ImageLoadFailure::Missing.allows_open());
    assert_eq!(cache.failure(&refused_ref), Some(ImageLoadFailure::Refused));
    assert!(!ImageLoadFailure::Refused.allows_open());
    assert_eq!(
        embed_failure_label(ImageLoadFailure::Missing),
        embed_failure_label(ImageLoadFailure::Refused),
        "missing and refused paths must show identical failure text"
    );
    assert_eq!(cache.failure(&huge_ref), Some(ImageLoadFailure::TooLarge));
    assert!(ImageLoadFailure::TooLarge.allows_open());
    assert_eq!(cache.failure(&corrupt_ref), Some(ImageLoadFailure::DecodeError));
    assert!(ImageLoadFailure::DecodeError.allows_open());

    // Render one settled frame and inspect the painted text to prove both the
    // unknown-kind file name + Open control and identical missing/refused labels.
    let (_, full) = run_frame_with_output(&ctx, &mut view, &doc, &mut cache, viewport);
    let painted = collect_painted_text(&full.shapes);
    assert!(
        painted.iter().any(|t| t.contains("harbours.gpkg")),
        "unknown-kind embed must paint its file name, got {painted:?}"
    );
    assert!(
        painted.iter().any(|t| t == "Open"),
        "unknown-kind embed must paint the Open control, got {painted:?}"
    );
    let unavailable_count = painted
        .iter()
        .filter(|t| t.contains(embed_failure_label(ImageLoadFailure::Missing)))
        .count();
    assert_eq!(
        unavailable_count, 2,
        "missing and refused embeds must both paint the same unavailable label, got {painted:?}"
    );

    // Unknown kind never triggers a worker decode or failure.
    assert_eq!(cache.failure(&unknown_ref), None);
    assert!(!cache.has_uploaded_texture(&unknown_ref));
    // Verify ConversationAction::EmbedOpenRequested type stays unchanged.
    let _check_action = ConversationAction::EmbedOpenRequested {
        block_id: BlockId::new(1),
        asset: unknown_ref,
    };
}

#[test]
fn texture_count_limit_evicts_lru_and_bounds_uploaded_textures() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    for i in 0..5u8 {
        write_synthetic_png(&tmp.path().join(format!("cnt-{i}.png")), 32, 32, [60, 120, 180, 255]);
    }

    let max_textures = 2usize;
    let ctx = setup_ctx();
    let mut cache = ConversationImageCache::with_limits(
        ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())),
        None,
        64 * 1024 * 1024,
        max_textures,
        2,
        64,
    );
    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    for i in 0..5u64 {
        builder
            .push_block(Block {
                id: BlockId::new(i + 1),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new(format!("cnt-{i}.png")),
                    width: 32,
                    height: 32,
                    fallback: format!("cnt-{i}.png"),
                })]),
            })
            .expect("valid block");
        for pad in 0..6u64 {
            builder
                .push_block(Block {
                    id: BlockId::new(200 + i * 10 + pad),
                    body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(
                        "Spacer paragraph between images so earlier textures leave view.",
                    )])]),
                })
                .expect("valid block");
        }
    }
    let doc = builder.build();
    let mut view = ConversationView::new(106);
    let viewport = Vec2::new(900.0, 260.0);

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut scroll_y = 0.0_f32;
    while cache.stats().uploads < 4 {
        view.set_scroll_offset_y(scroll_y);
        let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
        while cache.in_flight_count() > 0 {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for texture count eviction"
            );
            std::thread::sleep(Duration::from_millis(5));
            let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
            assert!(
                cache.uploaded_texture_count() <= max_textures,
                "uploaded texture count {} exceeded limit {max_textures}",
                cache.uploaded_texture_count()
            );
        }
        for _ in 0..3 {
            let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
            assert!(
                cache.uploaded_texture_count() <= max_textures,
                "uploaded texture count {} exceeded limit {max_textures}",
                cache.uploaded_texture_count()
            );
        }
        if cache.stats().uploads >= 4 {
            break;
        }
        scroll_y = (scroll_y + 240.0).min(2_600.0);
        assert!(
            Instant::now() < deadline,
            "timed out waiting for texture count eviction"
        );
    }
    assert!(cache.stats().evictions >= 2);
    assert!(cache.uploaded_texture_count() <= max_textures);
}

#[test]
fn texture_uploads_per_frame_are_bounded_to_limit() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    for i in 0..6u8 {
        write_synthetic_png(&tmp.path().join(format!("up-{i}.png")), 32, 32, [90, 140, 200, 255]);
    }

    let max_uploads_per_frame = 2usize;
    let ctx = setup_ctx();
    let mut cache = ConversationImageCache::with_budget(
        ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())),
        None,
        64 * 1024 * 1024,
        max_uploads_per_frame,
    );
    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    for i in 0..6u64 {
        builder
            .push_block(Block {
                id: BlockId::new(i + 1),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new(format!("up-{i}.png")),
                    width: 32,
                    height: 32,
                    fallback: format!("up-{i}.png"),
                })]),
            })
            .expect("valid block");
    }
    let doc = builder.build();
    let mut view = ConversationView::new(107);
    let viewport = Vec2::new(900.0, 1600.0);

    // Frame 1 schedules the first batch (bounded by MAX_DECODE_REQUESTS_PER_FRAME = 4).
    // Give the worker a moment to finish all 4 decodes before running Frame 2 so all 4
    // are ready simultaneously and Frame 2 must cap uploads at `max_uploads_per_frame` (2).
    let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
    let expected_ready = u64::try_from(MAX_DECODE_REQUESTS_PER_FRAME).expect("fits u64");
    let deadline = Instant::now() + Duration::from_secs(5);
    while cache.stats().decodes_completed < expected_ready {
        cache.poll_worker();
        if cache.stats().decodes_completed >= expected_ready {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for worker decodes");
        std::thread::sleep(Duration::from_millis(5));
    }

    let before = cache.stats().uploads;
    let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
    let delta = cache.stats().uploads - before;
    assert!(
        delta <= u64::try_from(max_uploads_per_frame).expect("fits u64"),
        "single frame uploaded {delta} textures, exceeding limit {max_uploads_per_frame}"
    );
    assert_eq!(delta, 2);
}

#[test]
fn in_flight_requests_are_bounded_by_max_in_flight_decodes() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    for i in 0..16u8 {
        write_synthetic_png(&tmp.path().join(format!("q-{i}.png")), 64, 64, [40, 80, 160, 255]);
    }

    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    for i in 0..16u64 {
        builder
            .push_block(Block {
                id: BlockId::new(i + 1),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new(format!("q-{i}.png")),
                    width: 64,
                    height: 64,
                    fallback: format!("q-{i}.png"),
                })]),
            })
            .expect("valid block");
    }
    let doc = builder.build();
    let ctx = setup_ctx();
    let mut view = ConversationView::new(108);
    let mut cache =
        ConversationImageCache::new(ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())), None);

    let _ = run_frame(&ctx, &mut view, &doc, &mut cache, Vec2::new(900.0, 2400.0));
    assert!(
        cache.in_flight_count() <= MAX_IN_FLIGHT_DECODES,
        "in_flight_count {} exceeded MAX_IN_FLIGHT_DECODES ({MAX_IN_FLIGHT_DECODES})",
        cache.in_flight_count()
    );
    assert_eq!(
        cache.stats().decode_requests,
        u64::try_from(MAX_DECODE_REQUESTS_PER_FRAME).expect("fits u64"),
        "single frame must cap submitted decode requests at MAX_DECODE_REQUESTS_PER_FRAME"
    );
    // A second frame may submit another batch, still staying within MAX_IN_FLIGHT_DECODES.
    let _ = run_frame(&ctx, &mut view, &doc, &mut cache, Vec2::new(900.0, 2400.0));
    assert!(
        cache.in_flight_count() <= MAX_IN_FLIGHT_DECODES,
        "in_flight_count {} exceeded MAX_IN_FLIGHT_DECODES ({MAX_IN_FLIGHT_DECODES})",
        cache.in_flight_count()
    );
}

#[test]
fn failures_are_remembered_and_entry_cache_is_bounded() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let ctx = setup_ctx();
    let max_entries = 4usize;
    let mut cache = ConversationImageCache::with_limits(
        ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())),
        None,
        64 * 1024 * 1024,
        16,
        2,
        max_entries,
    );

    let missing_ref = AssetRef::new("nope.png");
    let refused_ref = AssetRef::new("../outside.png");
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![
                Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: missing_ref.clone(),
                    width: 0,
                    height: 0,
                    fallback: "missing".to_owned(),
                }),
                Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: refused_ref.clone(),
                    width: 0,
                    height: 0,
                    fallback: "refused".to_owned(),
                }),
            ]),
        }],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };
    let mut view = ConversationView::new(109);
    let viewport = Vec2::new(900.0, 600.0);

    let deadline = Instant::now() + Duration::from_secs(5);
    while cache.failure(&missing_ref).is_none() || cache.failure(&refused_ref).is_none() {
        let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
        assert!(Instant::now() < deadline, "timed out waiting for failures");
        std::thread::sleep(Duration::from_millis(5));
    }

    let probes_after_fail = cache.stats().header_probes;
    let decodes_after_fail = cache.stats().decode_requests;
    // Subsequent frames must NOT re-request the remembered failures.
    for _ in 0..5 {
        let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
    }
    assert_eq!(cache.stats().header_probes, probes_after_fail);
    assert_eq!(cache.stats().decode_requests, decodes_after_fail);

    // Feed more distinct assets than `max_entries` across separate frames; entry count stays bounded.
    for i in 0..8u64 {
        let one_doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId::new(100 + i),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new(format!("extra-{i}.png")),
                    width: 0,
                    height: 0,
                    fallback: format!("extra-{i}.png"),
                })]),
            }],
            status: None,
            revision: 2 + i,
            agent_sent_files: Vec::new(),
            permission_prompt: None,
        };
        let _ = run_frame(&ctx, &mut view, &one_doc, &mut cache, viewport);
        assert!(
            cache.entry_count() <= max_entries,
            "entry_count {} exceeded max_entries {max_entries}",
            cache.entry_count()
        );
    }
}

#[test]
fn idle_frames_with_uploaded_and_failed_images_request_no_repaint() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    write_synthetic_png(&tmp.path().join("steady.png"), 64, 64, [40, 120, 80, 255]);
    let ok_ref = AssetRef::new("steady.png");
    let bad_ref = AssetRef::new("missing-idle.png");

    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![
                Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: ok_ref.clone(),
                    width: 64,
                    height: 64,
                    fallback: "steady".to_owned(),
                }),
                Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: bad_ref.clone(),
                    width: 0,
                    height: 0,
                    fallback: "missing".to_owned(),
                }),
            ]),
        }],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let ctx = setup_ctx();
    let mut view = ConversationView::new(110);
    let mut cache = ConversationImageCache::new(
        ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())),
        Some(ctx.clone()),
    );
    let viewport = Vec2::new(900.0, 600.0);

    let deadline = Instant::now() + Duration::from_secs(5);
    while !cache.has_uploaded_texture(&ok_ref) || cache.failure(&bad_ref).is_none() {
        let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
        assert!(Instant::now() < deadline, "timed out waiting for idle state");
        std::thread::sleep(Duration::from_millis(5));
    }

    // One settle frame to clear any repaint requested on the upload frame itself.
    let _ = run_frame(&ctx, &mut view, &doc, &mut cache, viewport);
    let repaints_before = cache.stats().repaint_requests;
    // Next idle frame must not request a continuous repaint.
    let (_, full) = run_frame_with_output(&ctx, &mut view, &doc, &mut cache, viewport);
    let repaint_after = full
        .viewport_output
        .values()
        .map(|vo| vo.repaint_delay)
        .min()
        .unwrap_or(Duration::MAX);
    assert_eq!(
        cache.stats().repaint_requests,
        repaints_before,
        "settled image cache must emit zero repaint requests on idle frames"
    );
    assert_eq!(
        repaint_after,
        Duration::MAX,
        "idle conversation view with settled pictures must not request continuous repaint"
    );
}

#[test]
fn dropping_cache_with_queued_jobs_returns_at_once() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    for i in 0..8u8 {
        write_synthetic_png(&tmp.path().join(format!("drop-{i}.png")), 512, 512, [60, 90, 150, 255]);
    }
    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    for i in 0..8u64 {
        builder
            .push_block(Block {
                id: BlockId::new(i + 1),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new(format!("drop-{i}.png")),
                    width: 512,
                    height: 512,
                    fallback: format!("drop-{i}.png"),
                })]),
            })
            .expect("valid block");
    }
    let doc = builder.build();
    let ctx = setup_ctx();

    // Measure best of 5 samples so a single OS scheduling pause does not flake.
    let mut best_drop = Duration::MAX;
    for sample in 0..5u64 {
        let mut view = ConversationView::new(200 + sample);
        let mut cache =
            ConversationImageCache::new(ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())), None);
        let _ = run_frame(&ctx, &mut view, &doc, &mut cache, Vec2::new(900.0, 2000.0));
        let start = Instant::now();
        drop(cache);
        drop(view);
        best_drop = best_drop.min(start.elapsed());
    }
    assert!(
        best_drop < Duration::from_millis(250),
        "dropping view and cache with queued decode jobs must return promptly (best={best_drop:?})"
    );
}

#[test]
fn embed_display_text_sanitizer_table_preserves_file_names_and_strips_unsafe_chars() {
    // Table of (case_name, input, expected_output).
    let cases: &[(&str, &str, &str)] = &[
        ("ascii letters and digits", "TideCurve2026.png", "TideCurve2026.png"),
        ("space", "harbour tide curve.png", "harbour tide curve.png"),
        (
            "ordinary punctuation - _ . , + = @ ( ) [ ] # ~",
            "tide-curve_v2.1,a+b=c@2x(1)[draft]#4~bak.png",
            "tide-curve_v2.1,a+b=c@2x(1)[draft]#4~bak.png",
        ),
        ("fixture hyphenated names", "tide-curve.png", "tide-curve.png"),
        ("nordic letters", "sjøkart-æøå-ÆØÅ.png", "sjøkart-æøå-ÆØÅ.png"),
        ("cjk letters", "港口潮位図-2026.png", "港口潮位図-2026.png"),
        ("emoji", "tide-🌊-⛵.png", "tide-🌊-⛵.png"),
        ("c0 controls", "a\x00\x07\x08\t\n\x0B\x0C\r\x1B\x1Fb-c.png", "ab-c.png"),
        ("del control", "tide\x7F-curve.png", "tide-curve.png"),
        (
            "c1 controls",
            "tide\u{0080}\u{0085}\u{009B}\u{009F}-curve.png",
            "tide-curve.png",
        ),
        (
            "bidi controls",
            "tide\u{061C}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2066}\u{2067}\u{2068}\u{2069}-curve.png",
            "tide-curve.png",
        ),
        (
            "zero-width and invisible format",
            "tide\u{00AD}\u{200B}\u{200C}\u{200D}\u{2060}\u{FEFF}-curve.png",
            "tide-curve.png",
        ),
        (
            "unicode line and paragraph separators",
            "tide\u{2028}-\u{2029}curve.png",
            "tide-curve.png",
        ),
    ];
    for &(name, input, expected) in cases {
        let actual = sanitize_embed_display_text(input, MAX_EMBED_DISPLAY_TEXT_CHARS);
        assert_eq!(actual, expected, "sanitizer table case '{name}' failed");
    }

    // Exhaustively verify every C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) code point is stripped.
    let all_controls: String = (0x00u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80u32..=0x9F)
        .filter_map(char::from_u32)
        .collect();
    assert_eq!(
        sanitize_embed_display_text(&format!("a-{all_controls}-b.png"), MAX_EMBED_DISPLAY_TEXT_CHARS),
        "a--b.png"
    );

    // Multi-byte UTF-8 (Norwegian + CJK + emoji) truncates cleanly at char boundary with ellipsis.
    let multi = "æøå日本🌊".repeat(40);
    let bounded = sanitize_embed_display_text(&multi, MAX_EMBED_DISPLAY_TEXT_CHARS);
    assert_eq!(bounded.chars().count(), MAX_EMBED_DISPLAY_TEXT_CHARS);
    assert!(bounded.ends_with('…'));

    // Edge cases: max_chars = 0 and 1 never panic.
    assert_eq!(sanitize_embed_display_text("abc", 0), "");
    assert_eq!(sanitize_embed_display_text("abc", 1), "…");
}

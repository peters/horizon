use egui::{Color32, ColorImage, Event, Modifiers, PointerButton, Pos2, RawInput, TextureId, TextureOptions, pos2};
use horizon_conversation::{AssetRef, ComposerAction, ComposerAttachment};

use super::super::{
    AttachmentTileCacheState, AttachmentTileVisual, ComposerProps, ComposerWidgetState, attachment_remove_rect,
    cover_uv, tile_visual_for,
};
use super::{run_frame, sample_attachment};

fn image_attachment(name: &str) -> ComposerAttachment {
    ComposerAttachment {
        asset: AssetRef::new(format!("/home/demo/{name}")),
        name: name.to_owned(),
        byte_size: 4096,
        is_image: true,
        upload_percent: None,
    }
}

fn pdf_attachment(name: &str) -> ComposerAttachment {
    ComposerAttachment {
        asset: AssetRef::new(format!("/home/demo/{name}")),
        name: name.to_owned(),
        byte_size: 4096,
        is_image: false,
        upload_percent: None,
    }
}

fn click_frame(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    pos: Pos2,
) -> super::ComposerOutput {
    let mut press = RawInput::default();
    press.events.push(Event::PointerMoved(pos));
    press.events.push(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    let _ = run_frame(ctx, press, state, props);

    let mut release = RawInput::default();
    release.events.push(Event::PointerMoved(pos));
    release.events.push(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    run_frame(ctx, release, state, props)
}

#[test]
fn tile_visual_table_maps_every_cache_state_without_fallback() {
    let tex = TextureId::Managed(42);
    let cases = [
        (AttachmentTileCacheState::NotImage, AttachmentTileVisual::FileLabel),
        (AttachmentTileCacheState::Loading, AttachmentTileVisual::PictureIcon),
        (AttachmentTileCacheState::Failed, AttachmentTileVisual::PictureIcon),
        (
            AttachmentTileCacheState::Ready {
                texture_id: tex,
                size: [128, 96],
            },
            AttachmentTileVisual::Thumbnail {
                texture_id: tex,
                size: [128, 96],
            },
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(tile_visual_for(input), expected, "state {input:?}");
    }

    // Aspect-fill center-crop UVs for square, landscape, portrait, and degenerate sizes.
    assert_eq!(
        cover_uv([100, 100]),
        egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
    );
    assert_eq!(
        cover_uv([0, 100]),
        egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
    );
    let wide = cover_uv([200, 100]);
    assert!((wide.min.x - 0.25).abs() < 1e-5 && (wide.max.x - 0.75).abs() < 1e-5);
    assert!((wide.min.y - 0.0).abs() < 1e-5 && (wide.max.y - 1.0).abs() < 1e-5);
    let tall = cover_uv([100, 200]);
    assert!((tall.min.y - 0.25).abs() < 1e-5 && (tall.max.y - 0.75).abs() < 1e-5);
    assert!((tall.min.x - 0.0).abs() < 1e-5 && (tall.max.x - 1.0).abs() < 1e-5);
}

#[test]
fn attachment_tile_has_zero_layout_shift_across_loading_ready_and_failed() {
    let ctx = egui::Context::default();
    let tex = ctx.load_texture(
        "thumb-test",
        ColorImage::filled([64, 48], Color32::from_rgb(40, 120, 200)),
        TextureOptions::LINEAR,
    );
    let mut state = ComposerWidgetState::new();
    state.draft.set_text("Check both charts".to_owned()).expect("draft");
    state.draft.push_attachment(image_attachment("a.png")).expect("a");
    state.draft.push_attachment(image_attachment("b.png")).expect("b");
    state.draft.push_attachment(pdf_attachment("report.pdf")).expect("pdf");

    let loading_thumbs = [
        AttachmentTileCacheState::Loading,
        AttachmentTileCacheState::Loading,
        AttachmentTileCacheState::NotImage,
    ];
    let mut props = ComposerProps::new("thumb_shift");
    props.attachment_thumbs = &loading_thumbs;
    // Settle initial focus height before comparing tile states.
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let loading_out = run_frame(&ctx, RawInput::default(), &mut state, &props);

    let ready_thumbs = [
        AttachmentTileCacheState::Ready {
            texture_id: tex.id(),
            size: [64, 48],
        },
        AttachmentTileCacheState::Failed,
        AttachmentTileCacheState::NotImage,
    ];
    props.attachment_thumbs = &ready_thumbs;
    let ready_out = run_frame(&ctx, RawInput::default(), &mut state, &props);

    assert_eq!(loading_out.attachment_tile_rects.len(), 3);
    assert_eq!(
        loading_out.attachment_tile_rects, ready_out.attachment_tile_rects,
        "tile rects must not shift when thumbnails load or fail"
    );
    assert_eq!(
        loading_out.drop_rect, ready_out.drop_rect,
        "composer drop rect must not shift when thumbnails load or fail"
    );
    assert_eq!(
        loading_out.field_rect, ready_out.field_rect,
        "text field rect must not shift when thumbnails load or fail"
    );
}

#[test]
fn click_target_splits_between_tile_preview_and_remove_button_without_changing_keyboard_order() {
    let ctx = egui::Context::default();
    let tex = ctx.load_texture(
        "thumb-click",
        ColorImage::filled([64, 64], Color32::from_rgb(60, 160, 90)),
        TextureOptions::LINEAR,
    );
    let mut state = ComposerWidgetState::new();
    state.draft.set_text("Draft stays".to_owned()).expect("draft");
    state
        .draft
        .push_attachment(sample_attachment("first.png"))
        .expect("first");
    state.draft.push_attachment(pdf_attachment("notes.pdf")).expect("pdf");

    let thumbs = [
        AttachmentTileCacheState::Ready {
            texture_id: tex.id(),
            size: [64, 64],
        },
        AttachmentTileCacheState::NotImage,
    ];
    let mut props = ComposerProps::new("thumb_click_split");
    props.attachment_thumbs = &thumbs;

    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);
    let steady = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(steady.has_focus, "composer text field holds focus");
    let img_tile = steady.attachment_tile_rects[0];
    let img_rm = steady.attachment_remove_rects[0].expect("remove rect");
    assert_eq!(img_rm, attachment_remove_rect(img_tile));
    let pdf_tile = steady.attachment_tile_rects[1];

    // 1. Clicking inside the image tile body (away from the remove button) emits preview_attachment only.
    let tile_body_pos = pos2(img_tile.left() + 14.0, img_tile.bottom() - 14.0);
    assert!(!img_rm.contains(tile_body_pos));
    let preview_out = click_frame(&ctx, &mut state, &props, tile_body_pos);
    assert_eq!(
        preview_out.preview_attachment.as_ref().map(|a| a.name.as_str()),
        Some("first.png"),
        "clicking image tile body must request preview"
    );
    assert!(
        preview_out.actions.is_empty(),
        "clicking image tile body must not remove attachment: {:?}",
        preview_out.actions
    );

    // 2. Clicking inside the non-image (PDF) tile body does not open the picture preview.
    let pdf_body_pos = pos2(pdf_tile.left() + 14.0, pdf_tile.bottom() - 14.0);
    let pdf_out = click_frame(&ctx, &mut state, &props, pdf_body_pos);
    assert!(
        pdf_out.preview_attachment.is_none(),
        "clicking a non-image tile must not request picture preview"
    );
    assert!(pdf_out.actions.is_empty());

    // 3. Clicking the remove button emits RemoveAttachment and does NOT request preview.
    let rm_out = click_frame(&ctx, &mut state, &props, img_rm.center());
    assert_eq!(rm_out.actions, vec![ComposerAction::RemoveAttachment { index: 0 }]);
    assert!(
        rm_out.preview_attachment.is_none(),
        "clicking remove button must not open preview"
    );
    assert_eq!(state.draft.text, "Draft stays");
}

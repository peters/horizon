use horizon_core::sync::{HomeDevicePicture, HomeJpegReason};

use super::*;

fn has_text(output: &egui::FullOutput, label: &str) -> bool {
    output.shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::Text(text) => text.galley.text() == label,
        _ => false,
    })
}

fn render_device(ctx: &egui::Context, state: &mut DeviceUiState, device: &DevicePanelState) -> egui::FullOutput {
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
            ..Default::default()
        },
        |ui| state.show(ui, device, true),
    )
    .discard_textures()
}

#[test]
fn watched_by_label_formats_h264_jpeg_and_clears_when_unwatched() {
    let mut label = details::WatchedByLabel::default();
    assert_eq!(label.text(), None);

    let h264 = HomeDevicePicture::h264("dev-1", "Lab PC", 1);
    label.update(Some(&h264));
    assert_eq!(label.text(), Some("1 device · H.264"));

    let jpeg = HomeDevicePicture::jpeg("dev-1", "Lab PC", 2, HomeJpegReason::CodecSetting);
    label.update(Some(&jpeg));
    assert_eq!(label.text(), Some("2 devices · JPEG (This home is set to JPEG)"));

    let desktop_jpeg = HomeDevicePicture::jpeg("dev-1", "Lab PC", 1, HomeJpegReason::NotAllWatchersAsked);
    label.update(Some(&desktop_jpeg));
    assert_eq!(
        label.text(),
        Some("1 device · JPEG (Not every watching device asked for H.264)")
    );

    label.update(None);
    assert_eq!(label.text(), None);
}

#[test]
fn connection_details_renders_watched_by_row_only_when_watched() {
    let ctx = egui::Context::default();
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let device = fixture_device();
    let mut state = DeviceUiState {
        initialized: true,
        status: Status::Connected,
        ..Default::default()
    };

    click_label(&ctx, &mut state, &device, "Connection details");

    let without_status = render_device(&ctx, &mut state, &device);
    assert!(!has_text(&without_status, "Watched by"));

    let h264 = HomeDevicePicture::h264("dev-1", "Lab PC", 1);
    state.set_home_mirror_picture(Some(&h264));
    let with_h264 = render_device(&ctx, &mut state, &device);
    text_center(&with_h264, "Watched by");
    text_center(&with_h264, "1 device · H.264");

    let jpeg = HomeDevicePicture::jpeg("dev-1", "Lab PC", 2, HomeJpegReason::CodecSetting);
    state.set_home_mirror_picture(Some(&jpeg));
    let with_jpeg = render_device(&ctx, &mut state, &device);
    text_center(&with_jpeg, "Watched by");
    text_center(&with_jpeg, "2 devices · JPEG (This home is set to JPEG)");

    state.set_home_mirror_picture(None);
    let cleared = render_device(&ctx, &mut state, &device);
    assert!(!has_text(&cleared, "Watched by"));
}

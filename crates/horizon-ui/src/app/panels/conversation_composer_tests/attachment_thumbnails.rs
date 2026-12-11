use std::fs;
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2};
use horizon_conversation::AssetRef;
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, RuntimeState, StartupDecision, Terminal};
use tempfile::TempDir;

use super::super::super::HorizonApp;
use super::super::super::test_support::{
    dropped_file, fixture_config, isolate_startup_background_workers, raw_input, run_app_frame_with_input,
    settle_startup_background_work, test_app_with_config_and_startup,
};
use super::{IDLE_CLAUDE_TRANSCRIPT, VIEWPORT, wait_for_conversation};

fn make_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut buf, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        let pixel_count = (width as usize) * (height as usize);
        let mut data = Vec::with_capacity(pixel_count * 4);
        for _ in 0..pixel_count {
            data.extend_from_slice(&rgba);
        }
        writer.write_image_data(&data).expect("png data");
    }
    buf
}

fn frame_at(ctx: &egui::Context, app: &mut HorizonApp, events: Vec<Event>, time_secs: Option<f64>) -> egui::FullOutput {
    let mut input = raw_input(VIEWPORT, None);
    input.events = events;
    input.time = time_secs;
    run_app_frame_with_input(ctx, app, input)
}

fn click_at(ctx: &egui::Context, app: &mut HorizonApp, pos: Pos2) {
    let _ = frame_at(
        ctx,
        app,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        None,
    );
    let _ = frame_at(
        ctx,
        app,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
        None,
    );
}

fn press_key(ctx: &egui::Context, app: &mut HorizonApp, key: Key) {
    let _ = frame_at(
        ctx,
        app,
        vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        None,
    );
    let _ = frame_at(
        ctx,
        app,
        vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        None,
    );
}

fn add_panel(app: &mut HorizonApp, away_mirror: bool) -> PanelId {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let terminal = Terminal::new_static(40, 120, 2000, false, IDLE_CLAUDE_TRANSCRIPT, false);
    let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
    let panel_id = PanelId(next_id);
    let mut panel = Panel::from_content(panel_id, ws, PanelKind::Claude, PanelContent::Terminal(terminal));
    panel.transient = away_mirror;
    panel.layout.position = [40.0, 40.0];
    panel.layout.size = [760.0, 560.0];
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    panel_id
}

fn wait_for_staged_attachments(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = frame_at(ctx, app, Vec::new(), None);
        let count = app
            .panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .map_or(0, |c| c.draft.attachments.len());
        if count >= expected {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for staged attachments");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for_composer_thumb_uploaded(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, asset: &AssetRef) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = frame_at(ctx, app, Vec::new(), None);
        let uploaded = app
            .panel_render_caches
            .composer_attachment_image_caches
            .get(&panel_id)
            .is_some_and(|state| state.cache().has_uploaded_texture(asset));
        if uploaded {
            let _ = frame_at(ctx, app, Vec::new(), None);
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for composer thumbnail upload for {}",
            asset.as_str()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for_preview_ready(ctx: &egui::Context, app: &mut HorizonApp) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = frame_at(ctx, app, Vec::new(), None);
        if app.home_file_preview_open() && !app.sync_preview_is_loading_for_test() {
            let _ = frame_at(ctx, app, Vec::new(), None);
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for full preview decode");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn setup_local_composer_app() -> (TempDir, TempDir, egui::Context, HorizonApp, PanelId) {
    let dir = TempDir::new().expect("tempdir");
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (app_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    isolate_startup_background_workers(&mut app);
    let panel_id = add_panel(&mut app, false);
    wait_for_conversation(&ctx, &mut app, panel_id, "conversation doc", |conv| {
        conv.current().is_some()
    });
    settle_startup_background_work(&mut app, &[panel_id], |app| {
        let _ = frame_at(&ctx, app, Vec::new(), None);
    });
    (dir, app_temp, ctx, app, panel_id)
}

#[test]
fn composer_attachment_thumbnails_decode_off_ui_thread_idle_at_rest_and_preview_keeps_draft_and_focus() {
    let (dir, _temp, ctx, mut app, panel_id) = setup_local_composer_app();
    let small_png = dir.path().join("small-chart.png");
    let large_png = dir.path().join("large-chart.png");
    let pdf_path = dir.path().join("notes.pdf");
    fs::write(&small_png, make_png(96, 64, [40, 120, 210, 255])).expect("write small png");
    fs::write(&large_png, make_png(1200, 900, [210, 90, 60, 255])).expect("write large png");
    fs::write(&pdf_path, b"%PDF-1.4\n").expect("write pdf");

    assert!(
        !app.conversation_image_worker.is_running(),
        "image worker stays lazy before any image attachment is staged"
    );

    // Stage draft text + two PNGs + one PDF.
    app.panel_render_caches
        .conversation_composers
        .entry(panel_id)
        .or_default()
        .draft
        .set_text("Compare these two charts".to_owned())
        .expect("draft");
    let dropped = vec![
        dropped_file(&small_png),
        dropped_file(&large_png),
        dropped_file(&pdf_path),
    ];
    assert!(app.deliver_files_to_conversation_composer(&ctx, panel_id, &dropped, true));
    wait_for_staged_attachments(&ctx, &mut app, panel_id, 3);
    assert_staged_attachment_names(&app, panel_id, &["small-chart.png", "large-chart.png", "notes.pdf"]);

    // First frame schedules off-UI-thread work on the shared ConversationImageWorker.
    let _ = frame_at(&ctx, &mut app, Vec::new(), None);
    assert!(
        app.conversation_image_worker.is_running(),
        "staging picture attachments uses the shared ConversationImageWorker off the UI thread"
    );
    let tile_rects_before = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer")
        .last_attachment_tile_screen_rects()
        .to_vec();
    assert_eq!(tile_rects_before.len(), 3);

    let small_asset = AssetRef::new(small_png.display().to_string());
    let large_asset = AssetRef::new(large_png.display().to_string());
    wait_for_composer_thumb_uploaded(&ctx, &mut app, panel_id, &small_asset);
    wait_for_composer_thumb_uploaded(&ctx, &mut app, panel_id, &large_asset);

    let tile_rects_after = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer")
        .last_attachment_tile_screen_rects()
        .to_vec();
    assert_eq!(
        tile_rects_before, tile_rects_after,
        "tile geometry must not shift when thumbnails finish decoding"
    );

    assert_composer_thumbs_idle(&ctx, &mut app, panel_id);

    let tile0_body = pos2(tile_rects_after[0].left() + 14.0, tile_rects_after[0].bottom() - 14.0);
    assert_preview_round_trip(
        &ctx,
        &mut app,
        panel_id,
        tile0_body,
        |c, a| press_key(c, a, Key::Escape),
        "escape",
    );
    assert_preview_round_trip(
        &ctx,
        &mut app,
        panel_id,
        tile0_body,
        |c, a| click_at(c, a, pos2(4.0, 4.0)),
        "outside",
    );

    let rm0 = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer")
        .last_attachment_remove_screen_rects()[0]
        .expect("remove rect");
    click_at(&ctx, &mut app, rm0.center());
    let _ = frame_at(&ctx, &mut app, Vec::new(), None);
    assert!(!app.home_file_preview_open(), "remove click must not open preview");
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .expect("composer")
            .draft
            .attachments
            .len(),
        2
    );
}

fn assert_staged_attachment_names(app: &HorizonApp, panel_id: PanelId, expected: &[&str]) {
    let actual: Vec<&str> = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer")
        .draft
        .attachments
        .iter()
        .map(|attachment| attachment.name.as_str())
        .collect();
    assert_eq!(
        actual, expected,
        "multi-file drop must preserve dropped attachment order"
    );
}

fn assert_composer_thumbs_idle(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) {
    let state_before = app
        .panel_render_caches
        .composer_attachment_image_caches
        .get(&panel_id)
        .expect("composer thumb cache");
    let uploads_before = state_before.cache().stats().uploads;
    let repaints_before = state_before.total_repaint_requests();
    for _ in 0..6 {
        let _ = frame_at(ctx, app, Vec::new(), None);
    }
    let state_after = app
        .panel_render_caches
        .composer_attachment_image_caches
        .get(&panel_id)
        .expect("composer thumb cache");
    assert_eq!(state_after.cache().stats().uploads, uploads_before);
    assert_eq!(
        state_after.total_repaint_requests(),
        repaints_before,
        "idle composer thumbnails must request zero repaints"
    );
    assert_eq!(state_after.cache().in_flight_count(), 0);
}

fn assert_preview_round_trip(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    panel_id: PanelId,
    tile_body: Pos2,
    close_action: impl FnOnce(&egui::Context, &mut HorizonApp),
    label: &str,
) {
    click_at(ctx, app, tile_body);
    let composer = app.panel_render_caches.conversation_composers.get(&panel_id);
    assert!(
        app.home_file_preview_open(),
        "{label}: clicking image tile at {tile_body:?} must open preview (attachments={:?}, tile_rects={:?})",
        composer.map(|c| c
            .draft
            .attachments
            .iter()
            .map(|a| (a.name.as_str(), a.is_image))
            .collect::<Vec<_>>()),
        composer.map(crate::conversation_composer::ComposerWidgetState::last_attachment_tile_screen_rects),
    );
    assert!(
        app.host_dialog_open(),
        "{label}: preview modal blocks board interaction"
    );
    wait_for_preview_ready(ctx, app);

    close_action(ctx, app);
    let _ = frame_at(ctx, app, Vec::new(), None);
    let _ = frame_at(ctx, app, Vec::new(), None);
    assert!(!app.home_file_preview_open(), "{label}: preview must close");
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    assert!(
        composer.has_focus(ctx),
        "{label}: focus must return to the composer text field"
    );
    assert_eq!(composer.draft.text, "Compare these two charts");
    assert_eq!(composer.draft.attachments.len(), 3);
}

#[test]
fn away_mirror_panel_stages_local_attachment_thumbnail_and_opens_preview() {
    let dir = TempDir::new().expect("tempdir");
    let local_png = dir.path().join("away-local-shot.png");
    fs::write(&local_png, make_png(160, 120, [90, 180, 110, 255])).expect("write png");

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    isolate_startup_background_workers(&mut app);

    let panel_id = add_panel(&mut app, true);
    assert!(
        !horizon_core::conversation_assets::PanelConversationAssetSource::from_panel(
            app.board.panel(panel_id).expect("panel")
        )
        .allow_local_resolution,
        "away mirror panel must disallow conversation-doc local asset roots"
    );
    wait_for_conversation(&ctx, &mut app, panel_id, "conversation doc", |conv| {
        conv.current().is_some()
    });

    let dropped = vec![dropped_file(&local_png)];
    assert!(app.deliver_files_to_conversation_composer(&ctx, panel_id, &dropped, true));
    wait_for_staged_attachments(&ctx, &mut app, panel_id, 1);

    let asset = AssetRef::new(local_png.display().to_string());
    wait_for_composer_thumb_uploaded(&ctx, &mut app, panel_id, &asset);

    let tile0 = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer")
        .last_attachment_tile_screen_rects()[0];
    click_at(&ctx, &mut app, pos2(tile0.left() + 14.0, tile0.bottom() - 14.0));
    assert!(app.home_file_preview_open(), "away panel tile click must open preview");
    wait_for_preview_ready(&ctx, &mut app);
    press_key(&ctx, &mut app, Key::Escape);
    let _ = frame_at(&ctx, &mut app, Vec::new(), None);
    assert!(!app.home_file_preview_open());
}

#[test]
fn corrupt_image_attachment_falls_back_to_icon_and_idles_with_zero_repaints() {
    let dir = TempDir::new().expect("tempdir");
    let bad_png = dir.path().join("corrupt.png");
    fs::write(&bad_png, b"not a real png file").expect("write corrupt png");

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    isolate_startup_background_workers(&mut app);

    let panel_id = add_panel(&mut app, false);
    wait_for_conversation(&ctx, &mut app, panel_id, "conversation doc", |conv| {
        conv.current().is_some()
    });
    let dropped = vec![dropped_file(&bad_png)];
    assert!(app.deliver_files_to_conversation_composer(&ctx, panel_id, &dropped, true));
    wait_for_staged_attachments(&ctx, &mut app, panel_id, 1);

    let asset = AssetRef::new(bad_png.display().to_string());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = frame_at(&ctx, &mut app, Vec::new(), None);
        let failed = app
            .panel_render_caches
            .composer_attachment_image_caches
            .get(&panel_id)
            .is_some_and(|s| s.cache().failure(&asset).is_some());
        if failed {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for decode failure");
        std::thread::sleep(Duration::from_millis(5));
    }

    let repaints_before = app
        .panel_render_caches
        .composer_attachment_image_caches
        .get(&panel_id)
        .expect("cache")
        .total_repaint_requests();
    for step in 1..=6 {
        let _ = frame_at(&ctx, &mut app, Vec::new(), Some(f64::from(step) * 0.5));
    }
    let repaints_after = app
        .panel_render_caches
        .composer_attachment_image_caches
        .get(&panel_id)
        .expect("cache")
        .total_repaint_requests();
    assert_eq!(
        repaints_after, repaints_before,
        "failed image attachment must settle to zero idle repaints"
    );
}

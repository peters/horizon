use std::time::{Duration, Instant};

use egui::Event;
use horizon_core::{PanelId, PanelView};

use super::super::super::HorizonApp;
use super::super::super::test_support::{dropped_file, raw_input, run_app_frame_with_input};
use super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::{VIEWPORT, collect_texts, frame};
use crate::test_egui::DiscardTextures;

const TIMEOUT: Duration = Duration::from_secs(15);
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nsynthetic image";
const PANEL_FILES_OFF: &str = "Panel files are off on the home";

fn tile_count(app: &HorizonApp, panel: PanelId) -> usize {
    app.panel_render_caches
        .conversation_composers
        .get(&panel)
        .map_or(0, |composer| composer.draft.attachments.len())
}

fn image_drop(synced: &mut SyncedAway) -> egui::RawInput {
    let path = synced.away_tmp.path().join("tide-chart.png");
    std::fs::write(&path, PNG).expect("image");
    let _ = frame(&synced.away_ctx, &mut synced.away_app, Vec::new());
    assert_eq!(tile_count(&synced.away_app, synced.away_panel_id), 0);
    let rect = *synced
        .away_app
        .panel_screen_rects
        .get(&synced.away_panel_id)
        .expect("mirror panel rect");
    let mut input = raw_input(VIEWPORT, None);
    input.events.push(Event::PointerMoved(rect.center()));
    input.dropped_files.push(dropped_file(path));
    input
}

fn assert_home_refusal(synced: &mut SyncedAway, deadline: Instant, max_tiles: usize) {
    loop {
        let count = tile_count(&synced.away_app, synced.away_panel_id);
        assert!(count <= max_tiles, "expected at most {max_tiles} tiles, got {count}");
        let _ = frame(&synced.home_ctx, &mut synced.home_app, Vec::new());
        let out = frame(&synced.away_ctx, &mut synced.away_app, Vec::new());
        if collect_texts(&out)
            .iter()
            .any(|(text, _)| text.contains(PANEL_FILES_OFF))
        {
            assert_eq!(tile_count(&synced.away_app, synced.away_panel_id), 0);
            return;
        }
        assert!(Instant::now() < deadline, "the home did not answer the upload");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sync_drop_on_a_mirror_in_conversation_view_stages_a_tile() {
    let mut synced = synced_away_claude_panel();
    let input = image_drop(&mut synced);
    let deadline = Instant::now() + TIMEOUT;
    let before = synced.away_app.sync.test_input_record_count();
    let app = &mut synced.away_app;
    let panel = synced.away_panel_id;

    // Stop after the frame's input phase. The next phase can upload and remove the tile in the same pass.
    let _ = synced
        .away_ctx
        .run_ui(input, |ui| {
            app.process_frame_inputs(ui.ctx());
        })
        .discard_textures();
    while tile_count(app, panel) == 0 {
        assert!(Instant::now() < deadline, "the drop did not stage a tile");
        app.poll_composer_attachments();
        std::thread::yield_now();
    }
    let draft = &app.panel_render_caches.conversation_composers[&panel].draft;
    let tiles = &draft.attachments;
    assert_eq!(tiles.len(), 1, "a drop in Conversation must stage one tile");
    assert!(tiles[0].is_image);
    assert_eq!(tiles[0].name, "tide-chart.png");
    assert_eq!(tiles[0].byte_size, PNG.len());
    assert_home_refusal(&mut synced, deadline, 1);
    assert_eq!(synced.away_app.sync.test_input_record_count(), before);
}

fn drop_in_complete_frames(view: PanelView, max_tiles: usize) {
    let mut synced = synced_away_claude_panel();
    synced
        .away_app
        .board
        .panel_mut(synced.away_panel_id)
        .expect("mirror panel")
        .set_view(view);
    let input = image_drop(&mut synced);
    let before = synced.away_app.sync.test_input_record_count();
    let _ = run_app_frame_with_input(&synced.away_ctx, &mut synced.away_app, input);
    assert_home_refusal(&mut synced, Instant::now() + TIMEOUT, max_tiles);
    assert_eq!(synced.away_app.sync.test_input_record_count(), before);
}

#[test]
fn sync_drop_on_a_mirror_in_conversation_view_shows_the_refusal() {
    drop_in_complete_frames(PanelView::Conversation, 1);
}

#[test]
fn sync_drop_on_a_mirror_in_terminal_view_stages_no_tile() {
    drop_in_complete_frames(PanelView::Terminal, 0);
}

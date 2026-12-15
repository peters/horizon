use std::time::{Duration, Instant};

use egui::Event;
use horizon_core::{PanelId, PanelView};

use super::super::super::HorizonApp;
use super::super::super::test_support::{dropped_file, raw_input, run_app_frame_with_input};
use super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::{VIEWPORT, collect_texts, frame};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nsynthetic image";
const PANEL_FILES_OFF: &str = "Panel files are off on the home";

fn tile_count(app: &HorizonApp, panel: PanelId) -> usize {
    app.panel_render_caches
        .conversation_composers
        .get(&panel)
        .map_or(0, |composer| composer.draft.attachments.len())
}

fn drop_image_on_mirror(synced: &mut SyncedAway) {
    let path = synced.away_tmp.path().join("tide-chart.png");
    std::fs::write(&path, PNG).expect("image");
    let _ = frame(&synced.away_ctx, &mut synced.away_app, Vec::new());
    let rect = *synced
        .away_app
        .panel_screen_rects
        .get(&synced.away_panel_id)
        .expect("mirror panel rect");
    let mut input = raw_input(VIEWPORT, None);
    input.events.push(Event::PointerMoved(rect.center()));
    input.dropped_files.push(dropped_file(path));
    let _ = run_app_frame_with_input(&synced.away_ctx, &mut synced.away_app, input);
}

/// Run frames of both applications until the away window shows that the home refused the file. Return the largest
/// number of composer tiles that the mirror had after a frame.
fn most_tiles_until_the_home_refuses(synced: &mut SyncedAway) -> usize {
    let deadline = Instant::now() + Duration::from_secs(15);
    // The drop frame can already have a tile. The next frame can remove it on a fast refusal.
    let mut most = tile_count(&synced.away_app, synced.away_panel_id);
    loop {
        let _ = frame(&synced.home_ctx, &mut synced.home_app, Vec::new());
        let out = frame(&synced.away_ctx, &mut synced.away_app, Vec::new());
        most = most.max(tile_count(&synced.away_app, synced.away_panel_id));
        if collect_texts(&out)
            .iter()
            .any(|(text, _)| text.contains(PANEL_FILES_OFF))
        {
            return most;
        }
        assert!(Instant::now() < deadline, "the home did not answer the upload");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sync_drop_on_a_mirror_in_conversation_view_stages_a_tile() {
    let mut synced = synced_away_claude_panel();
    drop_image_on_mirror(&mut synced);

    // The file becomes a tile of the composer. The home of this test has the panel files off, so the upload
    // of the tile ends with a refusal and the tile goes.
    let most = most_tiles_until_the_home_refuses(&mut synced);
    assert_eq!(most, 1, "a drop on a mirror in Conversation view must stage one tile");
    assert_eq!(tile_count(&synced.away_app, synced.away_panel_id), 0);
}

#[test]
fn sync_drop_on_a_mirror_in_terminal_view_stages_no_tile() {
    let mut synced = synced_away_claude_panel();
    synced
        .away_app
        .board
        .panel_mut(synced.away_panel_id)
        .expect("mirror panel")
        .set_view(PanelView::Terminal);
    drop_image_on_mirror(&mut synced);

    // The Terminal view keeps the upload that types the saved paths: the home gets the file, and no tile shows.
    let most = most_tiles_until_the_home_refuses(&mut synced);
    assert_eq!(most, 0, "a drop on a mirror in Terminal view must not stage a tile");
}

//! Find on an away panel searches the rendered pages, including pages that arrive later.

use std::time::{Duration, Instant};

use horizon_conversation::BlockBody;
use horizon_core::sync::RemoteConversationSnapshot;

use super::{AwayMirrorFixture, build_synthetic_claude_history, setup_away_with_replay, step_panels_only};
use crate::conversation_view::find::FindScope;

fn snapshot(fx: &AwayMirrorFixture) -> RemoteConversationSnapshot {
    fx.app
        .sync
        .subscriber()
        .expect("subscriber")
        .remote_conversation("home-paging", "p-mirror-1")
        .expect("mirror")
}

fn render(fx: &mut AwayMirrorFixture) {
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
}

fn matches(fx: &mut AwayMirrorFixture) -> u32 {
    render(fx);
    assert!(fx.app.conversation_find_worker.wait_until_idle(Duration::from_secs(2)));
    render(fx);
    let counts = fx.app.panel_render_caches.conversation_finds[&fx.mirror_id]
        .counts()
        .expect("worker count");
    FindScope::All.total_count(counts)
}

fn search_from_tail_to_first_page(turns: usize) -> AwayMirrorFixture {
    let mut fx = setup_away_with_replay(build_synthetic_claude_history("harbour", 1, turns));
    fx.app.board.panel_mut(fx.mirror_id).expect("panel").layout.size = [1180.0, 620.0];
    let find = fx
        .app
        .panel_render_caches
        .conversation_finds
        .entry(fx.mirror_id)
        .or_default();
    find.open_and_focus();
    find.set_query_for_test("harbour turn 0001");
    assert_eq!(matches(&mut fx), 0);
    let tail = snapshot(&fx);
    assert!(tail.has_more_above && tail.history_document.is_none() && !tail.loading_older);
    assert!(
        fx.app.panel_render_caches.conversation_finds[&fx.mirror_id].older_history_drawn(),
        "the live tail omits older messages"
    );

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        fx.app
            .panel_render_caches
            .conversation_views
            .get_mut(&fx.mirror_id)
            .expect("view")
            .set_scroll_offset_y(0.0);
        render(&mut fx);
        let snap = snapshot(&fx);
        if !snap.has_more_above && !snap.loading_older {
            assert!(snap.history_document.is_some());
            break;
        }
        assert!(Instant::now() < deadline, "did not load the first page");
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(matches(&mut fx), 1, "the older page joins the searched document");
    fx
}

#[test]
fn sync_find_includes_loaded_older_pages_and_hides_the_notice_at_the_start() {
    let fx = search_from_tail_to_first_page(600);
    assert!(!fx.app.panel_render_caches.conversation_finds[&fx.mirror_id].older_history_drawn());
}

#[test]
fn sync_find_uses_the_extent_of_the_prepared_live_tail() {
    use super::super::conversation_body::remote_find_skips_history;
    use super::super::conversation_why::PreparedConversationDoc;

    let mut fx = setup_away_with_replay(build_synthetic_claude_history("harbour", 1, 5));
    fx.app.template_config.features.conversation_why_strip = true;
    let mut prepared = PreparedConversationDoc::Unchecked;
    let _ = fx.ctx.run_ui(super::raw_input(super::VIEWPORT, None), |ui| {
        let rect = ui.available_rect_before_wrap();
        prepared = fx
            .app
            .prepare_panel_goal_and_why(ui, fx.mirror_id, None, rect, 0.0, rect.size(), 1.0, None)
            .prepared_doc;
    });
    assert!(matches!(prepared, PreparedConversationDoc::RemoteSnapshot(Some(_))));
    let mut current = snapshot(&fx);
    assert!(!current.has_more_above);
    let epoch = current.stream_epoch;

    // Keep each batch below one page. Wait for its seven rows per turn, minus
    // the terminal's final blank row, so a dropped prefix cannot start a new epoch.
    let deadline = Instant::now() + Duration::from_secs(10);
    for first in (6..326).step_by(40) {
        fx.src_term
            .write_input(&build_synthetic_claude_history("harbour", first, 40));
        while !current.has_more_above && current.loaded_history_rows < (first + 39) * 7 - 1 {
            assert!(Instant::now() < deadline, "the live tail must advance");
            std::thread::sleep(Duration::from_millis(10));
            current = snapshot(&fx);
        }
        if current.has_more_above {
            break;
        }
    }
    assert_eq!(current.stream_epoch, epoch);
    assert!(current.has_more_above && current.history_document.is_none());
    assert!(!remote_find_skips_history(&prepared, Some(&current)));
    assert!(remote_find_skips_history(
        &PreparedConversationDoc::Unchecked,
        Some(&current)
    ));
}

#[test]
fn sync_find_reports_a_gap_even_after_the_oldest_page_arrives() {
    // At seven lines per turn this exceeds the tail and all 16 older pages together.
    let fx = search_from_tail_to_first_page(1800);
    let snap = snapshot(&fx);
    let gap = snap.history_hole_line().expect("gap after the last loaded page");
    let doc = snap.history_document.expect("composed history");
    assert!(
        doc.blocks
            .iter()
            .any(|block| block.id.line() == gap && matches!(block.body, BlockBody::Divider(_))),
        "the page limit must leave a gap between the oldest pages and the live tail"
    );
    assert!(
        fx.app.panel_render_caches.conversation_finds[&fx.mirror_id].older_history_drawn(),
        "the gap is outside the search even after the first page arrived"
    );
}

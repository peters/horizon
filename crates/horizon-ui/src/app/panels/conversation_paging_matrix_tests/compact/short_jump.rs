//! A jump to live when the live tail is shorter than the view (`CONV-311`).

use std::time::Duration;

use horizon_conversation::MAX_LOADED_HISTORY_PAGES;
use horizon_netsim::{LinkProxy, ProfileName};

use super::super::restart::{away_with_replay_on_a_link, click_jump_to_live, restart_in_place};
use super::super::{build_synthetic_claude_history, text_shapes};
use super::{
    AwayMirrorFixture, assert_returns_to_tail, collect_output_texts, ctrl_end, group_scroll_rect,
    setup_away_with_replay, snapshot, step_panels_only, step_until, view, view_mut, wheel,
};

/// The size of the window and of the panel: a usual one, and a full screen of 5,120 points.
const SMALL: [[f32; 2]; 2] = [[1280.0, 820.0], [820.0, 620.0]];
const WIDE: [[f32; 2]; 2] = [[5120.0, 1440.0], [5040.0, 1380.0]];
const LIMIT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug)]
enum Jump {
    EndKey,
    Button,
    /// The jump of Page Down past the end, and of the paging code.
    Instant,
}

const JUMPS: [Jump; 3] = [Jump::EndKey, Jump::Button, Jump::Instant];

fn jump(fx: &mut AwayMirrorFixture, jump: Jump) {
    match jump {
        Jump::EndKey => ctrl_end(fx),
        Jump::Instant => view_mut(fx).jump_to_latest(),
        Jump::Button => {
            settle(fx);
            click_jump_to_live(fx);
        }
    }
}

fn short_tail_replay(turns: usize) -> Vec<u8> {
    let mut replay = build_synthetic_claude_history("harbour", 1, turns);
    replay.extend_from_slice("\r\n".repeat(908).as_bytes());
    replay.extend_from_slice("\r\n● Sorted.\r\n".as_bytes());
    replay
}

/// A one-row live tail below `turns` older turns, with no older page loaded.
fn at_a_short_tail([window, panel]: [[f32; 2]; 2], turns: usize) -> (AwayMirrorFixture, LinkProxy) {
    let (mut fx, link) = away_with_replay_on_a_link(short_tail_replay(turns));
    fx.ctx.data_mut(|data| data.insert_temp(egui::Id::NULL, window));
    fx.app.board.panel_mut(fx.mirror_id).expect("panel").layout.size = panel;
    settle(&mut fx);
    let tail = snapshot(&fx);
    assert!(tail.has_more_above && tail.history_document.is_none());
    (fx, link)
}

fn settle(fx: &mut AwayMirrorFixture) {
    for _ in 0..60 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    }
}

/// Turn the wheel up until the view asks for one more page.
fn request_a_page(fx: &mut AwayMirrorFixture) {
    let before = snapshot(fx).history_generation;
    for _ in 0..400 {
        wheel(fx, 2_000.0, 1);
        let snap = snapshot(fx);
        if snap.loading_older || snap.history_generation != before {
            return;
        }
    }
    panic!("the wheel must ask for a page");
}

/// Wait for each page. A page that arrives during the jump is a case of its own.
fn load_pages(fx: &mut AwayMirrorFixture, pages: usize) {
    for page in 1..=pages {
        let before = snapshot(fx).history_generation;
        request_a_page(fx);
        assert!(
            step_until(fx, LIMIT, |fx| {
                let snap = snapshot(fx);
                !snap.loading_older && snap.history_generation != before
            }),
            "page {page} must arrive"
        );
    }
}

struct Picture {
    older_rows: usize,
    /// The distance from the top of the view to the first message.
    empty: f32,
    hint: bool,
    tail_y: Option<f32>,
}

fn picture(fx: &mut AwayMirrorFixture) -> Picture {
    let output = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    let area = group_scroll_rect(fx).expand(0.5);
    let mut picture = Picture {
        older_rows: 0,
        empty: area.height(),
        hint: false,
        tail_y: None,
    };
    for shape in text_shapes(&output) {
        let rect = shape.visual_bounding_rect();
        if !area.contains(rect.center()) {
            continue;
        }
        let text = shape.galley.text();
        picture.hint |= text.contains("Scroll up");
        let older = text.contains("harbour");
        picture.older_rows += usize::from(older);
        if text.contains("Sorted.") {
            picture.tail_y = Some(shape.pos.y);
        }
        if older || text.contains("Sorted.") {
            picture.empty = picture.empty.min(rect.top() - area.top());
        }
    }
    picture
}

#[test]
fn sync_away_a_jump_keeps_the_pages_that_fill_the_view_above_a_short_tail() {
    for size in [SMALL, WIDE] {
        for way in JUMPS {
            let (mut fx, _link) = at_a_short_tail(size, 400);
            load_pages(&mut fx, 3);
            let loaded = snapshot(&fx);
            jump(&mut fx, way);
            settle(&mut fx);
            let picture = picture(&mut fx);
            assert!(picture.tail_y.is_some() && picture.older_rows > 0, "{size:?} {way:?}");
            // The first message on screen can be one that starts above the view, or the space
            // between two messages.
            assert!(
                picture.empty < 120.0,
                "{size:?} {way:?}: {} points empty",
                picture.empty
            );
            assert!(!picture.hint, "{size:?} {way:?}");
            let kept = snapshot(&fx);
            assert_eq!(kept.loaded_history_rows, loaded.loaded_history_rows, "{size:?} {way:?}");
            assert_eq!(kept.history_generation, loaded.history_generation, "{size:?} {way:?}");
            assert!(!kept.loading_older && view(&fx).is_following_tail(), "{size:?} {way:?}");
        }
    }
}

#[test]
fn sync_away_a_jump_to_a_tail_that_fills_the_view_releases_the_pages() {
    for way in JUMPS {
        let mut fx = setup_away_with_replay(build_synthetic_claude_history("harbour", 1, 600));
        load_pages(&mut fx, 2);
        assert!(snapshot(&fx).history_document.is_some(), "{way:?}");
        jump(&mut fx, way);
        assert_returns_to_tail(&mut fx);
        assert!(view(&fx).is_following_tail(), "{way:?}");
    }
}

/// More pages than the limit leave a gap above the tail. The jump then shows the tail alone.
#[test]
fn sync_away_a_jump_over_a_gap_shows_the_tail_and_one_scroll_up_loads_a_page() {
    let (mut fx, _link) = at_a_short_tail(SMALL, 1_700);
    load_pages(&mut fx, MAX_LOADED_HISTORY_PAGES + 2);
    assert!(snapshot(&fx).history_hole_line().is_some());

    jump(&mut fx, Jump::EndKey);
    assert_returns_to_tail(&mut fx);
    let alone = picture(&mut fx);
    assert!(alone.tail_y.is_some() && alone.older_rows == 0 && alone.hint);

    scroll_up_loads_a_page(&mut fx);
    assert!(snapshot(&fx).history_hole_line().is_none());
}

fn scroll_up_loads_a_page(fx: &mut AwayMirrorFixture) {
    wheel(fx, 60.0, 1);
    assert!(step_until(fx, LIMIT, |fx| {
        let snap = snapshot(fx);
        snap.history_document.is_some() && !snap.loading_older
    }));
    settle(fx);
    assert!(picture(fx).older_rows > 0, "one scroll up brings the older text back");
}

#[test]
fn sync_away_a_live_row_after_a_jump_moves_the_view_by_its_own_height() {
    let (mut fx, _link) = at_a_short_tail(SMALL, 400);
    load_pages(&mut fx, 3);
    jump(&mut fx, Jump::EndKey);
    settle(&mut fx);
    let before = snapshot(&fx);
    let mut last = picture(&mut fx).tail_y.expect("tail");
    let mut heights = Vec::new();
    for row in 0..3 {
        let text = format!("Next stock row {row}.");
        fx.src_term.write_input(format!("\r\n● {text}\r\n").as_bytes());
        let mut shown = false;
        for _ in 0..600 {
            let output = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
            assert!(view(&fx).is_following_tail());
            shown = collect_output_texts(&output).iter().any(|line| line.contains(&text));
            if shown {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(shown, "{text}");
        settle(&mut fx);
        let place = picture(&mut fx).tail_y.expect("tail");
        heights.push(last - place);
        last = place;
    }
    assert!(heights[0] > 10.0 && heights[0] < 80.0, "one short reply: {heights:?}");
    assert!(
        heights.iter().all(|height| (height - heights[0]).abs() <= 1.0),
        "{heights:?}"
    );
    let after = snapshot(&fx);
    assert!(after.history_document.is_some() && !after.loading_older);
    assert_eq!(after.history_generation, before.history_generation);
}

/// One page is loaded and the request for the next one is open on a slow link.
fn with_an_open_request() -> (AwayMirrorFixture, LinkProxy) {
    let (mut fx, link) = at_a_short_tail(SMALL, 400);
    load_pages(&mut fx, 1);
    link.set_profile(ProfileName::GeoSatellite.profile());
    request_a_page(&mut fx);
    assert!(snapshot(&fx).loading_older, "the slow link keeps the request open");
    (fx, link)
}

#[test]
fn sync_away_a_page_that_is_open_at_the_jump_arrives_without_a_move_of_the_tail() {
    let (mut fx, _link) = with_an_open_request();
    let open = snapshot(&fx);
    jump(&mut fx, Jump::Instant);
    let place = picture(&mut fx).tail_y.expect("the jump shows the tail");

    let mut frames_after_arrival = 0;
    for _ in 0..4_000 {
        let tail_y = picture(&mut fx).tail_y.expect("tail");
        assert!((tail_y - place).abs() <= 0.5, "tail {place} -> {tail_y}");
        assert!(view(&fx).is_following_tail());
        let snap = snapshot(&fx);
        if snap.history_generation == open.history_generation {
            assert!(snap.loading_older, "the open request stays open until the page arrives");
        } else {
            assert_eq!(snap.history_generation, open.history_generation + 1, "one page only");
            assert!(snap.loaded_history_rows > open.loaded_history_rows);
            assert!(!snap.loading_older, "no second request follows");
            frames_after_arrival += 1;
        }
        if frames_after_arrival == 300 {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the open page must arrive");
}

/// One frame of the board, then the subscription step that follows it in the application.
fn board_frame(fx: &mut AwayMirrorFixture) {
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    fx.app.sync_visible_and_paged_mirrors();
}

#[test]
fn sync_away_a_panel_off_the_screen_after_a_jump_has_no_subscription_and_no_request() {
    let (mut fx, _link) = with_an_open_request();
    let open = snapshot(&fx);
    jump(&mut fx, Jump::Instant);
    board_frame(&mut fx);
    assert!(snapshot(&fx).loading_older);

    let conversation = |fx: &AwayMirrorFixture| {
        let sub = fx.app.sync.subscriber().expect("subscriber");
        sub.remote_conversation("home-paging", "p-mirror-1")
    };
    let on_screen = fx.app.canvas_view;
    fx.app.canvas_view.pan_offset = [-9_000.0, 0.0];
    for _ in 0..3 {
        board_frame(&mut fx);
    }
    // Longer than a round trip of the slow link, so an answer or a new row could arrive.
    fx.src_term.write_input("\r\n● Next stock row.\r\n".as_bytes());
    for _ in 0..300 {
        assert!(conversation(&fx).is_none(), "a panel off the screen has a subscription");
        board_frame(&mut fx);
        std::thread::sleep(Duration::from_millis(10));
    }

    fx.app.canvas_view = on_screen;
    board_frame(&mut fx);
    let back = conversation(&fx).expect("the panel subscribes again");
    assert_eq!(back.status, open.status, "the new row did not arrive off the screen");
    assert_eq!(back.loaded_history_rows, open.loaded_history_rows, "nor did the page");
    assert!(!back.loading_older, "the request ended");
    let fresh = |fx: &AwayMirrorFixture| conversation(fx).is_some_and(|snap| snap.status != open.status);
    assert!(step_until(&mut fx, LIMIT, fresh), "the row arrives after the return");
    settle(&mut fx);
    let last = snapshot(&fx);
    assert!(last.history_document.is_some() && !last.loading_older);
    assert!(view(&fx).is_following_tail());
}

/// Limit: a restart takes the loaded pages, and the view at the live end asks for none.
#[test]
fn sync_away_a_home_restart_at_the_live_end_shows_a_short_tail_and_one_scroll_up_loads_a_page() {
    let (mut fx, _link) = at_a_short_tail(SMALL, 400);
    load_pages(&mut fx, 3);
    jump(&mut fx, Jump::EndKey);
    settle(&mut fx);
    let before = picture(&mut fx);
    assert!(before.older_rows > 0 && before.empty < 120.0 && view(&fx).is_following_tail());

    restart_in_place(&mut fx, short_tail_replay(400));
    assert!(step_until(&mut fx, LIMIT, |fx| snapshot(fx).has_more_above));
    // Enough time for an older page, if the view asks for one.
    let asked = step_until(&mut fx, Duration::from_secs(3), |fx| {
        let snap = snapshot(fx);
        snap.loading_older || snap.history_document.is_some()
    });
    settle(&mut fx);
    let alone = picture(&mut fx);
    assert!(!asked && view(&fx).is_following_tail() && snapshot(&fx).has_more_above);
    assert!(alone.tail_y.is_some() && alone.older_rows == 0 && alone.hint);

    scroll_up_loads_a_page(&mut fx);
}

/// Restart the home around a jump. The live tail fills the view here.
fn after_a_restart(way: Option<Jump>, jump_is_complete: bool, reduced_motion: bool) -> AwayMirrorFixture {
    let mut fx = setup_away_with_replay(build_synthetic_claude_history("harbour", 1, 600));
    load_pages(&mut fx, 2);
    settle(&mut fx);
    assert!(view(&fx).paging_state().remote_reading.is_some());
    if reduced_motion {
        fx.ctx.all_styles_mut(|style| style.animation_time = 0.0);
    }
    if let Some(way) = way {
        jump(&mut fx, way);
        // `Jump::Instant` paints no frame itself.
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    }
    if jump_is_complete {
        settle(&mut fx);
        assert_eq!(view(&fx).is_following_tail(), way.is_some());
    }
    restart_in_place(&mut fx, build_synthetic_claude_history("harbour", 1, 600));
    fx
}

/// After a jump to live there is no message to return to.
fn a_restart_keeps_the_live_end_after(way: Jump) {
    for jump_is_complete in [true, false] {
        for reduced_motion in [false, true] {
            let mut fx = after_a_restart(Some(way), jump_is_complete, reduced_motion);
            let _ = step_until(&mut fx, Duration::from_secs(3), |_| false);
            assert!(
                view(&fx).is_following_tail(),
                "{way:?}, complete {jump_is_complete}, reduced motion {reduced_motion}"
            );
        }
    }
}

#[test]
fn sync_away_a_home_restart_after_the_jump_button_keeps_the_view_at_the_live_end() {
    a_restart_keeps_the_live_end_after(Jump::Button);
}

#[test]
fn sync_away_a_home_restart_after_ctrl_end_keeps_the_view_at_the_live_end() {
    a_restart_keeps_the_live_end_after(Jump::EndKey);
}

#[test]
fn sync_away_a_home_restart_after_an_instant_jump_keeps_the_view_at_the_live_end() {
    a_restart_keeps_the_live_end_after(Jump::Instant);
}

#[test]
fn sync_away_a_home_restart_without_a_jump_returns_to_the_message() {
    let mut fx = after_a_restart(None, true, false);
    assert!(step_until(&mut fx, LIMIT, |fx| {
        let state = view(fx).paging_state();
        !view(fx).is_following_tail() && state.remote_restore.is_none() && state.remote_reading.is_some()
    }));
}

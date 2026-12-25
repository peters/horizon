//! A live tail that is shorter than the view, with more history above it than one page.

use std::time::Duration;

use horizon_netsim::LinkProxy;

use super::super::restart::away_with_replay_on_a_link;
use super::super::{build_synthetic_claude_history, text_shapes};
use super::{
    AwayMirrorFixture, ScrollInputKind, assert_keeps_the_page_at_the_tail, assert_returns_to_tail,
    assert_steady_zero_repaints, collect_output_texts, ctrl_end, drive_input_to_top, make_stream_chunk,
    setup_away_with_replay, snapshot, step_panels_only, step_until, view, wheel,
};

fn painted_rows(fx: &mut AwayMirrorFixture) -> Vec<String> {
    collect_output_texts(&step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new()))
}

fn short_tail_replay() -> Vec<u8> {
    let mut replay = build_synthetic_claude_history("harbour", 1, 300);
    replay.extend_from_slice("\r\n● Bash(show-stock)\r\n  ⎿  first\r\n".as_bytes());
    replay.extend_from_slice("\r\n".repeat(908).as_bytes());
    replay.extend_from_slice("\r\n● Sorted.\r\n".as_bytes());
    replay
}

/// A one-row live tail at the bottom edge of the view, with no older page loaded.
fn at_a_short_tail() -> AwayMirrorFixture {
    let mut fx = setup_away_with_replay(short_tail_replay());
    assert_short_tail(&mut fx);
    fx
}

fn assert_short_tail(fx: &mut AwayMirrorFixture) {
    let tail = snapshot(fx);
    assert!(tail.has_more_above && tail.history_document.is_none());
    let before = painted_rows(fx);
    assert!(before.iter().any(|row| row.contains("Sorted.")));
    assert!(before.iter().all(|row| !row.contains("harbour-")), "short tail");
}

/// Load one older page above a short tail, then scroll back to the live end.
fn back_at_the_end_with_a_page() -> AwayMirrorFixture {
    let mut fx = at_a_short_tail();
    drive_input_to_top(
        &fx.ctx,
        &mut fx.app,
        fx.mirror_id,
        &mut fx.clock,
        ScrollInputKind::MouseWheel,
        |_, _| {},
    );
    assert!(step_until(&mut fx, Duration::from_secs(10), |fx| {
        let snap = snapshot(fx);
        snap.history_document.is_some() && !snap.loading_older
    }));
    assert!(snapshot(&fx).has_more_above, "more than one page is above the tail");
    for _ in 0..400 {
        wheel(&mut fx, -200.0, 1);
        if view(&fx).is_following_tail() {
            break;
        }
    }
    assert!(view(&fx).is_following_tail());
    fx
}

#[test]
fn sync_away_a_wheel_back_down_keeps_older_text_above_a_short_live_tail() {
    let mut fx = back_at_the_end_with_a_page();
    assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "short tail with a page");
    let at_end = snapshot(&fx);
    let rows = painted_rows(&mut fx);
    assert!(rows.iter().any(|row| row.contains("Sorted.")));
    assert!(rows.iter().any(|row| row.contains("harbour-")), "older text stays");
    assert!(at_end.history_document.is_some() && !at_end.loading_older);
    for _ in 0..30 {
        let _ = painted_rows(&mut fx);
    }
    let idle = snapshot(&fx);
    assert!(!idle.loading_older, "the end asks for no page");
    assert_eq!(idle.history_generation, at_end.history_generation);
}

#[test]
fn sync_away_a_short_tail_that_grows_past_the_view_releases_the_page() {
    let mut fx = back_at_the_end_with_a_page();
    let output: Vec<_> = (0..32).flat_map(make_stream_chunk).collect();
    fx.src_term.write_input(&output);
    assert_returns_to_tail(&mut fx);
    assert!(view(&fx).is_following_tail());
}

#[test]
fn sync_away_a_live_jump_keeps_the_page_until_the_tail_fills_the_view() {
    let mut fx = back_at_the_end_with_a_page();
    ctrl_end(&mut fx);
    assert_keeps_the_page_at_the_tail(&mut fx);
    let output: Vec<_> = (0..32).flat_map(make_stream_chunk).collect();
    fx.src_term.write_input(&output);
    assert_returns_to_tail(&mut fx);
    assert!(view(&fx).is_following_tail());
}

/// The distance from the top of the view to the end of the conversation.
fn above_the_end(fx: &AwayMirrorFixture) -> f32 {
    view(fx).last_layout().actual_content_height - view(fx).scroll_offset_y()
}

fn row_y(fx: &mut AwayMirrorFixture, text: &str) -> Option<f32> {
    let output = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    text_shapes(&output)
        .into_iter()
        .find(|shape| shape.galley.text().contains(text))
        .map(|shape| shape.pos.y)
}

/// Scroll up by `step` until the tail is out of the view, and return the wheel distance.
fn scroll_the_tail_out_of_view(fx: &mut AwayMirrorFixture, step: f32) -> f32 {
    let at_end = above_the_end(fx);
    wheel(fx, step, 1);
    assert!(step_until(fx, Duration::from_secs(10), |fx| {
        let snap = snapshot(fx);
        snap.history_document.is_some() && !snap.loading_older
    }));
    for _ in 0..40 {
        let _ = painted_rows(fx);
    }
    above_the_end(fx) - at_end
}

#[test]
fn sync_away_the_first_page_joins_directly_above_a_tail_that_the_wheel_moved_out_of_view() {
    let mut fx = at_a_short_tail();
    let tail_y = row_y(&mut fx, "Sorted.").expect("the tail is on screen");

    let moved = scroll_the_tail_out_of_view(&mut fx, 60.0);
    assert!((moved - 60.0).abs() <= 1.0, "only the wheel moves the view: {moved}");
    let rows = painted_rows(&mut fx);
    assert!(
        rows.iter().any(|row| row.contains("harbour-0299")),
        "the newest older message is on screen: {rows:?}"
    );

    wheel(&mut fx, -moved, 1);
    for _ in 0..40 {
        let _ = painted_rows(&mut fx);
    }
    let back_y = row_y(&mut fx, "Sorted.").expect("the tail is back");
    assert!((back_y - tail_y).abs() <= 1.0, "tail {tail_y} -> {back_y}");
}

#[test]
fn sync_away_a_long_wheel_movement_keeps_its_distance_when_the_first_page_joins() {
    let mut fx = at_a_short_tail();
    let moved = scroll_the_tail_out_of_view(&mut fx, 2_000.0);
    assert!((moved - 2_000.0).abs() <= 1.0, "only the wheel moves the view: {moved}");
    let rows = painted_rows(&mut fx);
    assert!(rows.iter().any(|row| row.contains("harbour-")), "{rows:?}");
}

/// Use the scroll bar while the link holds the first page back, and return the place of the view after it.
fn place_with_the_scroll_bar(fx: &mut AwayMirrorFixture, link: &LinkProxy, steps: &[(f32, Option<bool>)]) -> f32 {
    let bar_id = view(fx).last_scroll_area_id_for_test().expect("scroll id").with(1usize);
    let bar = fx.ctx.read_response(bar_id).expect("scroll bar").rect;
    let _ = painted_rows(fx);
    link.freeze();
    for &(fraction, pressed) in steps {
        let pos = egui::pos2(bar.center().x, egui::lerp(bar.y_range(), fraction));
        let mut events = vec![egui::Event::PointerMoved(pos)];
        events.extend(pressed.map(|pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }));
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, events);
    }
    assert!(
        snapshot(fx).history_document.is_none(),
        "the page comes after the scroll bar"
    );
    let place = view(fx).scroll_offset_y();
    let reserve = view(fx).top_reserve_height();
    assert!(
        place > reserve * 0.2 && place < reserve * 0.8,
        "the scroll bar puts the view in the reserved space: {place} of {reserve}"
    );
    link.unfreeze();
    place
}

#[test]
fn sync_away_the_scroll_bar_keeps_its_place_when_the_first_page_joins() {
    let click: &[_] = &[(0.5, None), (0.5, Some(true)), (0.5, Some(false))];
    let drag: &[_] = &[(0.99, None), (0.99, Some(true)), (0.7, None), (0.5, Some(false))];
    for steps in [click, drag] {
        let (mut fx, link) = away_with_replay_on_a_link(short_tail_replay());
        assert_short_tail(&mut fx);
        let place = place_with_the_scroll_bar(&mut fx, &link, steps);
        assert!(step_until(&mut fx, Duration::from_secs(10), |fx| {
            snapshot(fx).history_document.is_some()
        }));
        let after = view(&fx).scroll_offset_y();
        assert!((after - place).abs() <= 1.0, "scroll bar place {place} -> {after}");
    }
}

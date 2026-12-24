//! A live tail that is shorter than the view, with more history above it than one page.

use std::time::Duration;

use super::super::build_synthetic_claude_history;
use super::{
    AwayMirrorFixture, ScrollInputKind, assert_returns_to_tail, assert_steady_zero_repaints, collect_output_texts,
    ctrl_end, drive_input_to_top, make_stream_chunk, setup_away_with_replay, snapshot, step_panels_only, step_until,
    view, wheel,
};

fn painted_rows(fx: &mut AwayMirrorFixture) -> Vec<String> {
    collect_output_texts(&step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new()))
}

/// Load one older page above a short tail, then scroll back to the live end.
fn back_at_the_end_with_a_page() -> AwayMirrorFixture {
    let mut replay = build_synthetic_claude_history("harbour", 1, 300);
    replay.extend_from_slice("\r\n● Bash(show-stock)\r\n  ⎿  first\r\n".as_bytes());
    replay.extend_from_slice("\r\n".repeat(908).as_bytes());
    replay.extend_from_slice("\r\n● Sorted.\r\n".as_bytes());
    let mut fx = setup_away_with_replay(replay);
    let tail = snapshot(&fx);
    assert!(tail.has_more_above && tail.history_document.is_none());
    let before = painted_rows(&mut fx);
    assert!(before.iter().any(|row| row.contains("Sorted.")));
    assert!(before.iter().all(|row| !row.contains("harbour-")), "short tail");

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
fn sync_away_a_live_jump_releases_the_page_above_a_short_tail() {
    let mut fx = back_at_the_end_with_a_page();
    ctrl_end(&mut fx);
    assert_returns_to_tail(&mut fx);
}

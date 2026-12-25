//! The text comes back at the height where the person saw it.

use std::time::{Duration, Instant};

use horizon_core::sync::SyncSubscriber;
use horizon_netsim::{LinkProxy, ProfileName, ProxyConfig};

use super::super::{
    AwayMirrorFixture, TURNS, build_synthetic_claude_history, setup_away_via, step_panels_only, text_shapes,
};
use super::offline::interrupt;
use super::{
    older_history_is_loaded, read_older_message, reading, restart_with_transcript, setup_away_mirrored_app, snapshot,
    step_until, view, view_mut, wheel,
};
use crate::conversation_view::SeenPlace;

/// Text and height on the screen of each row of the conversation.
fn rows(fx: &mut AwayMirrorFixture) -> Vec<(String, f32)> {
    let output = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    let list = view(fx).last_scroll_rect();
    text_shapes(&output)
        .into_iter()
        .filter(|text| list.y_range().contains(text.pos.y) && text.galley.text().contains("harbour-"))
        .map(|text| (text.galley.text().to_owned(), text.pos.y))
        .collect()
}

fn largest_movement(before: &[(String, f32)], after: &[(String, f32)]) -> f32 {
    let mut common = 0;
    let mut largest = 0.0_f32;
    for (text, y) in before {
        if let Some((_, now)) = after.iter().find(|(other, _)| other == text) {
            common += 1;
            largest = largest.max((now - y).abs());
        }
    }
    if common == 0 { f32::INFINITY } else { largest }
}

/// Wait until the wheel movement ends. The clock of the fixture moves with each frame, so a
/// time limit gives a slow computer too few frames.
fn settle(fx: &mut AwayMirrorFixture) {
    for _ in 0..20 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Restart the home and wait until the view holds the older message again.
fn restart_and_return(fx: &mut AwayMirrorFixture) {
    let epoch = snapshot(fx).stream_epoch;
    restart_with_transcript(fx, build_synthetic_claude_history("harbour", 1, TURNS));
    assert!(
        step_until(fx, Duration::from_secs(20), |fx| {
            let snap = snapshot(fx);
            snap.stream_epoch != 0
                && snap.stream_epoch != epoch
                && older_history_is_loaded(&snap)
                && view(fx).paging_state().remote_restore.is_none()
                && reading(fx).is_some()
        }),
        "the view must finish the return to the older message"
    );
    settle(fx);
}

#[test]
fn sync_away_text_returns_to_the_same_height_after_a_home_restart() {
    let mut fx = setup_away_mirrored_app();
    let block = read_older_message(&mut fx, 2).key.1;
    view_mut(&mut fx).restore_reading_position(block, 0.0);
    settle(&mut fx);
    let (mut in_gap, mut in_message) = (0, 0);
    for index in 0..10 {
        if index > 0 {
            wheel(&mut fx, 9.0, 1);
            settle(&mut fx);
        }
        let before = rows(&mut fx);
        let seen = reading(&fx).expect("an older message is at the top").place;
        if seen.inset > 0.0 {
            in_gap += 1;
        } else {
            in_message += 1;
        }
        restart_and_return(&mut fx);
        let moved = largest_movement(&before, &rows(&mut fx));
        assert!(
            moved <= 0.1,
            "place {index}, {seen:?}: the text moved by {moved} points"
        );
    }
    assert!(
        in_gap >= 2 && in_message >= 2,
        "the places must be in gaps ({in_gap}) and in messages ({in_message})"
    );
}

/// The view keeps the same distance when the home restarts again before the first return ends.
#[test]
fn sync_away_text_returns_to_the_same_height_after_two_home_restarts() {
    let mut fx = setup_away_mirrored_app();
    let block = read_older_message(&mut fx, 2).key.1;
    view_mut(&mut fx).restore_reading_position(block, 0.0);
    settle(&mut fx);
    wheel(&mut fx, 9.0, 1);
    settle(&mut fx);
    let before = rows(&mut fx);
    assert!(reading(&fx).expect("an older message is at the top").place.inset > 0.0);
    let epoch = snapshot(&fx).stream_epoch;
    restart_with_transcript(&mut fx, build_synthetic_claude_history("harbour", 1, TURNS));
    assert!(
        step_until(&mut fx, Duration::from_secs(10), |fx| {
            ![0, epoch].contains(&snapshot(fx).stream_epoch) && view(fx).paging_state().remote_restore.is_some()
        }),
        "the second restart must come before the end of the first return"
    );
    restart_and_return(&mut fx);
    let moved = largest_movement(&before, &rows(&mut fx));
    assert!(moved <= 0.1, "the text moved by {moved} points");
}

/// The first loaded message has the full free space above it. After the return, an older page
/// fills that space, and the message keeps its height.
#[test]
fn sync_away_first_loaded_message_keeps_its_height_when_the_return_loads_a_message_before_it() {
    let mut fx = setup_away_mirrored_app();
    let block = read_older_message(&mut fx, 2).key.1;
    view_mut(&mut fx).restore_reading_position(block, 0.0);
    settle(&mut fx);
    let before = rows(&mut fx);
    let epoch = snapshot(&fx).stream_epoch;
    restart_with_transcript(&mut fx, build_synthetic_claude_history("harbour", 1, TURNS));
    let is_restoring = |fx: &AwayMirrorFixture| {
        ![0, epoch].contains(&snapshot(fx).stream_epoch) && view(fx).paging_state().remote_restore.is_some()
    };
    assert!(step_until(&mut fx, Duration::from_secs(10), is_restoring));
    let restore = view_mut(&mut fx).paging_state_mut().remote_restore.as_mut();
    restore.expect("active return").place = SeenPlace { part: 0.0, inset: 40.0 };
    assert!(
        step_until(&mut fx, Duration::from_secs(20), |fx| {
            view(fx).paging_state().remote_restore.is_none() && reading(fx).is_some()
        }),
        "the return must end although the message before it shows"
    );
    settle(&mut fx);
    let moved = largest_movement(&before, &rows(&mut fx));
    assert!((moved - 40.0).abs() <= 0.1, "40 points below the edge, not {moved}");
}

/// A break without a restart keeps the document, and the text does not move at all.
#[test]
fn sync_away_text_stays_at_the_same_height_across_a_link_break() {
    let mut link = None;
    let mut fx = setup_away_via(build_synthetic_claude_history("harbour", 1, TURNS), |home| {
        let url = home.loopback_ws_url();
        let target = url
            .strip_prefix("ws://")
            .and_then(|address| address.strip_suffix("/sync"))
            .and_then(|address| address.parse().ok())
            .expect("home loopback address");
        let proxy = LinkProxy::start(ProxyConfig::for_target(target, ProfileName::Clean.profile())).expect("test link");
        let endpoint = format!("ws://{}/sync", proxy.local_addr());
        link = Some(proxy);
        endpoint
    });
    // This fixture paints panels without the frame step that takes the board of the subscriber.
    let board = fx.app.sync.subscriber().and_then(SyncSubscriber::board_summary);
    fx.app.sync.set_cached_summary_for_test(board.expect("board"));
    let link = link.expect("test link");
    let block = read_older_message(&mut fx, 2).key.1;
    view_mut(&mut fx).restore_reading_position(block, 0.0);
    settle(&mut fx);
    for index in 0..5 {
        wheel(&mut fx, 9.0, 1);
        settle(&mut fx);
        let before = rows(&mut fx);
        interrupt(&fx, &link);
        let mut moved = largest_movement(&before, &rows(&mut fx));
        link.set_blackout(false);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !fx.app.sync.subscriber().expect("sub").hub_supports_conversation() {
            assert!(Instant::now() < deadline, "the link must come back");
            moved = moved.max(largest_movement(&before, &rows(&mut fx)));
            std::thread::sleep(Duration::from_millis(15));
        }
        for _ in 0..20 {
            moved = moved.max(largest_movement(&before, &rows(&mut fx)));
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(moved <= 0.1, "place {index}: the text moved by {moved} points");
    }
}

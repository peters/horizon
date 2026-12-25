//! A home that stops reports itself offline before its hub closes the link (`CONV-322`).

use std::time::{Duration, Instant};

use egui::Event;

use super::super::{AwayMirrorFixture, TURNS, build_synthetic_claude_history};
use super::live_end::{assert_at_message, composer, frame, is_at_message};
use super::offline::{interrupt, visible_history};
use super::offline_tail::{away_on_a_link, is_conversation, place};
use super::{home_port, read_older_message, reading, snapshot, start_home, step_until, view, wheel};

const DRAFT: &str = "Ask about pier 7";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Reads {
    LiveTail,
    AboveTheTail,
    OlderPage,
}

/// An away view at the place of `reads`, with a draft in the message field that has the keyboard.
fn reader(reads: Reads) -> (AwayMirrorFixture, horizon_netsim::LinkProxy) {
    let (mut fx, link) = away_on_a_link();
    match reads {
        Reads::LiveTail => {}
        Reads::AboveTheTail => wheel(&mut fx, 160.0, 2),
        Reads::OlderPage => {
            read_older_message(&mut fx, 2);
        }
    }
    composer(&mut fx).request_focus();
    frame(&mut fx, vec![Event::Text(DRAFT.into())]);
    for _ in 0..30 {
        frame(&mut fx, Vec::new());
    }
    assert_eq!(view(&fx).is_following_tail(), reads == Reads::LiveTail);
    assert_draft(&mut fx, "before the stop");
    (fx, link)
}

fn assert_draft(fx: &mut AwayMirrorFixture, when: &str) {
    let ctx = fx.ctx.clone();
    let field = composer(fx);
    assert_eq!(field.draft.text, DRAFT, "{when}");
    assert!(field.has_focus(&ctx), "{when}: the field lost the keyboard");
}

/// The hub reports the home as offline, and only then the link goes.
fn stop_and_lose_the_link(fx: &mut AwayMirrorFixture, link: &horizon_netsim::LinkProxy) {
    fx.home.stop_publisher_for_test(Duration::from_millis(500));
    let deadline = Instant::now() + Duration::from_secs(10);
    let subscriber = fx.app.sync.subscriber().expect("subscriber");
    while subscriber
        .board_summary()
        .expect("board")
        .nodes
        .iter()
        .any(|node| node.online)
    {
        assert!(Instant::now() < deadline, "the hub must report the home as offline");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(subscriber.hub_supports_conversation(), "the report must come first");
    interrupt(fx, link);
}

fn assert_kept_when_the_home_stops(reads: Reads) {
    let (mut fx, link) = reader(reads);
    let shown = visible_history(&mut fx);
    let before = place(&fx);
    assert!(!shown.is_empty());
    stop_and_lose_the_link(&mut fx, &link);
    for step in 0..60 {
        let now = visible_history(&mut fx);
        let when = format!("{reads:?}, frame {step} after the link");
        assert!(is_conversation(&fx), "{when}: the terminal shows");
        assert_eq!(now, shown, "{when}");
        assert_eq!(place(&fx), before, "{when}: the text moved");
        assert_draft(&mut fx, &when);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(view(&fx).is_following_tail(), reads == Reads::LiveTail);
}

#[test]
fn sync_away_a_stopped_home_keeps_an_older_page() {
    assert_kept_when_the_home_stops(Reads::OlderPage);
}

#[test]
fn sync_away_a_stopped_home_keeps_a_place_above_the_live_tail() {
    assert_kept_when_the_home_stops(Reads::AboveTheTail);
}

#[test]
fn sync_away_a_stopped_home_keeps_the_live_tail() {
    assert_kept_when_the_home_stops(Reads::LiveTail);
}

/// The home starts again at its address. The person sees the same place in each frame until the new
/// stream comes, and the view ends at the same message at the same height.
#[test]
fn sync_away_a_stopped_home_that_returns_keeps_the_place_and_the_draft() {
    let (mut fx, link) = reader(Reads::AboveTheTail);
    let shown = visible_history(&mut fx);
    let before = place(&fx);
    let read = reading(&fx).expect("message at the top");
    let old = snapshot(&fx).stream_epoch;

    stop_and_lose_the_link(&mut fx, &link);
    let port = home_port(&fx);
    fx.home.stop(Duration::from_millis(500));
    start_home(&mut fx, port, build_synthetic_claude_history("harbour", 1, TURNS));
    link.set_blackout(false);

    let deadline = Instant::now() + Duration::from_secs(20);
    while view(&fx).paging_state().remote_stream_epoch == old {
        assert!(Instant::now() < deadline, "the home must return");
        let now = visible_history(&mut fx);
        if view(&fx).paging_state().remote_stream_epoch == old {
            assert_eq!(now, shown, "the text moved before the return");
            assert_eq!(place(&fx), before, "the place moved before the return");
        }
        assert_draft(&mut fx, "before the return");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        step_until(&mut fx, Duration::from_secs(20), |fx| is_at_message(
            fx,
            &read.position,
            read.place
        )),
        "the view must return to the message"
    );
    assert_at_message(&fx, &read.position, read.place, "after the return");
    assert_eq!(visible_history(&mut fx), shown);
    assert_draft(&mut fx, "after the return");
}

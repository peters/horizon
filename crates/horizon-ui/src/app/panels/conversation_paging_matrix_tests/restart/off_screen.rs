//! A mirrored panel that leaves the screen for a moment keeps the conversation.

use std::time::{Duration, Instant};

use egui::FullOutput;
use horizon_core::ReadingPosition;
use horizon_core::sync::{CustomLinkParams, RemoteConversationStatus, SimulatedLinkRequest};

use super::super::{AwayMirrorFixture, collect_output_texts, setup_away_mirrored_app, step_panels_only};
use super::{read_older_message, reading, snapshot, step_until};

fn rows(output: &FullOutput) -> Vec<String> {
    collect_output_texts(output)
        .into_iter()
        .filter(|text| text.contains("Basin harbour-"))
        .collect()
}

/// One frame of the board, then the subscription step that follows it in the application.
fn frame(fx: &mut AwayMirrorFixture) -> Vec<String> {
    let output = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    fx.app.sync_visible_and_paged_mirrors();
    rows(&output)
}

/// The first text on screen and the message at the top of the view.
type Place = (Option<String>, Option<ReadingPosition>);

/// The number of rows is not a part of the place: a composer that is off the screen loses the
/// keyboard focus and gets lower, so more of the conversation can show after the return.
fn place(fx: &AwayMirrorFixture, rows: &[String]) -> Place {
    (rows.first().cloned(), reading(fx).map(|reading| reading.position))
}

#[derive(Debug, PartialEq)]
struct Shown {
    live: bool,
    older_page: bool,
    place: Place,
}

fn state(fx: &AwayMirrorFixture, rows: &[String]) -> Shown {
    let snap = fx
        .app
        .sync
        .subscriber()
        .expect("subscriber")
        .remote_conversation("home-paging", "p-mirror-1");
    Shown {
        live: snap
            .as_ref()
            .is_some_and(|snap| matches!(snap.status, RemoteConversationStatus::Document(_))),
        older_page: snap.is_some_and(|snap| snap.history_document.is_some()),
        place: place(fx, rows),
    }
}

/// What the panel shows after the layout of the loaded pages has ended.
fn settled(fx: &mut AwayMirrorFixture) -> Shown {
    let mut last = Vec::new();
    let mut same = 0;
    for _ in 0..200 {
        let rows = frame(fx);
        same = if rows == last { same + 1 } else { 0 };
        if same == 10 {
            return state(fx, &rows);
        }
        last = rows;
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the text on screen never became steady");
}

/// Frames until the text from before the pan is back, or `None` after 20 seconds.
fn time_until(fx: &mut AwayMirrorFixture, want: &Place) -> Option<Duration> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        let rows = frame(fx);
        if place(fx, &rows) == *want {
            return Some(start.elapsed());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    None
}

/// Move the panel off the canvas and back. Return what the second frame shows and the time from
/// the return until the place of `before` is back.
fn pan_away_and_back(fx: &mut AwayMirrorFixture, before: &Shown) -> (Shown, Option<Duration>) {
    let home_view = fx.app.canvas_view;
    fx.app.canvas_view.pan_offset = [-4_000.0, 0.0];
    for _ in 0..3 {
        assert!(frame(fx).is_empty(), "the panel is off the canvas");
    }
    fx.app.canvas_view = home_view;
    let returned = Instant::now();
    // The subscriptions follow the panels that the frame before drew, so this frame has none.
    let _ = frame(fx);
    let second = frame(fx);
    let shown = state(fx, &second);
    let restored = if shown.place == before.place {
        Some(returned.elapsed())
    } else {
        time_until(fx, &before.place).map(|_| returned.elapsed())
    };
    (shown, restored)
}

#[test]
fn sync_away_a_pan_away_and_back_keeps_the_conversation_and_the_place() {
    let mut fx = setup_away_mirrored_app();
    read_older_message(&mut fx, 2);
    let before = settled(&mut fx);
    assert!(before.live && before.older_page && before.place.0.is_some());
    let (after, restored) = pan_away_and_back(&mut fx, &before);
    assert_eq!(
        after, before,
        "second frame after the pan; same text again after {restored:?}"
    );
}

#[test]
fn sync_away_a_pan_over_a_slow_link_shows_the_text_before_the_home_answers() {
    const ONE_WAY: Duration = Duration::from_millis(300);
    let mut fx = setup_away_mirrored_app();
    read_older_message(&mut fx, 2);
    let link = CustomLinkParams::validated(300, 0, 0.0, None, None, None, None).expect("valid link");
    let online = |fx: &AwayMirrorFixture| {
        fx.app
            .sync
            .subscriber()
            .expect("subscriber")
            .hub_supports_conversation()
    };
    let subscriber = fx.app.sync.subscriber().expect("subscriber");
    subscriber.set_simulated_link(Some(SimulatedLinkRequest::custom(link)));
    // The link changes with a new connection.
    let limit = Duration::from_secs(20);
    assert!(step_until(&mut fx, limit, |fx| !online(fx)), "the fast connection ends");
    assert!(
        step_until(&mut fx, limit, |fx| online(fx)),
        "the slow connection starts"
    );
    let before = settled(&mut fx);
    assert!(before.live && before.older_page && before.place.0.is_some());

    let (after, restored) = pan_away_and_back(&mut fx, &before);
    println!("one-way delay {ONE_WAY:?}: the same text is back after {restored:?}");
    assert_eq!(
        after, before,
        "second frame after the pan; same text again after {restored:?}"
    );
    assert!(restored.is_some_and(|time| time < ONE_WAY), "{restored:?}");
    assert!(
        step_until(&mut fx, limit, |fx| !snapshot(fx).needs_resync),
        "the home confirms the text"
    );
    assert!(snapshot(&fx).history_document.is_some());
}

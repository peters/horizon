//! A link that loses every packet still accepts the connection of a retry, but nothing answers it.

use std::time::Duration;

use horizon_netsim::LinkProxy;

use super::super::{AwayMirrorFixture, ScrollInputKind, collect_output_texts, drive_input_to_top, step_panels_only};
use super::offline::{interrupt, visible_history};
use super::offline_tail::{away_on_a_link, is_conversation, place};
use super::{older_history_is_loaded, read_older_message, snapshot, step_until, view};

fn shows(fx: &mut AwayMirrorFixture, text: &str) -> bool {
    collect_output_texts(&step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new()))
        .iter()
        .any(|shown| shown.contains(text))
}

fn settle(fx: &mut AwayMirrorFixture) {
    for _ in 0..40 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    }
}

fn above_the_end(fx: &AwayMirrorFixture) -> f32 {
    view(fx).last_layout().actual_content_height - view(fx).scroll_offset_y()
}

fn supports_history(fx: &AwayMirrorFixture) -> bool {
    let sub = fx.app.sync.subscriber().expect("subscriber");
    sub.hub_supports_conversation_history()
}

/// End the connection, then let the next attempt reach a link that never answers.
fn go_silent(fx: &mut AwayMirrorFixture, link: &LinkProxy) {
    interrupt(fx, link);
    link.freeze();
    link.set_blackout(false);
    let no_answer = |fx: &AwayMirrorFixture| {
        let sub = fx.app.sync.subscriber().expect("subscriber");
        sub.last_error().is_some_and(|error| error.contains("handshake"))
    };
    assert!(
        step_until(fx, Duration::from_secs(20), no_answer),
        "the retry must end without an answer"
    );
}

#[test]
fn sync_silent_link_keeps_the_place_in_an_older_page() {
    let (mut fx, link) = away_on_a_link();
    read_older_message(&mut fx, 2);
    let shown = visible_history(&mut fx);
    let before = place(&fx);
    assert!(!shown.is_empty());

    go_silent(&mut fx, &link);
    assert!(is_conversation(&fx), "the silent link shows the terminal");
    assert_eq!(visible_history(&mut fx), shown);
    assert_eq!(place(&fx), before);

    link.unfreeze();
    assert!(step_until(&mut fx, Duration::from_secs(20), supports_history));
    for _ in 0..30 {
        assert_eq!(visible_history(&mut fx), shown, "the return moved the text");
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn sync_silent_link_keeps_the_place_above_the_loaded_text_and_then_loads_the_page() {
    let (mut fx, link) = away_on_a_link();
    // The link loses the request for the older page.
    link.freeze();
    drive_input_to_top(
        &fx.ctx,
        &mut fx.app,
        fx.mirror_id,
        &mut fx.clock,
        ScrollInputKind::MouseWheel,
        |_, _| {},
    );
    settle(&mut fx);
    assert!(shows(&mut fx, "Loading earlier messages"));
    let before = place(&fx);
    let from_end = above_the_end(&fx);

    go_silent(&mut fx, &link);
    assert!(is_conversation(&fx), "the silent link shows the terminal");
    assert_eq!(place(&fx), before);
    assert!(
        shows(&mut fx, "earlier messages"),
        "the reserve must say that older messages exist"
    );

    // No input from here: the page must come by itself.
    link.unfreeze();
    assert!(
        step_until(&mut fx, Duration::from_secs(20), |fx| older_history_is_loaded(
            &snapshot(fx)
        )),
        "the older page must load after the return"
    );
    settle(&mut fx);
    assert!(!view(&fx).is_following_tail());
    assert!(!visible_history(&mut fx).is_empty(), "the page must be on screen");
    let moved = above_the_end(&fx) - from_end;
    assert!(moved.abs() <= 1.0, "the page moved the view by {moved}");
}

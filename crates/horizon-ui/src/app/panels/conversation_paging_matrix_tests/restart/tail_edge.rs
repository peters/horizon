//! The live tail can start exactly at the recorded message and then move on.

use egui::ViewportId;
use horizon_core::sync::RemoteConversationStatus;

use super::{
    AwayMirrorFixture, BlockId, Duration, Instant, ReadingPosition, RemoteReading, TURNS, assert_restored,
    print_until_the_tail_moves, read_middle_of_message, read_older_message, reading, setup_away_mirrored_app, snapshot,
    step_panels_only, step_until, view, view_mut,
};

/// Read the first message of the live tail, then show only that tail in a new epoch. The home
/// prints until the live tail starts below the message. `edit` can change the saved position.
fn replay_with_the_tail_edge_at_the_message(
    edit: impl FnOnce(&mut ReadingPosition),
) -> (AwayMirrorFixture, RemoteReading) {
    let mut fx = setup_away_mirrored_app();
    read_older_message(&mut fx, 1);
    let initial = snapshot(&fx);
    let edge = initial.tail_first_line().expect("live tail");
    let mut before = read_middle_of_message(&mut fx, BlockId::new(edge));
    assert!(before.position.before != 0 && before.position.earlier != 0);
    edit(&mut before.position);

    // Only the previous epoch is synthetic. The subscriber supplies both live tails and the gap.
    let state = view_mut(&mut fx).paging_state_mut();
    state.remote_stream_epoch = if initial.stream_epoch == 1 { 2 } else { 1 };
    state.remote_reading = Some(before);
    let subscriber = fx.app.sync.subscriber().expect("subscriber");
    assert!(subscriber.release_older_conversation_pages("home-paging", "p-mirror-1"));
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    let restore = view(&fx).paging_state().remote_restore.expect("restore");
    assert!(restore.new_epoch && restore.searched.is_some());
    assert_eq!(
        restore.found, None,
        "the live tail cannot show the message before this one"
    );

    let mut turn = TURNS + 1;
    print_until_the_tail_moves(&mut fx, &mut turn);
    let snap = snapshot(&fx);
    let RemoteConversationStatus::Document(tail) = initial.status else {
        panic!("expected live document");
    };
    assert_eq!(snap.stream_epoch, initial.stream_epoch);
    let first = snap.tail_first_line().expect("new tail");
    let last = tail.blocks.last().expect("previous tail").id.line();
    assert!(edge < first && first <= last, "the two live tails must overlap");
    (fx, before)
}

#[test]
fn sync_away_view_restores_a_message_at_the_edge_of_the_live_tail() {
    let (mut fx, before) = replay_with_the_tail_edge_at_the_message(|_| {});
    assert_restored(&mut fx, before);
    assert_eq!(reading(&fx).map(|r| r.key.1), Some(before.key.1));
}

/// Page to the start of the history and return how often the view dropped its older pages.
fn search_all_history(fx: &mut AwayMirrorFixture) -> usize {
    let deadline = Instant::now() + Duration::from_secs(30);
    let (mut previous, mut releases) = (false, 0);
    loop {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        let snap = snapshot(fx);
        let has_pages = snap.history_document.is_some();
        releases += usize::from(previous && !has_pages);
        previous = has_pages;
        if has_pages && !snap.has_more_above && !snap.loading_older {
            return releases;
        }
        assert!(
            Instant::now() < deadline,
            "the search must reach the start of the history"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn assert_the_search_is_quiet(fx: &mut AwayMirrorFixture) {
    for _ in 0..30 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        std::thread::sleep(Duration::from_millis(5));
    }
    let generation = snapshot(fx).history_generation;
    for _ in 0..10 {
        let out = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        let snap = snapshot(fx);
        assert!(!snap.loading_older && snap.history_document.is_some());
        assert_eq!(snap.history_generation, generation);
        let delay = out
            .viewport_output
            .get(&ViewportId::ROOT)
            .map_or(Duration::MAX, |viewport| viewport.repaint_delay);
        assert!(delay > Duration::ZERO, "an ended search must not repaint");
    }
}

#[test]
fn sync_away_view_ends_the_search_for_a_message_that_is_gone() {
    let (mut fx, _) = replay_with_the_tail_edge_at_the_message(|position| position.message ^= 1);
    assert_eq!(search_all_history(&mut fx), 0, "no loaded line can hold the message");
    assert_the_search_is_quiet(&mut fx);
    let restore = view_mut(&mut fx)
        .paging_state_mut()
        .remote_restore
        .as_mut()
        .expect("the agent can still print the message");
    assert_eq!(restore.found, None);
    restore.started -= Duration::from_secs(90);
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    assert!(view(&fx).paging_state().remote_restore.is_none());
}

/// The message at the edge has the same text as the recorded one but another message above it.
#[test]
fn sync_away_view_ends_the_search_when_only_a_copy_is_at_the_edge_of_the_live_tail() {
    let (mut fx, before) = replay_with_the_tail_edge_at_the_message(|position| position.before ^= 1);
    assert!(
        search_all_history(&mut fx) <= 1,
        "the view examines the edge again one time only"
    );
    assert!(
        step_until(&mut fx, Duration::from_secs(5), |fx| {
            view(fx).paging_state().remote_restore.is_none() && reading(fx).is_some()
        }),
        "at the start of the history the best copy ends the search"
    );
    assert_eq!(reading(&fx).map(|r| r.key.1), Some(before.key.1));
    assert_the_search_is_quiet(&mut fx);
}

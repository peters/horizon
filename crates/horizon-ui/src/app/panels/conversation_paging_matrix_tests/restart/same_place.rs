//! The place of a message after a return, without the rounding of the saved position.

use super::{
    AwayMirrorFixture, ReadingPosition, RemoteReading, TURNS, assert_restored, build_synthetic_claude_history,
    read_middle_of_message, read_older_message, reading, restart_in_place, setup_away_mirrored_app, view,
};

const RESTARTS: usize = 5;

/// Largest movement in points after all restarts together. Rounding moved the message by at most
/// 0.013 points in 10 restarts, up and down. A walk of 0.02 points for each restart is above it.
const LARGEST_TOTAL_MOVE: f32 = 0.05;

/// `true` when the view shows the part of the message that `before` names.
///
/// The layout uses `f32`, so a return can put the message some thousandths of a point beside its
/// old place. Near half a thousandth, that changes the rounded offset by one. The unrounded place
/// must be the same too: one thousandth of a tall message can be more than a point.
fn is_same_place(fx: &AwayMirrorFixture, before: RemoteReading) -> bool {
    reading(fx).is_some_and(|now| {
        let offset = before.position.offset;
        ReadingPosition { offset, ..now.position } == before.position
            && now.position.offset.abs_diff(offset) <= 1
            && view(fx).is_at_seen_place(now.key.1, before.place)
    })
}

pub(super) fn assert_same_place(fx: &AwayMirrorFixture, before: RemoteReading) {
    assert!(
        is_same_place(fx, before),
        "the same part of the same message must be at the top without input: {before:?}, then {:?}",
        reading(fx)
    );
}

#[test]
fn sync_away_view_place_check_refuses_another_place_and_another_message() {
    let mut fx = setup_away_mirrored_app();
    let block = read_older_message(&mut fx, 1).key.1;
    let before = read_middle_of_message(&mut fx, block);
    let height = view(&fx).block_height_for_test(before.key.1).expect("message height");
    let with = |change: fn(&mut RemoteReading, f32)| {
        let mut other = before;
        change(&mut other, height);
        is_same_place(&fx, other)
    };
    assert!(with(|_, _| {}));
    assert!(
        with(|r, _| r.position.offset += 1),
        "a rounded offset can differ by one"
    );
    assert!(!with(|r, _| r.position.offset += 2), "another part of the message");
    assert!(!with(|r, _| r.position.message ^= 1), "another message");
    assert!(!with(|r, _| r.position.before ^= 1), "another message before it");
    assert!(!with(|r, _| r.position.earlier ^= 1), "another message before the pair");
    assert!(!with(|r, _| r.position.after ^= 1), "another message after it");
    assert!(
        !with(|r, height| r.place.part += 1.0 / height),
        "one point beside the place, with the same rounded offset"
    );
}

/// The person does not scroll. Each return can start only from the place of the last one, so a
/// small error in one direction adds up.
#[test]
fn sync_away_view_does_not_walk_through_five_home_restarts() {
    let mut fx = setup_away_mirrored_app();
    let before = read_older_message(&mut fx, 3);
    for _ in 0..RESTARTS {
        restart_in_place(&mut fx, build_synthetic_claude_history("harbour", 1, TURNS));
        assert_restored(&mut fx, before);
    }
    let now = reading(&fx).expect("message after the last restart");
    let height = view(&fx).block_height_for_test(now.key.1).expect("message height");
    let moved = (now.place.part - before.place.part) * height - (now.place.inset - before.place.inset);
    assert!(
        moved.abs() <= LARGEST_TOTAL_MOVE,
        "{RESTARTS} restarts moved the message by {moved} points: {:?}, then {:?}",
        before.place,
        now.place
    );
}

//! A restart can replace all visible messages before the saved message comes back.

use egui::{FullOutput, Rect, Shape};
use horizon_conversation::{BlockBody, BlockId};
use horizon_core::ReadingPosition;
use horizon_core::sync::RemoteConversationStatus;

use super::super::setup_away_with_replay;
use super::{
    AwayMirrorFixture, Duration, Instant, build_synthetic_claude_history, reading, restart_with_transcript, snapshot,
    step_panels_only, step_until, view, view_mut, wait_for_reply, wheel,
};

const MARKER: &str = "harbour turn 0002";
const WAIT: Duration = Duration::from_secs(10);

fn visible_y(out: &FullOutput, word: &str) -> Option<f32> {
    fn find(shape: &Shape, clip: Rect, word: &str) -> Option<f32> {
        match shape {
            Shape::Text(t) if t.galley.text().contains(word) => {
                let rect = t.visual_bounding_rect();
                rect.intersect(clip).is_positive().then_some(rect.top())
            }
            Shape::Vec(group) => group.iter().find_map(|s| find(s, clip, word)),
            _ => None,
        }
    }
    out.shapes.iter().find_map(|s| find(&s.shape, s.clip_rect, word))
}

fn paint(fx: &mut AwayMirrorFixture) -> FullOutput {
    step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new())
}

struct Replay {
    fx: AwayMirrorFixture,
    saved: ReadingPosition,
    top: f32,
    epoch: u64,
}

fn restart_without_match() -> Replay {
    let mut fx = setup_away_with_replay(build_synthetic_claude_history("harbour", 1, 67));
    let initial = snapshot(&fx);
    let RemoteConversationStatus::Document(ref doc) = initial.status else {
        panic!("initial transcript");
    };
    assert_eq!(doc.blocks.len(), 134);
    let block = doc.blocks[2].id;
    view_mut(&mut fx).restore_reading_position(block, 0.1);
    assert!(step_until(&mut fx, WAIT, |fx| {
        reading(fx).is_some_and(|r| r.key.1 == block && r.position.offset == 100)
    }));
    let top = visible_y(&paint(&mut fx), MARKER).expect("partially visible second question");
    let saved = reading(&fx).expect("above the live bottom").position;
    assert_ne!(saved.before, 0);
    assert_eq!(saved.offset, 100);

    restart_with_transcript(&mut fx, build_synthetic_claude_history("estuary", 1, 67));
    assert!(step_until(&mut fx, WAIT, |fx| {
        let s = snapshot(fx);
        s.stream_epoch != 0
            && s.stream_epoch != initial.stream_epoch
            && matches!(s.status, RemoteConversationStatus::Document(ref doc) if !doc.blocks.is_empty())
            && view(fx)
                .paging_state()
                .remote_restore
                .is_some_and(|r| r.new_epoch && r.position == saved && r.found.is_none())
    }));
    fx.src_term
        .write_input(&build_synthetic_claude_history("estuary", 68, 3));
    let s = wait_for_reply(&fx, 70, Instant::now() + WAIT);
    assert!(!s.has_more_above && !s.loading_older);
    let RemoteConversationStatus::Document(doc) = s.status else {
        panic!("new live transcript");
    };
    assert_eq!(doc.blocks.len(), 140);
    assert!(saved.resolve(&doc).is_none());
    for _ in 0..8 {
        let _ = paint(&mut fx);
    }
    let out = paint(&mut fx);
    assert!(view(&fx).is_following_tail());
    assert!(
        visible_y(&out, "estuary-0070").is_some(),
        "latest reply must be visible while waiting"
    );
    assert!(
        view(&fx)
            .paging_state()
            .remote_restore
            .is_some_and(|r| r.found.is_none())
    );
    assert!(visible_y(&out, MARKER).is_none());
    Replay {
        fx,
        saved,
        top,
        epoch: s.stream_epoch,
    }
}

fn return_message(replay: &mut Replay) -> (FullOutput, BlockId) {
    let fx = &mut replay.fx;
    // The later copy of the second question follows a different reply.
    let mut bytes = build_synthetic_claude_history("harbour", 1, 7);
    bytes.extend(build_synthetic_claude_history("harbour", 2, 7));
    fx.src_term.write_input(&bytes);
    let snap = wait_for_reply(fx, 84, Instant::now() + WAIT);
    assert_eq!(snap.stream_epoch, replay.epoch);
    let RemoteConversationStatus::Document(doc) = snap.status else {
        panic!("late replay");
    };
    let target = replay.saved.resolve(&doc).expect("matching pair");
    // Each turn has two blocks. The copies are at turns 72 and 78.
    let first = doc.blocks[2 * 71].id;
    let duplicate = doc.blocks[2 * 77].id;
    let later = ReadingPosition::capture(&doc, duplicate, 0.1).expect("later copy");
    assert_eq!(later.message, replay.saved.message);
    assert_ne!(later.before, replay.saved.before);
    assert_eq!(target.block_id, first);
    assert_eq!(ReadingPosition::capture(&doc, first, 0.1), Some(replay.saved));
    for _ in 0..8 {
        let _ = paint(fx);
    }
    (paint(fx), first)
}

#[test]
fn sync_away_view_follows_a_new_tail_until_the_saved_pair_returns() {
    let mut replay = restart_without_match();
    let (out, first) = return_message(&mut replay);
    let after = visible_y(&out, MARKER).expect("saved question");
    assert!(
        view(&replay.fx)
            .paging_state()
            .remote_restore
            .is_some_and(|r| r.found == Some(first))
    );
    assert!((after - replay.top).abs() <= 1.0);
    assert!(!view(&replay.fx).is_following_tail());
}

#[test]
fn sync_away_view_keeps_a_wheel_position_when_the_saved_pair_returns() {
    let mut replay = restart_without_match();
    let fx = &mut replay.fx;
    let from = view(fx).scroll_offset_y();
    wheel(fx, 800.0, 1);
    assert!(step_until(fx, WAIT, |fx| {
        !fx.ctx.input(egui::InputState::is_scrolling)
            && reading(fx).is_some()
            && view(fx).paging_state().remote_restore.is_none()
    }));
    let _ = paint(fx);
    let chosen = reading(fx).expect("new position after wheel").position;
    let to = view(fx).scroll_offset_y();
    assert!(from - to > 100.0, "the wheel must actually move the view");
    let (out, _) = return_message(&mut replay);
    let fx = &replay.fx;
    assert!(visible_y(&out, MARKER).is_none());
    assert!(view(fx).paging_state().remote_restore.is_none());
    assert_eq!(reading(fx).map(|r| r.position), Some(chosen));
    assert!((view(fx).scroll_offset_y() - to).abs() <= 1.0);
}

#[test]
fn sync_away_view_keeps_following_the_new_tail_after_the_search_stops() {
    let mut replay = restart_without_match();
    let fx = &mut replay.fx;
    let restore = view_mut(fx)
        .paging_state_mut()
        .remote_restore
        .as_mut()
        .expect("waiting");
    restore.started -= Duration::from_secs(90);
    let _ = paint(fx);
    assert!(view(fx).paging_state().remote_restore.is_none());
    let (out, _) = return_message(&mut replay);
    assert!(view(&replay.fx).paging_state().remote_restore.is_none());
    assert!(view(&replay.fx).is_following_tail());
    assert!(visible_y(&out, "harbour-0008").is_some());
}

#[test]
fn sync_away_view_accepts_a_wheel_event_on_the_first_frame_of_automatic_follow() {
    let mut fx = setup_away_with_replay(build_synthetic_claude_history("estuary", 1, 67));
    let initial = snapshot(&fx);
    let RemoteConversationStatus::Document(doc) = initial.status else {
        panic!("live document");
    };
    let block = doc.blocks[20].id;
    let mut saved = super::read_middle_of_message(&mut fx, block);
    let from = view(&fx).scroll_offset_y();
    assert!(from > 500.0, "the current frame must have room to scroll up");
    // Only the previous epoch and its saved message are synthetic. Trigger the
    // change with the view still partway down, immediately before the wheel event.
    let mut prior = doc.as_ref().clone();
    prior.blocks[20].body = BlockBody::Divider("Earlier section".into());
    saved.position = ReadingPosition::capture(&prior, block, 0.5).expect("old position");
    assert!(saved.position.resolve(&doc).is_none());
    let state = view_mut(&mut fx).paging_state_mut();
    state.remote_stream_epoch = if initial.stream_epoch == 1 { 2 } else { 1 };
    state.remote_reading = Some(saved);
    let _ = paint(&mut fx);
    assert!(
        view(&fx).is_following_tail(),
        "a miss in a new epoch must release the old pin"
    );
    assert!(
        view(&fx)
            .paging_state()
            .remote_restore
            .is_some_and(|r| r.new_epoch && r.found.is_none())
    );
    wheel(&mut fx, 300.0, 1);
    assert!(
        view(&fx).paging_state().remote_restore.is_none(),
        "the first wheel must end the restore"
    );
    assert!(step_until(&mut fx, WAIT, |fx| !fx
        .ctx
        .input(egui::InputState::is_scrolling)));
    let _ = paint(&mut fx);
    let to = view(&fx).scroll_offset_y();
    assert!(to + 20.0 < from && !view(&fx).is_following_tail());
}

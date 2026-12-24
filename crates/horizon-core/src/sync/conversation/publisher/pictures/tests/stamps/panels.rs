//! Panel identity: other panels, a panel that closes and opens again under the same key, a
//! terminal that is replaced, the last unsubscribe with and without a return, and a publisher reset.

use std::collections::HashSet;

use super::*;
use crate::sync::conversation::publisher::resume::RESUME_LIMIT;

/// Earlier defect: the pictures of all panels shared one cache with one limit, so many pictures
/// in one panel removed the stamps of another panel. Each panel now owns its stamps.
#[test]
fn pictures_of_another_panel_do_not_remove_the_stamps_of_this_panel() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.publish_one_stamped_picture("chart.png");

    // A second panel in the same directory shows the same picture and 300 more.
    home.add_panel("p2");
    home.subscribe_to("p2", SUBSCRIBER, 0, 0);
    let mut blocks = vec![image_block(10, "chart.png")];
    for (index, block_id) in (0..300).zip((20u64..).step_by(10)) {
        blocks.push(image_block(block_id, &format!("other-{index:03}.png")));
    }
    home.worker_document_to("p2", worker_doc(1, blocks));
    for _ in 0..8 {
        let _ = home.step_and_apply();
    }
    assert_eq!(
        embed_dims(&home.doc_of("p2"), 10),
        (640, 360),
        "each panel has its stamp"
    );

    // The stamp of the first panel is still there, also in a new document of that panel.
    home.worker_document(worker_doc(
        2,
        vec![image_block(10, "chart.png"), text_block(20, "more")],
    ));
    let _ = home.step();
    assert_eq!(home.history_dims(10), vec![(0, 0), (640, 360), (640, 360)]);

    // The second panel goes away. The first panel keeps its stamp.
    home.unsubscribe_from("p2", SUBSCRIBER);
    let _ = home.step_and_apply();
    assert!(!home.publisher.panels.contains_key("p2"));
    assert_eq!(home.dims(10), (640, 360));
}

/// Earlier defect: the last unsubscribe removed the panel state but kept its picture state.
/// The stamps are now a part of the panel state.
#[test]
fn panel_that_nobody_comes_back_to_releases_the_stamps_and_starts_without_them() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.publish_one_stamped_picture("chart.png");
    let first_epoch = home.state().stream_epoch;

    home.unsubscribe(SUBSCRIBER);
    assert!(
        home.publisher.panels.is_empty(),
        "no panel state and no stamps are left"
    );
    home.publisher.age_held_panels(RESUME_LIMIT);

    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(1, vec![image_block(10, "chart.png")]));
    let _ = home.step();
    assert_ne!(home.state().stream_epoch, first_epoch);
    assert_eq!(home.dims(10), (0, 0), "the new panel state starts without a stamp");
    home.wait_for_jobs();
    let _ = home.step();
    assert_eq!(home.dims(10), (640, 360));
}

/// The picture keeps its dimensions for a client that comes back, and a new look at the file finds
/// what changed while nobody read the panel.
#[test]
fn panel_that_a_client_comes_back_to_keeps_the_stamps_and_looks_at_the_files_again() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.publish_one_stamped_picture("chart.png");
    let (epoch, revision) = (home.state().stream_epoch, home.revision());

    home.unsubscribe(SUBSCRIBER);
    assert!(home.publisher.panels.is_empty());
    home.write_png("chart.png", 320, 180);

    home.subscribe(SUBSCRIBER, epoch, revision);
    home.worker_document(worker_doc(1, vec![image_block(10, "chart.png")]));
    let _ = home.step();
    assert_eq!((home.state().stream_epoch, home.revision()), (epoch, revision + 1));
    assert_eq!(home.dims(10), (640, 360));
    home.wait_for_jobs();
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let _ = home.step();
    assert_eq!(home.dims(10), (320, 180));
}

/// A client that comes back shows its document at once and can ask for a picture of the held
/// revision before the first build. What the home allows at that time decides, as in a live
/// panel, so a picture that is no longer allowed gives no bytes.
#[test]
fn picture_request_for_a_held_revision_uses_the_access_rules_of_that_moment() {
    let outside = TempDir::new().expect("outside directory");
    let chart = outside.path().join("chart.png");
    fs::write(&chart, make_png(640, 360)).expect("write picture");
    for (still_allowed, expected) in [
        (true, ConversationPictureOutcome::Ok),
        (false, ConversationPictureOutcome::NotAllowed),
    ] {
        let mut home = Home::new();
        home.set_attached(vec![chart.clone()]);
        home.publish_one_stamped_picture(&chart.to_string_lossy());
        let (epoch, revision) = (home.state().stream_epoch, home.revision());

        home.unsubscribe(SUBSCRIBER);
        if !still_allowed {
            home.set_attached(Vec::new());
        }
        home.subscribe(SUBSCRIBER, epoch, revision);
        assert!(home.request_picture(SUBSCRIBER, revision, 10).is_none());
        home.wait_for_jobs();
        let out = home.step();
        let chunks = picture_chunks(&out);
        let first = chunks.first().expect("the request gets an answer");
        assert_eq!(first.outcome, expected as i32);
        assert_eq!(first.data.is_empty(), !still_allowed);
    }
}

#[test]
fn closed_and_reopened_panel_same_key_drops_late_completion_from_closed_panel() {
    late_completion_from_before_the_return_gives_no_stamp(true);
}

#[test]
fn panel_that_a_client_comes_back_to_drops_late_completion_from_before() {
    late_completion_from_before_the_return_gives_no_stamp(false);
}

/// Earlier defect: a job of a panel that closed gave its result to the panel that opened again
/// under the same key.
///
/// The gate holds the worker so that the job of the first subscription runs after the new one has
/// its entries. The panel was in another directory then, so that job reads other dimensions.
///
/// `closes`: the panel closes before the client comes back. If not, the publisher holds revision 1
/// and the client gets revision 2 as its first document.
fn late_completion_from_before_the_return_gives_no_stamp(closes: bool) {
    let held_revisions = usize::from(!closes);
    let mut home = Home::new();
    home.write_png("first.png", 640, 360);
    home.write_png("second.png", 640, 360);
    let other = TempDir::new().expect("other directory");
    fs::write(other.path().join("first.png"), make_png(100, 50)).expect("write picture");
    fs::write(other.path().join("second.png"), make_png(100, 50)).expect("write picture");
    let blocks = || vec![image_block(10, "first.png"), image_block(20, "second.png")];

    // The worker runs the job of the first picture and stays in its wake. The job of the second
    // picture waits in the queue.
    home.subscribe(SUBSCRIBER, 0, 0);
    home.gate.hold();
    home.worker_document(worker_doc(1, blocks()));
    let _ = home.step();
    assert_eq!(home.issued_seq(), 2);
    home.gate.wait_for_wakes(1);

    // The client leaves and comes back to the same key, in the other directory.
    home.unsubscribe(SUBSCRIBER);
    if closes {
        let _ = home.publisher.prune_missing(NODE, &HashSet::new());
    }
    home.set_launch_dir(other.path());
    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(1, blocks()));
    let _ = home.step();
    assert_eq!(home.issued_seq(), 4, "the new panel has its own jobs");
    assert_eq!(
        home.dims(10),
        (0, 0),
        "the result of the first job was for the closed panel"
    );

    // The job of the closed panel for the second picture runs now and reads (640, 360).
    home.gate.let_pass(1);
    home.gate.wait_for_wakes(2);
    let _ = home.step();
    assert_eq!(
        home.dims(20),
        (0, 0),
        "a result of the closed panel is no stamp of the new panel"
    );
    assert_eq!(home.revision(), 1 + held_revisions as u64);

    // The jobs of the new panel give the dimensions of its files.
    home.gate.open();
    home.wait_for_jobs();
    let _ = home.step();
    assert_eq!(home.dims(10), (100, 50));
    assert_eq!(home.dims(20), (100, 50));
    let mut expected = vec![(0, 0); 1 + held_revisions];
    expected.push((100, 50));
    assert_eq!(home.history_dims(10), expected);
    assert_eq!(home.history_dims(20), expected);
}

/// A terminal that is replaced under the same panel key is a new conversation. `step` calls
/// `reset_terminal` when it sees the new terminal: the stamps start empty in a new stream epoch,
/// and a result of a job for the old terminal is dropped.
#[test]
fn replaced_terminal_starts_without_stamps_and_drops_results_for_the_old_terminal() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.publish_one_stamped_picture("chart.png");
    let old_epoch = home.state().stream_epoch;

    // A job for the old terminal completes, but its result is not applied yet.
    home.worker_document(worker_doc(
        2,
        vec![image_block(10, "chart.png"), text_block(20, "more")],
    ));
    let _ = home.step();
    home.wait_for_jobs();

    let state = home.publisher.panels.get_mut(PANEL).expect("panel state");
    let (term_id, agent_kind) = (state.term_id, state.agent_kind);
    state.reset_terminal(term_id, agent_kind, None);
    assert!(state.pictures.is_empty());

    home.write_png("chart.png", 100, 50);
    home.worker_document(worker_doc(1, vec![image_block(10, "chart.png")]));
    let _ = home.step();
    assert_ne!(home.state().stream_epoch, old_epoch);
    assert_eq!(home.revision(), 1);
    assert_eq!(
        home.dims(10),
        (0, 0),
        "the old result is no stamp of the new conversation"
    );
    home.wait_for_jobs();
    let _ = home.step();
    assert_eq!(home.history_dims(10), vec![(0, 0), (100, 50)]);
}

/// A publisher reset while a result waits and a job is in the queue drops the two. A later
/// subscription gets a new worker thread and correct stamps.
#[test]
fn reset_while_jobs_run_drops_their_results_and_later_jobs_work() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.subscribe(SUBSCRIBER, 0, 0);
    home.gate.hold();
    home.worker_document(worker_doc(
        1,
        vec![image_block(10, "chart.png"), image_block(20, "missing.png")],
    ));
    let _ = home.step();
    assert_eq!(home.issued_seq(), 2);
    home.gate.wait_for_wakes(1);

    home.publisher.reset();
    home.gate.open();
    assert!(home.publisher.panels.is_empty());

    home.write_png("chart.png", 100, 50);
    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(
        1,
        vec![image_block(10, "chart.png"), image_block(20, "missing.png")],
    ));
    let _ = home.step();
    assert_eq!(home.issued_seq(), 4, "sequence numbers continue after a reset");
    // One job ran before the reset. The second job of that time was dropped with the queue.
    home.gate.wait_for_wakes(3);
    let _ = home.step();
    assert_eq!(home.dims(10), (100, 50));
    assert_eq!(home.dims(20), (0, 0));
}

//! Picture files that appear, change and go away, and allowed roots that change.

use std::os::unix::fs::symlink;

use super::*;
use crate::sync::conversation::pictures::{PICTURE_SETTLE_WINDOW, UNSTAMPED_RETRY_OFFSETS};

const MILLISECOND: Duration = Duration::from_millis(1);

/// A picture that is missing, then empty, then complete gets its stamp at a retry time. No
/// worker document, roots change or request is necessary.
#[test]
fn picture_that_appears_later_is_stamped_at_a_retry_time_with_no_other_trigger() {
    let mut home = Home::new();
    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(1, vec![image_block(10, "late.png")]));
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (0, 0));
    assert_eq!(home.issued_seq(), 1);

    // At the first retry time the file is there, but it is empty.
    fs::write(home.path("late.png"), b"").expect("write empty file");
    home.advance(UNSTAMPED_RETRY_OFFSETS[0]);
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (0, 0));
    assert_eq!(home.issued_seq(), 2);

    // The writer completes the picture. Nothing observes it before the second retry time.
    home.write_png("late.png", 300, 200);
    home.advance(UNSTAMPED_RETRY_OFFSETS[1].saturating_sub(UNSTAMPED_RETRY_OFFSETS[0] + MILLISECOND));
    let _ = home.step_and_apply();
    assert_eq!(home.issued_seq(), 2);
    home.advance(MILLISECOND);
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (300, 200));
    assert_eq!(home.issued_seq(), 3);
    assert_eq!(home.history_dims(10), vec![(0, 0), (300, 200)]);
}

/// A picture outside the launch directory has no stamp until the person attaches it. The
/// registration change alone gives the stamp.
#[test]
fn picture_outside_the_roots_is_stamped_when_the_person_attaches_it() {
    let outside = TempDir::new().expect("outside directory");
    let pasted = outside.path().join("pasted.png");
    fs::write(&pasted, make_png(24, 18)).expect("write picture");

    let mut home = Home::new();
    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(1, vec![image_block(10, &pasted.display().to_string())]));
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (0, 0), "the roots do not allow the file");

    home.set_attached(vec![pasted]);
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (24, 18));
    assert_eq!(home.issued_seq(), 2);
}

/// Earlier defect: a path that the resolver refused was not examined again until the roots
/// changed. The resolver also refuses for causes that go away with no roots change, for example
/// a link out of the directory that a writer replaces with a file.
#[test]
fn refused_link_that_becomes_a_picture_is_stamped_with_no_roots_change() {
    let outside = TempDir::new().expect("outside directory");
    let secret = outside.path().join("secret.png");
    fs::write(&secret, make_png(16, 16)).expect("write picture");

    let mut home = Home::new();
    symlink(&secret, home.path("pic.png")).expect("link out of the directory");
    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(1, vec![image_block(10, "pic.png")]));
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (0, 0), "a link out of the directory gives no stamp");

    fs::remove_file(home.path("pic.png")).expect("remove link");
    home.write_png("pic.png", 90, 60);
    home.advance(UNSTAMPED_RETRY_OFFSETS[0]);
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (90, 60));
}

/// Earlier defect: a stored canonical path decided if the file changed, so a link that got a new
/// target kept the stamp of the old target. Each observation resolves the asset again.
#[test]
fn link_with_a_new_target_is_resolved_again_by_the_next_observation() {
    let mut home = Home::new();
    home.write_png("a.png", 640, 360);
    home.write_png("b.png", 100, 50);
    symlink("a.png", home.path("current.png")).expect("link in the directory");
    home.publish_one_stamped_picture("current.png");
    assert_eq!(home.dims(10), (640, 360));

    fs::remove_file(home.path("current.png")).expect("remove link");
    symlink("b.png", home.path("current.png")).expect("link in the directory");
    home.worker_document(worker_doc(
        2,
        vec![image_block(10, "current.png"), text_block(20, "updated")],
    ));
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (100, 50));
}

/// Earlier defect: a file that was written again at the same path kept its old dimensions.
/// Each new worker document observes the picture again, and the old stamp stays until then.
#[test]
fn overwritten_picture_gets_its_new_dimensions_on_the_next_worker_document() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.publish_one_stamped_picture("chart.png");

    home.write_png("chart.png", 100, 50);
    home.worker_document(worker_doc(
        2,
        vec![image_block(10, "chart.png"), text_block(20, "again")],
    ));
    let _ = home.step();
    assert_eq!(home.dims(10), (640, 360), "the old stamp stays until the new result");
    home.wait_for_jobs();
    let _ = home.step();
    assert_eq!(home.dims(10), (100, 50));
    assert_eq!(
        home.history_dims(10),
        vec![(0, 0), (640, 360), (640, 360), (100, 50)],
        "no revision goes back to (0, 0)"
    );
}

/// Earlier defect: a bytes job that failed during a rewrite of the file removed the stamp and
/// nothing gave it back. A bytes job that failed now changes no stamp.
#[test]
fn failed_bytes_job_changes_no_stamp_and_the_completed_file_is_stamped_again() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.publish_one_stamped_picture("chart.png");

    // A writer is in the middle of a rewrite: the file is a cut header.
    fs::write(home.path("chart.png"), &make_png(640, 360)[..12]).expect("write cut file");
    assert!(home.request_picture(SUBSCRIBER, 2, 10).is_none());
    home.wait_for_jobs();
    let out = home.step();
    let chunks = picture_chunks(&out);
    assert_eq!(chunks.len(), 1);
    assert_ne!(chunks[0].outcome, ConversationPictureOutcome::Ok as i32);
    assert_eq!(home.dims(10), (640, 360));
    assert_eq!(home.revision(), 2, "a failed bytes job makes no revision");

    // The writer completes the file with other dimensions.
    home.write_png("chart.png", 100, 50);
    home.worker_document(worker_doc(
        2,
        vec![image_block(10, "chart.png"), text_block(20, "again")],
    ));
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (100, 50));
    assert_eq!(home.history_dims(10), vec![(0, 0), (640, 360), (640, 360), (100, 50)]);
}

/// A file that changes with no worker document, roots change or request keeps its old stamp.
/// This is a stated limit. A bytes job that decodes the file corrects the stamp, and the
/// document with the new stamp goes out ahead of the picture chunks.
#[test]
fn successful_bytes_job_corrects_the_stamp_of_a_file_that_changed_quietly() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.publish_one_stamped_picture("chart.png");

    home.write_png("chart.png", 100, 50);
    home.advance(Duration::from_secs(60));
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (640, 360), "nothing observes the quiet change");
    assert_eq!(home.issued_seq(), 1);

    assert!(home.request_picture(SUBSCRIBER, 2, 10).is_none());
    home.wait_for_jobs();
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    assert_eq!(home.dims(10), (100, 50));
    let document_at = out
        .iter()
        .position(|payload| matches!(payload, EnvelopePayload::ConversationDelta(delta) if delta.revision == 3))
        .expect("document with the new stamp");
    let chunk_at = out
        .iter()
        .position(|payload| matches!(payload, EnvelopePayload::ConversationPictureChunk(_)))
        .expect("picture chunk");
    assert!(document_at < chunk_at);
    let chunks = picture_chunks(&out);
    assert_eq!((chunks[0].original_width, chunks[0].original_height), (100, 50));
}

/// A stamp goes away only after two observations found no picture, the second one put in the
/// queue a settle window after the first result. Then the picture is examined again at the
/// retry times.
#[test]
fn deleted_picture_keeps_its_stamp_for_the_settle_window_and_then_loses_it() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.publish_one_stamped_picture("chart.png");

    fs::remove_file(home.path("chart.png")).expect("remove picture");
    home.worker_document(worker_doc(
        2,
        vec![image_block(10, "chart.png"), text_block(20, "removed")],
    ));
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (640, 360), "one result does not remove the stamp");
    assert_eq!(home.revision(), 3);
    assert_eq!(home.issued_seq(), 2);

    // Inside the window nothing observes the picture and nothing changes.
    home.advance(PICTURE_SETTLE_WINDOW.saturating_sub(MILLISECOND));
    let _ = home.step_and_apply();
    assert_eq!(home.issued_seq(), 2);
    assert_eq!(home.dims(10), (640, 360));

    // At the end of the window the second observation finds no picture.
    home.advance(MILLISECOND);
    let _ = home.step_and_apply();
    assert_eq!(home.issued_seq(), 3);
    assert_eq!(home.dims(10), (0, 0));
    assert_eq!(home.revision(), 4);

    // The picture comes back. It gets its stamp at the next retry time.
    home.write_png("chart.png", 640, 360);
    home.advance(UNSTAMPED_RETRY_OFFSETS[0]);
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (640, 360));
}

/// A writer that replaces the file by something that is no picture for less than the settle
/// window causes no change of the published stamp.
#[test]
fn picture_that_is_a_directory_for_less_than_the_settle_window_never_loses_its_stamp() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.publish_one_stamped_picture("chart.png");

    fs::remove_file(home.path("chart.png")).expect("remove picture");
    fs::create_dir(home.path("chart.png")).expect("directory at the path of the picture");
    home.worker_document(worker_doc(
        2,
        vec![image_block(10, "chart.png"), text_block(20, "rewrite")],
    ));
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (640, 360));

    fs::remove_dir(home.path("chart.png")).expect("remove directory");
    home.write_png("chart.png", 640, 360);
    home.advance(PICTURE_SETTLE_WINDOW);
    let _ = home.step_and_apply();
    assert_eq!(home.issued_seq(), 3);
    assert_eq!(
        home.history_dims(10),
        vec![(0, 0), (640, 360), (640, 360)],
        "the stamp did not change and no revision was made for it"
    );

    // The doubt is gone: nothing observes the picture again without a new trigger.
    home.advance(Duration::from_secs(60));
    let _ = home.step_and_apply();
    assert_eq!(home.issued_seq(), 3);
}

/// Earlier defect: the publisher applied the results that waited before it read the roots of
/// the step. The second "no picture" result under the old roots then removed the stamp in the
/// step that first saw the new roots, and the next observation gave a stamp again.
#[test]
fn second_no_picture_result_under_the_old_roots_removes_no_stamp_after_a_roots_change() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.publish_one_stamped_picture("chart.png");

    // The picture goes away. One result finds no picture, and the settle window ends.
    fs::remove_file(home.path("chart.png")).expect("remove picture");
    home.worker_document(worker_doc(
        2,
        vec![image_block(10, "chart.png"), text_block(20, "moved")],
    ));
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (640, 360));
    home.advance(PICTURE_SETTLE_WINDOW);

    // The second observation runs under the old roots and finds no picture. Its result waits.
    let _ = home.step();
    assert_eq!(home.issued_seq(), 3);
    home.wait_for_jobs();

    // Before the publisher takes that result, the launch directory of the panel changes to a
    // directory that has the picture.
    let other = TempDir::new().expect("other directory");
    fs::write(other.path().join("chart.png"), make_png(320, 200)).expect("write picture");
    home.set_launch_dir(other.path());

    let _ = home.step_and_apply();
    assert_eq!(home.issued_seq(), 4, "one observation under the new roots");
    assert_eq!(
        home.history_dims(10),
        vec![(0, 0), (640, 360), (640, 360), (320, 200)],
        "the old stamp stays until the result under the new roots, with no (0, 0) between them"
    );
}

/// Earlier defect: a roots change sent each picture back to (0, 0) until a new probe. Now each
/// stamp stays, each picture is observed again under the new roots, and equal results make no
/// revision.
#[test]
fn roots_change_with_twenty_stamped_pictures_publishes_no_unstamped_revision_and_no_extra_revision() {
    let mut home = Home::new();
    let mut blocks = Vec::new();
    let mut expected = Vec::new();
    for (index, block_id) in (0u32..20).zip((10u64..).step_by(10)) {
        let name = format!("pic-{index:02}.png");
        home.write_png(&name, 40 + index, 30);
        blocks.push(image_block(block_id, &name));
        expected.push((block_id, (40 + index, 30)));
    }
    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(1, blocks));
    let _ = home.step_and_apply();
    assert_eq!(home.revision(), 2);
    assert_eq!(home.issued_seq(), 20);

    let outside = TempDir::new().expect("outside directory");
    let note = outside.path().join("note.txt");
    fs::write(&note, b"tide-pool").expect("write attached file");
    home.set_attached(vec![note]);

    let _ = home.step();
    assert_eq!(
        home.issued_seq(),
        40,
        "each picture is observed again under the new roots"
    );
    for (block_id, dims) in &expected {
        assert_eq!(home.dims(*block_id), *dims, "the stamp stays during the observation");
    }
    home.wait_for_jobs();
    let _ = home.step();
    assert_eq!(home.revision(), 2, "equal results make no revision");
    for (block_id, dims) in &expected {
        assert_eq!(home.dims(*block_id), *dims);
    }
}

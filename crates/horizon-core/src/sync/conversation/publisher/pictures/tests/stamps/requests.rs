//! Picture requests and the stamps: a request never removes a stamp, and observation jobs do
//! not make a request `Busy`.

use super::*;
use crate::sync::conversation::pictures::{MAX_QUEUED_PICTURE_OBSERVATIONS, PICTURE_SETTLE_WINDOW};

/// Earlier defect: a request for an older revision, whose roots did not allow the picture,
/// removed the stamp of the current revision.
#[test]
fn older_revision_not_allowed_does_not_clear_current_stamp() {
    let outside = TempDir::new().expect("outside directory");
    let chart = outside.path().join("chart.png");
    fs::write(&chart, make_png(640, 360)).expect("write picture");
    let chart_ref = chart.display().to_string();

    let mut home = Home::new();
    home.subscribe(SUBSCRIBER, 0, 0);

    // Revision 1: the picture is outside the launch directory and the agent did not send it.
    home.worker_document(worker_doc(1, vec![image_block(10, &chart_ref)]));
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (0, 0));

    // The agent sends the file: the roots of the new document allow it, and it gets a stamp.
    let mut sent = worker_doc(2, vec![image_block(10, &chart_ref), text_block(20, "sent")]);
    Arc::make_mut(&mut sent)
        .agent_sent_files
        .push(AssetRef::new(&chart_ref));
    home.worker_document(sent);
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (640, 360));
    let stamped_revision = home.revision();
    let issued = home.issued_seq();

    // An away device that is still on revision 1 requests the picture. The roots of revision 1
    // do not allow it.
    assert!(home.request_picture(SUBSCRIBER, 1, 10).is_none());
    assert_eq!(
        home.issued_seq(),
        issued,
        "a job under the roots of an older revision gives no result for the stamps"
    );
    home.wait_for_jobs();
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    let chunks = picture_chunks(&out);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].outcome, ConversationPictureOutcome::NotAllowed as i32);

    assert_eq!(home.dims(10), (640, 360));
    assert_eq!(home.revision(), stamped_revision, "the refusal makes no revision");
}

/// A bytes job under the roots of an older revision gives no result for the stamps, also when
/// it decodes the picture. The roots of the current document refuse the file, so its dimensions
/// are not a stamp of the current document.
#[test]
fn older_revision_allowed_does_not_stamp_a_picture_that_the_current_roots_refuse() {
    let outside = TempDir::new().expect("outside directory");
    let chart = outside.path().join("chart.png");
    fs::write(&chart, make_png(640, 360)).expect("write picture");
    let chart_ref = chart.display().to_string();

    let mut home = Home::new();
    home.subscribe(SUBSCRIBER, 0, 0);

    // The agent sent the file, so the roots of this document allow it. It gets a stamp.
    let mut sent = worker_doc(1, vec![image_block(10, &chart_ref)]);
    Arc::make_mut(&mut sent)
        .agent_sent_files
        .push(AssetRef::new(&chart_ref));
    home.worker_document(sent);
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (640, 360));
    let allowed_revision = home.revision();

    // The next worker document does not list the file, so its roots refuse it. Two
    // observations a settle window apart find no picture, and the stamp goes away.
    home.worker_document(worker_doc(
        2,
        vec![image_block(10, &chart_ref), text_block(20, "later")],
    ));
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (640, 360));
    home.advance(PICTURE_SETTLE_WINDOW);
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (0, 0));
    let issued = home.issued_seq();
    let unstamped_revision = home.revision();

    // An away device that is still on the older revision requests the picture. The roots of
    // that revision allow it, and the bytes are served.
    assert!(home.request_picture(SUBSCRIBER, allowed_revision, 10).is_none());
    assert_eq!(
        home.issued_seq(),
        issued,
        "a job under the roots of an older revision gives no result for the stamps"
    );
    home.wait_for_jobs();
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    let chunks = picture_chunks(&out);
    assert!(!chunks.is_empty());
    assert_eq!(chunks[0].outcome, ConversationPictureOutcome::Ok as i32);
    assert_eq!((chunks[0].original_width, chunks[0].original_height), (640, 360));

    assert_eq!(home.dims(10), (0, 0), "the current roots refuse the file: no stamp");
    assert_eq!(home.revision(), unstamped_revision);
}

/// Earlier defect: the completion of a request from before a new stream epoch removed the
/// stamp. A request for an old epoch is refused before it becomes a job, and a job that failed
/// changes no stamp in any epoch.
#[test]
fn old_stream_epoch_request_and_late_completion_do_not_clear_stamp() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(5, vec![image_block(10, "chart.png")]));
    let _ = home.step_and_apply();
    assert_eq!(home.dims(10), (640, 360));
    let old_epoch = home.state().stream_epoch;
    let old_revision = home.revision();

    // A request is accepted in the old epoch while the file is a cut header. Its job fails. The
    // result is not applied before the epoch changes.
    let complete = fs::read(home.path("chart.png")).expect("read picture");
    fs::write(home.path("chart.png"), &complete[..12]).expect("write cut file");
    assert!(home.request_picture(SUBSCRIBER, old_revision, 10).is_none());
    home.wait_for_jobs();

    // The source revision goes back: the publisher starts a new stream epoch.
    home.worker_document(worker_doc(1, vec![image_block(10, "chart.png")]));
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    let new_epoch = home.state().stream_epoch;
    assert_ne!(new_epoch, old_epoch);
    assert_eq!(home.revision(), 1);
    assert_eq!(
        home.dims(10),
        (640, 360),
        "the first revision of the new epoch has the stamp"
    );
    let chunks = picture_chunks(&out);
    assert_eq!(chunks.len(), 1, "the late completion of the old request");
    assert_ne!(chunks[0].outcome, ConversationPictureOutcome::Ok as i32);

    // A request that names the old epoch is refused at once and becomes no job.
    let issued = home.issued_seq();
    let refusal = home
        .request_picture_in_epoch(SUBSCRIBER, old_epoch, old_revision, 10)
        .expect("refusal for the old epoch");
    assert_eq!(refusal.outcome, ConversationPictureOutcome::NotFound as i32);
    assert_eq!(home.issued_seq(), issued);

    // The observation job of the new document reads the cut file: the stamp is in doubt, and
    // it stays.
    home.wait_for_jobs();
    let _ = home.step();
    assert_eq!(home.issued_seq(), issued);
    assert_eq!(home.dims(10), (640, 360));

    // The writer completes the file inside the settle window: the stamp never changed.
    fs::write(home.path("chart.png"), &complete).expect("write complete file");
    home.advance(PICTURE_SETTLE_WINDOW);
    let _ = home.step_and_apply();
    assert_eq!(
        home.issued_seq(),
        issued + 1,
        "one more observation at the end of the window"
    );
    assert_eq!(home.history_dims(10), vec![(640, 360)]);
    assert_eq!(home.revision(), 1);
}

/// Earlier defect: observation jobs and bytes jobs had one queue limit, so the observations of
/// a document with many pictures made picture requests `Busy`.
#[test]
fn waiting_observation_jobs_do_not_make_a_picture_request_busy() {
    const PICTURES: u32 = 200;
    let mut home = Home::new();
    let mut blocks = Vec::new();
    for (index, block_id) in (0..PICTURES).zip((10u64..).step_by(10)) {
        let name = format!("pic-{index:03}.png");
        home.write_png(&name, 8 + index, 8);
        blocks.push(image_block(block_id, &name));
    }
    home.subscribe(SUBSCRIBER, 0, 0);

    // The worker stays in the wake of its first job, so the observation queue fills.
    home.gate.hold();
    home.worker_document(worker_doc(1, blocks));
    let _ = home.step();
    let queued = usize::try_from(home.issued_seq()).expect("job count");
    assert!(
        (MAX_QUEUED_PICTURE_OBSERVATIONS..=MAX_QUEUED_PICTURE_OBSERVATIONS + 1).contains(&queued),
        "the observation queue has a limit: {queued} jobs"
    );

    assert!(
        home.request_picture(SUBSCRIBER, 1, 10).is_none(),
        "the request is accepted while the observation queue is full"
    );

    // When the worker runs again, each picture gets its job and its stamp in a bounded number
    // of steps: a picture that was refused stays due.
    home.gate.open();
    for _ in 0..8 {
        let _ = home.step_and_apply();
    }
    home.wait_for_jobs();
    // The stamps of one update interval go out in one revision.
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let _ = home.step();
    for (index, block_id) in (0..PICTURES).zip((10u64..).step_by(10)) {
        assert_eq!(home.dims(block_id), (8 + index, 8));
    }
}

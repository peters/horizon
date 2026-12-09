//! The publisher is the one owner of published revisions: a stamp change gets the next revision
//! of the same stream epoch, and a revision never changes after it is published.

use super::*;

#[test]
fn home_publisher_stamps_original_dimensions_into_conversation_document() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    let mut away = RemoteConversationState::new();
    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(1, vec![image_block(10, "chart.png")]));

    // The publisher thread reads no picture file: the first revision has no stamp.
    let out = home.step();
    assert!(matches!(
        out.as_slice(),
        [EnvelopePayload::ConversationFull(full)] if full.revision == 1 && full.subscriber_id == SUBSCRIBER
    ));
    assert_eq!(apply_for_subscriber(&out, SUBSCRIBER, &mut away), 1);
    assert_eq!(home.dims(10), (0, 0));
    let epoch = away.stream_epoch();
    assert_ne!(epoch, 0);

    // The observation job reads the header. The agent is idle: no other worker document comes.
    home.wait_for_jobs();
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    assert!(matches!(
        out.as_slice(),
        [EnvelopePayload::ConversationDelta(delta)]
            if delta.stream_epoch == epoch && delta.base_revision == 1 && delta.revision == 2
    ));
    assert_eq!(apply_for_subscriber(&out, SUBSCRIBER, &mut away), 1);
    assert_eq!(home.dims(10), (640, 360));
    assert_eq!(away.document().as_deref(), Some(home.doc().as_ref()));
    assert_eq!(away.stream_epoch(), epoch);

    // No stamp changed: no revision and no message.
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    assert!(home.step().is_empty());
    assert_eq!(home.revision(), 2);
    assert_eq!(home.issued_seq(), 1, "one job read the file");
}

#[test]
fn stamp_between_worker_outputs_keeps_epoch_and_strictly_increasing_revisions() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    let mut away = RemoteConversationState::new();
    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(1, vec![image_block(10, "chart.png")]));
    let out = home.step();
    assert_eq!(apply_for_subscriber(&out, SUBSCRIBER, &mut away), 1);
    let epoch = away.stream_epoch();
    home.wait_for_jobs();
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    assert_eq!(apply_for_subscriber(&out, SUBSCRIBER, &mut away), 1);
    assert_eq!(home.revision(), 2);

    // The same worker output again (source revision 1): no revision, and the stamp stays.
    home.worker_document(worker_doc(1, vec![image_block(10, "chart.png")]));
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    assert!(home.step().is_empty(), "an unchanged worker output sends nothing");
    assert_eq!(home.revision(), 2);
    assert_eq!(home.dims(10), (640, 360));
    assert_eq!(home.state().stream_epoch, epoch);

    // The next worker output (source revision 2) has no dimensions. The publisher writes the
    // stamp into it before it publishes it as revision 3, so no revision goes back to (0, 0)
    // and no revision number is used two times.
    home.worker_document(worker_doc(
        2,
        vec![image_block(10, "chart.png"), text_block(20, "done")],
    ));
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    assert!(matches!(
        out.as_slice(),
        [EnvelopePayload::ConversationDelta(delta)]
            if delta.stream_epoch == epoch && delta.base_revision == 2 && delta.revision == 3
    ));
    assert_eq!(apply_for_subscriber(&out, SUBSCRIBER, &mut away), 1);
    assert_eq!(home.dims(10), (640, 360));
    assert_eq!(away.document().as_deref(), Some(home.doc().as_ref()));

    // The new observation of the picture gives the same dimensions: no revision.
    home.wait_for_jobs();
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    assert!(home.step().is_empty());
    assert_eq!(home.revision(), 3);

    // A new subscriber gets the stamped document in one full message on the same epoch.
    home.subscribe(8, 0, 0);
    let mut second = RemoteConversationState::new();
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    assert!(matches!(
        out.as_slice(),
        [EnvelopePayload::ConversationFull(full)]
            if full.stream_epoch == epoch && full.revision == 3 && full.subscriber_id == 8
    ));
    assert_eq!(apply_for_subscriber(&out, 8, &mut second), 1);
    assert_eq!(second.document().as_deref(), Some(home.doc().as_ref()));

    // Each published revision is one document that does not change, and a picture request for
    // each of them is accepted.
    let revisions: Vec<u64> = home.state().history.iter().map(|doc| doc.revision).collect();
    assert_eq!(revisions, vec![1, 2, 3]);
    assert_eq!(home.history_dims(10), vec![(0, 0), (640, 360), (640, 360)]);
    for revision in 1..=3 {
        assert!(home.request_picture(SUBSCRIBER, revision, 10).is_none());
    }
}

#[test]
fn two_results_in_one_step_give_one_revision() {
    let mut home = Home::new();
    home.write_png("first.png", 320, 240);
    home.write_png("second.png", 800, 600);
    let mut away = RemoteConversationState::new();
    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(
        1,
        vec![image_block(10, "first.png"), image_block(20, "second.png")],
    ));
    let out = home.step();
    assert_eq!(apply_for_subscriber(&out, SUBSCRIBER, &mut away), 1);

    // The two jobs complete before the next step.
    home.wait_for_jobs();
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    assert!(matches!(
        out.as_slice(),
        [EnvelopePayload::ConversationDelta(delta)] if delta.base_revision == 1 && delta.revision == 2
    ));
    assert_eq!(apply_for_subscriber(&out, SUBSCRIBER, &mut away), 1);
    assert_eq!(home.dims(10), (320, 240));
    assert_eq!(home.dims(20), (800, 600));
    assert_eq!(home.revision(), 2);
    assert_eq!(away.document().as_deref(), Some(home.doc().as_ref()));
}

#[test]
fn picture_two_times_in_one_document_has_one_job_and_one_stamp() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(
        1,
        vec![image_block(10, "chart.png"), image_block(20, "chart.png")],
    ));
    let _ = home.step_and_apply();
    assert_eq!(home.issued_seq(), 1, "one job for the two embeds");
    assert_eq!(home.dims(10), (640, 360));
    assert_eq!(home.dims(20), (640, 360));
    assert_eq!(home.revision(), 2);
}

#[test]
fn subscriber_that_resumes_from_an_unstamped_revision_gets_the_stamp() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    let mut away = RemoteConversationState::new();
    home.subscribe(SUBSCRIBER, 0, 0);
    // A second subscriber keeps the panel state when the first one disconnects.
    home.subscribe(8, 0, 0);
    home.worker_document(worker_doc(1, vec![image_block(10, "chart.png")]));
    let out = home.step();
    assert_eq!(apply_for_subscriber(&out, SUBSCRIBER, &mut away), 1);
    let epoch = away.stream_epoch();
    assert_eq!(embed_dims(&away.document().expect("document"), 10), (0, 0));

    // The away device disconnects before the stamp is published.
    home.unsubscribe(SUBSCRIBER);
    home.wait_for_jobs();
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let _ = home.step();
    assert_eq!(home.revision(), 2);
    assert_eq!(home.dims(10), (640, 360));

    // It comes back with the revision that it has, and gets the stamp as a delta on it.
    home.subscribe(SUBSCRIBER, epoch, 1);
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    assert!(matches!(
        out.as_slice(),
        [EnvelopePayload::ConversationDelta(delta)]
            if delta.subscriber_id == SUBSCRIBER && delta.base_revision == 1 && delta.revision == 2
    ));
    assert_eq!(apply_for_subscriber(&out, SUBSCRIBER, &mut away), 1);
    assert_eq!(away.document().as_deref(), Some(home.doc().as_ref()));

    // A subscriber that names another stream epoch gets the full stamped document.
    let mut other = RemoteConversationState::new();
    home.subscribe(9, epoch.wrapping_add(1).max(1), 1);
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    assert!(matches!(
        out.as_slice(),
        [EnvelopePayload::ConversationFull(full)] if full.subscriber_id == 9 && full.revision == 2
    ));
    assert_eq!(apply_for_subscriber(&out, 9, &mut other), 1);
    assert_eq!(embed_dims(&other.document().expect("document"), 10), (640, 360));
}

/// Twenty results that arrive in twenty publisher steps make two stamp revisions, not twenty:
/// the first one at once and the second one after the update interval. A revision for each
/// result would push the revision that an away device has out of the revision history before
/// the picture requests of that device arrive.
#[test]
fn stamp_changes_in_many_steps_give_one_revision_in_each_update_interval() {
    let mut home = Home::new();
    let pictures: Vec<(u32, u64)> = (0u32..20).zip((10u64..).step_by(10)).collect();
    let mut blocks = Vec::new();
    for (index, block_id) in &pictures {
        let name = format!("pic-{index:02}.png");
        home.write_png(&name, 40 + index, 30);
        blocks.push(image_block(*block_id, &name));
    }
    home.subscribe(SUBSCRIBER, 0, 0);
    home.worker_document(worker_doc(1, blocks));
    home.gate.hold();
    let _ = home.step();
    assert_eq!(home.issued_seq(), 20);

    // The worker completes one job, then the publisher steps: one result for each step.
    for done in 1..=pictures.len() {
        home.gate.wait_for_wakes(done);
        let _ = home.step();
        home.gate.let_pass(1);
    }
    assert_eq!(home.revision(), 2, "one stamp revision in this update interval");
    assert_eq!(home.dims(10), (40, 30));
    assert_eq!(home.dims(200), (0, 0), "the later stamps wait for the next revision");

    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let _ = home.step();
    assert_eq!(home.revision(), 3);
    for (index, block_id) in &pictures {
        assert_eq!(home.dims(*block_id), (40 + index, 30));
    }
    assert_eq!(
        home.state().history.len(),
        3,
        "the first revision is still in the history"
    );
}

/// Stated limit: a picture that is not in one worker document and comes back starts without a
/// stamp. One new observation gives the stamp again.
#[test]
fn picture_that_leaves_the_document_and_returns_gets_its_stamp_from_a_new_observation() {
    let mut home = Home::new();
    home.write_png("chart.png", 640, 360);
    home.publish_one_stamped_picture("chart.png");

    home.worker_document(worker_doc(2, vec![text_block(20, "cleared")]));
    let _ = home.step_and_apply();
    assert_eq!(home.issued_seq(), 1, "a document with no picture starts no job");

    home.worker_document(worker_doc(3, vec![image_block(10, "chart.png")]));
    let _ = home.step();
    assert_eq!(home.dims(10), (0, 0), "a new entry has no stamp");
    home.wait_for_jobs();
    let _ = home.step();
    assert_eq!(home.dims(10), (640, 360));
    assert_eq!(home.issued_seq(), 2);
}

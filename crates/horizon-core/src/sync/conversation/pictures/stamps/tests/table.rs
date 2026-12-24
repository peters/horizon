//! The transition table cell by cell, and direct tests of each rule of `PanelPictureStamps`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, EmbedKind, ListItem, Node,
};

use super::super::{
    MAX_RECHECKS_PER_DOCUMENT, MAX_STAMPED_PICTURES_PER_PANEL, PICTURE_SETTLE_WINDOW, PanelPictureStamps, StampEvent,
    StampState, UNSTAMPED_RETRY_OFFSETS, transition,
};
use super::{document_with_pictures, embed_dims, image_embed, roots_variant};

const A: [u32; 2] = [800, 600];
const B: [u32; 2] = [1200, 400];

fn names(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("pic-{index:03}.png")).collect()
}

/// Stamps of a panel with the given pictures, each already given one observation job.
/// Returns the stamps and the sequence number of the job of each picture.
fn stamps_with_jobs(assets: &[String], now: Instant) -> (PanelPictureStamps, Vec<u64>) {
    let mut stamps = PanelPictureStamps::default();
    stamps.sync_roots(roots_variant(0), 0, now);
    stamps.sync_document(&document_with_pictures(1, assets), 0, now);
    let mut seq = 0;
    let mut seqs = Vec::new();
    let next = stamps.queue_due(now, |_, _| {
        seq += 1;
        seqs.push(seq);
        Some(seq)
    });
    assert_eq!(next, None, "each new picture is due at once");
    assert_eq!(seqs.len(), assets.len());
    (stamps, seqs)
}

fn published(stamps: &PanelPictureStamps, asset: &str) -> [u32; 2] {
    stamps.published_dims(&AssetRef::new(asset))
}

#[test]
fn transition_table_covers_every_state_and_event_cell() {
    let t0 = Instant::now();
    let now = t0 + Duration::from_secs(100);
    let settle = PICTURE_SETTLE_WINDOW;
    let early = StampEvent::NoPicture { queued_at: now };
    let picture = StampEvent::Picture(B);

    // Row `Unstamped`.
    let unstamped = StampState::Unstamped { since: t0 };
    assert_eq!(
        transition(unstamped, picture, now),
        (StampState::Stamped { dims: B }, None)
    );
    assert_eq!(
        transition(unstamped, StampEvent::NoPicture { queued_at: t0 }, now),
        (unstamped, Some(t0 + UNSTAMPED_RETRY_OFFSETS[0]))
    );

    // Row `Stamped`.
    let stamped = StampState::Stamped { dims: A };
    assert_eq!(
        transition(stamped, picture, now),
        (StampState::Stamped { dims: B }, None)
    );
    assert_eq!(
        transition(stamped, early, now),
        (StampState::Doubted { dims: A, since: now }, Some(now + settle))
    );

    // Row `Doubted`.
    let doubted = StampState::Doubted { dims: A, since: t0 };
    assert_eq!(
        transition(doubted, picture, now),
        (StampState::Stamped { dims: B }, None)
    );
    let too_early = StampEvent::NoPicture {
        queued_at: t0 + settle.saturating_sub(Duration::from_millis(1)),
    };
    assert_eq!(transition(doubted, too_early, now), (doubted, Some(t0 + settle)));
    let confirmed = StampEvent::NoPicture { queued_at: t0 + settle };
    assert_eq!(
        transition(doubted, confirmed, now),
        (
            StampState::Unstamped { since: now },
            Some(now + UNSTAMPED_RETRY_OFFSETS[0])
        )
    );

    // What each state publishes.
    assert_eq!(unstamped.published_dims(), [0, 0]);
    assert_eq!(stamped.published_dims(), A);
    assert_eq!(doubted.published_dims(), A);
}

#[test]
fn unstamped_picture_is_retried_at_each_offset_and_then_only_by_other_triggers() {
    let since = Instant::now();
    let state = StampState::Unstamped { since };
    let mut queued_at = since;
    let mut retries = Vec::new();
    while let (StampState::Unstamped { .. }, Some(retry_at)) =
        transition(state, StampEvent::NoPicture { queued_at }, queued_at)
    {
        retries.push(retry_at.duration_since(since));
        queued_at = retry_at;
    }
    assert_eq!(retries, UNSTAMPED_RETRY_OFFSETS.to_vec());
    // A job that was put in the queue late skips the retry times that are already in the past.
    let late = since + UNSTAMPED_RETRY_OFFSETS[2];
    assert_eq!(
        transition(state, StampEvent::NoPicture { queued_at: late }, late).1,
        Some(since + UNSTAMPED_RETRY_OFFSETS[3])
    );
}

#[test]
fn stamp_goes_away_only_after_two_no_picture_results_a_settle_window_apart() {
    let t0 = Instant::now();
    let assets = names(1);
    let (mut stamps, seqs) = stamps_with_jobs(&assets, t0);
    assert!(stamps.apply(&AssetRef::new(&assets[0]), seqs[0], StampEvent::Picture(A), t0));

    // First `NoPicture`: the stamp stays, and the next observation is due after the settle window.
    let mut seq = seqs[0];
    stamps.sync_document(&document_with_pictures(2, &assets), seq, t0);
    let mut queued = Vec::new();
    let _ = stamps.queue_due(t0, |_, _| {
        seq += 1;
        queued.push(seq);
        Some(seq)
    });
    let t1 = t0 + Duration::from_millis(10);
    assert!(!stamps.apply(
        &AssetRef::new(&assets[0]),
        queued[0],
        StampEvent::NoPicture { queued_at: t0 },
        t1
    ));
    assert_eq!(published(&stamps, &assets[0]), A);
    let before_window = t1 + PICTURE_SETTLE_WINDOW.saturating_sub(Duration::from_millis(1));
    assert_eq!(
        stamps.queue_due(before_window, |_, _| panic!("not due yet")),
        Some(t1 + PICTURE_SETTLE_WINDOW)
    );

    // Second `NoPicture`, put in the queue after the window: the stamp goes away.
    let t2 = t1 + PICTURE_SETTLE_WINDOW;
    let mut confirm = 0;
    let _ = stamps.queue_due(t2, |_, _| {
        seq += 1;
        confirm = seq;
        Some(seq)
    });
    assert_ne!(confirm, 0, "the confirming observation is due at the end of the window");
    assert!(stamps.apply(
        &AssetRef::new(&assets[0]),
        confirm,
        StampEvent::NoPicture { queued_at: t2 },
        t2
    ));
    assert_eq!(published(&stamps, &assets[0]), [0, 0]);
}

#[test]
fn picture_result_during_doubt_keeps_the_stamp_without_a_visible_change() {
    let t0 = Instant::now();
    let assets = names(1);
    let asset = AssetRef::new(&assets[0]);
    let (mut stamps, seqs) = stamps_with_jobs(&assets, t0);
    assert!(stamps.apply(&asset, seqs[0], StampEvent::Picture(A), t0));
    assert!(!stamps.apply(&asset, 10, StampEvent::NoPicture { queued_at: t0 }, t0));
    // The file is a picture again before the settle window ends: no visible change at any time.
    assert!(!stamps.apply(&asset, 11, StampEvent::Picture(A), t0 + PICTURE_SETTLE_WINDOW));
    assert_eq!(published(&stamps, &assets[0]), A);
    // The doubt is gone: one later `NoPicture` does not remove the stamp.
    let late = t0 + Duration::from_secs(10);
    assert!(!stamps.apply(&asset, 12, StampEvent::NoPicture { queued_at: late }, late));
    assert_eq!(published(&stamps, &assets[0]), A);
}

/// Exact schedule of the earlier "late result replaces a newer stamp" defect: a result with a
/// lower sequence number arrives after a result with a higher one.
#[test]
fn result_with_an_older_sequence_number_never_replaces_a_newer_stamp() {
    let now = Instant::now();
    let assets = names(1);
    let asset = AssetRef::new(&assets[0]);
    let (mut stamps, seqs) = stamps_with_jobs(&assets, now);
    assert!(stamps.apply(&asset, seqs[0] + 5, StampEvent::Picture(B), now));
    assert!(!stamps.apply(&asset, seqs[0] + 4, StampEvent::Picture(A), now));
    assert!(!stamps.apply(&asset, seqs[0] + 5, StampEvent::Picture(A), now));
    assert!(!stamps.apply(&asset, seqs[0], StampEvent::NoPicture { queued_at: now }, now));
    assert_eq!(published(&stamps, &assets[0]), B);
}

/// Exact schedule of the earlier "roots change sends pictures back to 0x0" and "answer for
/// older roots clears a stamp" defects.
#[test]
fn roots_change_keeps_each_stamp_and_drops_each_result_of_an_earlier_job() {
    let now = Instant::now();
    let assets = names(20);
    let (mut stamps, seqs) = stamps_with_jobs(&assets, now);
    for (asset, seq) in assets.iter().zip(&seqs) {
        assert!(stamps.apply(&AssetRef::new(asset), *seq, StampEvent::Picture(A), now));
    }
    let mut doc = document_with_pictures(2, &assets);
    stamps.sync_document(&doc, 20, now);
    let mut issued = 20;
    let _ = stamps.queue_due(now, |_, _| {
        issued += 1;
        Some(issued)
    });
    assert_eq!(issued, 40, "each picture got a second job under the first roots");

    stamps.sync_roots(roots_variant(1), issued, now);
    assert!(stamps.stamp_document(&mut doc));
    assert_eq!(embed_dims(&doc), vec![A; 20], "a roots change removes no stamp");
    // The jobs under the first roots are not done: no entry gets a second job at the same time.
    assert_eq!(
        stamps.queue_due(now, |_, _| panic!("an entry has one observation job at a time")),
        None
    );

    // Results of the jobs under the first roots arrive late: each one is dropped.
    for (asset, seq) in assets.iter().zip(21u64..) {
        assert!(!stamps.apply(&AssetRef::new(asset), seq, StampEvent::Picture(B), now));
        assert!(!stamps.apply(
            &AssetRef::new(asset),
            seq,
            StampEvent::NoPicture { queued_at: now },
            now
        ));
    }
    assert!(!stamps.stamp_document(&mut doc));

    // Each picture is observed again under the new roots, with a higher sequence number.
    let mut requeued = 0;
    let _ = stamps.queue_due(now, |_, roots| {
        assert_eq!(**roots, roots_variant(1));
        requeued += 1;
        issued += 1;
        Some(issued)
    });
    assert_eq!(requeued, 20);
    // The pictures did not change: the results under the new roots publish nothing.
    for (asset, seq) in assets.iter().zip(41u64..) {
        assert!(!stamps.apply(&AssetRef::new(asset), seq, StampEvent::Picture(A), now));
    }
    assert!(!stamps.stamp_document(&mut doc));
    assert!(stamps.observes_under(&roots_variant(1)));
    assert!(!stamps.observes_under(&roots_variant(0)));
}

#[test]
fn picture_that_leaves_and_returns_starts_without_a_stamp_and_drops_old_results() {
    let now = Instant::now();
    let assets = names(2);
    let first = AssetRef::new(&assets[0]);
    let (mut stamps, seqs) = stamps_with_jobs(&assets, now);
    assert!(stamps.apply(&first, seqs[0], StampEvent::Picture(A), now));

    // A second job for the first picture is in the queue when the picture leaves the document.
    stamps.sync_document(&document_with_pictures(2, &assets), 2, now);
    let mut issued = 2;
    let _ = stamps.queue_due(now, |_, _| {
        issued += 1;
        Some(issued)
    });
    stamps.sync_document(&document_with_pictures(3, &assets[1..]), issued, now);
    assert!(
        !stamps.apply(&first, 3, StampEvent::Picture(B), now),
        "no entry: dropped"
    );

    // The picture comes back: no stamp, and the result of the old job stays dropped.
    let mut doc = document_with_pictures(4, &assets);
    stamps.sync_document(&doc, issued, now);
    assert!(!stamps.stamp_document(&mut doc));
    assert_eq!(embed_dims(&doc)[0], [0, 0]);
    assert!(!stamps.apply(&first, 3, StampEvent::Picture(B), now));
    assert_eq!(published(&stamps, &assets[0]), [0, 0]);
}

#[test]
fn each_document_observes_the_oldest_entries_and_reaches_all_in_bounded_documents() {
    let now = Instant::now();
    let count = MAX_RECHECKS_PER_DOCUMENT * 3 + 8;
    let assets = names(count);
    let (mut stamps, seqs) = stamps_with_jobs(&assets, now);
    let mut issued = 0;
    for (asset, seq) in assets.iter().zip(&seqs) {
        assert!(stamps.apply(&AssetRef::new(asset), *seq, StampEvent::Picture(A), now));
        issued = *seq;
    }

    let mut observed_again: Vec<String> = Vec::new();
    let documents = count.div_ceil(MAX_RECHECKS_PER_DOCUMENT);
    for revision in (2u64..).take(documents) {
        stamps.sync_document(&document_with_pictures(revision, &assets), issued, now);
        let mut jobs: Vec<(AssetRef, u64)> = Vec::new();
        let _ = stamps.queue_due(now, |asset, _| {
            issued += 1;
            jobs.push((asset.clone(), issued));
            Some(issued)
        });
        assert!(
            jobs.len() <= MAX_RECHECKS_PER_DOCUMENT,
            "bounded work for each document"
        );
        for (asset, seq) in jobs {
            assert!(!stamps.apply(&asset, seq, StampEvent::Picture(A), now));
            observed_again.push(asset.as_str().to_owned());
        }
    }
    observed_again.sort();
    observed_again.dedup();
    assert_eq!(observed_again.len(), count, "each picture was observed again");
}

#[test]
fn entry_that_is_due_stays_due_when_the_queue_is_full_and_has_one_job_at_a_time() {
    let now = Instant::now();
    let assets = names(5);
    let mut stamps = PanelPictureStamps::default();
    stamps.sync_roots(roots_variant(0), 0, now);
    stamps.sync_document(&document_with_pictures(1, &assets), 0, now);

    // The queue accepts two jobs, then it is full. The stamps do not ask again in this pass.
    let mut calls = 0;
    let _ = stamps.queue_due(now, |_, _| {
        calls += 1;
        (calls <= 2).then_some(calls)
    });
    assert_eq!(calls, 3);

    // The other three pictures are still due. The first two are not put in the queue again.
    let mut later: Vec<String> = Vec::new();
    let mut seq = 10;
    let _ = stamps.queue_due(now, |asset, _| {
        later.push(asset.as_str().to_owned());
        seq += 1;
        Some(seq)
    });
    assert_eq!(later, assets[2..].to_vec());
    let _ = stamps.queue_due(now + Duration::from_secs(60), |_, _| panic!("each picture has a job"));
}

/// A bytes job can look at the file before the event that makes an entry due. The result of
/// that job does not replace the observation that is due.
#[test]
fn entry_that_the_queue_refused_stays_due_after_the_result_of_a_bytes_job() {
    let now = Instant::now();
    let assets = names(1);
    let asset = AssetRef::new(&assets[0]);
    let (mut stamps, seqs) = stamps_with_jobs(&assets, now);
    assert!(stamps.apply(&asset, seqs[0], StampEvent::Picture(A), now));

    // A bytes job with number 2 is in the queue. Then a worker document makes the entry due,
    // and the service accepts no observation job.
    stamps.sync_document(&document_with_pictures(2, &assets), 2, now);
    assert_eq!(stamps.queue_due(now, |_, _| None), None);
    assert!(!stamps.apply(&asset, 2, StampEvent::Picture(A), now));

    let mut asked = 0;
    let _ = stamps.queue_due(now, |_, _| {
        asked += 1;
        Some(3)
    });
    assert_eq!(asked, 1, "the entry is still due after the result of the bytes job");
}

/// The result of a bytes job does not end the observation job of the entry: the entry gets no
/// second observation job until the result of the first one arrives.
#[test]
fn result_of_a_bytes_job_does_not_end_the_observation_job_of_the_entry() {
    let now = Instant::now();
    let assets = names(1);
    let asset = AssetRef::new(&assets[0]);
    let (mut stamps, seqs) = stamps_with_jobs(&assets, now);
    // Bytes job 2 was put in the queue after observation job 1, and the roots change.
    stamps.sync_roots(roots_variant(1), 2, now);
    let _ = stamps.queue_due(now, |_, _| panic!("observation job 1 is not done"));
    assert!(!stamps.apply(&asset, 2, StampEvent::Picture(A), now), "stale: dropped");
    let _ = stamps.queue_due(now, |_, _| panic!("observation job 1 is not done"));

    // The stale result of observation job 1 arrives. The entry gets its job under the new roots.
    assert!(!stamps.apply(&asset, seqs[0], StampEvent::Picture(A), now));
    assert_eq!(published(&stamps, &assets[0]), [0, 0], "a stale result is no stamp");
    let mut asked = 0;
    let _ = stamps.queue_due(now, |_, roots| {
        assert_eq!(**roots, roots_variant(1));
        asked += 1;
        Some(3)
    });
    assert_eq!(asked, 1);
    assert!(stamps.apply(&asset, 3, StampEvent::Picture(B), now));
    assert_eq!(published(&stamps, &assets[0]), B);
}

/// The panel had no subscriber for a time, and the result of its observation job had no owner.
#[test]
fn entry_whose_job_lost_its_owner_keeps_its_stamp_and_gets_a_new_job() {
    let now = Instant::now();
    let assets = names(2);
    let (first, second) = (AssetRef::new(&assets[0]), AssetRef::new(&assets[1]));
    let (mut stamps, seqs) = stamps_with_jobs(&assets, now);
    assert!(stamps.apply(&first, seqs[0], StampEvent::Picture(A), now));

    stamps.restart_jobs(2, now);
    assert_eq!(published(&stamps, &assets[0]), A, "the stamp stays");
    assert!(!stamps.apply(&second, seqs[1], StampEvent::Picture(A), now));
    assert_eq!(
        published(&stamps, &assets[1]),
        [0, 0],
        "a job of the earlier time is stale"
    );
    let mut seq = 2;
    let _ = stamps.queue_due(now, |_, _| {
        seq += 1;
        Some(seq)
    });
    assert_eq!(seq, 4, "each picture gets one new job");
    assert!(stamps.apply(&second, 4, StampEvent::Picture(B), now));
    assert_eq!(published(&stamps, &assets[1]), B);
}

/// The agent writes the file some time after a client came back, long after the first retries.
#[test]
fn missing_picture_gets_its_retry_times_again_after_a_time_with_no_subscriber() {
    let made = Instant::now();
    let assets = names(1);
    let asset = AssetRef::new(&assets[0]);
    let (mut stamps, _) = stamps_with_jobs(&assets, made);
    let back = made + Duration::from_mins(20);
    stamps.restart_jobs(1, back);
    let _ = stamps.queue_due(back, |_, _| Some(2));
    assert!(!stamps.apply(&asset, 2, StampEvent::NoPicture { queued_at: back }, back));
    let next = stamps.queue_due(back, |_, _| panic!("no picture is due before its retry time"));
    assert_eq!(next, Some(back + UNSTAMPED_RETRY_OFFSETS[0]));
}

#[test]
fn document_with_more_pictures_than_the_limit_keeps_bounded_state() {
    let now = Instant::now();
    let assets = names(MAX_STAMPED_PICTURES_PER_PANEL + 40);
    let mut stamps = PanelPictureStamps::default();
    stamps.sync_roots(roots_variant(0), 0, now);
    let mut doc = document_with_pictures(1, &assets);
    stamps.sync_document(&doc, 0, now);
    assert_eq!(stamps.entries.len(), MAX_STAMPED_PICTURES_PER_PANEL);
    let last = AssetRef::new(&assets[assets.len() - 1]);
    assert!(
        !stamps.apply(&last, 1, StampEvent::Picture(A), now),
        "no entry above the limit"
    );
    assert!(!stamps.stamp_document(&mut doc));
}

#[test]
fn stamp_document_writes_each_embed_of_a_picture_and_no_other_embed() {
    let now = Instant::now();
    let chart = AssetRef::new("chart.png");
    let other = Embed {
        kind: EmbedKind::Other("video".to_owned()),
        asset: AssetRef::new("chart.png"),
        width: 7,
        height: 9,
        fallback: "clip".to_owned(),
    };
    let blocks = vec![
        Block {
            id: BlockId::new(10),
            body: BlockBody::Agent(vec![
                image_embed("chart.png"),
                Node::Quote(vec![image_embed("chart.png")]),
                Node::List {
                    ordered: false,
                    start: 1,
                    items: vec![ListItem {
                        task: None,
                        nodes: vec![image_embed("chart.png"), Node::Embed(other)],
                    }],
                },
            ]),
        },
        Block {
            id: BlockId::new(20),
            body: BlockBody::Person(vec![image_embed("unknown.png")]),
        },
    ];
    let mut doc = Arc::new(ConversationDocument {
        has_conversation_form: true,
        blocks,
        revision: 1,
        ..ConversationDocument::default()
    });
    let mut stamps = PanelPictureStamps::default();
    stamps.sync_roots(roots_variant(0), 0, now);
    stamps.sync_document(&doc, 0, now);
    assert_eq!(stamps.order, vec![chart.clone(), AssetRef::new("unknown.png")]);
    assert!(stamps.apply(&chart, 1, StampEvent::Picture(A), now));

    let published_before = Arc::clone(&doc);
    let snapshot = (*doc).clone();
    assert!(stamps.stamp_document(&mut doc));
    assert_eq!(
        *published_before, snapshot,
        "a published document is not changed in place"
    );
    let BlockBody::Agent(nodes) = &doc.blocks[0].body else {
        panic!("agent block");
    };
    let mut image_dims = Vec::new();
    let mut other_dims = Vec::new();
    collect_dims(nodes, &mut image_dims, &mut other_dims);
    assert_eq!(image_dims, vec![A; 3]);
    assert_eq!(other_dims, vec![[7, 9]]);
    assert_eq!(embed_dims(&doc)[1], [0, 0]);

    // No change: the document is not copied and no revision is needed.
    let unchanged = Arc::clone(&doc);
    assert!(!stamps.stamp_document(&mut doc));
    assert!(Arc::ptr_eq(&unchanged, &doc));
}

fn collect_dims(nodes: &[Node], images: &mut Vec<[u32; 2]>, others: &mut Vec<[u32; 2]>) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                if embed.kind == EmbedKind::Image {
                    images.push([embed.width, embed.height]);
                } else {
                    others.push([embed.width, embed.height]);
                }
            }
            Node::Quote(children) => collect_dims(children, images, others),
            Node::List { items, .. } => {
                for item in items {
                    collect_dims(&item.nodes, images, others);
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}

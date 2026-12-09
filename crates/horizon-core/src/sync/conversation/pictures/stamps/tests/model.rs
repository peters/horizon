//! Model-based property tests of the picture stamps.
//!
//! The model is a small world: picture files that change, allowed roots that change, a worker
//! queue that runs its jobs in order after any delay, bytes jobs that succeed, fail or are
//! cancelled, worker documents, a terminal that is replaced, and a stepped clock. The tests run
//! arbitrary schedules of these and examine the guarantees of the module doc after each step.
//! They use no file, no thread and no real time.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{AssetRef, ConversationDocument};
use proptest::prelude::*;
use proptest::strategy::Union;

use super::super::{PICTURE_SETTLE_WINDOW, PanelPictureStamps, StampEvent};
use super::{document_with_pictures, embed_dims, roots_variant};

const PICTURES: usize = 6;
const ROOT_VARIANTS: usize = 3;
/// Observation jobs that the model queue accepts. The value is small, so a full queue is common.
const QUEUE_LIMIT: usize = 3;
const DIMS: [[u32; 2]; 3] = [[800, 600], [1200, 400], [64, 64]];

#[derive(Clone, Debug)]
enum Op {
    /// A file becomes a picture with these dimensions, or stops being a picture.
    WriteFile {
        picture: usize,
        target: usize,
        dims: Option<usize>,
    },
    /// The conversation worker gives a new document with the pictures in `mask`.
    WorkerDocument {
        mask: u8,
    },
    /// The allowed roots of the panel change.
    ChangeRoots {
        variant: usize,
    },
    Advance {
        millis: u64,
    },
    /// One publisher step.
    Step,
    /// The worker runs `count` jobs or fewer, in queue order.
    RunJobs {
        count: usize,
    },
    /// An away device requests picture bytes under the current roots or under other roots.
    BytesRequest {
        picture: usize,
        other_roots: bool,
        fails: bool,
    },
    /// The oldest bytes job that waits is cancelled and gives no result.
    CancelBytesJob,
    /// The terminal of the panel is replaced: the stamps start again under the same panel key.
    ReplaceTerminal,
}

#[derive(Clone, Copy)]
enum JobKind {
    Observe { queued_at: Instant },
    Bytes { fails: bool },
}

/// What a job was computed against. The test decides with these values, not with sequence
/// numbers, if a result is stale.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Against {
    /// Entry that the picture had when the job was put in the queue. `None`: no entry.
    entry: Option<u64>,
    /// Roots that the stamps had when the job was put in the queue. `None`: the job resolves
    /// the asset under other roots.
    roots_epoch: Option<u64>,
}

struct Job {
    /// `None` for a bytes job whose roots are not the roots of the stamps.
    seq: Option<u64>,
    picture: usize,
    /// Roots under which the job resolves the asset.
    variant: usize,
    against: Against,
    kind: JobKind,
}

struct Report {
    picture: usize,
    seq: u64,
    against: Against,
    from_observation: bool,
    event: StampEvent,
}

/// What the test knows about one entry, written from the rules of the module doc only.
#[derive(Clone, Copy)]
struct Tracked {
    /// Identity of the entry. A picture that leaves the document and comes back gets a new one.
    entry: u64,
    /// Publisher time when the first `NoPicture` result since the last `Picture` result was
    /// applied to a picture with a stamp.
    first_no_picture_at: Option<Instant>,
    was_stamped: bool,
}

struct Harness {
    /// In a stable world no file changes and each roots variant allows each picture.
    stable: bool,
    now: Instant,
    variant: usize,
    /// Dimensions of the file that a picture resolves to, for each of two resolve targets.
    files: [[Option<[u32; 2]>; 2]; PICTURES],
    stamps: PanelPictureStamps,
    doc: Arc<ConversationDocument>,
    in_document: Vec<usize>,
    revision: u64,
    issued_seq: u64,
    queue: VecDeque<Job>,
    done: VecDeque<Report>,
    /// Roots variant that the stamps were told last.
    told_variant: Option<usize>,
    /// Number of times that the roots of the stamps changed.
    roots_epoch: u64,
    next_entry: u64,
    tracked: [Option<Tracked>; PICTURES],
}

fn asset_of(picture: usize) -> AssetRef {
    AssetRef::new(format!("pic-{picture}.png"))
}

fn picture_of(asset: &AssetRef) -> usize {
    asset
        .as_str()
        .trim_start_matches("pic-")
        .trim_end_matches(".png")
        .parse()
        .expect("model asset name")
}

impl Harness {
    fn new(stable: bool) -> Self {
        let mut files = [[None; 2]; PICTURES];
        for (picture, targets) in files.iter_mut().enumerate() {
            for (target, dims) in targets.iter_mut().enumerate() {
                let index = if stable { picture } else { picture + target };
                *dims = Some(DIMS[index % DIMS.len()]);
            }
        }
        Self {
            stable,
            now: Instant::now(),
            variant: 0,
            files,
            stamps: PanelPictureStamps::default(),
            doc: document_with_pictures(0, &[]),
            in_document: Vec::new(),
            revision: 0,
            issued_seq: 0,
            queue: VecDeque::new(),
            done: VecDeque::new(),
            told_variant: None,
            roots_epoch: 0,
            next_entry: 0,
            tracked: [None; PICTURES],
        }
    }

    /// What a job sees when it looks at `picture` under roots `variant` at this moment.
    fn truth(&self, picture: usize, variant: usize) -> Option<[u32; 2]> {
        if !self.stable && (picture + variant) % 4 == 3 {
            // These roots do not allow this picture.
            return None;
        }
        self.files[picture][variant % 2]
    }

    fn tell_roots(&mut self) {
        self.stamps
            .sync_roots(roots_variant(self.variant), self.issued_seq, self.now);
        if self.told_variant != Some(self.variant) {
            self.told_variant = Some(self.variant);
            self.roots_epoch += 1;
        }
    }

    /// `true` if a job that was computed against `against` is not stale for `picture`.
    fn is_current(&self, picture: usize, against: Against) -> bool {
        self.tracked[picture].is_some_and(|tracked| {
            against
                == Against {
                    entry: Some(tracked.entry),
                    roots_epoch: Some(self.roots_epoch),
                }
        })
    }

    fn worker_document(&mut self, mask: u8) {
        let pictures: Vec<usize> = (0..PICTURES).filter(|picture| mask & (1 << picture) != 0).collect();
        let names: Vec<String> = pictures
            .iter()
            .map(|picture| asset_of(*picture).as_str().to_owned())
            .collect();
        self.revision += 1;
        let mut doc = document_with_pictures(self.revision, &names);
        self.tell_roots();
        self.stamps.sync_document(&doc, self.issued_seq, self.now);
        for picture in 0..PICTURES {
            match (pictures.contains(&picture), self.tracked[picture]) {
                (true, None) => {
                    self.next_entry += 1;
                    self.tracked[picture] = Some(Tracked {
                        entry: self.next_entry,
                        first_no_picture_at: None,
                        was_stamped: false,
                    });
                }
                (true, Some(_)) => {}
                (false, Some(_) | None) => self.tracked[picture] = None,
            }
        }
        self.in_document = pictures;
        self.stamps.stamp_document(&mut doc);
        self.doc = doc;
        self.examine_published();
    }

    fn replace_terminal(&mut self) {
        self.stamps = PanelPictureStamps::default();
        self.doc = document_with_pictures(0, &[]);
        self.in_document.clear();
        self.told_variant = None;
        self.tracked = [None; PICTURES];
    }

    fn bytes_request(&mut self, picture: usize, other_roots: bool, fails: bool) {
        let variant = if other_roots {
            (self.variant + 1) % ROOT_VARIANTS
        } else {
            self.variant
        };
        let against = Against {
            entry: self.tracked[picture].map(|tracked| tracked.entry),
            roots_epoch: (self.told_variant == Some(variant)).then_some(self.roots_epoch),
        };
        // The publisher gives the job a sequence number only for the roots of the stamps.
        let seq = self.stamps.observes_under(&roots_variant(variant)).then(|| {
            self.issued_seq += 1;
            self.issued_seq
        });
        assert_eq!(seq.is_some(), against.roots_epoch.is_some());
        self.queue.push_back(Job {
            seq,
            picture,
            variant,
            against,
            kind: JobKind::Bytes { fails },
        });
    }

    fn cancel_bytes_job(&mut self) {
        let waiting = self.queue.iter().position(|job| match job.kind {
            JobKind::Bytes { .. } => true,
            JobKind::Observe { .. } => false,
        });
        if let Some(index) = waiting {
            let _ = self.queue.remove(index);
        }
    }

    fn run_jobs(&mut self, count: usize) {
        for _ in 0..count {
            let Some(job) = self.queue.pop_front() else {
                return;
            };
            let seen = self.truth(job.picture, job.variant);
            match (job.kind, job.seq, seen) {
                (JobKind::Observe { queued_at }, Some(seq), seen) => self.done.push_back(Report {
                    picture: job.picture,
                    seq,
                    against: job.against,
                    from_observation: true,
                    event: seen.map_or(StampEvent::NoPicture { queued_at }, StampEvent::Picture),
                }),
                (JobKind::Bytes { fails: false }, Some(seq), Some(dims)) => self.done.push_back(Report {
                    picture: job.picture,
                    seq,
                    against: job.against,
                    from_observation: false,
                    event: StampEvent::Picture(dims),
                }),
                // A bytes job that failed, or that has no sequence number, gives no result.
                (JobKind::Bytes { .. }, Some(_) | None, Some(_) | None) => {}
                (JobKind::Observe { .. }, None, Some(_) | None) => panic!("an observation job has a sequence number"),
            }
        }
    }

    /// Apply one result and examine it against the rules of the module doc.
    fn apply_and_examine(&mut self, report: &Report) -> bool {
        let now = self.now;
        let asset = asset_of(report.picture);
        let before = self.stamps.published_dims(&asset);
        let changed = self.stamps.apply(&asset, report.seq, report.event, now);
        let after = self.stamps.published_dims(&asset);
        assert_eq!(changed, before != after, "`apply` reports each visible change");

        let current = self.is_current(report.picture, report.against);
        let Some(tracked) = self.tracked[report.picture].as_mut().filter(|_| current) else {
            assert_eq!(before, after, "a stale result changes no stamp");
            return false;
        };
        match report.event {
            StampEvent::Picture(dims) => {
                assert_eq!(after, dims, "a current picture result is the new stamp");
                tracked.first_no_picture_at = None;
            }
            StampEvent::NoPicture { queued_at } => match (before, tracked.first_no_picture_at) {
                ([0, 0], _) => assert_eq!(after, [0, 0]),
                (_, Some(first)) if queued_at >= first + PICTURE_SETTLE_WINDOW => {
                    assert_eq!(
                        after,
                        [0, 0],
                        "the second result after the settle window removes the stamp"
                    );
                    tracked.first_no_picture_at = None;
                }
                (_, Some(_)) => assert_eq!(after, before, "a result inside the settle window keeps the stamp"),
                (_, None) => {
                    assert_eq!(after, before, "one `NoPicture` result never removes a stamp");
                    tracked.first_no_picture_at = Some(now);
                }
            },
        }
        changed
    }

    /// One publisher step, in the order of the publisher: read the roots, apply the results,
    /// publish, put the due observation jobs in the queue.
    fn step(&mut self) {
        if !self.stamps.is_empty() {
            self.tell_roots();
        }
        let mut changed = false;
        while let Some(report) = self.done.pop_front() {
            changed |= self.apply_and_examine(&report);
        }
        let mut doc = Arc::clone(&self.doc);
        let republished = self.stamps.stamp_document(&mut doc);
        assert!(changed || !republished, "no stamp changed, so there is no new revision");
        self.doc = doc;
        self.examine_published();
        self.queue_due();
    }

    fn queue_due(&mut self) {
        let now = self.now;
        let roots_epoch = self.roots_epoch;
        let Self {
            stamps,
            queue,
            done,
            issued_seq,
            tracked,
            told_variant,
            ..
        } = self;
        let mut refused = false;
        let _ = stamps.queue_due(now, |asset, roots| {
            assert!(!refused, "the stamps ask again after the queue refused a job");
            let picture = picture_of(asset);
            let variant = told_variant.expect("the stamps have roots");
            assert_eq!(**roots, roots_variant(variant), "a job uses the current roots");
            let against = Against {
                entry: Some(tracked[picture].expect("a job only for a picture with an entry").entry),
                roots_epoch: Some(roots_epoch),
            };
            // Also a job from before a roots change counts: the entry waits for its result.
            let waits = queue.iter().any(|job| match job.kind {
                JobKind::Observe { .. } => job.picture == picture && job.against.entry == against.entry,
                JobKind::Bytes { .. } => false,
            });
            let unapplied = done.iter().any(|report| {
                report.from_observation && report.picture == picture && report.against.entry == against.entry
            });
            assert!(!waits && !unapplied, "an entry has one observation job at a time");
            let waiting = queue
                .iter()
                .filter(|job| match job.kind {
                    JobKind::Observe { .. } => true,
                    JobKind::Bytes { .. } => false,
                })
                .count();
            if waiting >= QUEUE_LIMIT {
                refused = true;
                return None;
            }
            *issued_seq += 1;
            queue.push_back(Job {
                seq: Some(*issued_seq),
                picture,
                variant,
                against,
                kind: JobKind::Observe { queued_at: now },
            });
            Some(*issued_seq)
        });
    }

    /// The published document shows exactly the stamps. In a stable world a stamp is the true
    /// value and never goes away while the picture stays in the document.
    fn examine_published(&mut self) {
        let dims = embed_dims(&self.doc);
        assert_eq!(dims.len(), self.in_document.len());
        for (index, picture) in self.in_document.clone().into_iter().enumerate() {
            let shown = dims[index];
            assert_eq!(shown, self.stamps.published_dims(&asset_of(picture)));
            if !self.stable {
                continue;
            }
            let truth = self
                .truth(picture, self.variant)
                .expect("a stable world has each picture");
            assert!(shown == [0, 0] || shown == truth, "a stamp is the true value or absent");
            let tracked = self.tracked[picture].as_mut().expect("tracked picture");
            assert!(
                shown != [0, 0] || !tracked.was_stamped,
                "a stamp of a file that did not change never goes away"
            );
            tracked.was_stamped |= shown != [0, 0];
        }
    }

    fn drain(&mut self) {
        for _ in 0..(PICTURES * 8 + 64) {
            self.step();
            if self.queue.is_empty() && self.done.is_empty() {
                return;
            }
            self.run_jobs(self.queue.len());
        }
        panic!("the model did not come to rest");
    }

    /// The world is quiet from here. After the documents and the time that the module doc gives
    /// as the bound, each stamp must be the true value.
    fn settle_and_examine(&mut self) {
        let mask = self.in_document.iter().fold(0u8, |mask, picture| mask | (1 << picture));
        for _ in 0..3 {
            self.worker_document(mask);
            self.drain();
            self.now += PICTURE_SETTLE_WINDOW;
            self.drain();
        }
        for picture in self.in_document.clone() {
            let truth = self.truth(picture, self.variant).unwrap_or([0, 0]);
            assert_eq!(
                self.stamps.published_dims(&asset_of(picture)),
                truth,
                "after the world is quiet, the stamp of picture {picture} is the true value"
            );
        }
    }

    fn run(&mut self, op: &Op) {
        match *op {
            Op::WriteFile { picture, target, dims } => {
                assert!(!self.stable, "a stable world has no file change");
                self.files[picture][target] = dims.map(|index| DIMS[index]);
            }
            Op::WorkerDocument { mask } => self.worker_document(mask),
            Op::ChangeRoots { variant } => self.variant = variant,
            Op::Advance { millis } => self.now += Duration::from_millis(millis),
            Op::Step => self.step(),
            Op::RunJobs { count } => self.run_jobs(count),
            Op::BytesRequest {
                picture,
                other_roots,
                fails,
            } => self.bytes_request(picture, other_roots, fails),
            Op::CancelBytesJob => self.cancel_bytes_job(),
            Op::ReplaceTerminal => self.replace_terminal(),
        }
    }
}

fn op_strategy(stable: bool) -> impl Strategy<Value = Op> {
    let all_pictures = (1u8 << PICTURES) - 1;
    let mut choices: Vec<(u32, BoxedStrategy<Op>)> = vec![
        (
            4,
            (0..=all_pictures).prop_map(|mask| Op::WorkerDocument { mask }).boxed(),
        ),
        (
            2,
            (0..ROOT_VARIANTS)
                .prop_map(|variant| Op::ChangeRoots { variant })
                .boxed(),
        ),
        (
            4,
            prop_oneof![0u64..40, 200u64..400, 900u64..20_000]
                .prop_map(|millis| Op::Advance { millis })
                .boxed(),
        ),
        (8, Just(Op::Step).boxed()),
        (6, (1usize..6).prop_map(|count| Op::RunJobs { count }).boxed()),
        (
            3,
            (0..PICTURES, any::<bool>(), any::<bool>())
                .prop_map(|(picture, other_roots, fails)| Op::BytesRequest {
                    picture,
                    other_roots,
                    fails,
                })
                .boxed(),
        ),
        (1, Just(Op::CancelBytesJob).boxed()),
        (1, Just(Op::ReplaceTerminal).boxed()),
    ];
    if !stable {
        choices.push((
            6,
            (0..PICTURES, 0..2usize, proptest::option::weighted(0.7, 0..DIMS.len()))
                .prop_map(|(picture, target, dims)| Op::WriteFile { picture, target, dims })
                .boxed(),
        ));
    }
    Union::new_weighted(choices)
}

proptest! {
    /// Safety and liveness under arbitrary schedules. Files appear, change and go away, roots
    /// change, results arrive late or never, the queue is full, and the terminal is replaced.
    ///
    /// Safety, after each result: a stale result changes nothing, a current `Picture` result is
    /// the new stamp, and a stamp goes away only on the second `NoPicture` result after the
    /// settle window. Liveness, at the end: when the world is quiet, each stamp becomes the true
    /// value in a bounded number of worker documents and steps.
    #[test]
    fn state_machine_model_property_checks_safety_and_liveness(
        ops in proptest::collection::vec(op_strategy(false), 1..120)
    ) {
        let mut harness = Harness::new(false);
        for op in &ops {
            harness.run(op);
        }
        harness.settle_and_examine();
    }

    /// The pictures do not change and each roots variant allows them. Then each published stamp
    /// is the true value or absent, and a stamp never goes away while its picture stays in the
    /// document: not on a roots change, not when the queue is full, not on a late result, and
    /// not on a bytes request for other roots.
    #[test]
    fn stale_while_revalidating_property_over_multi_picture_documents(
        ops in proptest::collection::vec(op_strategy(true), 1..120)
    ) {
        let mut harness = Harness::new(true);
        for op in &ops {
            harness.run(op);
        }
        harness.settle_and_examine();
    }
}

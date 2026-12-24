use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use egui::Context;
use horizon_core::PanelId;

use super::ComposerAttachmentStager;
use super::stat_pool::{
    ATTACHMENT_STAT_DEADLINE, ATTACHMENT_STAT_SLOT_GRACE, AttachmentStatFn, MAX_CONCURRENT_ATTACHMENT_STATS,
    MAX_STUCK_ATTACHMENT_STATS, PoolCounts, StatLimits,
};
use crate::conversation_composer::ComposerWidgetState;

const TEST_TIMEOUT: Duration = Duration::from_secs(5);
/// A limit that no test reaches.
const NEVER: Duration = Duration::from_secs(600);
/// A short limit for tests that wait for the watchdog. No assertion depends on
/// how long it takes.
const SHORT_GRACE: Duration = Duration::from_millis(5);

/// Limits for tests where no stat loses its slot and none reaches the deadline.
fn patient_limits(max_concurrent: usize) -> StatLimits {
    StatLimits {
        max_concurrent,
        slot_grace: NEVER,
        deadline: NEVER,
        max_stuck: MAX_STUCK_ATTACHMENT_STATS,
    }
}

/// Holds every stat of a file whose name starts with `hung` until it opens.
#[derive(Clone)]
struct HungMount(Arc<(Mutex<bool>, Condvar)>);

impl HungMount {
    fn new() -> Self {
        Self(Arc::new((Mutex::new(false), Condvar::new())))
    }

    fn answer(&self) {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.0.1.notify_all();
    }

    fn wait_for_answer(&self) {
        let closed = self.0.0.lock().unwrap_or_else(PoisonError::into_inner);
        let _answered = self
            .0
            .1
            .wait_timeout_while(closed, NEVER, |answered| !*answered)
            .unwrap_or_else(PoisonError::into_inner);
    }

    fn stat_fn(&self) -> AttachmentStatFn {
        let mount = self.clone();
        Arc::new(move |path: &Path| {
            let name = path.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("");
            if name.starts_with("hung") {
                mount.wait_for_answer();
            }
            Ok(42)
        })
    }
}

/// Lets the held stat threads end when a test fails before it answers.
struct AnswerOnDrop(HungMount);

impl Drop for AnswerOnDrop {
    fn drop(&mut self) {
        self.0.answer();
    }
}

fn demo_path(name: &str) -> PathBuf {
    PathBuf::from(format!("/home/demo/{name}"))
}

fn wait_until_no_thread_remains(stager: &ComposerAttachmentStager) {
    stager.wait_for_counts_for_test(TEST_TIMEOUT, |counts| {
        counts
            == PoolCounts {
                active: 0,
                stuck: 0,
                pending: 0,
                watchdog_running: false,
            }
    });
}

struct ReleaseAllOnDrop(Vec<Sender<()>>);

impl Drop for ReleaseAllOnDrop {
    fn drop(&mut self) {
        for tx in self.0.drain(..) {
            let _ = tx.send(());
        }
    }
}

fn attachment_names(state: &ComposerWidgetState) -> Vec<String> {
    state.draft.attachments.iter().map(|item| item.name.clone()).collect()
}

#[test]
fn staged_attachments_commit_in_drop_order_for_every_completion_order() {
    let permutations: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    let files = ["alpha.png", "beta.png", "gamma.pdf"];

    for perm in permutations {
        let mut entered_senders = Vec::new();
        let mut entered_receivers = Vec::new();
        let mut release_senders = Vec::new();
        let mut release_receivers: Vec<Option<Receiver<()>>> = Vec::new();
        for _ in 0..3 {
            let (etx, erx) = mpsc::channel();
            let (rtx, rrx) = mpsc::channel();
            entered_senders.push(etx);
            entered_receivers.push(erx);
            release_senders.push(rtx);
            release_receivers.push(Some(rrx));
        }
        let release_guard = ReleaseAllOnDrop(release_senders.clone());
        let entered_senders = Arc::new(entered_senders);
        let release_receivers = Arc::new(Mutex::new(release_receivers));

        let stat_fn = Arc::new(move |path: &Path| {
            let name = path.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("");
            let idx = match name {
                "alpha.png" => 0,
                "beta.png" => 1,
                "gamma.pdf" => 2,
                other => panic!("unexpected path: {other}"),
            };
            let _ = entered_senders[idx].send(());
            let rx = release_receivers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)[idx]
                .take()
                .expect("single stat per file");
            let _ = rx.recv_timeout(TEST_TIMEOUT);
            Ok(100 + idx)
        });

        let ctx = Context::default();
        let panel = PanelId(1);
        let mut stager = ComposerAttachmentStager::with_stat_fn_and_limits(stat_fn, patient_limits(8));
        let mut composer = ComposerWidgetState::new();

        for name in files {
            stager.enqueue(&ctx, panel, &mut composer, PathBuf::from(format!("/home/demo/{name}")));
        }

        // All three stats run concurrently; none blocks behind another.
        for (idx, rx) in entered_receivers.iter().enumerate() {
            rx.recv_timeout(TEST_TIMEOUT)
                .unwrap_or_else(|_| panic!("perm {perm:?}: worker for file {idx} did not start"));
        }

        // Drive completions strictly in `perm` order with zero sleeps.
        for idx in perm {
            release_senders[idx].send(()).expect("release worker");
            let result = stager.recv_next_for_test(TEST_TIMEOUT);
            stager.apply_result(result, &mut composer);
        }
        drop(release_guard);

        assert_eq!(
            attachment_names(&composer),
            vec!["alpha.png", "beta.png", "gamma.pdf"],
            "completion order {perm:?} must still commit in drop order"
        );
    }
}

#[test]
fn hung_stat_does_not_block_sibling_files_or_other_composers() {
    let (hung_started_tx, hung_started_rx) = mpsc::channel();
    let (hung_release_tx, hung_release_rx) = mpsc::channel();
    let hung_release_guard = ReleaseAllOnDrop(vec![hung_release_tx.clone()]);
    let hung_release_rx = Arc::new(Mutex::new(Some(hung_release_rx)));

    let stat_fn = Arc::new(move |path: &Path| {
        let name = path.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("");
        if name == "hung.png" {
            let _ = hung_started_tx.send(());
            let rx = hung_release_rx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .expect("single hung stat");
            let _ = rx.recv_timeout(TEST_TIMEOUT);
        }
        Ok(42)
    });

    let ctx = Context::default();
    let panel_a = PanelId(1);
    let panel_b = PanelId(2);
    let mut stager = ComposerAttachmentStager::with_stat_fn_and_limits(stat_fn, patient_limits(8));
    let mut composer_a = ComposerWidgetState::new();
    let mut composer_b = ComposerWidgetState::new();

    stager.enqueue(&ctx, panel_a, &mut composer_a, PathBuf::from("/home/demo/hung.png"));
    hung_started_rx
        .recv_timeout(TEST_TIMEOUT)
        .expect("hung stat must enter worker");

    stager.enqueue(&ctx, panel_a, &mut composer_a, PathBuf::from("/home/demo/second.png"));
    stager.enqueue(&ctx, panel_a, &mut composer_a, PathBuf::from("/home/demo/third.pdf"));
    stager.enqueue(&ctx, panel_b, &mut composer_b, PathBuf::from("/home/demo/other-1.png"));
    stager.enqueue(&ctx, panel_b, &mut composer_b, PathBuf::from("/home/demo/other-2.pdf"));

    for _ in 0..4 {
        let result = stager.recv_next_for_test(TEST_TIMEOUT);
        if result.panel_id == panel_a {
            stager.apply_result(result, &mut composer_a);
        } else {
            stager.apply_result(result, &mut composer_b);
        }
    }

    assert_eq!(
        attachment_names(&composer_a),
        vec!["second.png", "third.pdf"],
        "sibling files of the same drop must appear in order while an earlier stat is hung"
    );
    assert_eq!(
        attachment_names(&composer_b),
        vec!["other-1.png", "other-2.pdf"],
        "a hung stat in one composer must not block another composer"
    );

    // When the hung file eventually finishes, it fills its reserved slot at index 0.
    hung_release_tx.send(()).expect("release hung stat");
    let hung_result = stager.recv_next_for_test(TEST_TIMEOUT);
    stager.apply_result(hung_result, &mut composer_a);
    drop(hung_release_guard);

    assert_eq!(
        attachment_names(&composer_a),
        vec!["hung.png", "second.png", "third.pdf"],
        "late completion must fill its reserved order slot"
    );
}

#[test]
fn concurrent_stat_threads_stay_within_bound_and_drain_overflow() {
    let limit = 3;
    let total = 6;
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_guard = ReleaseAllOnDrop((0..total).map(|_| release_tx.clone()).collect());
    let release_rx = Arc::new(Mutex::new(release_rx));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak_in_flight = Arc::new(AtomicUsize::new(0));

    let stat_in_flight = Arc::clone(&in_flight);
    let stat_peak = Arc::clone(&peak_in_flight);
    let stat_fn = Arc::new(move |_path: &Path| {
        let active = stat_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        stat_peak.fetch_max(active, Ordering::SeqCst);
        let _ = entered_tx.send(());
        let _ = release_rx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recv_timeout(TEST_TIMEOUT);
        stat_in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(16)
    });

    let ctx = Context::default();
    let panel = PanelId(7);
    let mut stager = ComposerAttachmentStager::with_stat_fn_and_limits(stat_fn, patient_limits(limit));
    let mut composer = ComposerWidgetState::new();

    for i in 0..total {
        stager.enqueue(
            &ctx,
            panel,
            &mut composer,
            PathBuf::from(format!("/home/demo/file-{i}.png")),
        );
    }

    // Exactly `limit` workers start; the remaining `total - limit` wait in pending.
    for _ in 0..limit {
        entered_rx.recv_timeout(TEST_TIMEOUT).expect("worker started");
    }
    stager.wait_for_counts_for_test(TEST_TIMEOUT, |counts| {
        counts.active == limit && counts.pending == total - limit && counts.stuck == 0
    });
    assert_eq!(peak_in_flight.load(Ordering::SeqCst), limit);

    for _ in 0..total {
        release_tx.send(()).expect("release one stat");
    }
    for _ in 0..total {
        let result = stager.recv_next_for_test(TEST_TIMEOUT);
        stager.apply_result(result, &mut composer);
    }
    drop(release_guard);

    assert!(
        peak_in_flight.load(Ordering::SeqCst) <= limit,
        "concurrent stat threads exceeded bound {limit}"
    );
    assert_eq!(
        attachment_names(&composer),
        vec![
            "file-0.png",
            "file-1.png",
            "file-2.png",
            "file-3.png",
            "file-4.png",
            "file-5.png",
        ]
    );
}

#[test]
fn production_limits_keep_the_stated_delay_bound() {
    let limits = StatLimits::default();
    assert_eq!(limits.max_concurrent, MAX_CONCURRENT_ATTACHMENT_STATS);
    assert_eq!(limits.slot_grace, ATTACHMENT_STAT_SLOT_GRACE);
    assert_eq!(limits.deadline, ATTACHMENT_STAT_DEADLINE);
    assert_eq!(limits.max_stuck, MAX_STUCK_ATTACHMENT_STATS);

    // Fewer than `max_stuck + max_concurrent` hung stats can start, each
    // holds one of `max_concurrent` slots for one grace period.
    let hung_starts = limits.max_stuck + limits.max_concurrent - 1;
    let blocked_rounds = u32::try_from(hung_starts.div_ceil(limits.max_concurrent)).expect("small count");
    assert!(limits.slot_grace * blocked_rounds <= Duration::from_secs(1));
    assert!(limits.deadline >= limits.slot_grace);
    assert_eq!(limits.max_stuck + limits.max_concurrent, 64, "thread bound");
}

#[test]
fn more_hung_stats_than_worker_slots_do_not_block_healthy_files_in_any_composer() {
    let mount = HungMount::new();
    let _answer_guard = AnswerOnDrop(mount.clone());
    let limits = StatLimits {
        deadline: NEVER,
        ..StatLimits::default()
    };
    let hung_total = limits.max_concurrent + 1;
    let ctx = Context::default();
    let panel_a = PanelId(1);
    let panel_b = PanelId(2);
    let mut stager = ComposerAttachmentStager::with_stat_fn_and_limits(mount.stat_fn(), limits);
    let mut composer_a = ComposerWidgetState::new();
    let mut composer_b = ComposerWidgetState::new();

    let hung_names: Vec<String> = (0..hung_total).map(|i| format!("hung-{i}.png")).collect();
    for name in &hung_names {
        stager.enqueue(&ctx, panel_a, &mut composer_a, demo_path(name));
    }
    stager.enqueue(&ctx, panel_a, &mut composer_a, demo_path("same-composer.png"));
    stager.enqueue(&ctx, panel_b, &mut composer_b, demo_path("other-composer.pdf"));

    // Every worker slot holds a hung stat, and more hung stats wait before
    // the two healthy files. Both healthy files still commit.
    for _ in 0..2 {
        let result = stager.recv_next_for_test(TEST_TIMEOUT);
        if result.panel_id == panel_a {
            stager.apply_result(result, &mut composer_a);
        } else {
            stager.apply_result(result, &mut composer_b);
        }
    }
    assert_eq!(attachment_names(&composer_a), vec!["same-composer.png"]);
    assert_eq!(attachment_names(&composer_b), vec!["other-composer.pdf"]);
    assert_eq!(composer_a.submit_error(), None);
    assert_eq!(composer_b.submit_error(), None);
    // A hung stat holds no worker slot: its thread is counted as stuck.
    stager.wait_for_counts_for_test(TEST_TIMEOUT, |counts| {
        counts.stuck == hung_total && counts.active == 0 && counts.pending == 0
    });

    // An answer before the deadline report is a normal result: each file
    // fills the place that its drop reserved.
    mount.answer();
    for _ in 0..hung_total {
        let result = stager.recv_next_for_test(TEST_TIMEOUT);
        stager.apply_result(result, &mut composer_a);
    }
    let mut expected = hung_names;
    expected.push("same-composer.png".to_owned());
    assert_eq!(attachment_names(&composer_a), expected);
    wait_until_no_thread_remains(&stager);
}

#[test]
fn hung_stat_is_reported_at_the_deadline_and_its_late_result_is_dropped() {
    let mount = HungMount::new();
    let _answer_guard = AnswerOnDrop(mount.clone());
    let limits = StatLimits {
        max_concurrent: 2,
        slot_grace: SHORT_GRACE,
        deadline: SHORT_GRACE * 4,
        max_stuck: 16,
    };
    let hung_total = 3;
    let ctx = Context::default();
    let panel = PanelId(3);
    let mut stager = ComposerAttachmentStager::with_stat_fn_and_limits(mount.stat_fn(), limits);
    let mut composer = ComposerWidgetState::new();

    for i in 0..hung_total {
        stager.enqueue(&ctx, panel, &mut composer, demo_path(&format!("hung-{i}.png")));
    }
    for _ in 0..hung_total {
        let result = stager.recv_next_for_test(TEST_TIMEOUT);
        stager.apply_result(result, &mut composer);
        assert!(
            composer
                .submit_error()
                .is_some_and(|message| message.starts_with("cannot read attachment: the file system gave no answer")),
            "a hung stat must show the inline attachment error: {:?}",
            composer.submit_error()
        );
    }
    assert!(attachment_names(&composer).is_empty());

    // The reported stats still hold their threads, but only those: the
    // watchdog is gone and a healthy file commits.
    stager.wait_for_counts_for_test(TEST_TIMEOUT, |counts| {
        counts
            == PoolCounts {
                active: 0,
                stuck: hung_total,
                pending: 0,
                watchdog_running: false,
            }
    });
    stager.enqueue(&ctx, panel, &mut composer, demo_path("healthy.png"));
    let result = stager.recv_next_for_test(TEST_TIMEOUT);
    stager.apply_result(result, &mut composer);
    assert_eq!(attachment_names(&composer), vec!["healthy.png"]);

    // The late answers end the threads and add nothing.
    mount.answer();
    wait_until_no_thread_remains(&stager);
    assert!(stager.take_finished().is_empty(), "a late result must be dropped");
    assert_eq!(attachment_names(&composer), vec!["healthy.png"]);
}

#[test]
fn stuck_cap_fails_queued_and_new_files_at_once_and_recovers() {
    let mount = HungMount::new();
    let _answer_guard = AnswerOnDrop(mount.clone());
    let limits = StatLimits {
        max_concurrent: 1,
        slot_grace: SHORT_GRACE,
        deadline: NEVER,
        max_stuck: 3,
    };
    let ctx = Context::default();
    let panel_a = PanelId(4);
    let panel_b = PanelId(5);
    let mut stager = ComposerAttachmentStager::with_stat_fn_and_limits(mount.stat_fn(), limits);
    let mut composer_a = ComposerWidgetState::new();
    let mut composer_b = ComposerWidgetState::new();
    let refused = |composer: &ComposerWidgetState| {
        composer
            .submit_error()
            .is_some_and(|message| message.starts_with("cannot read attachment: too many"))
    };

    // Three hung stats reach the cap; the two files behind them fail.
    for i in 0..5 {
        stager.enqueue(&ctx, panel_a, &mut composer_a, demo_path(&format!("hung-{i}.png")));
    }
    for _ in 0..2 {
        let result = stager.recv_next_for_test(TEST_TIMEOUT);
        stager.apply_result(result, &mut composer_a);
        assert!(refused(&composer_a), "{:?}", composer_a.submit_error());
    }
    let counts = stager.wait_for_counts_for_test(TEST_TIMEOUT, |counts| counts.stuck == 3);
    assert_eq!((counts.active, counts.pending), (0, 0));

    // At the cap a new file in another composer fails at once: it does not wait.
    stager.enqueue(&ctx, panel_b, &mut composer_b, demo_path("healthy.png"));
    let result = stager.recv_next_for_test(TEST_TIMEOUT);
    assert_eq!(result.panel_id, panel_b);
    stager.apply_result(result, &mut composer_b);
    assert!(refused(&composer_b), "{:?}", composer_b.submit_error());
    assert!(attachment_names(&composer_b).is_empty());

    // When the hung stats answer, the pool accepts files again.
    mount.answer();
    for _ in 0..3 {
        let result = stager.recv_next_for_test(TEST_TIMEOUT);
        stager.apply_result(result, &mut composer_a);
    }
    assert_eq!(
        attachment_names(&composer_a),
        vec!["hung-0.png", "hung-1.png", "hung-2.png"]
    );
    wait_until_no_thread_remains(&stager);
    stager.enqueue(&ctx, panel_b, &mut composer_b, demo_path("healthy.png"));
    let result = stager.recv_next_for_test(TEST_TIMEOUT);
    stager.apply_result(result, &mut composer_b);
    assert_eq!(attachment_names(&composer_b), vec!["healthy.png"]);
    assert_eq!(composer_b.submit_error(), None);
    wait_until_no_thread_remains(&stager);
}

#[test]
fn a_refused_file_keeps_its_reason_when_a_file_of_the_same_drop_is_accepted_after_it() {
    let temp = tempfile::tempdir().expect("tempdir");
    let large = temp.path().join("survey.csv");
    let small = temp.path().join("hung-notes.txt");
    let limit = u64::try_from(horizon_conversation::ComposerLimits::MAX_ATTACHMENT_BYTES).expect("limit");
    std::fs::File::create(&large)
        .and_then(|file| file.set_len(limit + 1))
        .expect("large file");
    std::fs::write(&small, "tide").expect("small file");

    let mount = HungMount::new();
    let _answer = AnswerOnDrop(mount.clone());
    let hold = mount.stat_fn();
    let stat_fn: AttachmentStatFn = Arc::new(move |path: &Path| {
        let _ = hold(path);
        super::validate_attachment_file(path)
    });
    let mut stager = ComposerAttachmentStager::with_stat_fn_and_limits(stat_fn, patient_limits(8));
    let ctx = Context::default();
    let mut composer = ComposerWidgetState::default();
    let panel = PanelId(1);
    stager.enqueue(&ctx, panel, &mut composer, small);
    stager.enqueue(&ctx, panel, &mut composer, large);

    let refused = stager.recv_next_for_test(TEST_TIMEOUT);
    stager.apply_result(refused, &mut composer);
    let reason = composer.submit_error().map(str::to_owned);
    assert!(reason.is_some());

    mount.answer();
    let accepted = stager.recv_next_for_test(TEST_TIMEOUT);
    stager.apply_result(accepted, &mut composer);
    assert_eq!(attachment_names(&composer), vec!["hung-notes.txt"]);
    assert_eq!(composer.submit_error().map(str::to_owned), reason);
}

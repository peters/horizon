use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};

use super::super::{CONVERSATION_WORKER_QUEUE_LIMIT, ConversationFindWorker, FindQuery, FindRequest, count_matches};
use crate::panel::PanelId;

fn doc_with_text(revision: u64, text: &str) -> Arc<ConversationDocument> {
    Arc::new(ConversationDocument {
        has_conversation_form: true,
        revision,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: text.to_owned(),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        }],
        status: None,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    })
}

fn spawn_safety_release(release_tx: mpsc::Sender<()>) -> (mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let (signal_tx, signal_rx) = mpsc::channel::<()>();
    let handle = std::thread::spawn(move || {
        let _ = signal_rx.recv_timeout(Duration::from_secs(10));
        let _ = release_tx.send(());
    });
    (signal_tx, handle)
}

#[test]
fn thread_starts_lazily_with_expected_name_and_invokes_repaint_once_per_result() {
    let thread_name = Arc::new(Mutex::new(None::<String>));
    let thread_name_worker = Arc::clone(&thread_name);

    let worker = ConversationFindWorker::with_counter(
        CONVERSATION_WORKER_QUEUE_LIMIT,
        Arc::new(move |doc, query, lane_rows| {
            let name = std::thread::current().name().map(str::to_owned);
            *thread_name_worker.lock().unwrap_or_else(PoisonError::into_inner) = name;
            count_matches(doc, query, lane_rows)
        }),
    );

    assert!(!worker.is_running());

    let repaints = Arc::new(AtomicUsize::new(0));
    let (reply_tx, reply_rx) = mpsc::channel();
    for seq in 1..=3u64 {
        let repaints_hook = Arc::clone(&repaints);
        assert!(worker.submit(FindRequest {
            panel_id: PanelId(1),
            request_seq: seq,
            document: doc_with_text(seq, "tide-pool hash tide-pool"),
            query: FindQuery::new("tide-pool", false).expect("valid query"),
            lane_rows: true,
            reply_tx: reply_tx.clone(),
            repaint: Some(Arc::new(move || {
                repaints_hook.fetch_add(1, Ordering::Release);
            })),
        }));
        let outcome = reply_rx.recv_timeout(Duration::from_secs(5)).expect("find outcome");
        assert_eq!(outcome.request_seq, seq);
        assert_eq!(outcome.counts.revision, seq);
        assert_eq!(outcome.counts.by_role, [0, 2, 0, 0]);
        assert!(worker.wait_until_idle(Duration::from_secs(5)));
    }

    assert_eq!(
        thread_name.lock().unwrap_or_else(PoisonError::into_inner).as_deref(),
        Some("conversation-find")
    );
    assert_eq!(repaints.load(Ordering::Acquire), 3);

    // Dropping the receiver prevents the repaint hook from running.
    let dropped_repaints = Arc::new(AtomicUsize::new(0));
    let dropped_hook = Arc::clone(&dropped_repaints);
    let (dead_tx, dead_rx) = mpsc::channel();
    drop(dead_rx);
    assert!(worker.submit(FindRequest {
        panel_id: PanelId(1),
        request_seq: 4,
        document: doc_with_text(4, "tide-pool"),
        query: FindQuery::new("tide-pool", false).expect("valid query"),
        lane_rows: true,
        reply_tx: dead_tx,
        repaint: Some(Arc::new(move || {
            dropped_hook.fetch_add(1, Ordering::Release);
        })),
    }));
    assert!(worker.wait_until_idle(Duration::from_secs(5)));
    assert_eq!(dropped_repaints.load(Ordering::Acquire), 0);

    assert!(worker.shutdown_and_wait(Duration::from_secs(5)));
    assert!(!worker.is_running());
}

#[test]
fn newest_request_replaces_pending_request_for_same_panel() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_worker = Arc::clone(&calls);

    let worker = ConversationFindWorker::with_counter(
        CONVERSATION_WORKER_QUEUE_LIMIT,
        Arc::new(move |doc, query, lane_rows| {
            let idx = calls_worker.fetch_add(1, Ordering::AcqRel);
            if idx == 0 {
                let _ = started_tx.send(());
                let rx = release_rx.lock().unwrap_or_else(PoisonError::into_inner);
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
            count_matches(doc, query, lane_rows)
        }),
    );
    let (signal_tx, release_thread) = spawn_safety_release(release_tx);

    let (reply_tx, reply_rx) = mpsc::channel();
    assert!(worker.submit(FindRequest {
        panel_id: PanelId(10),
        request_seq: 1,
        document: doc_with_text(1, "alpha"),
        query: FindQuery::new("alpha", false).expect("valid query"),
        lane_rows: true,
        reply_tx: reply_tx.clone(),
        repaint: None,
    }));
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first pass held on gate");

    // Submit seq 2, then replace it with seq 3 while seq 1 is still held.
    assert!(worker.submit(FindRequest {
        panel_id: PanelId(10),
        request_seq: 2,
        document: doc_with_text(2, "beta"),
        query: FindQuery::new("beta", false).expect("valid query"),
        lane_rows: true,
        reply_tx: reply_tx.clone(),
        repaint: None,
    }));
    assert!(worker.submit(FindRequest {
        panel_id: PanelId(10),
        request_seq: 3,
        document: doc_with_text(3, "gamma gamma"),
        query: FindQuery::new("gamma", false).expect("valid query"),
        lane_rows: true,
        reply_tx,
        repaint: None,
    }));

    let _ = signal_tx.send(());
    release_thread.join().expect("release thread exited");

    let first = reply_rx.recv_timeout(Duration::from_secs(5)).expect("seq 1 outcome");
    let second = reply_rx.recv_timeout(Duration::from_secs(5)).expect("seq 3 outcome");
    assert!(worker.wait_until_idle(Duration::from_secs(5)));

    assert_eq!(first.request_seq, 1);
    assert_eq!(second.request_seq, 3);
    assert_eq!(second.counts.by_role, [0, 2, 0, 0]);
    assert!(reply_rx.try_recv().is_err(), "replaced seq 2 must never run");
    assert_eq!(calls.load(Ordering::Acquire), 2);
    assert!(worker.shutdown_and_wait(Duration::from_secs(5)));
}

#[test]
fn cancel_panel_drops_pending_request() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_worker = Arc::clone(&calls);

    let worker = ConversationFindWorker::with_counter(
        CONVERSATION_WORKER_QUEUE_LIMIT,
        Arc::new(move |doc, query, lane_rows| {
            let idx = calls_worker.fetch_add(1, Ordering::AcqRel);
            if idx == 0 {
                let _ = started_tx.send(());
                let rx = release_rx.lock().unwrap_or_else(PoisonError::into_inner);
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
            count_matches(doc, query, lane_rows)
        }),
    );
    let (signal_tx, release_thread) = spawn_safety_release(release_tx);

    let (tx1, rx1) = mpsc::channel();
    let (tx2, rx2) = mpsc::channel();
    assert!(worker.submit(FindRequest {
        panel_id: PanelId(1),
        request_seq: 1,
        document: doc_with_text(1, "hash"),
        query: FindQuery::new("hash", false).expect("valid query"),
        lane_rows: true,
        reply_tx: tx1,
        repaint: None,
    }));
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("panel 1 held on gate");

    assert!(worker.submit(FindRequest {
        panel_id: PanelId(2),
        request_seq: 1,
        document: doc_with_text(1, "hash"),
        query: FindQuery::new("hash", false).expect("valid query"),
        lane_rows: true,
        reply_tx: tx2,
        repaint: None,
    }));
    worker.cancel_panel(PanelId(2));

    let _ = signal_tx.send(());
    release_thread.join().expect("release thread exited");

    let out1 = rx1.recv_timeout(Duration::from_secs(5)).expect("panel 1 outcome");
    assert_eq!(out1.request_seq, 1);
    assert!(worker.wait_until_idle(Duration::from_secs(5)));
    assert!(rx2.try_recv().is_err(), "cancelled panel 2 must not receive a result");
    assert_eq!(calls.load(Ordering::Acquire), 1);
    assert!(worker.shutdown_and_wait(Duration::from_secs(5)));
}

#[test]
fn shutdown_suppresses_in_flight_delivery_and_refuses_new_requests() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let first = Arc::new(AtomicBool::new(true));

    let worker = ConversationFindWorker::with_counter(
        CONVERSATION_WORKER_QUEUE_LIMIT,
        Arc::new(move |doc, query, lane_rows| {
            if first.swap(false, Ordering::AcqRel) {
                let _ = started_tx.send(());
                let rx = release_rx.lock().unwrap_or_else(PoisonError::into_inner);
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
            count_matches(doc, query, lane_rows)
        }),
    );
    let (signal_tx, release_thread) = spawn_safety_release(release_tx);

    let repainted = Arc::new(AtomicBool::new(false));
    let repainted_hook = Arc::clone(&repainted);
    let (reply_tx, reply_rx) = mpsc::channel();
    assert!(worker.submit(FindRequest {
        panel_id: PanelId(5),
        request_seq: 1,
        document: doc_with_text(1, "hash"),
        query: FindQuery::new("hash", false).expect("valid query"),
        lane_rows: true,
        reply_tx: reply_tx.clone(),
        repaint: Some(Arc::new(move || {
            repainted_hook.store(true, Ordering::Release);
        })),
    }));
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("in-flight pass held on gate");

    worker.shutdown();
    assert!(!worker.submit(FindRequest {
        panel_id: PanelId(6),
        request_seq: 1,
        document: doc_with_text(1, "hash"),
        query: FindQuery::new("hash", false).expect("valid query"),
        lane_rows: true,
        reply_tx,
        repaint: None,
    }));

    let _ = signal_tx.send(());
    release_thread.join().expect("release thread exited");

    assert!(worker.shutdown_and_wait(Duration::from_secs(5)));
    assert!(reply_rx.try_recv().is_err(), "no result may be sent after shutdown");
    assert!(
        !repainted.load(Ordering::Acquire),
        "repaint hook must not run after shutdown"
    );
}

#[test]
fn drop_signals_shutdown_without_blocking() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let first = Arc::new(AtomicBool::new(true));

    let worker = ConversationFindWorker::with_counter(
        CONVERSATION_WORKER_QUEUE_LIMIT,
        Arc::new(move |doc, query, lane_rows| {
            if first.swap(false, Ordering::AcqRel) {
                let _ = started_tx.send(());
                let rx = release_rx.lock().unwrap_or_else(PoisonError::into_inner);
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
            count_matches(doc, query, lane_rows)
        }),
    );
    let (signal_tx, release_thread) = spawn_safety_release(release_tx);

    let (reply_tx, reply_rx) = mpsc::channel();
    assert!(worker.submit(FindRequest {
        panel_id: PanelId(7),
        request_seq: 1,
        document: doc_with_text(1, "hash"),
        query: FindQuery::new("hash", false).expect("valid query"),
        lane_rows: true,
        reply_tx,
        repaint: None,
    }));
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("in-flight pass held on gate");

    // Drop must return while the worker thread is still blocked on `release_rx`.
    drop(worker);

    let _ = signal_tx.send(());
    release_thread.join().expect("release thread exited");
    assert!(reply_rx.recv_timeout(Duration::from_secs(5)).is_err());
}

#[test]
fn second_panel_is_not_blocked_by_pending_request_of_first_and_queue_limit_is_enforced() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let first = Arc::new(AtomicBool::new(true));

    let worker = ConversationFindWorker::with_counter(
        2,
        Arc::new(move |doc, query, lane_rows| {
            if first.swap(false, Ordering::AcqRel) {
                let _ = started_tx.send(());
                let rx = release_rx.lock().unwrap_or_else(PoisonError::into_inner);
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
            count_matches(doc, query, lane_rows)
        }),
    );
    let (signal_tx, release_thread) = spawn_safety_release(release_tx);

    let (tx1, rx1) = mpsc::channel();
    let (tx2, rx2) = mpsc::channel();
    let (tx3, _rx3) = mpsc::channel();

    // Panel 1 starts executing and is held on the gate.
    assert!(worker.submit(FindRequest {
        panel_id: PanelId(1),
        request_seq: 1,
        document: doc_with_text(1, "one"),
        query: FindQuery::new("one", false).expect("valid query"),
        lane_rows: true,
        reply_tx: tx1.clone(),
        repaint: None,
    }));
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("panel 1 held on gate");

    // Panel 1 queues a pending update, and panel 2 queues its own request.
    assert!(worker.submit(FindRequest {
        panel_id: PanelId(1),
        request_seq: 2,
        document: doc_with_text(2, "one one"),
        query: FindQuery::new("one", false).expect("valid query"),
        lane_rows: true,
        reply_tx: tx1.clone(),
        repaint: None,
    }));
    assert!(worker.submit(FindRequest {
        panel_id: PanelId(2),
        request_seq: 10,
        document: doc_with_text(5, "two two two"),
        query: FindQuery::new("two", false).expect("valid query"),
        lane_rows: true,
        reply_tx: tx2,
        repaint: None,
    }));

    // Replacing panel 1's pending request still succeeds when the queue is at its 2-panel limit.
    assert!(worker.submit(FindRequest {
        panel_id: PanelId(1),
        request_seq: 3,
        document: doc_with_text(3, "one one one"),
        query: FindQuery::new("one", false).expect("valid query"),
        lane_rows: true,
        reply_tx: tx1,
        repaint: None,
    }));

    // A third distinct panel is refused because the 2-panel queue is full.
    assert!(!worker.submit(FindRequest {
        panel_id: PanelId(3),
        request_seq: 1,
        document: doc_with_text(1, "three"),
        query: FindQuery::new("three", false).expect("valid query"),
        lane_rows: true,
        reply_tx: tx3,
        repaint: None,
    }));

    let _ = signal_tx.send(());
    release_thread.join().expect("release thread exited");

    let p1_first = rx1.recv_timeout(Duration::from_secs(5)).expect("panel 1 seq 1");
    let p1_latest = rx1.recv_timeout(Duration::from_secs(5)).expect("panel 1 seq 3");
    let p2_out = rx2.recv_timeout(Duration::from_secs(5)).expect("panel 2 seq 10");
    assert!(worker.wait_until_idle(Duration::from_secs(5)));

    assert_eq!(p1_first.request_seq, 1);
    assert_eq!(p1_latest.request_seq, 3);
    assert_eq!(p1_latest.counts.by_role, [0, 3, 0, 0]);
    assert_eq!(p2_out.request_seq, 10);
    assert_eq!(p2_out.counts.by_role, [0, 3, 0, 0]);
    assert!(worker.shutdown_and_wait(Duration::from_secs(5)));
}

#[test]
fn worker_forwards_lane_rows_flag_to_match_counter() {
    let worker = ConversationFindWorker::new();
    let doc = doc_with_text(1, "[lane buoy-parser] working | next: run tests");
    let (reply_tx, reply_rx) = mpsc::channel();

    assert!(worker.submit(FindRequest {
        panel_id: PanelId(20),
        request_seq: 1,
        document: Arc::clone(&doc),
        query: FindQuery::new("Working", true).expect("valid query"),
        lane_rows: true,
        reply_tx: reply_tx.clone(),
        repaint: None,
    }));
    let on_outcome = reply_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("lane_rows on outcome");
    assert_eq!(on_outcome.counts.by_role, [0, 1, 0, 0]);

    assert!(worker.submit(FindRequest {
        panel_id: PanelId(20),
        request_seq: 2,
        document: doc,
        query: FindQuery::new("Working", true).expect("valid query"),
        lane_rows: false,
        reply_tx,
        repaint: None,
    }));
    let off_outcome = reply_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("lane_rows off outcome");
    assert_eq!(off_outcome.counts.by_role, [0, 0, 0, 0]);
    assert!(worker.shutdown_and_wait(Duration::from_secs(5)));
}

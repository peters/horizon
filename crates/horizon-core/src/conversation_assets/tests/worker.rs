use std::fs;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use horizon_conversation::AssetRef;
use tempfile::TempDir;

use super::super::worker::WorkerJob;
use super::super::{
    ConversationAssetRoots, ConversationImageWorker, ImageLoadFailure, ImageLoadPhase, ImageWorkerPayload,
    ImageWorkerSubmitRefusal, MAX_PENDING_IMAGE_REQUESTS,
};
use super::make_png;

#[test]
fn worker_probes_header_decodes_and_wakes_only_on_completion() {
    let tmp = TempDir::new().expect("tempdir");
    let img_path = tmp.path().join("chart.png");
    fs::write(&img_path, make_png(320, 160)).expect("write");
    let roots = ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf()));

    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_clone = Arc::clone(&wakes);
    let worker = ConversationImageWorker::spawn(Some(Arc::new(move || {
        wakes_clone.fetch_add(1, Ordering::SeqCst);
    })));

    let asset = AssetRef::new("chart.png");
    let _flag = worker
        .submit(1, asset.clone(), roots.clone(), ImageLoadPhase::ProbeHeader)
        .expect("submit probe");

    let deadline = Instant::now() + Duration::from_secs(5);
    let probe_outcome = loop {
        if let Some(out) = worker.try_recv() {
            break out;
        }
        assert!(Instant::now() < deadline, "timed out waiting for header probe");
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(probe_outcome.generation, 1);
    match probe_outcome.result {
        Ok(ImageWorkerPayload::Header { file_size, byte_len }) => {
            assert_eq!(file_size, [320, 160]);
            assert!(byte_len > 0);
        }
        other => panic!("expected Header payload, got {other:?}"),
    }
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    let _flag2 = worker
        .submit(1, asset, roots, ImageLoadPhase::Decode { max_side: 128 })
        .expect("submit decode");
    let decode_outcome = loop {
        if let Some(out) = worker.try_recv() {
            break out;
        }
        assert!(Instant::now() < deadline, "timed out waiting for decode");
        thread::sleep(Duration::from_millis(5));
    };
    match decode_outcome.result {
        Ok(ImageWorkerPayload::Decoded { preview, .. }) => {
            assert_eq!(preview.file_size, [320, 160]);
            assert_eq!(preview.size, [128, 64]);
            assert_eq!(preview.rgba.len(), 128 * 64 * 4);
        }
        other => panic!("expected Decoded payload, got {other:?}"),
    }
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn drop_with_full_queue_of_slow_jobs_returns_promptly_runs_no_more_jobs_and_exits_cleanly() {
    let mut best_drop = Duration::MAX;

    for _sample in 0..3 {
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let jobs_started = Arc::new(AtomicUsize::new(0));
        let jobs_started_bg = Arc::clone(&jobs_started);
        let saw_stop_in_flight = Arc::new(AtomicBool::new(false));
        let saw_stop_bg = Arc::clone(&saw_stop_in_flight);

        let worker = ConversationImageWorker::spawn_with_test_runner(
            None,
            MAX_PENDING_IMAGE_REQUESTS,
            Arc::new(move |_job, shutdown| {
                let idx = jobs_started_bg.fetch_add(1, Ordering::SeqCst);
                if idx == 0 {
                    let _ = started_tx.send(());
                    let rx = release_rx.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let _ = rx.recv_timeout(Duration::from_secs(10));
                    if shutdown.load(Ordering::Acquire) {
                        saw_stop_bg.store(true, Ordering::Release);
                    }
                }
                Err(ImageLoadFailure::DecodeError)
            }),
        );
        let observer = worker.running_observer();

        // Safety release thread per docs/architecture/ui-thread.md so the test can never hang.
        let (signal_tx, signal_rx) = mpsc::channel::<()>();
        let release_thread = thread::spawn(move || {
            let _ = signal_rx.recv_timeout(Duration::from_secs(10));
            let _ = release_tx.send(());
        });

        let roots = ConversationAssetRoots::default();

        // Job 0 occupies the worker thread.
        assert!(
            worker
                .submit(
                    0,
                    AssetRef::new("job0.png"),
                    roots.clone(),
                    ImageLoadPhase::Decode { max_side: 64 }
                )
                .is_some()
        );
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker started first slow job");

        // Fill the entire bounded queue while job 0 is in flight.
        for i in 1..=MAX_PENDING_IMAGE_REQUESTS {
            assert!(
                worker
                    .submit(
                        i as u64,
                        AssetRef::new(format!("job{i}.png")),
                        roots.clone(),
                        ImageLoadPhase::Decode { max_side: 64 },
                    )
                    .is_some(),
                "queue slot {i} should be accepted"
            );
        }
        // One more exceeds the bounded queue.
        assert!(
            worker
                .submit(
                    999,
                    AssetRef::new("overflow.png"),
                    roots,
                    ImageLoadPhase::Decode { max_side: 64 },
                )
                .is_none()
        );

        let drop_start = Instant::now();
        drop(worker);
        let drop_elapsed = drop_start.elapsed();
        best_drop = best_drop.min(drop_elapsed);

        // Release the blocked in-flight job and verify the worker thread exits cleanly (no thread leak).
        let _ = signal_tx.send(());
        release_thread.join().expect("release thread exited");
        assert!(
            observer.wait_stopped(Duration::from_secs(2)),
            "worker thread did not exit after release (thread leak)"
        );

        assert!(
            saw_stop_in_flight.load(Ordering::Acquire),
            "in-flight job must observe shutdown flag after drop"
        );
        assert_eq!(
            jobs_started.load(Ordering::SeqCst),
            1,
            "no queued job may run after worker drop"
        );
    }

    assert!(
        best_drop < Duration::from_millis(500),
        "dropping worker with full slow queue took too long: best={best_drop:?}"
    );
}

#[test]
fn cancelled_queued_jobs_do_not_starve_new_submissions() {
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let worker = ConversationImageWorker::spawn_with_test_runner(
        None,
        4,
        Arc::new(move |job, shutdown| {
            if job.generation == 0 {
                let _ = started_tx.send(());
                let rx = release_rx.lock().expect("release_rx");
                let _ = rx.recv_timeout(Duration::from_secs(5));
                if shutdown.load(Ordering::Acquire) {
                    return Err(ImageLoadFailure::DecodeError);
                }
            }
            Ok(ImageWorkerPayload::Header {
                file_size: [64, 64],
                byte_len: 128,
            })
        }),
    );

    let roots = ConversationAssetRoots::default();
    assert!(
        worker
            .submit(0, AssetRef::new("slow.png"), roots.clone(), ImageLoadPhase::ProbeHeader)
            .is_some()
    );
    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("slow job started");

    // Fill the 4-slot queue and cancel every queued job.
    let mut cancels = Vec::new();
    for i in 1..=4u64 {
        let cancel = worker
            .submit(
                i,
                AssetRef::new(format!("stale-{i}.png")),
                roots.clone(),
                ImageLoadPhase::ProbeHeader,
            )
            .expect("slot accepted");
        cancels.push(cancel);
    }
    for c in cancels {
        c.store(true, Ordering::Release);
    }

    // Submitting a fresh job must purge the cancelled entries instead of starving.
    assert!(
        worker
            .submit(99, AssetRef::new("fresh.png"), roots, ImageLoadPhase::ProbeHeader)
            .is_some(),
        "cancelled queued jobs must not starve new submissions"
    );

    let _ = release_tx.send(());
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn try_submit_distinguishes_capacity_full_from_stopped_and_wakes_waiter() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let runner = Arc::new(move |_job: &WorkerJob, _stop: &AtomicBool| {
        let _ = started_tx.send(());
        let _ = release_rx
            .lock()
            .expect("release lock")
            .recv_timeout(Duration::from_secs(2));
        Ok(ImageWorkerPayload::Header {
            file_size: [4, 4],
            byte_len: 16,
        })
    });

    let worker = ConversationImageWorker::spawn_with_test_runner(None, 2, runner);
    let roots = ConversationAssetRoots::default();

    // Occupy the running slot and fill the 2-slot queue.
    assert!(
        worker
            .try_submit(
                1,
                AssetRef::new("running.png"),
                roots.clone(),
                ImageLoadPhase::ProbeHeader
            )
            .is_ok()
    );
    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("running job started");
    assert!(
        worker
            .try_submit(
                2,
                AssetRef::new("queued-1.png"),
                roots.clone(),
                ImageLoadPhase::ProbeHeader
            )
            .is_ok()
    );
    assert!(
        worker
            .try_submit(
                3,
                AssetRef::new("queued-2.png"),
                roots.clone(),
                ImageLoadPhase::ProbeHeader
            )
            .is_ok()
    );

    // Another client hits CapacityFull and registers its wake hook.
    let waiter_wakes = Arc::new(AtomicUsize::new(0));
    let waiter_wakes_clone = Arc::clone(&waiter_wakes);
    let client_b = worker.client(Some(Arc::new(move || {
        waiter_wakes_clone.fetch_add(1, Ordering::Release);
    })));
    assert_eq!(
        client_b
            .try_submit(
                4,
                AssetRef::new("panel-b.png"),
                roots.clone(),
                ImageLoadPhase::ProbeHeader
            )
            .err(),
        Some(ImageWorkerSubmitRefusal::CapacityFull)
    );
    assert_eq!(waiter_wakes.load(Ordering::Acquire), 0);

    // Release the running job: popping the next queued job frees a slot and wakes client_b.
    let _ = release_tx.send(());
    let deadline = Instant::now() + Duration::from_secs(2);
    while waiter_wakes.load(Ordering::Acquire) == 0 {
        assert!(Instant::now() < deadline, "timed out waiting for capacity wake");
        std::thread::sleep(Duration::from_millis(5));
    }

    // After shutdown, try_submit returns Stopped (class b), not CapacityFull.
    let _ = release_tx.send(());
    let _ = release_tx.send(());
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
    assert_eq!(
        client_b
            .try_submit(5, AssetRef::new("after-stop.png"), roots, ImageLoadPhase::ProbeHeader)
            .err(),
        Some(ImageWorkerSubmitRefusal::Stopped)
    );
}

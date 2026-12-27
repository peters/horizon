//! A page job that is in flight when the pages below it change.

use super::*;

#[derive(Clone, Copy)]
enum StaleInvalidation {
    Clear,
    ReleaseOutside,
    WidthReflow,
    SourceReset,
}

fn apply_stale_invalidation(
    kind: StaleInvalidation,
    terminal: &mut Terminal,
    source: &mut ConversationSource,
    worker: &ConversationWorker,
    clock: &mut Instant,
    release_tx: &mpsc::Sender<()>,
) {
    match kind {
        StaleInvalidation::Clear => {
            let oldest_before = source.oldest_loaded_line().expect("a loaded page");
            feed_lines(
                terminal,
                &[
                    "",
                    " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99",
                    " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max",
                    "",
                    "\x1b[38;5;250m❯ /clear\x1b[0m",
                    "",
                    "❯ After clear prompt",
                    "",
                    "● Fresh post-clear answer.",
                ],
            );
            *clock += CONVERSATION_MIN_BUILD_INTERVAL;
            source.update_at(terminal, worker, true, true, *clock);
            let _ = release_tx.send(());
            settle(source, worker);
            // A clear keeps the line numbers, so the page that was on its way
            // is still the right page.
            let oldest = source.oldest_loaded_line().expect("loaded pages stay at /clear");
            assert!(
                oldest < oldest_before,
                "the page above {oldest_before} must load, the oldest line is {oldest}"
            );
            assert_contiguous_matches_one_shot("page_job_over_clear", AgentKind::Claude, terminal, source);
            let view = source.history_view().expect("view after /clear");
            assert!(
                view.document
                    .blocks
                    .iter()
                    .any(horizon_conversation::Block::is_clear_divider)
            );
        }
        StaleInvalidation::ReleaseOutside => {
            let tail_range = source.loaded_page_ranges().last().copied().expect("tail range");
            assert!(source.release_outside(tail_range, worker));
            let _ = release_tx.send(());
            settle(source, worker);
            assert_eq!(
                source.older_page_count(),
                0,
                "stale page load must be dropped after release_outside"
            );
        }
        StaleInvalidation::WidthReflow => {
            terminal.resize_test_grid(30, 72);
            *clock += CONVERSATION_MIN_BUILD_INTERVAL;
            source.update_at(terminal, worker, true, true, *clock);
            let _ = release_tx.send(());
            settle(source, worker);
            assert_eq!(
                source.older_page_count(),
                0,
                "stale page load must be dropped after width reflow"
            );
        }
        StaleInvalidation::SourceReset => {
            source.reset(Some(worker));
            let _ = release_tx.send(());
            settle(source, worker);
            assert_eq!(source.older_page_count(), 0);
            assert!(source.history_view().is_none());
        }
    }
}

fn run_stale_page_job_case(kind: StaleInvalidation) {
    let gate_next = Arc::new(AtomicBool::new(false));
    let gate_flag = Arc::clone(&gate_next);
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let worker = ConversationWorker::with_test_hooks(
        CONVERSATION_WORKER_QUEUE_LIMIT,
        None,
        None,
        Some(Arc::new(move |_panel_id, _job_id| {
            if gate_flag.swap(false, Ordering::AcqRel) {
                let _ = entered_tx.send(());
                let _ = release_rx
                    .lock()
                    .expect("release_rx")
                    .recv_timeout(Duration::from_secs(5));
            }
        })),
    );

    let mut terminal = make_mirror_terminal(30, 100, 1024);
    let mut source = ConversationSource::new(PanelId(300), PanelKind::Claude);
    source.set_test_paging_limits(96, 24, 8);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "stale", 0, 55);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    assert_eq!(
        source.request_older_page(&terminal, &worker),
        PageRequestStatus::Scheduled
    );
    settle(&mut source, &worker);
    assert_eq!(source.older_page_count(), 1);

    gate_next.store(true, Ordering::Release);
    assert_eq!(
        source.request_older_page(&terminal, &worker),
        PageRequestStatus::Scheduled
    );
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("second page job entered");

    apply_stale_invalidation(kind, &mut terminal, &mut source, &worker, &mut clock, &release_tx);
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn stale_page_job_stays_at_a_clear_and_is_dropped_after_release_reflow_and_reset() {
    for kind in [
        StaleInvalidation::Clear,
        StaleInvalidation::ReleaseOutside,
        StaleInvalidation::WidthReflow,
        StaleInvalidation::SourceReset,
    ] {
        run_stale_page_job_case(kind);
    }
}

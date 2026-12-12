use super::*;

#[test]
fn loaded_and_unloaded_history_rows_conserve_total_across_page_loads_release_and_clear() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(30, 100, 4_000);
    let mut source = ConversationSource::new(PanelId(702), PanelKind::Claude);
    source.set_test_paging_limits(64, 32, 16);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "rows", 0, 120);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    assert!(!source.has_older_history_loaded());
    assert!(source.has_more_history_above());
    let initial_loaded = source.loaded_history_rows();
    let initial_unloaded = source.unloaded_older_rows();
    assert!(initial_loaded > 0);
    assert!(initial_unloaded > 0);
    let total_rows = initial_loaded + initial_unloaded;

    let mut prev_unloaded = initial_unloaded;
    while source.has_more_history_above() {
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled
        );
        settle(&mut source, &worker);
        assert!(source.has_older_history_loaded());
        let loaded = source.loaded_history_rows();
        let unloaded = source.unloaded_older_rows();
        assert_eq!(
            loaded + unloaded,
            total_rows,
            "physical row total must be conserved across every page load (loaded={loaded}, unloaded={unloaded}, total={total_rows})"
        );
        assert!(unloaded < prev_unloaded, "unloaded rows must strictly decrease");
        prev_unloaded = unloaded;
    }

    assert_eq!(source.unloaded_older_rows(), 0);
    assert_eq!(source.loaded_history_rows(), total_rows);

    let tail_range = source.loaded_page_ranges().last().copied().expect("tail range");
    let live_bottom = horizon_conversation::LineRange::new(tail_range.end_line.saturating_sub(1), tail_range.end_line);
    assert!(source.release_outside(live_bottom, &worker));
    settle(&mut source, &worker);
    assert!(!source.has_older_history_loaded());
    assert_eq!(source.older_page_count(), 0);
    assert_eq!(source.loaded_history_rows() + source.unloaded_older_rows(), total_rows);
    assert_eq!(source.unloaded_older_rows(), initial_unloaded);

    // A /clear boundary clears unloaded_older_rows to 0 once loaded.
    feed_lines(
        &terminal,
        &[
            "",
            " \x1b[38;5;209m\u{2590}\u{259b}\u{2588}\u{2588}\u{2588}\u{259b}\u{2588}\x1b[0m   Claude Code v2.1.99",
            " \x1b[38;5;209m\u{259d}\u{259c}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{259b}\x1b[0m  Opus 5.5 \u{00b7} Claude Max",
            "",
            "\x1b[38;5;250m\u{276f} /clear\x1b[0m",
            "",
            "\u{276f} After clear prompt",
            "",
            "\u{25cf} Fresh post-clear answer.",
        ],
    );
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert!(!source.has_more_history_above());
    assert_eq!(source.unloaded_older_rows(), 0);

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn empty_then_burst_evicted_pages_all_the_way_to_oldest_turn_without_line_zero_saturation() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(30, 120, 12_000);
    let mut source = ConversationSource::new(PanelId(703), PanelKind::Claude);
    let mut clock = Instant::now();

    // First snapshot on an empty terminal sets initialized = true with base_logical_line_no = 0.
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    // Burst > lock row budget (6,000+ rows) before the next snapshot so the tracker
    // enters FullWindowReason::BurstEvicted with thousands of unloaded rows above the tail.
    feed_synthetic_claude_turns(&terminal, "burst", 0, 1_000);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    assert!(source.has_more_history_above());
    assert!(
        source.unloaded_older_rows() > 3_000,
        "expected > 3000 unloaded older rows after burst, got {}",
        source.unloaded_older_rows()
    );

    let mut pages_loaded = 0usize;
    let mut prev_unloaded = source.unloaded_older_rows();
    while source.has_more_history_above() {
        assert!(
            pages_loaded < 32,
            "paging stalled before reaching grid top (unloaded={prev_unloaded})"
        );
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled
        );
        settle(&mut source, &worker);
        let unloaded = source.unloaded_older_rows();
        assert!(
            unloaded < prev_unloaded,
            "unloaded rows must strictly shrink on every page load after BurstEvicted (prev={prev_unloaded}, now={unloaded})"
        );
        prev_unloaded = unloaded;
        pages_loaded += 1;
    }

    assert_eq!(source.unloaded_older_rows(), 0);
    let view = source.history_view().expect("history_view after paging to top");
    let first_text = view
        .document
        .blocks
        .iter()
        .take(4)
        .map(|block| format!("{block:?}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        first_text.contains("burst turn 0000"),
        "expected oldest turn (burst turn 0000) at top of paged history, got:\n{first_text}"
    );

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn history_start_is_kept_until_the_scrollback_drops_rows_and_stays_lost_after_a_wipe() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(40, 120, 400);
    let mut source = ConversationSource::new(PanelId(431), PanelKind::Claude);
    source.set_test_paging_limits(48, 24, 16);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "keep", 0, 20);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert!(terminal.history_size() < terminal.scrollback_limit());
    assert!(
        source.history_start_is_kept(),
        "a short conversation keeps its true start"
    );

    feed_synthetic_claude_turns(&terminal, "keep", 20, 200);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(terminal.history_size(), terminal.scrollback_limit());
    assert!(
        !source.history_start_is_kept(),
        "a full scrollback dropped the first turns"
    );

    let mut late_source = ConversationSource::new(PanelId(432), PanelKind::Claude);
    late_source.set_test_paging_limits(48, 24, 16);
    step_update_and_settle(&mut late_source, &terminal, &worker, &mut clock);
    assert!(
        !late_source.history_start_is_kept(),
        "a source that starts on a full scrollback has no proof of the true start"
    );

    terminal.feed_test_bytes(b"\x1bc\x1b[3J");
    feed_synthetic_claude_turns(&terminal, "fresh", 0, 5);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert!(terminal.history_size() < terminal.scrollback_limit());
    assert!(
        !source.history_start_is_kept(),
        "a smaller history after dropped rows must not restore the proof"
    );

    source.reset(Some(&worker));
    assert!(source.history_start_is_kept(), "a terminal restart starts a new record");

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

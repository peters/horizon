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

    // A /clear hides no row: the rows above it can still load.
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
    assert!(source.has_more_history_above());
    let rows_after_clear = source.loaded_history_rows() + source.unloaded_older_rows();
    assert!(rows_after_clear >= total_rows);
    while source.has_more_history_above() {
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled
        );
        settle(&mut source, &worker);
        assert_eq!(
            source.loaded_history_rows() + source.unloaded_older_rows(),
            rows_after_clear
        );
    }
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
fn first_wrapped_burst_pages_to_the_start_without_more_output() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(42, 120, 16_000);
    let mut source = ConversationSource::new(PanelId(705), PanelKind::Claude);
    let mut clock = Instant::now();

    // The tracker knows the screen, but has no scrollback row to match yet.
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    let mut text = String::from("❯ First\r\n\r\n⏺ Route.\r\n");
    let padding = "w".repeat(280);
    for i in 1..=513 {
        write!(text, "  {i}. station{i:04} {padding}\r\n").expect("write to string");
    }
    text.push_str("\r\n❯ Another\r\n\r\n⏺ Last row.\r\n  Done.");
    terminal.feed_test_bytes(text.as_bytes());
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    // One update cannot hold the burst. Its row budget cuts through a three-row line.
    let budget = conversation_lock_row_budget(120);
    assert_eq!(source.last_tail_lock_rows_read(), budget);
    assert!(source.has_more_history_above());
    load_retained_start(&mut source, &terminal, &worker);
    assert!(source.last_page_lock_rows_read() <= budget);
    assert_contiguous_matches_one_shot("first wrapped burst", AgentKind::Claude, &terminal, &source);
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

fn load_retained_start(source: &mut ConversationSource, terminal: &Terminal, worker: &ConversationWorker) {
    while source.has_more_history_above() {
        let before = source.unloaded_older_rows();
        assert_eq!(
            source.request_older_page(terminal, worker),
            PageRequestStatus::Scheduled
        );
        settle(source, worker);
        assert!(source.unloaded_older_rows() < before);
    }
    assert_eq!(source.unloaded_older_rows(), 0);
}

fn check_history_start_after_burst(clear: &[u8], sample_shrink: bool, turns: usize, kept: bool) {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(38, 120, 24_000);
    let mut source = ConversationSource::new(PanelId(704), PanelKind::Claude);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "old", 1, 668);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert!(source.history_start_is_kept());
    if !clear.is_empty() {
        terminal.feed_test_bytes(clear);
    }
    if sample_shrink {
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    }
    feed_synthetic_claude_turns(&terminal, "new", 1, turns);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert!(terminal.history_size() < terminal.scrollback_limit());
    assert_eq!(source.history_start_is_kept(), kept);
    if source.has_more_history_above() {
        assert_eq!(source.first_line_after_screen_clear(), None);
    }
    let tail = source.current().expect("tail");
    load_retained_start(&mut source, &terminal, &worker);
    assert!(Arc::ptr_eq(&tail, &source.current().expect("unchanged live tail")));
    let doc = source.history_view().expect("loaded document").document;
    assert!(!doc.blocks.iter().any(horizon_conversation::Block::is_clear_divider));
    if kept {
        assert!(format!("{:?}", doc.blocks[0]).contains("old turn 0001"));
        assert_eq!(source.first_line_after_screen_clear(), None);
    } else {
        let split = source.first_line_after_screen_clear().expect("retained screen");
        let index = doc.blocks.partition_point(|block| block.id.line() < split);
        assert!(format!("{:?}", doc.blocks[index - 1]).contains("station_old_0668"));
        assert!(format!("{:?}", doc.blocks[index]).contains("new turn 0001"));
        assert_eq!(doc.blocks[index].id.line(), split);
        if source.has_older_history_loaded() {
            let tail_range = *source.loaded_page_ranges().last().expect("tail range");
            assert!(source.release_outside(tail_range, &worker));
            settle(&mut source, &worker);
            assert_eq!(source.first_line_after_screen_clear(), None);
            load_retained_start(&mut source, &terminal, &worker);
            assert_eq!(source.first_line_after_screen_clear(), Some(split));
            assert!(Arc::ptr_eq(&tail, &source.current().expect("reloaded live tail")));
        }
    }

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn history_start_after_scrollback_clear_and_coalesced_burst() {
    check_history_start_after_burst(b"\x1b[3J\x1b[2J\x1b[H", false, 3_200, false);
}

#[test]
fn history_start_after_scrollback_clear_and_sampled_shrink() {
    check_history_start_after_burst(b"\x1b[3J\x1b[2J\x1b[H", true, 100, false);
}

#[test]
fn history_start_after_large_append_or_screen_erase_without_scrollback_loss() {
    check_history_start_after_burst(b"", false, 3_200, true);
    check_history_start_after_burst(b"\x1b[2J\x1b[H", false, 3_200, true);
}

#[test]
fn history_start_after_scrollback_only_clear_with_empty_intermediate_history() {
    check_history_start_after_burst(b"\x1b[3J", true, 100, false);
}

#[test]
fn history_start_after_alternate_screen_reflow_and_pull_to_screen() {
    let worker = ConversationWorker::new();
    let mut terminal = make_mirror_terminal(24, 120, 400);
    let mut source = ConversationSource::new(PanelId(705), PanelKind::Claude);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "same", 1, 10);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert!(terminal.history_size() > 0);
    for bytes in [b"\x1b[?1049hother".as_slice(), b"\x1b[?1049l"] {
        terminal.feed_test_bytes(bytes);
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
        assert!(source.history_start_is_kept());
    }
    for (rows, cols) in [(48, 120), (24, 120), (24, 80), (24, 120)] {
        terminal.resize_test_grid(rows, cols);
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
        assert_eq!(terminal.history_size() == 0, rows == 48);
        assert!(source.history_start_is_kept());
        assert_eq!(source.first_line_after_screen_clear(), None);
    }
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn retained_screen_break_waits_for_matching_tail_and_counts_wrapped_lines() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(30, 80, 400);
    let mut source = ConversationSource::new(PanelId(706), PanelKind::Claude);
    let mut clock = Instant::now();
    feed_synthetic_claude_turns(&terminal, "old", 1, 30);
    terminal.feed_test_bytes(format!("\r\n❯ Long question\r\n\r\n● {}\r\n", "a".repeat(172)).as_bytes());
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert!(source.history_start_is_kept());
    terminal.feed_test_bytes(b"\x1b[3J\x1b[2J\x1b[H");
    feed_synthetic_claude_turns(&terminal, "new", 1, 12);
    source.update_at(&terminal, &worker, false, false, clock);
    assert!(!source.history_start_is_kept());
    assert_eq!(source.first_line_after_screen_clear(), None);

    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    let doc = source.current().expect("tail");
    let new = doc
        .blocks
        .iter()
        .find(|b| format!("{b:?}").contains("new turn 0001"))
        .expect("new prompt");
    assert_eq!(source.first_line_after_screen_clear(), Some(new.id.line()));
    assert_contiguous_matches_one_shot("wrapped remnant", AgentKind::Claude, &terminal, &source);

    terminal.feed_test_bytes(b"\x1bc");
    feed_synthetic_claude_turns(&terminal, "new", 1, 12);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert!(!source.history_start_is_kept());
    assert_eq!(source.first_line_after_screen_clear(), None);
    source.reset(Some(&worker));
    assert!(source.history_start_is_kept());
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn retained_screen_and_tail_copy_share_the_lock_budget_across_a_burst() {
    let worker = ConversationWorker::new();
    for (number, rows, cols) in [(707, 38, 120), (708, 24, 840), (709, 150, 800)] {
        let terminal = make_mirror_terminal(rows, cols, 4_000);
        let mut source = ConversationSource::new(PanelId(number), PanelKind::Claude);
        let mut clock = Instant::now();
        let budget = conversation_lock_row_budget(usize::from(cols));
        for clear in [false, true] {
            if clear {
                terminal.feed_test_bytes(b"\x1b[3J\x1b[2J\x1b[H");
            }
            feed_synthetic_claude_turns(&terminal, "same", 1, 320);
            step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
            assert!(source.last_tail_lock_rows_read() <= budget);
            if usize::from(rows) >= budget {
                assert!(!source.history_start_is_kept());
                assert!(source.history_start_is_uncertain());
                assert_eq!(source.first_line_after_screen_clear(), None);
            } else {
                assert_eq!(source.history_start_is_kept(), !clear);
                assert!(!source.history_start_is_uncertain());
            }
        }
    }
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn retained_screen_break_expires_if_a_surviving_screen_row_is_rewritten() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(38, 120, 400);
    let mut source = ConversationSource::new(PanelId(710), PanelKind::Claude);
    let mut clock = Instant::now();
    feed_synthetic_claude_turns(&terminal, "old", 1, 25);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    terminal.feed_test_bytes("\x1b[3J❯ New turn".as_bytes());
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(terminal.history_size(), 0);
    assert!(!source.history_start_is_kept());
    assert!(source.first_line_after_screen_clear().is_some());

    terminal.feed_test_bytes(b"\x1b[H\x1b[2KRewritten");
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(source.first_line_after_screen_clear(), None);
    assert!(!source.history_start_is_kept());
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn history_start_after_scrollback_clear_during_width_reflow_is_unconfirmed() {
    let worker = ConversationWorker::new();
    let mut terminal = make_mirror_terminal(38, 120, 800);
    let mut source = ConversationSource::new(PanelId(711), PanelKind::Claude);
    let mut clock = Instant::now();
    feed_synthetic_claude_turns(&terminal, "old", 1, 25);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    terminal.resize_test_grid(38, 100);
    terminal.feed_test_bytes(b"\x1b[3J\x1b[2J\x1b[H");
    feed_synthetic_claude_turns(&terminal, "new", 1, 40);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert!(!source.history_start_is_kept());
    assert!(source.history_start_is_uncertain());
    assert_eq!(source.first_line_after_screen_clear(), None);
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

//! Named interleaving regression tests for `ConversationSource` paging:
//! - Reported finding: release/window keeping the page being loaded while in flight
//! - Worker epoch gate mid-parse (R-a Gate 2) before committing mutations
//! - Post-commit unpolled interleavings (`snapshot_seq` atomic resync + generation bump)
//! - Page boundary landing directly on `❯ /clear` below its startup banner

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use horizon_conversation::{AgentKind, LineRange, MAX_LOADED_HISTORY_PAGES};

use super::super::paging::copy::{OlderPageCopyParams, OlderPageCopyResult, extract_older_history_page_raw};
use super::super::{
    CONVERSATION_MIN_BUILD_INTERVAL, CONVERSATION_WORKER_QUEUE_LIMIT, ConversationScrollTracker, ConversationSource,
    ConversationWorker, PageRequestStatus, conversation_lock_row_budget, extract_grid_snapshot,
};
use super::paging::{assert_contiguous_matches_one_shot, feed_synthetic_claude_turns, settle, step_update_and_settle};
use super::{feed_lines, make_mirror_terminal};
use crate::panel::{PanelId, PanelKind};

fn page_before_output(terminal: &crate::terminal::Terminal, target_end_hrow: u64) -> OlderPageCopyParams {
    let mut tracker = ConversationScrollTracker::default();
    let _ = extract_grid_snapshot(terminal, &mut tracker);
    OlderPageCopyParams {
        expected_cols: tracker.prev_cols(),
        tracker_prev_hist: tracker.prev_history_size(),
        tracker_total_hist_pushed: tracker.total_hist_rows_pushed(),
        tracker_row_anchor: tracker.row_anchor(),
        terminal_unchanged: true,
        target_end_hrow,
        stop_at_hrow: None,
        max_logical_lines: 2,
    }
}

fn replay_at_limit(prefix: &str) -> crate::terminal::ReplayStart {
    let mut bytes = prefix.as_bytes().to_vec();
    bytes.resize(horizon_pty_tap::frames::MAX_REPLAY_BYTES, b'\r');
    crate::terminal::ReplayStart::from_holder(&bytes)
}

#[test]
fn sync_holder_replay_keeps_a_partial_style_in_terminal_and_retains_later_blocks() {
    let first = "151;49m under the bridge\x1b[0m\r\n\r\n• Sorted.";
    let mut terminal = make_mirror_terminal(6, 80, 128);
    terminal.feed_test_bytes(first.as_bytes());
    let mut source = ConversationSource::new(PanelId(382), PanelKind::Codex);
    let worker = ConversationWorker::new();
    let mut clock = Instant::now();
    for at_limit in [false, true] {
        terminal.replay_start = if at_limit {
            replay_at_limit(first)
        } else {
            crate::terminal::ReplayStart::from_holder(first.as_bytes())
        };
        let mut tracker = ConversationScrollTracker::default();
        let local = extract_grid_snapshot(&terminal, &mut tracker).into_terminal_lines();
        let home = terminal
            .sync_handle()
            .extract_conversation_snapshot(&mut ConversationScrollTracker::default())
            .into_terminal_lines();
        assert_eq!(local, home);
        assert_eq!(local.lines[0].text, "151;49m under the bridge");
        assert!(tracker.last_lock_rows_read() <= conversation_lock_row_budget(80));
        let doc = horizon_conversation::document::build(AgentKind::Codex, &home, None);
        assert_eq!(doc.blocks.len(), if at_limit { 1 } else { 2 });
        assert_eq!(doc.blocks.last().expect("marked reply").id.line(), 2);
    }
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert!(!source.history_start_is_kept());
    assert!(source.history_start_is_uncertain());
    assert_eq!(source.current().expect("tail").blocks.len(), 1);
    terminal.feed_test_bytes(b"\x1b[1;1H\x1b[2K151;49m under the bridges");
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(source.current().expect("a longer literal").blocks.len(), 2);
    terminal.feed_test_bytes(b"\x1b[1;1H\x1b[2K151;49m a different row");
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(source.current().expect("redrawn row").blocks.len(), 2);
    assert!(source.history_start_is_uncertain());
}

#[test]
fn sync_holder_replay_recognizes_the_start_of_a_partial_redraw() {
    // Drop just the ESC of the first frame, as a byte ring can do.
    let redraw = "[?2026h\x1b[?25l\x1b[4;1HWaiting for approval\x1b[5;1H4 16 29\x1b[?25h\x1b[?2026l";
    let tail = "\x1b[?2026h\x1b[?25l\x1b[7;1H• Sorted.\x1b[?25h\x1b[?2026l";
    let mut bytes = format!("{redraw}{tail}").into_bytes();
    for full in [false, true] {
        let mut terminal = make_mirror_terminal(10, 80, 128);
        if full {
            bytes.resize(horizon_pty_tap::frames::MAX_REPLAY_BYTES, b'\r');
        }
        terminal.replay_start = crate::terminal::ReplayStart::from_holder(&bytes);
        terminal.feed_test_bytes(&bytes);
        let local = extract_grid_snapshot(&terminal, &mut ConversationScrollTracker::default()).into_terminal_lines();
        let home = terminal
            .sync_handle()
            .extract_conversation_snapshot(&mut ConversationScrollTracker::default())
            .into_terminal_lines();
        assert_eq!(local, home);
        assert_eq!(local.lines[0].text, "[?2026h");
        assert_eq!(local.lines[3].text, "Waiting for approval");
        let doc = horizon_conversation::document::build(AgentKind::Codex, &home, None);
        assert_eq!(doc.blocks.last().expect("marked reply").id.line(), 6);
        assert_eq!(doc.blocks.len(), if full { 1 } else { 2 }, "full ring: {full}");
    }
}

#[test]
fn sync_holder_replay_matches_the_first_older_page_and_the_live_tail() {
    for (prefix, visible) in [
        ("2;123;47;89m moonlight\x1b[39m", "2;123;47;89m moonlight"),
        ("[?2026h\x1b[?25l\x1b[1;1H\x1b[?25h\x1b[?2026l", "[?2026h"),
    ] {
        check_first_older_page(prefix, visible);
    }
}

fn check_first_older_page(prefix: &str, visible: &str) {
    let first = format!("{prefix}\r\n\r\n• Sorted.\r\n\r\n› Next\r\n\r\n• Finished.");
    let mut terminal = make_mirror_terminal(3, 80, 32);
    terminal.replay_start = replay_at_limit(&first);
    terminal.feed_test_bytes(first.as_bytes());
    let params = OlderPageCopyParams {
        max_logical_lines: 4,
        ..page_before_output(&terminal, 4)
    };
    for result in [
        extract_older_history_page_raw(&terminal, params),
        terminal.sync_handle().copy_older_conversation_page(params),
    ] {
        let OlderPageCopyResult::Copied(page) = result else {
            panic!("expected first four rows")
        };
        let (lines, rows, end) = page.into_lines_and_hrows();
        assert_eq!((rows, end), (vec![0, 1, 2, 3], 4));
        assert_eq!(lines[0].text, visible);
        let page = horizon_conversation::reader::TerminalLines { base_line: 0, lines };
        let doc = horizon_conversation::document::build(AgentKind::Codex, &page, None);
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.blocks[0].id.line(), 2);
    }
}

#[test]
fn holder_replay_capacity_alone_does_not_hide_ordinary_text() {
    let long_frame = format!("[?2026h\x1b[?25l\x1b[2;1H{}\x1b[?25h\x1b[?2026l", "\x1b[0m".repeat(64));
    for line in [
        long_frame.as_str(),
        "A short introduction\x1b[0m",
        "[?2026h",
        "[?2026h\x1b[0m",
        "[?2026h\x1b[?25l\x1b[?25h\x1b[?2026l",
        "[?2026h\x1b[?25l\x1b[2;1H\x1b[?25h",
        "[?2026h\x1b[?25l\x1b[2;1H\x1b[?2026l\x1b[?2026h\x1b[?25h\x1b[?2026l",
        "[?2026h\x1b[?25l\x1b[2;1H\x1b[?2026h\x1b[?25h\x1b[?2026l",
        "[?2026h\x1b[?25l\x1b[2;1H\x1b[?25h\x1b[?2026l\x1b[1;8H is a literal.",
        "151;49m under the bridge",
        "151;49m under the bridge\x1b[K",
        "151;49m under the bridge\r\nother text\x1b[0m",
        "151;999m under the bridge\x1b[0m",
        "\x1b[38;5;151mA real color\x1b[0m",
        "151;49m before a link\x1b]8;;https://example.org\x1b\\",
    ] {
        let prefix = format!("{line}\r\n\r\n• Sorted.");
        let mut terminal = make_mirror_terminal(7, 80, 32);
        terminal.replay_start = replay_at_limit(&prefix);
        terminal.feed_test_bytes(prefix.as_bytes());
        let shown = extract_grid_snapshot(&terminal, &mut ConversationScrollTracker::default()).into_terminal_lines();
        let doc = horizon_conversation::document::build(AgentKind::Codex, &shown, None);
        assert_eq!(doc.blocks.first().expect("ordinary text").id.line(), 0, "{line:?}");
        assert_eq!(doc.blocks.len(), 2, "{line:?}");
    }
}

#[test]
fn sync_page_copy_keeps_the_requested_rows_when_output_arrives_before_the_lock() {
    // The generation check happens before the copy takes the terminal lock. Both a growing
    // history and one at its limit can move in that interval.
    for limit in [128, 64] {
        let terminal = make_mirror_terminal(4, 80, limit);
        let rows: Vec<_> = (0..68).map(|row| row.to_string()).collect();
        feed_lines(&terminal, &rows.iter().map(String::as_str).collect::<Vec<_>>());
        let params = page_before_output(&terminal, 40);
        assert_eq!(params.tracker_prev_hist, 64);
        terminal.feed_test_bytes(b"\r\n68\r\n69\r\n70\r\n71");
        let OlderPageCopyResult::Copied(page) = extract_older_history_page_raw(&terminal, params) else {
            panic!("the tracked row is still in the grid");
        };
        assert!(page.rows_read <= conversation_lock_row_budget(80));
        let (lines, hrows, end) = page.into_lines_and_hrows();
        assert_eq!(end, 40);
        assert_eq!(hrows, [38, 39]);
        assert_eq!(lines[0].text, "38", "scrollback limit {limit}");
        assert_eq!(lines[1].text, "39");
    }
}

#[test]
fn sync_page_copy_distinguishes_empty_history_from_a_missing_or_evicted_anchor() {
    let terminal = make_mirror_terminal(4, 80, 64);
    let empty = page_before_output(&terminal, 0);
    assert!(matches!(
        extract_older_history_page_raw(&terminal, empty),
        OlderPageCopyResult::AtGridTop { rows_read: 0 }
    ));

    terminal.feed_test_bytes(&b"initial\r\n".repeat(68));
    let params = page_before_output(&terminal, 40);
    assert!(params.tracker_row_anchor.is_some());
    let missing = OlderPageCopyParams {
        tracker_row_anchor: None,
        ..params
    };
    assert!(matches!(
        extract_older_history_page_raw(&terminal, missing),
        OlderPageCopyResult::NeedsSync { rows_read: 0 }
    ));

    terminal.feed_test_bytes(&b"replacement\r\n".repeat(68));
    let result = extract_older_history_page_raw(&terminal, params);
    assert!(matches!(result, OlderPageCopyResult::NeedsSync { .. }));
    assert!(result.rows_read() <= conversation_lock_row_budget(80));
}

#[test]
fn a_loaded_page_knows_the_row_that_proves_a_clear() {
    let terminal = make_mirror_terminal(4, 80, 128);
    let text = crate::terminal::ClearMark::TEXT;
    let own = format!("\x1b]8;;{}\x1b\\{text}\x1b]8;;\x1b\\", terminal.clear_mark.link());
    let mut rows: Vec<_> = (0..68).map(|row| row.to_string()).collect();
    rows[38] = own;
    rows[39] = text.to_owned();
    feed_lines(&terminal, &rows.iter().map(String::as_str).collect::<Vec<_>>());

    let OlderPageCopyResult::Copied(page) =
        extract_older_history_page_raw(&terminal, page_before_output(&terminal, 40))
    else {
        panic!("the tracked row is still in the grid");
    };

    let (lines, _, _) = page.into_lines_and_hrows();
    let read: Vec<_> = lines
        .iter()
        .map(|line| (line.text.as_str(), line.is_clear_mark()))
        .collect();
    assert_eq!(read, [(text, true), (text, false)]);
}

#[derive(Clone, Copy, Debug)]
enum KeepReleaseKind {
    ReleaseOutside,
    EnforceHistoryWindow,
}

fn run_release_keeping_loading_page_case(kind: KeepReleaseKind, load_to_top: bool) {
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

    let terminal = make_mirror_terminal(30, 100, 1024);
    let mut source = ConversationSource::new(PanelId(410), PanelKind::Claude);
    // 28 turns * 4 lines = 112 lines; tail window = 64 lines.
    // When `load_to_top` is true, one older page reaches line 0 (grid top).
    let (tail_window, page_lines) = if load_to_top { (64, 52) } else { (64, 24) };
    source.set_test_paging_limits(tail_window, page_lines, MAX_LOADED_HISTORY_PAGES);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "keep_race", 0, 28);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    let initial_oldest = source.oldest_loaded_line().expect("initial oldest");
    assert!(initial_oldest > 0, "tail must leave older history above");
    let live_end = source.loaded_page_ranges().last().expect("tail range").end_line;
    let gen_before = source.history_generation();
    let older_before = source.older_page_count();
    let ranges_before = source.loaded_page_ranges().to_vec();

    // 1. Start LoadOlder and pause it inside the worker thread.
    gate_next.store(true, Ordering::Release);
    assert_eq!(
        source.request_older_page(&terminal, &worker),
        PageRequestStatus::Scheduled
    );
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("LoadOlder job must start running on worker");

    // 2. While LoadOlder is running, issue a release/window call whose keep
    // range overlaps the page being loaded (`0..live_end` keeps every page).
    let keep_all = LineRange::new(0, live_end);
    let scheduled = match kind {
        KeepReleaseKind::ReleaseOutside => source.release_outside(keep_all, &worker),
        KeepReleaseKind::EnforceHistoryWindow => {
            source.enforce_history_window(keep_all, MAX_LOADED_HISTORY_PAGES, &worker)
        }
    };
    assert!(
        scheduled,
        "release/window call must schedule while LoadOlder is in flight"
    );

    // 3. Unblock LoadOlder and let both jobs complete and settle.
    let _ = release_tx.send(());
    settle(&mut source, &worker);

    // 4. Oracle checks: status and history_view() must agree atomically.
    let label = format!("kind={kind:?}/load_to_top={load_to_top}");
    let view = source
        .history_view()
        .unwrap_or_else(|| panic!("{label}: expected history_view"));
    let ranges_after = source.loaded_page_ranges().to_vec();
    let oldest_after = source.oldest_loaded_line().expect("oldest after");

    let first_block_line = view.document.blocks.first().map_or(u64::MAX, |b| b.id.line());
    assert!(
        first_block_line >= oldest_after && first_block_line < oldest_after + 8,
        "{label}: history_view() first block line {first_block_line} does not match status oldest_loaded_line {oldest_after} (ranges={ranges_after:?}, older_count={})",
        source.older_page_count()
    );
    if oldest_after < initial_oldest {
        assert_eq!(
            source.request_page_containing(first_block_line, &terminal, &worker),
            PageRequestStatus::AlreadyLoaded,
            "{label}: first_block_line {first_block_line} is in loaded_page_ranges"
        );
        assert!(
            source.history_generation() > gen_before,
            "{label}: page set changed ({ranges_before:?} -> {ranges_after:?}) without bumping history_generation ({gen_before} -> {})",
            source.history_generation()
        );
    } else {
        assert_eq!(source.older_page_count(), older_before);
        assert!(source.has_more_history_above());
    }

    if !source.has_more_history_above() {
        assert_eq!(oldest_after, 0);
        assert!(view.document.blocks.iter().any(|b| b.id.line() == 0));
    }

    assert_contiguous_matches_one_shot(&label, AgentKind::Claude, &terminal, &source);
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn release_keeping_loading_page_keeps_status_and_history_view_in_sync() {
    for kind in [KeepReleaseKind::ReleaseOutside, KeepReleaseKind::EnforceHistoryWindow] {
        for load_to_top in [false, true] {
            run_release_keeping_loading_page_case(kind, load_to_top);
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum MidParseInvalidator {
    ReleaseKeepingAll,
    EnforceKeepingAll,
    WidthReflow,
    SourceReset,
}

fn run_mid_parse_invalidation_case(invalidator: MidParseInvalidator) {
    let gate_next = Arc::new(AtomicBool::new(false));
    let gate_flag = Arc::clone(&gate_next);
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let worker = ConversationWorker::with_test_hooks(
        CONVERSATION_WORKER_QUEUE_LIMIT,
        None,
        Some(Arc::new(move |op, _tid| {
            // Gate AFTER Gate 1 (inside `older_page_parse`) and BEFORE Gate 2 (commit).
            if op == "older_page_parse" && gate_flag.swap(false, Ordering::AcqRel) {
                let _ = entered_tx.send(());
                let _ = release_rx
                    .lock()
                    .expect("release_rx")
                    .recv_timeout(Duration::from_secs(5));
            }
        })),
        None,
    );

    let mut terminal = make_mirror_terminal(30, 100, 1024);
    let mut source = ConversationSource::new(PanelId(420), PanelKind::Claude);
    source.set_test_paging_limits(64, 24, MAX_LOADED_HISTORY_PAGES);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "midparse", 0, 32);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    let oldest_before = source.oldest_loaded_line().expect("oldest before");
    let live_end = source.loaded_page_ranges().last().expect("tail").end_line;

    gate_next.store(true, Ordering::Release);
    assert_eq!(
        source.request_older_page(&terminal, &worker),
        PageRequestStatus::Scheduled
    );
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("older_page_parse must start");

    match invalidator {
        MidParseInvalidator::ReleaseKeepingAll => {
            assert!(source.release_outside(LineRange::new(0, live_end), &worker));
        }
        MidParseInvalidator::EnforceKeepingAll => {
            assert!(source.enforce_history_window(LineRange::new(0, live_end), MAX_LOADED_HISTORY_PAGES, &worker));
        }
        MidParseInvalidator::WidthReflow => {
            terminal.resize_test_grid(30, 76);
            clock += CONVERSATION_MIN_BUILD_INTERVAL;
            source.update_at(&terminal, &worker, true, true, clock);
        }
        MidParseInvalidator::SourceReset => {
            source.reset(Some(&worker));
        }
    }

    let _ = release_tx.send(());
    settle(&mut source, &worker);

    match invalidator {
        MidParseInvalidator::SourceReset => {
            assert!(source.history_view().is_none());
            assert!(source.loaded_page_ranges().is_empty());
            assert_eq!(source.older_page_count(), 0);
        }
        MidParseInvalidator::WidthReflow => {
            assert_eq!(source.older_page_count(), 0);
            assert_contiguous_matches_one_shot("midparse_reflow", AgentKind::Claude, &terminal, &source);
        }
        MidParseInvalidator::ReleaseKeepingAll | MidParseInvalidator::EnforceKeepingAll => {
            // Gate 2 refused mutating `PanelPagedState`, so the stale page was
            // never inserted on the worker and UI stays at the pre-load tail.
            assert_eq!(source.older_page_count(), 0);
            assert_eq!(source.oldest_loaded_line(), Some(oldest_before));
            assert!(source.has_more_history_above());
            assert_contiguous_matches_one_shot(
                &format!("midparse_{invalidator:?}"),
                AgentKind::Claude,
                &terminal,
                &source,
            );
        }
    }

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn mid_parse_invalidation_refuses_worker_mutation_before_commit() {
    for invalidator in [
        MidParseInvalidator::ReleaseKeepingAll,
        MidParseInvalidator::EnforceKeepingAll,
        MidParseInvalidator::WidthReflow,
        MidParseInvalidator::SourceReset,
    ] {
        run_mid_parse_invalidation_case(invalidator);
    }
}

fn check_unpolled_load_then_keeping_window() {
    let mut harness = ConversationWorker::new_stepped();
    let terminal = make_mirror_terminal(24, 100, 1024);
    let mut source = ConversationSource::new(PanelId(430), PanelKind::Claude);
    source.set_test_paging_limits(64, 24, MAX_LOADED_HISTORY_PAGES);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "unpolled_a", 0, 32);
    clock += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, clock);
    harness.drain_all();
    source.poll();

    let oldest_before = source.oldest_loaded_line().expect("oldest before");
    let live_end = source.loaded_page_ranges().last().expect("tail").end_line;
    let gen_before = source.history_generation();

    assert_eq!(
        source.request_older_page(&terminal, harness.worker()),
        PageRequestStatus::Scheduled
    );
    // Complete LoadOlder on worker WITHOUT polling UI yet.
    assert!(harness.step_one());
    // UI calls enforce_history_window keeping the just-committed page.
    assert!(source.enforce_history_window(LineRange::new(0, live_end), MAX_LOADED_HISTORY_PAGES, harness.worker()));
    harness.drain_all();
    source.poll();

    let oldest_after = source.oldest_loaded_line().expect("oldest after");
    assert!(oldest_after < oldest_before, "kept page must sync to UI");
    assert!(
        source.history_generation() > gen_before,
        "page set grew from unpolled LoadOlder + keeping EnforceWindow; generation must bump"
    );
    let view = source.history_view().expect("view");
    let first_loaded_block_line = view.document.blocks.first().expect("first block").id.line();
    assert!(first_loaded_block_line < oldest_before);
    assert_eq!(
        source.request_page_containing(first_loaded_block_line, &terminal, harness.worker()),
        PageRequestStatus::AlreadyLoaded
    );
    assert_contiguous_matches_one_shot("unpolled_a", AgentKind::Claude, &terminal, &source);
}

fn check_unpolled_release_then_keeping_window() {
    let mut harness = ConversationWorker::new_stepped();
    let terminal = make_mirror_terminal(30, 100, 1024);
    let mut source = ConversationSource::new(PanelId(431), PanelKind::Claude);
    source.set_test_paging_limits(64, 24, MAX_LOADED_HISTORY_PAGES);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "unpolled_b", 0, 50);
    clock += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, clock);
    harness.drain_all();
    source.poll();

    for _ in 0..4 {
        if source.request_older_page(&terminal, harness.worker()) == PageRequestStatus::Scheduled {
            harness.drain_all();
            source.poll();
        }
    }
    assert!(source.older_page_count() >= 2);
    let tail_range = *source.loaded_page_ranges().last().expect("tail");
    let gen_before = source.history_generation();

    assert!(source.release_outside(tail_range, harness.worker()));
    assert!(harness.step_one()); // ReleaseOutside commits unpolled.
    assert!(source.enforce_history_window(tail_range, MAX_LOADED_HISTORY_PAGES, harness.worker()));
    harness.drain_all();
    source.poll();

    assert_eq!(source.older_page_count(), 0);
    assert!(source.history_generation() > gen_before);
    assert_contiguous_matches_one_shot("unpolled_b", AgentKind::Claude, &terminal, &source);
}

fn check_unpolled_load_plus_tail_then_epoch_bump() {
    let mut harness = ConversationWorker::new_stepped();
    let terminal = make_mirror_terminal(30, 100, 1024);
    let mut source = ConversationSource::new(PanelId(432), PanelKind::Claude);
    source.set_test_paging_limits(64, 24, MAX_LOADED_HISTORY_PAGES);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "unpolled_c", 0, 40);
    clock += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, clock);
    harness.drain_all();
    source.poll();

    let gen_before = source.history_generation();
    let live_end = source.loaded_page_ranges().last().expect("tail").end_line;

    assert_eq!(
        source.request_older_page(&terminal, harness.worker()),
        PageRequestStatus::Scheduled
    );
    assert!(harness.dequeue_next()); // LoadOlder is now in flight.

    feed_synthetic_claude_turns(&terminal, "unpolled_c", 40, 1);
    clock += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, clock);

    // Worker finishes LoadOlder AND TailRefresh before UI polls either.
    assert!(harness.finish_in_flight());
    assert!(harness.step_one());

    // UI bumps page_load_epoch via a keeping EnforceWindow before polling.
    assert!(source.enforce_history_window(
        LineRange::new(0, live_end + 8),
        MAX_LOADED_HISTORY_PAGES,
        harness.worker()
    ));
    harness.drain_all();
    source.poll();

    assert!(
        source.history_generation() > gen_before,
        "page set changed via TailRefresh after dropped LoadOlder; generation must bump"
    );
    assert_contiguous_matches_one_shot("unpolled_c", AgentKind::Claude, &terminal, &source);
}

#[test]
fn unpolled_commit_interleavings_resync_atomically_and_bump_generation() {
    check_unpolled_load_then_keeping_window();
    check_unpolled_release_then_keeping_window();
    check_unpolled_load_plus_tail_then_epoch_bump();
}

#[test]
fn clear_that_moves_from_the_tail_to_a_page_keeps_one_line_and_the_turns_above() {
    let mut harness = ConversationWorker::new_stepped();
    let terminal = make_mirror_terminal(16, 80, 200);
    let mut source = ConversationSource::new(PanelId(433), PanelKind::Claude);
    source.set_test_paging_limits(20, 10, 4);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "pre_clear", 0, 10);
    terminal.feed_test_bytes(b"\r\n");
    feed_lines(
        &terminal,
        &[
            &terminal.clear_row_for_test(),
            " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99",
            " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max",
            "",
        ],
    );
    // Feed enough post-clear turns so the initial tail sees the mark, then
    // stream more turns so the tail slides past it and an older page loads it.
    feed_synthetic_claude_turns(&terminal, "post_clear", 0, 3);
    clock += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, clock);
    harness.drain_all();
    source.poll();

    feed_synthetic_claude_turns(&terminal, "post_clear", 3, 5);
    clock += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, clock);
    harness.drain_all();
    source.poll();

    let mut loads = 0usize;
    while source.has_more_history_above() {
        assert_eq!(
            source.request_older_page(&terminal, harness.worker()),
            PageRequestStatus::Scheduled
        );
        harness.drain_all();
        source.poll();
        loads += 1;
        assert!(loads <= 20, "paging across a clear must terminate");
        assert_contiguous_matches_one_shot(&format!("clear_split_{loads}"), AgentKind::Claude, &terminal, &source);
    }

    let view = source.history_view().expect("final view");
    let clear_at: Vec<usize> = (0..view.document.blocks.len())
        .filter(|&index| view.document.blocks[index].is_clear_divider())
        .collect();
    assert_eq!(clear_at.len(), 1);
    let (above, below) = view.document.blocks.split_at(clear_at[0]);
    let has = |blocks: &[horizon_conversation::Block], text: &str| {
        blocks.iter().any(|block| format!("{:?}", block.body).contains(text))
    };
    assert!(has(above, "pre_clear turn 0000") && has(above, "pre_clear turn 0009"));
    assert!(has(below, "post_clear turn 0000") && !has(below, "pre_clear"));
}

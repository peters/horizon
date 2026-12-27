//! Focused invariant and lifecycle tests for `ConversationSource` paging
//! (I1 through I5, F8, F14, and U8 Option B). All tests use a stepped clock and
//! condvar synchronization (`wait_until_idle`) with zero sleeps.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use horizon_conversation::reader::{ReaderLimits, TerminalLines};
use horizon_conversation::{
    AgentKind, CONVERSATION_HISTORY_PAGE_LINES, DocumentLimits, MAX_LOADED_HISTORY_PAGES, document,
};
use horizon_sync_protocol::{EnvelopePayload, SyncEnvelope, conversation_full_chunks_from_document, encode_envelope};

use super::super::extract::convert_history_rows_to_lines;
use super::super::grid_copy::FlatRowBuffer;
use super::super::{
    CONVERSATION_MAX_SNAPSHOT_ROWS, CONVERSATION_MIN_BUILD_INTERVAL, CONVERSATION_WORKER_QUEUE_LIMIT,
    ConversationFallback, ConversationSource, ConversationWorker, HistoryGenerationChangeReason, PageRequestStatus,
    conversation_lock_row_budget,
};
use super::{feed_lines, make_mirror_terminal};
use crate::panel::{PANEL_SCROLLBACK_LIMIT, PanelId, PanelKind};
use crate::terminal::{Terminal, is_trailing_blank_cell};

pub(super) fn settle(source: &mut ConversationSource, worker: &ConversationWorker) {
    assert!(
        worker.wait_until_idle(Duration::from_secs(5)),
        "conversation worker must settle"
    );
    source.poll();
}

pub(super) fn step_update_and_settle(
    source: &mut ConversationSource,
    terminal: &Terminal,
    worker: &ConversationWorker,
    clock: &mut Instant,
) {
    *clock += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(terminal, worker, true, true, *clock);
    settle(source, worker);
}

pub(super) fn push_claude_turn_lines(out: &mut Vec<String>, label: &str, idx: usize) {
    out.push(format!("❯ Check tide-pool {label} turn {idx:04}"));
    out.push(String::new());
    out.push(format!("● Verified **station_{label}_{idx:04}** nominal."));
    out.push(String::new());
}

pub(super) fn feed_synthetic_claude_turns(terminal: &Terminal, label: &str, start: usize, count: usize) {
    let mut raw = Vec::with_capacity(count * 4);
    for i in start..start + count {
        push_claude_turn_lines(&mut raw, label, i);
    }
    let refs: Vec<&str> = raw.iter().map(String::as_str).collect();
    if terminal.content_generation() > 0 {
        terminal.feed_test_bytes(b"\r\n");
    }
    feed_lines(terminal, &refs);
}

pub(super) fn extract_full_terminal_lines_oracle(terminal: &Terminal, live_end_line: u64) -> TerminalLines {
    use alacritty_terminal::grid::Dimensions as _;
    use alacritty_terminal::index::{Column, Line};
    use alacritty_terminal::term::cell::Flags as CellFlags;

    let cached_rows = terminal.with_term_lock(|term| {
        let grid = term.grid();
        let hist = grid.history_size();
        let screen_lines = grid.screen_lines();
        let cols = grid.columns();

        let mut last_non_blank_screen: Option<usize> = None;
        for row_idx in (0..screen_lines).rev() {
            let row = &grid[Line(i32::try_from(row_idx).expect("screen row fits i32"))];
            let has_content = (0..cols).any(|c| !is_trailing_blank_cell(&row[Column(c)]));
            if has_content {
                last_non_blank_screen = Some(row_idx);
                break;
            }
        }
        let active_screen = last_non_blank_screen.map_or(0, |idx| idx + 1);
        let mut flat = FlatRowBuffer::with_capacity(hist + active_screen, cols);

        // Push rows in reverse-chronological order so `into_rows_chronological`
        // unpacks them in ascending chronological order.
        for row_idx in (0..active_screen).rev() {
            let row = &grid[Line(i32::try_from(row_idx).expect("screen row fits i32"))];
            let wrapped =
                row_idx + 1 < active_screen && cols > 0 && row[Column(cols - 1)].flags.contains(CellFlags::WRAPLINE);
            let end = if wrapped {
                cols
            } else {
                let mut e = cols;
                while e > 0 && is_trailing_blank_cell(&row[Column(e - 1)]) {
                    e -= 1;
                }
                e
            };
            flat.push_row(row, end, wrapped);
        }

        for idx in 1..=hist {
            let line = Line(-i32::try_from(idx).expect("hist row fits i32"));
            let row = &grid[line];
            let wrapped = cols > 0 && row[Column(cols - 1)].flags.contains(CellFlags::WRAPLINE);
            let end = if wrapped {
                cols
            } else {
                let mut e = cols;
                while e > 0 && is_trailing_blank_cell(&row[Column(e - 1)]) {
                    e -= 1;
                }
                e
            };
            flat.push_row(row, end, wrapped);
        }

        flat.into_rows_chronological()
    });

    let (lines, _) = convert_history_rows_to_lines(&cached_rows, 0);
    let base_line = live_end_line.saturating_sub(lines.len() as u64);
    TerminalLines { base_line, lines }
}

pub(super) fn assert_contiguous_matches_one_shot(
    label: &str,
    kind: AgentKind,
    terminal: &Terminal,
    source: &ConversationSource,
) {
    let view = source
        .history_view()
        .unwrap_or_else(|| panic!("{label}: expected history_view"));
    let doc = &view.document;
    assert_eq!(doc.validate(), Ok(()), "{label}: history_view failed validate()");
    for pair in doc.blocks.windows(2) {
        assert!(
            pair[0].id < pair[1].id,
            "{label}: non-ascending BlockIds {:?} then {:?}",
            pair[0].id,
            pair[1].id
        );
    }

    let ranges = source.loaded_page_ranges();
    assert!(!ranges.is_empty(), "{label}: loaded_page_ranges must be non-empty");
    let contiguous = ranges.windows(2).all(|w| w[0].end_line == w[1].start_line);
    let oldest = ranges[0].start_line;
    let live_end = ranges[ranges.len() - 1].end_line;
    if !contiguous || live_end.saturating_sub(oldest) > ReaderLimits::MAX_PARSED_LINES as u64 {
        return;
    }

    let mut full = extract_full_terminal_lines_oracle(terminal, live_end);
    if source.has_dropped_rows()
        && let Some(first) = full.lines.first_mut()
    {
        first.mark_preceded();
    }
    assert!(
        oldest >= full.base_line,
        "{label}: oldest_loaded_line {oldest} < oracle base_line {}",
        full.base_line
    );
    let start_idx = usize::try_from(oldest - full.base_line).expect("start_idx");
    let slice = TerminalLines {
        base_line: oldest,
        lines: full.lines[start_idx..].to_vec(),
    };
    let expected = document::build(kind, &slice, None);
    assert_eq!(doc.blocks, expected.blocks, "{label}: blocks diverged from one-shot");
    assert_eq!(
        doc.has_conversation_form, expected.has_conversation_form,
        "{label}: has_conversation_form diverged"
    );
    assert_eq!(doc.status, expected.status, "{label}: status diverged");
    assert_eq!(
        doc.permission_prompt, expected.permission_prompt,
        "{label}: permission_prompt diverged"
    );
    assert_eq!(
        doc.agent_sent_files, expected.agent_sent_files,
        "{label}: agent_sent_files diverged"
    );
}

#[test]
fn i2_lock_budget_and_worker_thread_isolation_hold_for_every_paging_op() {
    let ui_tid = std::thread::current().id();
    let op_tids: Arc<Mutex<HashMap<&'static str, Vec<ThreadId>>>> = Arc::new(Mutex::new(HashMap::new()));
    let op_tids_hook = Arc::clone(&op_tids);

    let worker = ConversationWorker::with_test_hooks(
        CONVERSATION_WORKER_QUEUE_LIMIT,
        None,
        Some(Arc::new(move |op, tid| {
            op_tids_hook.lock().expect("op_tids").entry(op).or_default().push(tid);
        })),
        None,
    );

    let terminal = make_mirror_terminal(40, 120, PANEL_SCROLLBACK_LIMIT);
    let mut source = ConversationSource::new(PanelId(101), PanelKind::Claude);
    source.set_test_paging_limits(64, 32, 4);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "iso", 0, 60);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    let budget = conversation_lock_row_budget(120);
    assert!(source.last_tail_lock_rows_read() <= budget && budget <= CONVERSATION_MAX_SNAPSHOT_ROWS);
    assert!(source.has_more_history_above());

    for _ in 0..4 {
        if !source.has_more_history_above() {
            break;
        }
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled
        );
        assert!(source.last_page_lock_rows_read() <= budget);
        settle(&mut source, &worker);
    }

    assert!(source.older_page_count() >= 2);
    let keep = source.loaded_page_ranges().last().copied().expect("tail range");
    assert!(source.release_outside(keep, &worker));
    settle(&mut source, &worker);
    assert_eq!(source.older_page_count(), 0);

    let recorded = op_tids.lock().expect("op_tids");
    for required_op in [
        "tail_incremental_build",
        "tail_parse",
        "older_page_parse",
        "check_page_join",
        "insert_older_page",
        "enforce_window",
        "compose_document",
    ] {
        let tids = recorded
            .get(required_op)
            .unwrap_or_else(|| panic!("expected worker op '{required_op}' to run"));
        assert!(!tids.is_empty(), "op '{required_op}' count must be > 0");
        assert!(
            tids.iter().all(|&tid| tid != ui_tid),
            "op '{required_op}' ran on UI thread!"
        );
    }

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn i2_lock_row_budget_holds_across_widths_with_24k_wrapped_history() {
    let worker = ConversationWorker::new();
    let pad = "tide-pool-kelp-granite-swell-".repeat(12);
    let mut payload = String::with_capacity(7_000 * 400);
    for i in 0..7_000usize {
        if i > 0 {
            payload.push_str("\r\n");
        }
        if i % 2 == 0 {
            let _ = write!(payload, "❯ Prompt {i:05} {pad}");
        } else {
            let _ = write!(payload, "● Answer {i:05} {pad}");
        }
    }

    for cols in [60u16, 80, 120, 200] {
        let terminal = make_mirror_terminal(40, cols, PANEL_SCROLLBACK_LIMIT);
        terminal.feed_test_bytes(payload.as_bytes());
        let mut source = ConversationSource::new(PanelId(u64::from(cols)), PanelKind::Claude);
        let mut clock = Instant::now();
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

        let budget = conversation_lock_row_budget(usize::from(cols));
        assert!(
            source.last_tail_lock_rows_read() <= budget,
            "cols={cols}: tail lock rows {} > budget {budget}",
            source.last_tail_lock_rows_read()
        );
        assert!(source.has_more_history_above(), "cols={cols}: expected older history");
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled
        );
        assert!(
            source.last_page_lock_rows_read() <= budget,
            "cols={cols}: page lock rows {} > budget {budget}",
            source.last_page_lock_rows_read()
        );
        assert!(
            source.last_page_lock_rows_read() <= CONVERSATION_MAX_SNAPSHOT_ROWS,
            "cols={cols}: page lock rows exceeded global cap"
        );
        settle(&mut source, &worker);
    }

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

/// A view can wait for an older page, so the end of a request without a page needs a frame.
#[test]
fn a_page_request_that_gives_no_page_asks_for_a_repaint() {
    let repaints = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hook = Arc::clone(&repaints);
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(30, 100, 1024);
    let mut source = ConversationSource::new(PanelId(203), PanelKind::Claude).with_repaint_hook(Arc::new(move || {
        hook.fetch_add(1, Ordering::AcqRel);
    }));
    source.set_test_paging_limits(96, 24, 8);
    let mut clock = Instant::now();
    feed_synthetic_claude_turns(&terminal, "idle", 0, 50);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    worker.cancel_panel(PanelId(203));
    let before = repaints.load(Ordering::Acquire);
    assert_eq!(
        source.request_older_page(&terminal, &worker),
        PageRequestStatus::Scheduled
    );
    settle(&mut source, &worker);
    assert_eq!(source.older_page_count(), 0);
    assert_eq!(repaints.load(Ordering::Acquire), before + 1);
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn f8_wait_until_idle_reports_not_idle_while_page_job_or_repaint_in_flight() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let (repaint_entered_tx, repaint_entered_rx) = mpsc::channel();
    let (repaint_release_tx, repaint_release_rx) = mpsc::channel::<()>();
    let repaint_release_rx = Arc::new(Mutex::new(repaint_release_rx));
    let gate_next_repaint = Arc::new(AtomicBool::new(false));
    let gate_flag = Arc::clone(&gate_next_repaint);

    let worker = ConversationWorker::with_test_hooks(
        CONVERSATION_WORKER_QUEUE_LIMIT,
        None,
        None,
        Some(Arc::new(move |_panel_id, job_id| {
            let _ = entered_tx.send(job_id);
            let _ = release_rx
                .lock()
                .expect("release_rx")
                .recv_timeout(Duration::from_secs(5));
        })),
    );

    let terminal = make_mirror_terminal(30, 100, 1024);
    let mut source = ConversationSource::new(PanelId(202), PanelKind::Claude).with_repaint_hook(Arc::new(move || {
        if gate_flag.swap(false, Ordering::AcqRel) {
            let _ = repaint_entered_tx.send(());
            let _ = repaint_release_rx
                .lock()
                .expect("repaint_release_rx")
                .recv_timeout(Duration::from_secs(5));
        }
    }));
    source.set_test_paging_limits(96, 24, 8);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "idle", 0, 50);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    gate_next_repaint.store(true, Ordering::Release);
    assert_eq!(
        source.request_older_page(&terminal, &worker),
        PageRequestStatus::Scheduled
    );
    assert!(source.is_page_job_in_flight());
    assert!(!source.is_settled(&terminal));

    // Wait until worker is inside the page job.
    let job_id = entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("page job must start");
    assert!(job_id >= 1);

    // Calling thread remains responsive and wait_until_idle MUST report false.
    assert!(
        !worker.wait_until_idle(Duration::from_millis(20)),
        "F8: wait_until_idle must report NOT idle while page job executes"
    );
    assert_eq!(
        source.request_older_page(&terminal, &worker),
        PageRequestStatus::InFlight
    );
    source.poll();
    assert!(source.is_page_job_in_flight());

    // Unblock page job body; worker should still report NOT idle during trailing repaint hook.
    let _ = release_tx.send(());
    repaint_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("trailing repaint hook must run");
    assert!(
        !worker.wait_until_idle(Duration::from_millis(20)),
        "F8: wait_until_idle must report NOT idle during page job repaint hook"
    );

    // Release repaint hook -> worker becomes idle and source settles cleanly.
    let _ = repaint_release_tx.send(());
    settle(&mut source, &worker);
    assert!(!source.is_page_job_in_flight());
    assert!(source.is_settled(&terminal));
    assert_eq!(source.older_page_count(), 1);

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn worker_shutdown_with_page_job_in_flight_exits_cleanly() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let worker = ConversationWorker::with_test_hooks(
        CONVERSATION_WORKER_QUEUE_LIMIT,
        None,
        None,
        Some(Arc::new(move |_panel_id, _job_id| {
            let _ = entered_tx.send(());
            let _ = release_rx
                .lock()
                .expect("release_rx")
                .recv_timeout(Duration::from_secs(5));
        })),
    );

    let terminal = make_mirror_terminal(30, 100, 1024);
    let mut source = ConversationSource::new(PanelId(203), PanelKind::Claude);
    source.set_test_paging_limits(40, 20, 8);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "shut", 0, 25);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    assert_eq!(
        source.request_older_page(&terminal, &worker),
        PageRequestStatus::Scheduled
    );
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("page job started");

    // Signal shutdown while page job is executing, then unblock the hook.
    worker.shutdown();
    let _ = release_tx.send(());
    assert!(
        worker.shutdown_and_wait(Duration::from_secs(2)),
        "worker must exit promptly after shutdown with page job in flight"
    );
    assert!(!worker.is_running());

    // Subsequent page requests on a shut-down worker fail cleanly without hanging.
    source.poll();
    let _ = source.request_older_page(&terminal, &worker);
}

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

fn verify_row_only_resizes_preserve_pages(
    terminal: &mut Terminal,
    source: &mut ConversationSource,
    worker: &ConversationWorker,
    clock: &mut Instant,
    pages_before: usize,
    ids_before: &[u64],
    gen_before: u64,
) {
    for rows in [24u16, 60, 40] {
        terminal.resize_test_grid(rows, 120);
        step_update_and_settle(source, terminal, worker, clock);
        assert_eq!(
            source.older_page_count(),
            pages_before,
            "row-only resize to {rows} must keep loaded older pages"
        );
        let ids_after: Vec<u64> = source
            .history_view()
            .expect("view")
            .document
            .blocks
            .iter()
            .map(|b| b.id.line())
            .collect();
        assert_eq!(
            ids_after, ids_before,
            "row-only resize to {rows} must preserve BlockIds"
        );
        assert_eq!(source.history_generation(), gen_before);
        assert_contiguous_matches_one_shot("row_resize", AgentKind::Claude, terminal, source);
    }
}

fn verify_width_reflow_and_restart_transitions(
    terminal: &mut Terminal,
    source: &mut ConversationSource,
    worker: &ConversationWorker,
    clock: &mut Instant,
    anchor_before_reflow: u64,
) {
    let gen_before_reflow = source.history_generation();
    terminal.resize_test_grid(40, 96);
    step_update_and_settle(source, terminal, worker, clock);
    assert!(source.history_generation() > gen_before_reflow);
    assert_eq!(
        source.older_page_count(),
        0,
        "U8 Option B: width reflow must drop loaded older pages"
    );
    let change = source
        .last_history_generation_change()
        .expect("expected generation change on width reflow");
    assert_eq!(change.reason, HistoryGenerationChangeReason::WidthReflow);
    assert!(
        change.coordinates_preserved,
        "matched reanchor must report coordinates_preserved == true"
    );
    assert_eq!(
        source.history_view().expect("post-reflow view").document.blocks,
        source.current().expect("post-reflow tail").blocks,
        "U8 stated limit: view returns to post-resize tail on width change"
    );

    let mut reload_steps = 0usize;
    loop {
        match source.request_page_containing(anchor_before_reflow, terminal, worker) {
            PageRequestStatus::Scheduled => {
                settle(source, worker);
                reload_steps += 1;
                assert!(reload_steps <= 16, "bounded reload toward saved anchor");
            }
            PageRequestStatus::AlreadyLoaded | PageRequestStatus::NotLoaded => break,
            other => panic!("unexpected reload status: {other:?}"),
        }
    }
    assert_contiguous_matches_one_shot("after_reflow_reload", AgentKind::Claude, terminal, source);

    let gen_before_miss = source.history_generation();
    terminal.feed_test_bytes(b"\x1bc\x1b[3J");
    feed_synthetic_claude_turns(terminal, "reflow_miss", 0, 12);
    terminal.resize_test_grid(40, 84);
    step_update_and_settle(source, terminal, worker, clock);
    assert!(source.history_generation() > gen_before_miss);
    assert_eq!(source.older_page_count(), 0);
    let miss_change = source.last_history_generation_change().expect("anchor-miss change");
    assert_eq!(miss_change.reason, HistoryGenerationChangeReason::WidthReflow);
    assert!(!miss_change.coordinates_preserved);

    let gen_before_wipe = source.history_generation();
    terminal.feed_test_bytes(b"\x1bc\x1b[3J");
    feed_synthetic_claude_turns(terminal, "fresh", 0, 5);
    step_update_and_settle(source, terminal, worker, clock);
    assert!(source.history_generation() > gen_before_wipe);
    assert_eq!(source.older_page_count(), 0);
    let restart_change = source
        .last_history_generation_change()
        .expect("MonotonicRestart change");
    assert_eq!(restart_change.reason, HistoryGenerationChangeReason::MonotonicRestart);
    assert!(!restart_change.coordinates_preserved);
}

#[test]
fn u8_width_reflow_drops_older_pages_reports_coordinates_and_row_resize_and_cap_eviction_keep_them() {
    let worker = ConversationWorker::new();
    let mut terminal = make_mirror_terminal(40, 120, 400);
    let mut source = ConversationSource::new(PanelId(401), PanelKind::Claude);
    source.set_test_paging_limits(48, 24, 16);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "u8", 0, 50);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    while source.has_more_history_above() {
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled
        );
        settle(&mut source, &worker);
    }
    let pages_before_row_resize = source.older_page_count();
    assert!(pages_before_row_resize >= 3);
    let ids_before_row_resize: Vec<u64> = source
        .history_view()
        .expect("view")
        .document
        .blocks
        .iter()
        .map(|b| b.id.line())
        .collect();
    let gen_before_row_resize = source.history_generation();

    verify_row_only_resizes_preserve_pages(
        &mut terminal,
        &mut source,
        &worker,
        &mut clock,
        pages_before_row_resize,
        &ids_before_row_resize,
        gen_before_row_resize,
    );

    let saved_mid_block_id = ids_before_row_resize[ids_before_row_resize.len() / 2];
    for batch in 0..14usize {
        feed_synthetic_claude_turns(&terminal, "cap", 50 + batch * 5, 5);
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    }
    assert!(
        source.older_page_count() >= 1,
        "surviving older pages must stay loaded across scrollback cap eviction"
    );
    assert_contiguous_matches_one_shot("cap_eviction", AgentKind::Claude, &terminal, &source);

    if source.has_more_history_above() {
        let _ = source.request_older_page(&terminal, &worker);
        settle(&mut source, &worker);
    }
    assert!(source.older_page_count() >= 1);
    let anchor_before_reflow = source
        .history_view()
        .expect("view")
        .document
        .blocks
        .iter()
        .find(|b| b.id.line() >= saved_mid_block_id)
        .map_or(saved_mid_block_id, |b| b.id.line());

    verify_width_reflow_and_restart_transitions(&mut terminal, &mut source, &worker, &mut clock, anchor_before_reflow);
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn i4_current_tail_and_serialized_full_chunks_are_identical_with_and_without_older_pages_loaded() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(40, 120, PANEL_SCROLLBACK_LIMIT);
    let mut source = ConversationSource::new(PanelId(501), PanelKind::Claude);
    let mut clock = Instant::now();

    // 700 turns * 4 lines = 2,800 logical lines (> 2,000-line production tail window).
    feed_synthetic_claude_turns(&terminal, "i4", 0, 700);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(source.older_page_count(), 0);
    assert!(source.has_more_history_above());

    let current_without = source.current().expect("tail doc without pages");
    let source_bytes_without: Vec<Vec<u8>> =
        conversation_full_chunks_from_document("node-home", "p-i4", 1, 77, current_without.as_ref())
            .expect("full chunks")
            .into_iter()
            .map(|chunk| {
                encode_envelope(&SyncEnvelope {
                    payload: Some(EnvelopePayload::ConversationFull(chunk)),
                })
                .expect("encode chunk")
            })
            .collect();

    // Load EVERY older page onto ConversationSource.
    while source.has_more_history_above() {
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled
        );
        settle(&mut source, &worker);
    }
    assert!(source.older_page_count() >= 1);
    let history_with = source.history_view().expect("history view with pages");
    assert!(
        history_with.document.blocks.len() > current_without.blocks.len(),
        "history_view must include older turns beyond the tail"
    );

    // I4: current() is unchanged, and serialized full chunks are byte-for-byte identical.
    let current_with = source.current().expect("tail doc with pages");
    assert_eq!(
        *current_with, *current_without,
        "I4: current() must remain the live tail"
    );

    let source_bytes_with: Vec<Vec<u8>> =
        conversation_full_chunks_from_document("node-home", "p-i4", 1, 77, current_with.as_ref())
            .expect("full chunks")
            .into_iter()
            .map(|chunk| {
                encode_envelope(&SyncEnvelope {
                    payload: Some(EnvelopePayload::ConversationFull(chunk)),
                })
                .expect("encode chunk")
            })
            .collect();

    assert_eq!(
        source_bytes_without, source_bytes_with,
        "I4: serialized bytes from current() changed when older pages were loaded"
    );

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

fn feed_24k_synthetic_session(terminal: &Terminal) {
    let mut payload = String::with_capacity(24_000 * 56);
    for t in 0..6_000usize {
        if t > 0 {
            payload.push_str("\r\n");
        }
        let _ = write!(payload, "❯ Turn {t:05} tide-pool\r\n\r\n● Station {t:05} ok.\r\n");
    }
    terminal.feed_test_bytes(payload.as_bytes());
}

#[test]
fn i5_memory_bound_24k_lines_reaches_top_and_bounds_resident_pages_and_reloads_gaps() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(40, 120, PANEL_SCROLLBACK_LIMIT);
    let mut source = ConversationSource::new(PanelId(601), PanelKind::Claude);
    let mut clock = Instant::now();

    feed_24k_synthetic_session(&terminal);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    let budget = conversation_lock_row_budget(120);
    let initial_tail_range = source.loaded_page_ranges().last().copied().expect("tail range");
    let mut max_resident = 0usize;
    let mut loads = 0usize;
    let mut prev_oldest = source.oldest_loaded_line().expect("oldest");
    let mut prev_key = source.history_view_key();

    while source.has_more_history_above() {
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled
        );
        assert!(source.last_page_lock_rows_read() <= budget);
        settle(&mut source, &worker);
        loads += 1;
        assert!(loads <= 80, "must reach top within ~45 bounded 512-line pages");

        let count = source.older_page_count();
        max_resident = max_resident.max(count);
        assert!(
            count <= MAX_LOADED_HISTORY_PAGES,
            "I5: resident older pages {count} exceeded cap"
        );

        let oldest = source.oldest_loaded_line().expect("oldest");
        assert!(oldest <= prev_oldest, "paging upward must move toward line 0");
        prev_oldest = oldest;

        let ranges = source.loaded_page_ranges();
        assert!(
            ranges.last().is_some_and(|r| {
                r.end_line == initial_tail_range.end_line && r.start_line >= initial_tail_range.start_line
            }),
            "I5: tail must never be released"
        );
        assert!(source.current().is_some());

        let key = source.history_view_key();
        assert!(key.history_generation >= prev_key.history_generation);
        prev_key = key;

        let view = source.history_view().expect("history view");
        assert!(view.document.blocks.windows(2).all(|w| w[0].id < w[1].id));
        if view.document.blocks.len() <= DocumentLimits::MAX_BLOCKS {
            assert_eq!(view.document.validate(), Ok(()));
        }
        assert_eq!(view.document.revision, view.key.tail_revision);
    }

    assert!(
        loads >= 35,
        "expected >= 35 {CONVERSATION_HISTORY_PAGE_LINES}-line page loads, got {loads}"
    );
    assert_eq!(max_resident, MAX_LOADED_HISTORY_PAGES);
    assert!(!source.has_more_history_above());
    assert_eq!(source.oldest_loaded_line(), Some(0));

    let top_view = source.history_view().expect("top view");
    assert!(format!("{:?}", top_view.document.blocks[0].body).contains("Turn 00000"));

    assert_eq!(
        source.request_page_containing(12_000, &terminal, &worker),
        PageRequestStatus::Scheduled
    );
    settle(&mut source, &worker);
    assert!(source.older_page_count() <= MAX_LOADED_HISTORY_PAGES);

    assert!(source.release_outside(initial_tail_range, &worker));
    settle(&mut source, &worker);
    assert_eq!(source.older_page_count(), 0);
    assert!(source.has_more_history_above());
    assert_eq!(
        source.request_page_containing(initial_tail_range.start_line + 1, &terminal, &worker),
        PageRequestStatus::AlreadyLoaded
    );
    assert_eq!(
        source.request_page_containing(u64::MAX, &terminal, &worker),
        PageRequestStatus::NotLoaded
    );

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn alternate_screen_hides_history_view_and_blocks_paging_until_leave() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(30, 100, 1024);
    let mut source = ConversationSource::new(PanelId(701), PanelKind::Claude);
    source.set_test_paging_limits(96, 24, 8);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "alt", 0, 50);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(
        source.request_older_page(&terminal, &worker),
        PageRequestStatus::Scheduled
    );
    settle(&mut source, &worker);
    assert_eq!(source.older_page_count(), 1);
    assert!(source.history_view().is_some());

    // Enter alternate screen.
    terminal.feed_test_bytes(b"\x1b[?1049hfullscreen editor");
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(source.fallback_reason(), Some(ConversationFallback::AlternateScreen));
    assert!(source.history_view().is_none());
    assert!(!source.has_more_history_above());
    assert_eq!(
        source.request_older_page(&terminal, &worker),
        PageRequestStatus::NoMoreHistory
    );

    // Leave alternate screen -> resumes with previously loaded history intact.
    terminal.feed_test_bytes(b"\x1b[?1049l");
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(source.fallback_reason(), None);
    assert!(source.history_view().is_some());
    assert_contiguous_matches_one_shot("after_alt_leave", AgentKind::Claude, &terminal, &source);

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

mod clear_line;
mod rows_and_burst;

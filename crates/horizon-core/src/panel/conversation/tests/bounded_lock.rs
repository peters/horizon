use std::fmt::Write as _;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::term::{self, Term};
use alacritty_terminal::vte::ansi;
use horizon_conversation::{AgentKind, BlockBody, document};

use super::super::grid_copy::copy_bounded_grid_from_term;
use super::super::{
    CONVERSATION_MAX_SNAPSHOT_ROWS, CONVERSATION_PARSE_WINDOW, ConversationScrollTracker, conversation_lock_row_budget,
    extract_grid_snapshot_from_term,
};
use super::SimpleDims;
use crate::panel::PANEL_SCROLLBACK_LIMIT;

fn make_max_history_wrapped_term() -> (Term<alacritty_terminal::event::VoidListener>, ansi::Processor, usize) {
    let mut term = Term::new(
        term::Config {
            scrolling_history: PANEL_SCROLLBACK_LIMIT,
            ..term::Config::default()
        },
        &SimpleDims { rows: 50, cols: 200 },
        alacritty_terminal::event::VoidListener,
    );
    let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();

    // Each logical line is ~460 chars -> 3 wrapped rows at 200 cols, so 8,500
    // logical lines fill all 24,000 history rows with mostly wrapped lines.
    let total_logical = 8_500usize;
    let pad = "tide-pool-kelp-granite-swell-".repeat(15);
    let mut payload = String::with_capacity(total_logical * 480);
    for i in 0..total_logical {
        if i > 0 {
            payload.push_str("\r\n");
        }
        let _ = write!(payload, "\x1b[38;5;{}mline-{i:05} {pad}end-{i:05}\x1b[0m", i % 256);
    }
    parser.advance(&mut term, payload.as_bytes());
    assert_eq!(
        term.grid().history_size(),
        PANEL_SCROLLBACK_LIMIT,
        "term must be at full PANEL_SCROLLBACK_LIMIT history"
    );
    (term, parser, total_logical)
}

fn assert_resize_sequence_bounded(
    term: &mut Term<alacritty_terminal::event::VoidListener>,
    tracker: &mut ConversationScrollTracker,
    widths: &[usize],
    marker: &str,
    expected_abs_id: u64,
    label: &str,
) {
    for &cols in widths {
        term.resize(SimpleDims { rows: 50, cols });
        let snap = extract_grid_snapshot_from_term(term, tracker).into_terminal_lines();
        let budget = conversation_lock_row_budget(cols);
        assert!(
            tracker.last_lock_rows_read() <= budget && budget <= CONVERSATION_MAX_SNAPSHOT_ROWS,
            "{label} to {cols} read {} rows, exceeding budget {budget}",
            tracker.last_lock_rows_read(),
        );
        let pos = snap
            .lines
            .iter()
            .position(|l| l.text.starts_with(marker))
            .expect("tracked marker present after resize");
        assert_eq!(
            snap.base_line + pos as u64,
            expected_abs_id,
            "absolute line ID drifted during {label} at {cols} cols"
        );
    }
}

#[test]
fn max_history_24k_x_200_rows_read_under_lock_stays_bounded_for_every_operation() {
    let (mut term, mut parser, total_logical) = make_max_history_wrapped_term();
    let mut tracker = ConversationScrollTracker::default();

    // 1. Initial snapshot at full 24,000-row wrapped history.
    let initial = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert!(
        tracker.last_lock_rows_read() <= CONVERSATION_MAX_SNAPSHOT_ROWS,
        "initial read {} rows, exceeding {}",
        tracker.last_lock_rows_read(),
        CONVERSATION_MAX_SNAPSHOT_ROWS
    );
    let last_marker = format!("line-{:05}", total_logical - 1);
    let initial_pos = initial
        .lines
        .iter()
        .position(|l| l.text.starts_with(&last_marker))
        .expect("newest wrapped line present");
    let tracked_abs_id = initial.base_line + initial_pos as u64;

    // 2. Steady output (5 new wrapped lines).
    let pad = "steady-stream-content-".repeat(16);
    for i in 0..5usize {
        let idx = total_logical + i;
        let line = format!("\r\nline-{idx:05} {pad}end-{idx:05}");
        parser.advance(&mut term, line.as_bytes());
        let snap = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
        assert!(tracker.last_lock_rows_read() <= CONVERSATION_MAX_SNAPSHOT_ROWS);
        let pos = snap
            .lines
            .iter()
            .position(|l| l.text.starts_with(&last_marker))
            .expect("tracked marker still in window");
        assert_eq!(snap.base_line + pos as u64, tracked_abs_id);
    }

    // 3. Column resize in both directions (200 -> 80 -> 200).
    assert_resize_sequence_bounded(
        &mut term,
        &mut tracker,
        &[80, 200],
        &last_marker,
        tracked_abs_id,
        "resize",
    );

    // 4. Repeated resize steps as in a drag (20 distinct steps narrowing and widening).
    let drag_widths = [
        192, 184, 176, 168, 160, 152, 144, 136, 128, 120, 112, 104, 96, 110, 124, 138, 154, 170, 186, 200,
    ];
    assert_eq!(drag_widths.len(), 20);
    assert_resize_sequence_bounded(
        &mut term,
        &mut tracker,
        &drag_widths,
        &last_marker,
        tracked_abs_id,
        "drag step",
    );

    // 5. Alternate screen enter (0 rows read) and leave.
    parser.advance(&mut term, b"\x1b[?1049hfullscreen overlay");
    let alt_snap = extract_grid_snapshot_from_term(&term, &mut tracker);
    assert!(alt_snap.is_alternate_screen());
    assert_eq!(
        tracker.last_lock_rows_read(),
        0,
        "alternate screen must read 0 grid rows"
    );
    parser.advance(&mut term, b"\x1b[?1049l");
    let after_alt = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert!(tracker.last_lock_rows_read() <= CONVERSATION_MAX_SNAPSHOT_ROWS);
    let pos = after_alt
        .lines
        .iter()
        .position(|l| l.text.starts_with(&last_marker))
        .expect("tracked marker restored after leaving alt screen");
    assert_eq!(after_alt.base_line + pos as u64, tracked_abs_id);

    // 6. Clear viewport only (CSI 2 J).
    parser.advance(&mut term, b"\x1b[2J\x1b[Hafter clear");
    let _ = extract_grid_snapshot_from_term(&term, &mut tracker);
    assert!(
        tracker.last_lock_rows_read() <= CONVERSATION_MAX_SNAPSHOT_ROWS,
        "clear viewport read {} rows",
        tracker.last_lock_rows_read()
    );

    // 7. Terminal reset + clear scrollback (ESC c + CSI 3 J).
    let pre_reset_base = after_alt.base_line;
    parser.advance(&mut term, b"\x1bc\x1b[3Jfresh after reset");
    let after_reset = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert!(
        tracker.last_lock_rows_read() <= CONVERSATION_MAX_SNAPSHOT_ROWS,
        "reset read {} rows",
        tracker.last_lock_rows_read()
    );
    assert!(
        after_reset.base_line > pre_reset_base,
        "reset must advance base_line monotonically"
    );
    assert_eq!(after_reset.lines[0].text, "fresh after reset");
}

#[test]
fn max_history_24k_x_200_column_resize_lock_hold_time_meets_budget() {
    const SAMPLES: usize = 5;

    let (mut term, _, _) = make_max_history_wrapped_term();
    let mut tracker = ConversationScrollTracker::default();
    let _ = extract_grid_snapshot_from_term(&term, &mut tracker);

    // Alternating widths near 200 cols exercise the worst-case cell volume
    // (~200 cells/row x CONVERSATION_MAX_SNAPSHOT_ROWS) on every resize.
    let widths = [196usize, 200, 192, 200, 188];
    let mut best_lock_elapsed = Duration::MAX;
    let mut best_total_elapsed = Duration::MAX;

    for cols in widths {
        term.resize(SimpleDims { rows: 50, cols });
        let lock_start = Instant::now();
        let raw = copy_bounded_grid_from_term(&term, &tracker);
        let lock_elapsed = lock_start.elapsed();
        let _snap = tracker.finish_snapshot(raw);
        let total_elapsed = lock_start.elapsed();

        let budget = conversation_lock_row_budget(cols);
        assert!(
            tracker.last_lock_rows_read() <= budget && budget <= CONVERSATION_MAX_SNAPSHOT_ROWS,
            "resize read {} rows, exceeding budget {budget}",
            tracker.last_lock_rows_read(),
        );
        best_lock_elapsed = best_lock_elapsed.min(lock_elapsed);
        best_total_elapsed = best_total_elapsed.min(total_elapsed);
    }

    eprintln!(
        "max-history 24k x 200 column resize (best of {SAMPLES}): lock_hold={:.3} ms, total={:.3} ms, rows_read={}",
        best_lock_elapsed.as_secs_f64() * 1000.0,
        best_total_elapsed.as_secs_f64() * 1000.0,
        tracker.last_lock_rows_read(),
    );

    if cfg!(debug_assertions) {
        // Measured debug lock hold is ~0.63 ms; guard at 15 ms (~24x) for shared CI runners.
        assert!(
            best_lock_elapsed < Duration::from_millis(15),
            "24k x 200 resize lock hold best of {SAMPLES} took {best_lock_elapsed:?} in debug build"
        );
    } else {
        assert!(
            best_lock_elapsed < Duration::from_millis(1),
            "24k x 200 resize lock hold best of {SAMPLES} took {best_lock_elapsed:?}, exceeding 1 ms release target"
        );
    }
}

#[test]
fn column_resize_with_anchor_outside_bound_restarts_monotonically_with_valid_document() {
    let mut term = Term::new(
        term::Config {
            scrolling_history: PANEL_SCROLLBACK_LIMIT,
            ..term::Config::default()
        },
        &SimpleDims { rows: 50, cols: 200 },
        alacritty_terminal::event::VoidListener,
    );
    let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();
    let mut tracker = ConversationScrollTracker::default();

    // Initial conversation anchored at base_line = 0.
    parser.advance(
        &mut term,
        b"\xe2\x9d\xaf Initial question about tide-pool\r\n\xe2\x97\x8f Initial answer from the agent.\r\n",
    );
    let lines1 = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    let doc1 = document::build(AgentKind::Claude, &lines1, None);
    assert!(doc1.has_conversation_form);
    assert!(doc1.validate().is_ok());

    // Push more than CONVERSATION_PARSE_WINDOW new lines so every previously
    // anchored line moves completely outside the bounded parse window, ending
    // with a fresh conversation, then resize columns before the next update.
    let filler_lines = CONVERSATION_PARSE_WINDOW + 500;
    let mut burst = String::with_capacity(filler_lines * 32 + 256);
    for i in 0..filler_lines {
        let _ = write!(burst, "filler log line {i}\r\n");
    }
    burst.push_str("❯ Post-reflow question\r\n● Post-reflow answer rebuilt cleanly.\r\n");
    parser.advance(&mut term, burst.as_bytes());
    term.resize(SimpleDims { rows: 50, cols: 80 });

    let lines2 = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert!(
        tracker.last_lock_rows_read() <= CONVERSATION_MAX_SNAPSHOT_ROWS,
        "unmatched resize read {} rows, exceeding {}",
        tracker.last_lock_rows_read(),
        CONVERSATION_MAX_SNAPSHOT_ROWS
    );
    assert!(
        lines2.base_line > lines1.base_line,
        "unmatched reflow outside bound must restart base_line monotonically (got {} <= {})",
        lines2.base_line,
        lines1.base_line
    );

    let doc2 = document::build(AgentKind::Claude, &lines2, Some(&doc1));
    assert!(doc2.validate().is_ok(), "rebuilt document must validate");
    assert!(
        doc2.has_conversation_form,
        "rebuilt document must keep conversation form"
    );
    assert!(
        doc2.blocks.iter().any(|b| match &b.body {
            BlockBody::Person(nodes) => format!("{nodes:?}").contains("Post-reflow question"),
            _ => false,
        }),
        "rebuilt document must contain the post-reflow person message"
    );
    assert!(
        doc2.blocks.iter().any(|b| match &b.body {
            BlockBody::Agent(nodes) => format!("{nodes:?}").contains("Post-reflow answer rebuilt cleanly."),
            _ => false,
        }),
        "rebuilt document must contain the post-reflow agent message"
    );
}

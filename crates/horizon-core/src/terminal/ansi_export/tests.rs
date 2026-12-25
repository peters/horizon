use alacritty_terminal::grid::GridCell as _;
use alacritty_terminal::term::cell::Hyperlink;

use super::*;
use crate::terminal::{SyncMirrorHandle, TerminalSpawnOptions};
use horizon_sync_protocol::{
    EnvelopePayload, PanelMirrorState, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
};

const GUIDE: &str = "https://example.com/guide";

fn linked(uri: &str, text: &str) -> String {
    format!("{}{}{}{}{}", osc8::PREFIX, uri, osc8::ST, text, osc8::CLOSE)
}

#[test]
fn sync_guarded_input_stays_out_after_an_input_of_this_computer() {
    let mut terminal = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "stty -echo raw; exec sleep 30".into()],
        cwd: None,
        rows: 7,
        cols: 40,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 20,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("terminal");
    let away = terminal.sync_handle();
    assert_eq!(away.screen_size(), (7, 40));

    let typed = away
        .write_input_if_untouched(away.input_count(), b"text")
        .expect("nobody typed before");
    assert_eq!(
        terminal.sync_handle().input_count(),
        typed,
        "all handles have one count"
    );
    let enter = away
        .write_input_if_untouched(typed, b"\r")
        .expect("nobody typed between");

    terminal.write_input(b"x");
    assert_eq!(away.write_input_if_untouched(enter, b"\r"), None);
    assert_eq!(away.input_count(), enter + 1, "a refused input does not count");

    assert!(!away.takes_bracketed_paste());
    away.feed_test_bytes(b"\x1b[?2004h");
    assert!(away.takes_bracketed_paste());

    let _ = terminal.shutdown_with_timeout(std::time::Duration::from_secs(2));
    assert_eq!(away.write_input_if_untouched(away.input_count(), b"text"), None);
}

#[test]
fn input_that_waits_while_the_program_ends_does_not_go_out() {
    let terminal = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "exec sleep 30".into()],
        cwd: None,
        rows: 7,
        cols: 40,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 20,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("terminal");
    let away = terminal.sync_handle();
    assert!(away.is_live());

    // Another input is on its way, so the input of the away device passed its first check and waits.
    let result = std::thread::scope(|scope| {
        let mut waiting = None;
        away.output_wake.count_input(None, b"other", || {
            waiting = Some(scope.spawn(|| away.write_counted_input(b"text")));
            std::thread::sleep(std::time::Duration::from_millis(200));
            away.output_wake.note_program_end();
            true
        });
        waiting.map(|input| input.join().expect("the input ends"))
    });
    assert_eq!(result, Some(None));
    assert_eq!(away.input_count(), 1, "a refused input does not count");
    assert_eq!(away.process_life(), crate::AgentProcessLife::Ended);
}

fn screen(term: &Terminal) -> Vec<String> {
    term.sync_handle()
        .export_step("home", "panel", &mut GridScrollTracker::default(), (0, 0, 0))
        .2
        .expect("screen")
        .lines
}

#[test]
fn sync_export_groups_link_cells_and_closes_at_soft_wraps_and_style_resets() {
    let (source, _) = Terminal::spawn_synced_mirror(4, 8, 20);
    let input = format!(
        "..\x1b]8;id=home;{GUIDE}\x1b\\12345678\x1b[1;38;2;3;5;7mB\x1b[0mC{}.",
        osc8::CLOSE
    );
    source.sync_handle().feed_test_bytes(input.as_bytes());
    assert_eq!(
        screen(&source),
        [
            format!("..{}", linked(GUIDE, "123456")),
            format!(
                "{}\x1b[0;1;38;2;3;5;7m{}\x1b[0m{}.",
                linked(GUIDE, "78"),
                linked(GUIDE, "B"),
                linked(GUIDE, "C")
            ),
        ]
    );
}

#[test]
fn sync_export_filters_uri_controls_and_drops_oversize_or_concealed_targets() {
    let (source, _) = Terminal::spawn_synced_mirror(3, 32, 20);
    source.sync_handle().feed_test_bytes(b"abc ");
    {
        let mut term = source.term.lock();
        let row = &mut term.grid_mut()[Line(0)];
        for (col, uri) in [
            (0, "https://exa\rmple.com/\x1bguide\u{85}".into()),
            (1, format!("{GUIDE}{}", "é".repeat(1024))),
            (2, GUIDE.into()),
            (3, GUIDE.into()),
            (4, format!("{GUIDE}{}", "é".repeat(1024))),
        ] {
            row[Column(col)].set_hyperlink(Some(Hyperlink::new(None::<String>, uri)));
        }
        row[Column(2)].flags.insert(F::HIDDEN);
    }
    assert_eq!(
        screen(&source),
        [format!("{}b {}", linked(GUIDE, "a"), linked(GUIDE, " "))]
    );
}

#[test]
fn sync_export_keeps_all_screen_text_when_links_fill_the_line_or_snapshot_budget() {
    let (source, _) = Terminal::spawn_synced_mirror(150, 6, 20);
    let large = format!("https://example.com/{}", "u".repeat(2027));
    let other = format!("{large}2");
    let line = format!("{}{}!", linked(&large, "A"), linked(&other, "B"));
    let input = vec![line; 150].join("\r\n");
    source.sync_handle().feed_test_bytes(input.as_bytes());
    let lines = screen(&source);
    assert_eq!(lines.len(), 150);
    assert_eq!(lines[0], format!("{}B!", linked(&large, "A")));
    assert_eq!(lines.last().map(String::as_str), Some("AB!"));
    assert!(lines.iter().all(|l| l == "AB!" || l == &lines[0]));
    assert!(lines.iter().map(String::len).sum::<usize>() <= MAX_BATCH_ANSI_BYTES);
}

fn on_wire(payload: EnvelopePayload) -> EnvelopePayload {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    decode_and_sanitize_envelope(&bytes)
        .expect("decode")
        .payload
        .expect("payload")
}

fn publish(
    source: &SyncTerminalHandle,
    tracker: &mut GridScrollTracker,
    sent: &mut (u64, u64, u64),
    state: &mut PanelMirrorState,
    driver: &SyncMirrorHandle,
) {
    let (batches, line_no, snap) = source.export_step("home", "panel", tracker, *sent);
    for batch in batches {
        let EnvelopePayload::LineLogBatch(clean) = on_wire(EnvelopePayload::LineLogBatch(batch)) else {
            panic!("batch")
        };
        let _ = state.apply_line_log_batch(&clean);
    }
    let EnvelopePayload::ScreenSnapshot(clean) = on_wire(EnvelopePayload::ScreenSnapshot(snap.expect("screen"))) else {
        panic!("snapshot")
    };
    *sent = (tracker.epoch, line_no, clean.screen_rev);
    let _ = state.apply_screen_snapshot(&clean);
    assert!(driver.apply_mirror_state(state));
}

#[test]
fn sync_mirror_click_targets_follow_snapshots_repaints_and_scrollback_batches() {
    let (source, _) = Terminal::spawn_synced_mirror(2, 20, 20);
    let (mut mirror, driver) = Terminal::spawn_synced_mirror(2, 20, 20);
    let source = source.sync_handle();
    let mut tracker = GridScrollTracker::default();
    let mut sent = (0, 0, 0);
    let mut state = PanelMirrorState::new("home", "panel");
    let other = "mailto:guide@example.com";
    for uri in [GUIDE, other] {
        source.feed_test_bytes(format!("\rSee {} now", linked(uri, "界 Guide")).as_bytes());
        publish(&source, &mut tracker, &mut sent, &mut state, &driver);
        assert_eq!(mirror.clickable_at_point(0, 5).as_deref(), Some(uri)); // wide glyph spacer
        assert_eq!(mirror.hyperlink_at_point(0, 8).as_deref(), Some(uri));
        assert!(!mirror.has_hyperlink_at_point(0, 3));
        assert!(!mirror.has_hyperlink_at_point(0, 12));
    }
    source.feed_test_bytes(b"\r\nNext\r\nLast");
    publish(&source, &mut tracker, &mut sent, &mut state, &driver);
    assert_eq!(state.scrollback().len(), 1);
    assert!(!mirror.has_hyperlink_at_point(0, 5));
    mirror.set_scrollback(1);
    assert_eq!(mirror.hyperlink_at_point(0, 8).as_deref(), Some(other));
    assert!(!mirror.has_hyperlink_at_point(1, 0));
}

#[test]
fn sync_output_search_newest_hit_visits_at_most_one_slice_and_one_lock() {
    let newest = "/home/demo/tide-pool/screens/newest-shot.png";
    let wrapped = "/home/demo/tide-pool/very-long-folder-name/another-long-folder/final-screenshot.png";
    let cols = 60u16;
    let (term, _mirror) = Terminal::spawn_synced_mirror(24, cols, 4_000);
    let handle = term.sync_handle();

    let mut payload = String::new();
    for i in 0..3_000 {
        let _ = std::fmt::Write::write_fmt(&mut payload, format_args!("log line {i:05} filler text\r\n"));
    }
    let prefix = "  See ";
    let split = usize::from(cols) - prefix.len();
    payload.push_str(prefix);
    payload.push_str(&wrapped[..split]);
    payload.push_str("\r\n  ");
    payload.push_str(&wrapped[split..]);
    payload.push_str("\r\nnewest: ");
    payload.push_str(newest);
    payload.push_str("\r\n");
    handle.feed_test_bytes(payload.as_bytes());

    let (found_plain, plain_stats) = handle.contains_output_text_with_stats(newest);
    assert!(found_plain);
    assert_eq!(plain_stats.lock_acquisitions, 1);
    assert!(
        plain_stats.rows_visited <= output_search::OUTPUT_SEARCH_SLICE_ROWS,
        "newest plain hit visited {} rows, expected <= {}",
        plain_stats.rows_visited,
        output_search::OUTPUT_SEARCH_SLICE_ROWS
    );

    let (found_wrapped, wrapped_stats) = handle.contains_output_text_with_stats(wrapped);
    assert!(found_wrapped);
    assert_eq!(wrapped_stats.lock_acquisitions, 1);
    assert!(
        wrapped_stats.rows_visited <= output_search::OUTPUT_SEARCH_SLICE_ROWS,
        "newest wrapped hit visited {} rows, expected <= {}",
        wrapped_stats.rows_visited,
        output_search::OUTPUT_SEARCH_SLICE_ROWS
    );
}

#[test]
fn sync_output_search_releases_lock_between_slices_and_handles_slice_boundary_wraps() {
    let oldest = "/home/demo/tide-pool/screens/oldest-shot.png";
    let missing = "/home/demo/tide-pool/screens/missing-shot.png";
    let boundary_wrapped = "/home/demo/tide-pool/slice-boundary-folder-name/another-segment/boundary-shot.png";
    let cols = 50u16;
    let (term, _mirror) = Terminal::spawn_synced_mirror(20, cols, 2_000);
    let handle = term.sync_handle();

    let mut payload = String::new();
    payload.push_str("oldest: ");
    payload.push_str(oldest);
    payload.push_str("\r\n");
    for i in 0..1_200 {
        let _ = std::fmt::Write::write_fmt(&mut payload, format_args!("older {i:04}\r\n"));
    }
    // Place a hard-wrapped path right at the 256-row slice boundary from the bottom.
    let prefix = "  See ";
    let split = usize::from(cols) - prefix.len();
    payload.push_str(prefix);
    payload.push_str(&boundary_wrapped[..split]);
    payload.push_str("\r\n  ");
    payload.push_str(&boundary_wrapped[split..]);
    payload.push_str("\r\n");
    for i in 0..(output_search::OUTPUT_SEARCH_SLICE_ROWS - 1) {
        let _ = std::fmt::Write::write_fmt(&mut payload, format_args!("newer {i:04}\r\n"));
    }
    handle.feed_test_bytes(payload.as_bytes());

    let (found_boundary, _) = handle.contains_output_text_with_stats(boundary_wrapped);
    assert!(found_boundary, "hard-wrapped path crossing slice boundary must match");

    let (found_oldest, oldest_stats) = handle.contains_output_text_with_stats(oldest);
    assert!(found_oldest);
    assert!(
        oldest_stats.lock_acquisitions >= 5,
        "expected lock release between slices, got {} acquisitions",
        oldest_stats.lock_acquisitions
    );

    let (found_missing, miss_stats) = handle.contains_output_text_with_stats(missing);
    assert!(!found_missing);
    assert!(miss_stats.lock_acquisitions >= 5);
    assert!(miss_stats.rows_visited <= output_search::MAX_OUTPUT_SEARCH_ROWS);
}

// ---------------------------------------------------------------------------
// Test oracle copied from origin/main (grid_contains_plain_text +
// grid_contains_wrapped_path) to verify sliced search equivalence.
// ---------------------------------------------------------------------------

mod main_oracle {
    use alacritty_terminal::grid::{Dimensions as _, Grid, Row};
    use alacritty_terminal::index::{Column, Line};
    use alacritty_terminal::term::cell::{Cell, Flags as F};
    use horizon_sync_protocol::{MAX_SYNC_SCROLLBACK_LINES, MAX_TERMINAL_ROWS};
    use horizon_terminal::wrapped_path::{MAX_WRAP_INDENT, MAX_WRAPPED_PATH_ROWS, ends_complete_path, wrap_was_forced};

    use super::super::{
        MAX_COMBINING_CHARS_PER_CELL, clamped_cols, contains_path_token, floor_char_boundary, is_path_end_boundary,
        is_path_start_boundary,
    };

    const MAX_PLAIN_LOGICAL_LINE_BYTES: usize = 64 * 1024;
    const PATH_TOKEN_CONTEXT_BYTES: usize = 8;

    pub(super) fn contains_output_text(grid: &Grid<Cell>, needle: &str) -> bool {
        if needle.is_empty() || needle.len() > horizon_sync_protocol::MAX_PANEL_FILE_PATH_BYTES {
            return false;
        }
        grid_contains_plain_text(grid, needle) || grid_contains_wrapped_path(grid, needle)
    }

    fn grid_contains_plain_text(grid: &Grid<Cell>, needle: &str) -> bool {
        let cols = clamped_cols(grid);
        if cols == 0 {
            return false;
        }
        let hist = grid.history_size().min(MAX_SYNC_SCROLLBACK_LINES);
        let screen = grid.screen_lines().min(MAX_TERMINAL_ROWS as usize);
        let mut logical = String::new();
        let mut before_logical: Option<char> = None;

        for offset in 0..hist.saturating_add(screen) {
            let line_idx = if offset < hist {
                let dist = hist - offset;
                Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))
            } else {
                Line(i32::try_from(offset - hist).unwrap_or(i32::MAX))
            };
            let row = &grid[line_idx];
            let wrapped = row[Column(cols - 1)].flags.contains(F::WRAPLINE);
            append_plain_row(row, cols, wrapped, &mut logical);
            if !wrapped {
                if contains_path_token(&logical, needle, before_logical, true) {
                    return true;
                }
                logical.clear();
                before_logical = None;
            } else if logical.len() >= MAX_PLAIN_LOGICAL_LINE_BYTES {
                if contains_path_token(&logical, needle, before_logical, false) {
                    return true;
                }
                let keep = needle.len().saturating_add(PATH_TOKEN_CONTEXT_BYTES);
                let drain_to = floor_char_boundary(&logical, logical.len().saturating_sub(keep));
                if drain_to > 0 {
                    before_logical = logical[..drain_to].chars().next_back();
                    logical.drain(..drain_to);
                }
            }
        }
        contains_path_token(&logical, needle, before_logical, true)
    }

    fn append_plain_row(row: &Row<Cell>, cols: usize, wrapped: bool, out: &mut String) {
        let mut end = cols;
        if !wrapped {
            while end > 0 {
                let cell = &row[Column(end - 1)];
                if cell.c != ' ' || cell.zerowidth().is_some() {
                    break;
                }
                end -= 1;
            }
        }
        for col in 0..end {
            let cell = &row[Column(col)];
            if cell.flags.intersects(F::WIDE_CHAR_SPACER | F::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let hidden = cell.flags.contains(F::HIDDEN) || cell.c < ' ' || cell.c.is_control();
            out.push(if hidden { ' ' } else { cell.c });
            if let Some(extra) = cell.zerowidth() {
                for &ch in extra.iter().take(MAX_COMBINING_CHARS_PER_CELL) {
                    if !ch.is_control() {
                        out.push(ch);
                    }
                }
            }
        }
    }

    struct PlainRow {
        text: String,
        free_columns: usize,
        soft_wrapped: bool,
    }

    fn grid_contains_wrapped_path(grid: &Grid<Cell>, needle: &str) -> bool {
        let Some(first) = needle.chars().next() else {
            return false;
        };
        let rows = plain_rows(grid);
        rows.iter().enumerate().any(|(index, row)| {
            !row.soft_wrapped
                && row
                    .text
                    .char_indices()
                    .filter(|&(_, character)| character == first)
                    .any(|(start, _)| {
                        let part = &row.text[start..];
                        let before = row.text[..start].chars().next_back().or_else(|| {
                            let above = index.checked_sub(1).map(|above| &rows[above])?;
                            above.soft_wrapped.then(|| above.text.chars().next_back()).flatten()
                        });
                        part.len() < needle.len()
                            && needle.starts_with(part)
                            && !ends_complete_path(part)
                            && before.is_none_or(is_path_start_boundary)
                            && rest_follows(&rows[index..], &needle[part.len()..])
                    })
        })
    }

    fn rest_follows(rows: &[PlainRow], mut rest: &str) -> bool {
        for pair in rows.windows(2).take(MAX_WRAPPED_PATH_ROWS - 1) {
            let (upper, lower) = (&pair[0], &pair[1]);
            let text = lower.text.trim_start_matches(' ');
            let indent = lower.text.len() - text.len();
            let indented = (1..=MAX_WRAP_INDENT).contains(&indent);
            if upper.soft_wrapped || !indented || !wrap_was_forced(upper.free_columns, text.chars()) {
                return false;
            }
            if let Some(after) = text.strip_prefix(rest) {
                return is_path_end_boundary(after, !lower.soft_wrapped);
            }
            if !rest.starts_with(text) || ends_complete_path(text) {
                return false;
            }
            rest = &rest[text.len()..];
        }
        false
    }

    fn plain_rows(grid: &Grid<Cell>) -> Vec<PlainRow> {
        let cols = clamped_cols(grid);
        if cols == 0 {
            return Vec::new();
        }
        let history = grid.history_size().min(MAX_SYNC_SCROLLBACK_LINES);
        let screen = grid.screen_lines().min(MAX_TERMINAL_ROWS as usize);
        (0..history.saturating_add(screen))
            .map(|offset| {
                let line = i32::try_from(offset).unwrap_or(i32::MAX) - i32::try_from(history).unwrap_or(i32::MAX);
                let row = &grid[Line(line)];
                let mut text = String::new();
                append_plain_row(row, cols, false, &mut text);
                let used = (0..cols)
                    .rev()
                    .find(|&column| {
                        let cell = &row[Column(column)];
                        cell.c != ' ' || cell.zerowidth().is_some()
                    })
                    .map_or(0, |column| column + 1);
                PlainRow {
                    text,
                    free_columns: cols - used,
                    soft_wrapped: row[Column(cols - 1)].flags.contains(F::WRAPLINE),
                }
            })
            .collect()
    }
}

fn oracle_for_handle(handle: &SyncTerminalHandle, needle: &str) -> bool {
    let guard = handle.lock_for_test();
    main_oracle::contains_output_text(guard.grid(), needle)
}

#[test]
fn sync_output_search_refuses_suffix_at_long_soft_wrap_slice_cut() {
    let cols = 80usize;
    let slice_span = output_search::OUTPUT_SEARCH_SLICE_ROWS + output_search::MAX_SOFT_WRAP_EXTEND_ROWS;
    let total_rows = slice_span + 60;
    let (term, _mirror) = Terminal::spawn_synced_mirror(24, u16::try_from(cols).expect("cols"), total_rows + 128);
    let handle = term.sync_handle();

    // Build one soft-wrapped logical line longer than OUTPUT_SEARCH_SLICE_ROWS + MAX_SOFT_WRAP_EXTEND_ROWS
    // so the first slice stops at `copy_start` while row `copy_start - 1` is still WRAPLINE.
    // Place `/backup/home/demo/shot.png` so `/backup` ends at the end of row `copy_start - 1`
    // and `/home/demo/shot.png` begins at column 0 of row `copy_start`.
    let screen_rows = 24usize;
    let hist_rows = total_rows - screen_rows;
    let cut_row = total_rows - slice_span;
    let mut payload = String::with_capacity(total_rows * cols);
    for r in 0..total_rows {
        if r + 1 == cut_row {
            payload.push_str(&"x".repeat(cols - " /backup".len()));
            payload.push_str(" /backup");
        } else if r == cut_row {
            let tail = "/home/demo/shot.png ";
            payload.push_str(tail);
            payload.push_str(&"y".repeat(cols - tail.len()));
        } else if r + 1 == total_rows {
            payload.push_str("end");
        } else {
            payload.push_str(&"z".repeat(cols));
        }
    }
    handle.feed_test_bytes(payload.as_bytes());
    assert!(handle.lock_for_test().grid().history_size() >= hist_rows.saturating_sub(2));

    let suffix = "/home/demo/shot.png";
    let full = "/backup/home/demo/shot.png";
    assert!(!oracle_for_handle(&handle, suffix));
    assert!(
        !handle.contains_output_text(suffix),
        "suffix at long soft-wrap slice cut must be refused"
    );
    assert!(oracle_for_handle(&handle, full));
    assert!(handle.contains_output_text(full));

    // When a real boundary (` `) precedes `/home/demo/shot.png` at the exact same cut, it matches.
    let (term2, _mirror2) = Terminal::spawn_synced_mirror(24, u16::try_from(cols).expect("cols"), total_rows + 128);
    let handle2 = term2.sync_handle();
    let payload2 = payload.replace("/backup", "       ");
    handle2.feed_test_bytes(payload2.as_bytes());
    assert!(oracle_for_handle(&handle2, suffix));
    assert!(handle2.contains_output_text(suffix));
}

#[test]
fn sync_output_search_matches_needle_straddling_long_soft_wrap_cut() {
    let cols = 80usize;
    let slice_span = output_search::OUTPUT_SEARCH_SLICE_ROWS + output_search::MAX_SOFT_WRAP_EXTEND_ROWS;
    let total_rows = slice_span + 80;
    let cut_row = total_rows - slice_span;
    let (term, _mirror) = Terminal::spawn_synced_mirror(24, u16::try_from(cols).expect("cols"), total_rows + 128);
    let handle = term.sync_handle();

    let straddle = "/home/demo/tide-pool/screens/straddle-at-cut.png";
    let dot_ok = "/home/demo/tide-pool/screens/dot-ok.png";
    let dot_bad = "/home/demo/tide-pool/screens/dot-bad.png";
    let mut payload = String::with_capacity(total_rows * cols);
    for r in 0..total_rows {
        if r + 1 == cut_row {
            let prefix = " /home/demo/tide-pool/";
            payload.push_str(&"a".repeat(cols - prefix.len()));
            payload.push_str(prefix);
        } else if r == cut_row {
            let rest = "screens/straddle-at-cut.png ";
            payload.push_str(rest);
            payload.push_str(&"b".repeat(cols - rest.len()));
        } else if r + 1 == total_rows - 1 {
            payload.push(' ');
            payload.push_str(dot_ok);
            payload.push_str(". ");
            payload.push_str(dot_bad);
            payload.push_str(".x");
        } else {
            payload.push_str(&"c".repeat(cols));
        }
    }
    handle.feed_test_bytes(payload.as_bytes());

    for needle in [straddle, dot_ok, dot_bad, "/home/demo/tide-pool/absent.png"] {
        assert_eq!(
            handle.contains_output_text(needle),
            oracle_for_handle(&handle, needle),
            "mismatch for {needle}"
        );
    }
    assert!(handle.contains_output_text(straddle));
    assert!(handle.contains_output_text(dot_ok));
    assert!(!handle.contains_output_text(dot_bad));
}

#[test]
fn sync_output_search_handles_multibyte_and_wide_chars_at_slice_cut() {
    let cols = 80usize;
    let slice_span = output_search::OUTPUT_SEARCH_SLICE_ROWS + output_search::MAX_SOFT_WRAP_EXTEND_ROWS;
    // Exceed MAX_PLAIN_LOGICAL_LINE_BYTES (64 KiB) both before and after the cut using multi-byte chars.
    let total_rows = slice_span + 450;
    let cut_row = total_rows - slice_span;
    let (term, _mirror) = Terminal::spawn_synced_mirror(24, u16::try_from(cols).expect("cols"), total_rows + 128);
    let handle = term.sync_handle();

    let suffix = "/home/demo/café/界-shot.png";
    let full = format!("ø{suffix}");
    let straddle = "/home/demo/café/straddle-界-shot.png";
    let mut payload = String::new();
    for r in 0..total_rows {
        if r + 1 == cut_row {
            // Fill with 2-byte 'é' (1 col each) ending with ' ø' right before the cut.
            payload.push_str(&"é".repeat(cols - 2));
            payload.push_str(" ø");
        } else if r == cut_row {
            // Start row at the cut with suffix, then wide CJK filler.
            payload.push_str(suffix);
            payload.push(' ');
            // Wide char '界' takes 2 columns; fill remaining columns evenly.
            let used_cols = suffix.chars().count() + 1 + 1; // '界' in suffix is 2 cols
            let rem = cols.saturating_sub(used_cols);
            payload.push_str(&"界".repeat(rem / 2));
            if rem % 2 == 1 {
                payload.push('x');
            }
        } else if r == cut_row + 5 {
            payload.push(' ');
            payload.push_str(straddle);
            payload.push(' ');
            let used_cols = straddle.chars().count() + 1 + 2;
            payload.push_str(&"é".repeat(cols.saturating_sub(used_cols)));
        } else if r + 1 == total_rows {
            payload.push_str("done");
        } else {
            // 2-byte 'é' * 80 = 160 bytes/row -> > 70 KB before cut and > 120 KB after cut.
            payload.push_str(&"é".repeat(cols));
        }
    }
    handle.feed_test_bytes(payload.as_bytes());

    for needle in [suffix, full.as_str(), straddle] {
        assert_eq!(
            handle.contains_output_text(needle),
            oracle_for_handle(&handle, needle),
            "mismatch for {needle}"
        );
    }
    assert!(!handle.contains_output_text(suffix));
    assert!(handle.contains_output_text(&full));
    assert!(handle.contains_output_text(straddle));
}

#[test]
fn sync_output_search_returns_false_at_total_row_cap() {
    let cols = 60usize;
    let total_rows = 400usize;
    let cap_rows = 120usize;
    let (term, _mirror) = Terminal::spawn_synced_mirror(20, u16::try_from(cols).expect("cols"), total_rows + 64);
    let handle = term.sync_handle();

    let above_cap = "/home/demo/tide-pool/above-cap.png";
    let suffix_at_cap = "/home/demo/tide-pool/at-cap.png";
    let below_cap = "/home/demo/tide-pool/below-cap.png";
    let mut payload = String::new();
    // Row 0: real token above the cap.
    payload.push_str("old: ");
    payload.push_str(above_cap);
    payload.push_str("\r\n");
    for _ in 1..(total_rows - cap_rows - 1) {
        payload.push_str("filler\r\n");
    }
    // Soft-wrapped line crossing the exact cap boundary with `/backup` above the cap and
    // `suffix_at_cap` right at the top row of the capped window.
    payload.push_str(&"q".repeat(cols - "/backup".len()));
    payload.push_str("/backup");
    payload.push_str(suffix_at_cap);
    payload.push_str("\r\n");
    for _ in 0..(cap_rows - 25) {
        payload.push_str("recent\r\n");
    }
    payload.push_str("new: ");
    payload.push_str(below_cap);
    payload.push_str("\r\n");
    handle.feed_test_bytes(payload.as_bytes());

    // Above the cap: capped search returns false (never false positive).
    assert!(oracle_for_handle(&handle, above_cap));
    assert!(!handle.contains_output_text_with_cap(above_cap, cap_rows).0);
    // Suffix right at the cap cut: must STILL be refused using row `copy_start - 1` context.
    assert!(!oracle_for_handle(&handle, suffix_at_cap));
    assert!(!handle.contains_output_text_with_cap(suffix_at_cap, cap_rows).0);
    // Below the cap: found.
    assert!(handle.contains_output_text_with_cap(below_cap, cap_rows).0);
}

// ---------------------------------------------------------------------------
// Property test comparing sliced search against the origin/main oracle across
// random grids and needles.
//
// Runs 2,000 cases in CI. To run 100,000 cases locally:
//   HORIZON_OUTPUT_SEARCH_PROP_CASES=100000 cargo test --release -p horizon-core \
//     sync_output_search_matches_main_oracle_property
// ---------------------------------------------------------------------------

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        if lo >= hi_inclusive {
            return lo;
        }
        let span = (hi_inclusive - lo + 1) as u64;
        lo + usize::try_from(self.next_u64() % span).unwrap_or(0)
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.range(0, items.len() - 1)]
    }
}

fn write_row_cells(row: &mut Row<Cell>, cols: usize, text: &str, soft_wrapped: bool, rng: &mut SplitMix64) {
    for col in 0..cols {
        row[Column(col)].reset(&Cell::default());
    }
    let mut col = 0usize;
    for ch in text.chars() {
        let wide = matches!(ch, '界' | '漢');
        let width = if wide { 2 } else { 1 };
        if col + width > cols {
            break;
        }
        let cell = &mut row[Column(col)];
        cell.c = ch;
        if wide {
            cell.flags.insert(F::WIDE_CHAR);
            let spacer = &mut row[Column(col + 1)];
            spacer.c = ' ';
            spacer.flags.insert(F::WIDE_CHAR_SPACER);
        }
        if rng.range(0, 199) == 0 {
            row[Column(col)].flags.insert(F::HIDDEN);
        }
        col += width;
    }
    if soft_wrapped && cols > 0 {
        row[Column(cols - 1)].flags.insert(F::WRAPLINE);
    }
}

const PROP_BEFORE_DELIMS: &[&str] = &[
    " ", "\"", "'", "`", "(", "[", "{", "<", "=", ",", ":", "/pre", "x", "é", "界",
];
const PROP_AFTER_DELIMS: &[&str] = &[
    " ", "\"", "'", "`", ")", "]", "}", ">", ",", ":", ";", ". ", "! ", "? ", ".x", "bak", "é", "界", "",
];

fn populate_random_grid(
    term: &mut Term<TerminalEventProxy>,
    cols: usize,
    total_rows: usize,
    needles: &[String],
    rng: &mut SplitMix64,
) {
    let screen = term.grid().screen_lines();
    let hist = total_rows.saturating_sub(screen);
    if hist > 0 {
        let mut parser =
            alacritty_terminal::vte::ansi::Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::default();
        let newlines = vec![b'\n'; hist];
        parser.advance(term, &newlines);
    }
    let grid = term.grid_mut();
    let actual_hist = grid.history_size().min(MAX_SYNC_SCROLLBACK_LINES);
    let actual_total = actual_hist + grid.screen_lines().min(MAX_TERMINAL_ROWS as usize);
    let line_at = |offset: usize| -> Line {
        if offset < actual_hist {
            Line(-(i32::try_from(actual_hist - offset).unwrap_or(i32::MAX)))
        } else {
            Line(i32::try_from(offset - actual_hist).unwrap_or(i32::MAX))
        }
    };

    let fillers = ['a', 'b', 'c', 'é', 'ø', '界', ' '];

    // Pick a mode for this grid: mixed runs, long soft-wrapped run, or hard-wrapped paths.
    let mode = rng.range(0, 9);
    let mut row_idx = 0usize;
    let mut scratch = String::with_capacity(cols * 3);

    while row_idx < actual_total {
        if mode <= 2 && row_idx == 0 {
            // Single long soft-wrapped run (up to 2,000 rows), possibly exceeding 64 KiB before and after cuts.
            let run_len = rng.range(1, actual_total.min(2_000));
            let fill = *rng.pick(&['a', 'é', 'ø', '界']);
            for off in 0..run_len {
                scratch.clear();
                let target_cols = if fill == '界' { cols / 2 } else { cols };
                for _ in 0..target_cols {
                    scratch.push(fill);
                }
                let wrapped = off + 1 < run_len || rng.range(0, 7) == 0;
                write_row_cells(&mut grid[line_at(row_idx + off)], cols, &scratch, wrapped, rng);
            }
            row_idx += run_len;
        } else if rng.range(0, 6) == 0 && row_idx + 3 < actual_total {
            // Hard-wrapped path continuation across 2..=8 indented rows.
            let target = rng.pick(needles);
            let before = *rng.pick(PROP_BEFORE_DELIMS);
            let after = *rng.pick(PROP_AFTER_DELIMS);
            let indent = rng.range(1, 10);
            let full = format!("{before}{target}{after}");
            let mut rest = full.as_str();
            let mut part_idx = 0usize;
            while !rest.is_empty() && row_idx < actual_total && part_idx < 8 {
                let prefix_spaces = if part_idx == 0 { 0 } else { indent };
                let avail = cols.saturating_sub(prefix_spaces).max(1);
                let take_chars = rest.chars().count().min(avail);
                let split_byte = rest.char_indices().nth(take_chars).map_or(rest.len(), |(idx, _)| idx);
                scratch.clear();
                for _ in 0..prefix_spaces {
                    scratch.push(' ');
                }
                scratch.push_str(&rest[..split_byte]);
                write_row_cells(&mut grid[line_at(row_idx)], cols, &scratch, false, rng);
                rest = &rest[split_byte..];
                row_idx += 1;
                part_idx += 1;
            }
        } else {
            // Short or medium soft-wrapped run.
            let run_len = rng.range(1, 6).min(actual_total - row_idx);
            for off in 0..run_len {
                scratch.clear();
                let len = rng.range(0, cols);
                for _ in 0..len {
                    scratch.push(*rng.pick(&fillers));
                }
                let wrapped = off + 1 < run_len || rng.range(0, 9) == 0;
                write_row_cells(&mut grid[line_at(row_idx + off)], cols, &scratch, wrapped, rng);
            }
            row_idx += run_len;
        }
    }

    stamp_random_tokens(grid, actual_hist, actual_total, cols, needles, rng);
}

fn stamp_random_tokens(
    grid: &mut Grid<Cell>,
    actual_hist: usize,
    actual_total: usize,
    cols: usize,
    needles: &[String],
    rng: &mut SplitMix64,
) {
    let line_at = |offset: usize| -> Line {
        if offset < actual_hist {
            Line(-(i32::try_from(actual_hist - offset).unwrap_or(i32::MAX)))
        } else {
            Line(i32::try_from(offset - actual_hist).unwrap_or(i32::MAX))
        }
    };
    let stamps = rng.range(1, 3);
    for _ in 0..stamps {
        let target = rng.pick(needles);
        let before = *rng.pick(PROP_BEFORE_DELIMS);
        let after = *rng.pick(PROP_AFTER_DELIMS);
        let combined = format!("{before}{target}{after}");
        let anchor = match rng.range(0, 5) {
            0 => actual_total.saturating_sub(output_search::OUTPUT_SEARCH_SLICE_ROWS),
            1 => actual_total
                .saturating_sub(output_search::OUTPUT_SEARCH_SLICE_ROWS + output_search::MAX_SOFT_WRAP_EXTEND_ROWS),
            2 => actual_total
                .saturating_sub(output_search::OUTPUT_SEARCH_SLICE_ROWS + output_search::MAX_SOFT_WRAP_EXTEND_ROWS + 1),
            3 => 0,
            4 => actual_total.saturating_sub(1),
            _ => rng.range(0, actual_total.saturating_sub(1)),
        };
        let mut rest = combined.as_str();
        let mut r = anchor;
        let first_offset = rng.range(0, cols.saturating_sub(1));
        while !rest.is_empty() && r < actual_total {
            let start_col = if r == anchor { first_offset } else { 0 };
            let avail = cols.saturating_sub(start_col).max(1);
            let mut chars_written = 0usize;
            let mut split_byte = 0usize;
            for (idx, ch) in rest.char_indices() {
                let w = if matches!(ch, '界' | '漢') { 2 } else { 1 };
                if chars_written + w > avail {
                    break;
                }
                chars_written += w;
                split_byte = idx + ch.len_utf8();
            }
            if split_byte == 0 {
                break;
            }
            let row = &mut grid[line_at(r)];
            let mut col = start_col;
            for ch in rest[..split_byte].chars() {
                let wide = matches!(ch, '界' | '漢');
                let w = if wide { 2 } else { 1 };
                if col + w > cols {
                    break;
                }
                row[Column(col)].reset(&Cell::default());
                row[Column(col)].c = ch;
                if wide {
                    row[Column(col)].flags.insert(F::WIDE_CHAR);
                    row[Column(col + 1)].reset(&Cell::default());
                    row[Column(col + 1)].flags.insert(F::WIDE_CHAR_SPACER);
                }
                col += w;
            }
            rest = &rest[split_byte..];
            if !rest.is_empty() {
                row[Column(cols - 1)].flags.insert(F::WRAPLINE);
            }
            r += 1;
        }
    }
}

#[test]
fn sync_output_search_matches_main_oracle_property() {
    let cases: usize = std::env::var("HORIZON_OUTPUT_SEARCH_PROP_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2_000);
    let mut rng = SplitMix64(0x5EED_0148_CAFE_BABE);
    let base_needles = [
        "/home/demo/shot.png".to_owned(),
        "/home/demo/tide-pool/café/界-screen.png".to_owned(),
        "/tmp/demo/very-long-segment-name-for-wrapping/another-folder/final-capture.png".to_owned(),
        "/home/demo/never-printed-anywhere.png".to_owned(),
    ];

    for case in 0..cases {
        let cols = match rng.range(0, 5) {
            0 => 20,
            1 => 80,
            2 => 250,
            _ => rng.range(20, 250),
        };
        let total_rows = match case % 20 {
            // Exercise huge grids up to slice_rows * 4 + caps (~2,048 rows) regularly while
            // keeping the 2,000-case CI run well under 20 seconds.
            0 => rng.range(
                output_search::OUTPUT_SEARCH_SLICE_ROWS + output_search::MAX_SOFT_WRAP_EXTEND_ROWS + 1,
                output_search::OUTPUT_SEARCH_SLICE_ROWS * 4 + output_search::MAX_SOFT_WRAP_EXTEND_ROWS * 2,
            ),
            1..=4 => rng.range(
                output_search::OUTPUT_SEARCH_SLICE_ROWS.saturating_sub(8),
                output_search::OUTPUT_SEARCH_SLICE_ROWS + output_search::MAX_SOFT_WRAP_EXTEND_ROWS + 24,
            ),
            _ => rng.range(2, 64),
        };
        let screen_rows = rng.range(4, 24).min(total_rows).max(1);
        let hist_limit = total_rows.saturating_sub(screen_rows).saturating_add(8);
        let (term, _mirror) = Terminal::spawn_synced_mirror(
            u16::try_from(screen_rows).expect("screen"),
            u16::try_from(cols).expect("cols"),
            hist_limit,
        );
        let handle = term.sync_handle();
        {
            let mut guard = term.term.lock();
            populate_random_grid(&mut guard, cols, total_rows, &base_needles[..3], &mut rng);
        }

        for needle in &base_needles {
            let oracle = oracle_for_handle(&handle, needle);
            let (sliced, _) = handle.contains_output_text_with_stats(needle);
            assert_eq!(
                sliced, oracle,
                "case {case}: cols={cols} total_rows={total_rows} needle={needle:?} sliced={sliced} oracle={oracle}"
            );
        }
    }
}

use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{self, Color};
use horizon_sync_protocol::{
    EnvelopePayload, INPUT_MODE_ALT_SCREEN, INPUT_MODE_APP_CURSOR, INPUT_MODE_APP_KEYPAD, INPUT_MODE_BRACKETED_PASTE,
    LineLogBatch, PanelMirrorState, RetentionPolicy, ScreenSnapshot, ScrollbackPageResponse, SyncEnvelope,
    decode_and_sanitize_envelope, encode_envelope, with_kitty_keyboard_flags,
};
use proptest::prelude::*;

use super::{MAX_INCREMENTAL_APPEND_LINES, MAX_MIRROR_FRONT_DEBT, SyncMirrorHandle};
use crate::terminal::{GridScrollTracker, Terminal};

#[derive(Clone, Debug, PartialEq, Eq)]
struct CellSnap {
    c: char,
    fg: Color,
    bg: Color,
    underline: Option<Color>,
    flags: Flags,
    zerowidth: Vec<char>,
    hyperlink: Option<String>,
}

impl CellSnap {
    fn from_cell(cell: &Cell) -> Self {
        Self {
            c: cell.c,
            fg: cell.fg,
            bg: cell.bg,
            underline: cell.underline_color(),
            flags: cell.flags,
            zerowidth: cell.zerowidth().map(<[char]>::to_vec).unwrap_or_default(),
            hyperlink: cell.hyperlink().map(|link| link.uri().to_owned()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MirrorGridSnap {
    rows: usize,
    cols: usize,
    history: Vec<Vec<CellSnap>>,
    screen: Vec<Vec<CellSnap>>,
    cursor: (i32, usize),
    mode: TermMode,
    alt_screen: bool,
    dims: Option<(u16, u16)>,
    history_meter: (usize, usize),
}

fn snapshot_mirror(term: &Terminal) -> MirrorGridSnap {
    let guard = term.term.lock();
    let grid = guard.grid();
    let rows = grid.screen_lines();
    let cols = grid.columns();
    let hist = grid.history_size();
    let mut history = Vec::with_capacity(hist);
    for idx in 0..hist {
        let offset = i32::try_from(hist - idx).expect("history fits i32");
        let line = Line(-offset);
        let row = (0..cols).map(|c| CellSnap::from_cell(&grid[line][Column(c)])).collect();
        history.push(row);
    }
    let mut screen = Vec::with_capacity(rows);
    for r in 0..rows {
        let line = Line(i32::try_from(r).expect("row fits i32"));
        let row = (0..cols).map(|c| CellSnap::from_cell(&grid[line][Column(c)])).collect();
        screen.push(row);
    }
    let cursor = (grid.cursor.point.line.0, grid.cursor.point.column.0);
    let mode = *guard.mode();
    drop(guard);
    MirrorGridSnap {
        rows,
        cols,
        history,
        screen,
        cursor,
        mode,
        alt_screen: term.is_synced_mirror_alt_screen(),
        dims: term.mirror_dimensions(),
        history_meter: term.history_meter_counts(),
    }
}

pub(super) fn assert_matches_full_rebuild(
    inc_term: &Terminal,
    inc_handle: &SyncMirrorHandle,
    state: &PanelMirrorState,
    mirror_cap: usize,
    context: &str,
) {
    let (dims_r, dims_c) = inc_term.mirror_dimensions().unwrap_or((10, 40));
    let (full_term, full_handle) = Terminal::spawn_synced_mirror(dims_r, dims_c, mirror_cap);
    let _ = full_handle.apply_mirror_state(state);

    let inc = snapshot_mirror(inc_term);
    let full = snapshot_mirror(&full_term);
    let debt = inc_handle.front_debt();

    assert!(
        debt <= MAX_MIRROR_FRONT_DEBT,
        "{context}: front_debt {debt} exceeds bound {MAX_MIRROR_FRONT_DEBT}"
    );
    assert_eq!(inc.rows, full.rows, "{context}: screen rows mismatch");
    assert_eq!(inc.cols, full.cols, "{context}: screen cols mismatch");
    assert_eq!(inc.screen, full.screen, "{context}: screen cells differ");
    assert_eq!(inc.cursor, full.cursor, "{context}: cursor differs");
    // Until the first screen of an epoch, a mirror keeps its last known input modes. A new mirror has none.
    let kept = if state.screen().is_none() {
        TermMode::APP_CURSOR | TermMode::APP_KEYPAD | TermMode::BRACKETED_PASTE | TermMode::KITTY_KEYBOARD_PROTOCOL
    } else {
        TermMode::empty()
    };
    assert_eq!(inc.mode - kept, full.mode - kept, "{context}: terminal mode differs");
    assert_eq!(inc.alt_screen, full.alt_screen, "{context}: alt_screen differs");
    assert_eq!(inc.dims, full.dims, "{context}: mirror_dimensions differ");
    assert_eq!(
        inc.history_meter, full.history_meter,
        "{context}: history meter differs"
    );

    assert!(
        inc.history.len() >= full.history.len(),
        "{context}: incremental history ({}) shorter than full rebuild ({})",
        inc.history.len(),
        full.history.len(),
    );
    let slack = inc.history.len() - full.history.len();
    assert!(
        slack as u64 <= debt,
        "{context}: extra history prefix ({slack}) exceeds front_debt ({debt})"
    );
    assert!(
        slack as u64 <= MAX_MIRROR_FRONT_DEBT,
        "{context}: extra history prefix ({slack}) exceeds cap {MAX_MIRROR_FRONT_DEBT}"
    );
    if debt == 0 {
        assert_eq!(slack, 0, "{context}: front_debt == 0 must have zero extra prefix");
    }
    assert_eq!(
        &inc.history[slack..],
        &full.history[..],
        "{context}: history suffix differs from full rebuild (slack={slack}, debt={debt})"
    );
}

pub(super) fn make_batch(epoch: u64, base: u64, start: u64, lines: Vec<String>) -> LineLogBatch {
    LineLogBatch {
        node_id: "home-a".into(),
        panel_id: "p-1".into(),
        epoch,
        base_line_no: base,
        start_line_no: start,
        lines,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn make_screen(
    epoch: u64,
    rev: u64,
    base: u64,
    tail: u64,
    rows: u32,
    cols: u32,
    cursor: (u32, u32, bool),
    input_modes: u32,
    lines: Vec<String>,
) -> ScreenSnapshot {
    ScreenSnapshot {
        node_id: "home-a".into(),
        panel_id: "p-1".into(),
        epoch,
        screen_rev: rev,
        base_line_no: base,
        tail_line_no: tail,
        rows,
        cols,
        cursor_row: cursor.0,
        cursor_col: cursor.1,
        cursor_visible: cursor.2,
        input_modes,
        lines,
    }
}

fn rich_line(seed: u64, kind: u8) -> String {
    match kind % 10 {
        0 => format!("plain-{seed:05}"),
        1 => String::new(),
        2 => format!("\x1b[1;31;42mred-bold-{seed}\x1b[0m tail"),
        3 => format!("\x1b[38;5;208;48;5;236m256col-{seed}\x1b[0m"),
        4 => format!("\x1b[38;2;255;120;40;48;2;12;24;48mrgb-{seed}\x1b[0m"),
        5 => format!("\x1b[2;3;4;7;9mattrs-{seed}\x1b[0m"),
        6 => format!("漢字テスト🚀{seed}✨"),
        7 => format!("┌──┬──┐│box-{seed}│└┴┘"),
        8 => format!("pre \x1b]8;;https://example.com/item/{seed}\x1b\\link-{seed}\x1b]8;;\x1b\\ e\u{0301}"),
        _ => format!("long-wrapped-row-{seed:05}-0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"),
    }
}

fn seed_and_append_batches(
    seed_rows: usize,
    batches: usize,
    batch_size: usize,
) -> (u64, Terminal, SyncMirrorHandle, PanelMirrorState) {
    let cap = 24_000usize;
    let (term, handle) = Terminal::spawn_synced_mirror(10, 80, cap);
    let mut state = PanelMirrorState::with_retention("home-a", "p-1", RetentionPolicy::new(cap, usize::MAX));
    let mut next_line = 0u64;
    while next_line < seed_rows as u64 {
        let chunk = (seed_rows as u64 - next_line).min(512);
        let lines: Vec<String> = (next_line..next_line + chunk).map(|n| format!("seed-{n:05}")).collect();
        let _ = state.apply_line_log_batch(&make_batch(1, state.base_line_no(), next_line, lines));
        next_line += chunk;
    }
    let _ = state.apply_screen_snapshot(&make_screen(
        1,
        1,
        state.base_line_no(),
        state.tail_line_no(),
        10,
        80,
        (0, 4, true),
        0,
        vec!["prompt> ".into()],
    ));
    assert!(handle.apply_mirror_state(&state));
    let before = handle.replayed_scrollback_lines();

    for step in 0..batches {
        let rev = u64::try_from(step + 2).expect("rev fits u64");
        let add = batch_size as u64;
        // At cap, simulate the home advancing the floor on ScreenSnapshot right before the batch arrives.
        if state.scrollback().len() >= cap {
            let new_base = state.base_line_no() + add;
            let _ = state.apply_screen_snapshot(&make_screen(
                1,
                rev * 2,
                new_base,
                state.tail_line_no() + add,
                10,
                80,
                (0, 4, true),
                0,
                vec![format!("prompt-{step}> ")],
            ));
            assert!(handle.apply_mirror_state(&state));
        }
        let lines: Vec<String> = (next_line..next_line + add)
            .map(|n| rich_line(n, u8::try_from(n % 10).expect("mod 10")))
            .collect();
        let _ = state.apply_line_log_batch(&make_batch(1, state.base_line_no(), next_line, lines));
        next_line += add;
        assert!(handle.apply_mirror_state(&state));
    }

    let delta = handle.replayed_scrollback_lines() - before;
    (delta, term, handle, state)
}

#[test]
fn per_payload_work_does_not_grow_with_scrollback() {
    let (delta_1k, term_1k, handle_1k, state_1k) = seed_and_append_batches(1_000, 100, 4);
    let (delta_24k, term_24k, handle_24k, state_24k) = seed_and_append_batches(24_000, 100, 4);

    assert_eq!(delta_1k, 400, "1,000-row mirror must replay only the 400 new lines");
    assert_eq!(delta_24k, 400, "24,000-row mirror must replay only the 400 new lines");
    assert_eq!(handle_1k.front_debt(), 0);
    assert_eq!(handle_24k.front_debt(), 0);
    assert_matches_full_rebuild(&term_1k, &handle_1k, &state_1k, 24_000, "1k final");
    assert_matches_full_rebuild(&term_24k, &handle_24k, &state_24k, 24_000, "24k final");
}

#[test]
fn front_debt_never_exceeds_bound_and_full_path_clears_slack() {
    let cap = 1_024usize;
    let (term, handle) = Terminal::spawn_synced_mirror(4, 32, cap);
    let mut state = PanelMirrorState::with_retention("home-a", "p-1", RetentionPolicy::new(cap, usize::MAX));
    let seed: Vec<String> = (0..700u64).map(|n| format!("row-{n:04}")).collect();
    let _ = state.apply_line_log_batch(&make_batch(1, 0, 0, seed[..500].to_vec()));
    let _ = state.apply_line_log_batch(&make_batch(1, 0, 500, seed[500..].to_vec()));
    let _ = state.apply_screen_snapshot(&make_screen(
        1,
        1,
        0,
        700,
        4,
        32,
        (0, 0, true),
        0,
        vec!["live-0".into()],
    ));
    assert!(handle.apply_mirror_state(&state));
    let after_seed_replayed = handle.replayed_scrollback_lines();
    assert_eq!(after_seed_replayed, 700);
    assert_eq!(handle.front_debt(), 0);

    // Advance base by 1 line 512 times via ScreenSnapshot (no new lines appended).
    // Every step stays on the append path (0 replayed lines), screen matches, and slack stays <= 512.
    for step in 1..=MAX_MIRROR_FRONT_DEBT {
        let _ = state.apply_screen_snapshot(&make_screen(
            1,
            step + 1,
            step,
            700,
            4,
            32,
            (0, 0, true),
            0,
            vec![format!("live-{step}")],
        ));
        assert!(handle.apply_mirror_state(&state));
        assert_eq!(handle.front_debt(), step);
        assert_eq!(handle.replayed_scrollback_lines(), after_seed_replayed);
    }
    assert_eq!(handle.front_debt(), MAX_MIRROR_FRONT_DEBT);
    assert_matches_full_rebuild(&term, &handle, &state, cap, "at max front_debt=512");
    assert_eq!(term.history_size(), 700);

    // One more floor advance crosses 512 -> full path runs, clears all slack, resets front_debt to 0.
    let over = MAX_MIRROR_FRONT_DEBT + 1;
    let _ = state.apply_screen_snapshot(&make_screen(
        1,
        over + 1,
        over,
        700,
        4,
        32,
        (0, 0, true),
        0,
        vec!["after-full".into()],
    ));
    assert!(handle.apply_mirror_state(&state));
    assert_eq!(handle.front_debt(), 0);
    assert_eq!(
        handle.replayed_scrollback_lines(),
        after_seed_replayed + (700 - over),
        "crossing 512 must trigger one full rebuild"
    );
    assert_eq!(term.history_size(), usize::try_from(700 - over).expect("fits"));
    assert_matches_full_rebuild(&term, &handle, &state, cap, "after full path clears slack");

    // Verify exact front_debt accounting when an append crosses the mirror ring-buffer cap C:
    // C = 16, prev_hist = 12, d = 3 (debt=3), then k = 5 pushes 12+5=17 -> only 1 line evicted, so debt=2.
    let small_cap = 16usize;
    let (small_term, small_handle) = Terminal::spawn_synced_mirror(4, 24, small_cap);
    let mut small_state =
        PanelMirrorState::with_retention("home-a", "p-1", RetentionPolicy::new(small_cap, usize::MAX));
    let _ = small_state.apply_line_log_batch(&make_batch(1, 0, 0, (0..12u64).map(|i| format!("c-{i:02}")).collect()));
    assert!(small_handle.apply_mirror_state(&small_state));
    let _ = small_state.apply_screen_snapshot(&make_screen(1, 1, 3, 12, 4, 24, (0, 0, true), 0, vec!["s1".into()]));
    assert!(small_handle.apply_mirror_state(&small_state));
    assert_eq!(small_handle.front_debt(), 3);
    let _ = small_state.apply_line_log_batch(&make_batch(
        1,
        3,
        12,
        (12..17u64).map(|i| format!("c-{i:02}")).collect(),
    ));
    assert!(small_handle.apply_mirror_state(&small_state));
    assert_eq!(
        small_handle.front_debt(),
        2,
        "only 1 line was evicted when crossing cap 16"
    );
    assert_matches_full_rebuild(&small_term, &small_handle, &small_state, small_cap, "cap crossing");

    // Two more appended lines evict the remaining 2 stale lines -> front_debt hits 0 -> exact equality.
    let _ = small_state.apply_line_log_batch(&make_batch(
        1,
        3,
        17,
        (17..19u64).map(|i| format!("c-{i:02}")).collect(),
    ));
    assert!(small_handle.apply_mirror_state(&small_state));
    assert_eq!(small_handle.front_debt(), 0);
    assert_matches_full_rebuild(&small_term, &small_handle, &small_state, small_cap, "cap drained debt");
}

#[test]
fn append_path_falls_back_on_epoch_reset_resize_prepend_and_large_batch() {
    let cap = 4_096usize;
    let (term, handle) = Terminal::spawn_synced_mirror(4, 30, cap);
    let mut state = PanelMirrorState::with_retention("home-a", "p-1", RetentionPolicy::new(cap, usize::MAX));

    // Seed lines 10..30 (base=10 so we can prepend older pages later).
    let _ = state.apply_line_log_batch(&make_batch(
        1,
        10,
        10,
        (10..30u64).map(|i| format!("line-{i:04}")).collect(),
    ));
    let _ = state.apply_screen_snapshot(&make_screen(1, 1, 10, 30, 4, 30, (1, 2, true), 0, vec!["scr".into()]));
    assert!(handle.apply_mirror_state(&state));

    // Build some front_debt via append path.
    let _ = state.apply_screen_snapshot(&make_screen(1, 2, 14, 30, 4, 30, (1, 2, true), 0, vec!["scr2".into()]));
    assert!(handle.apply_mirror_state(&state));
    assert_eq!(handle.front_debt(), 4);

    // 1. Prepend scrollback page (base moves backward 14 -> 11) -> full rebuild clears debt.
    let before = handle.replayed_scrollback_lines();
    assert!(state.prepend_scrollback_page(&ScrollbackPageResponse {
        node_id: "home-a".into(),
        panel_id: "p-1".into(),
        epoch: 1,
        base_line_no: 0,
        start_line_no: 11,
        lines: vec!["old-11".into(), "old-12".into(), "old-13".into()],
        has_more_older: true,
        request_id: 1,
    }));
    assert!(handle.apply_mirror_state(&state));
    assert_eq!(handle.front_debt(), 0);
    assert_eq!(
        handle.replayed_scrollback_lines(),
        before + state.scrollback().len() as u64
    );
    assert_matches_full_rebuild(&term, &handle, &state, cap, "after prepend");

    // 2. Resize between payloads (4x30 -> 6x40) -> full rebuild clears debt.
    let _ = state.apply_screen_snapshot(&make_screen(1, 3, 13, 30, 4, 30, (1, 2, true), 0, vec!["d2".into()]));
    assert!(handle.apply_mirror_state(&state));
    assert_eq!(handle.front_debt(), 2);
    let before = handle.replayed_scrollback_lines();
    let _ = state.apply_screen_snapshot(&make_screen(
        1,
        4,
        13,
        30,
        6,
        40,
        (2, 5, true),
        0,
        vec!["resized".into()],
    ));
    assert!(handle.apply_mirror_state(&state));
    assert_eq!(handle.front_debt(), 0);
    assert_eq!(
        handle.replayed_scrollback_lines(),
        before + state.scrollback().len() as u64
    );
    assert_matches_full_rebuild(&term, &handle, &state, cap, "after resize");

    // 3. Large append (> MAX_INCREMENTAL_APPEND_LINES = 2048) -> full rebuild.
    let mut tail = state.tail_line_no();
    let jump = MAX_INCREMENTAL_APPEND_LINES + 1;
    let mut added = 0u64;
    while added < jump {
        let chunk = (jump - added).min(512);
        let lines = (tail..tail + chunk).map(|i| format!("bulk-{i}")).collect();
        let _ = state.apply_line_log_batch(&make_batch(1, state.base_line_no(), tail, lines));
        tail += chunk;
        added += chunk;
    }
    let before = handle.replayed_scrollback_lines();
    assert!(handle.apply_mirror_state(&state));
    assert_eq!(handle.front_debt(), 0);
    assert_eq!(
        handle.replayed_scrollback_lines(),
        before + state.scrollback().len() as u64
    );
    assert_matches_full_rebuild(&term, &handle, &state, cap, "after >2048 jump");

    // 4. Epoch reset -> full rebuild clears history and debt.
    let _ = state.apply_screen_snapshot(&make_screen(2, 1, 0, 0, 6, 40, (0, 0, true), 0, vec!["epoch-2".into()]));
    assert!(handle.apply_mirror_state(&state));
    assert_eq!(handle.front_debt(), 0);
    assert_eq!(term.history_size(), 0);
    assert_matches_full_rebuild(&term, &handle, &state, cap, "after epoch reset");

    // 5. Empty state reset (epoch == 0, store_id change) -> full rebuild clears history.
    let _ = state.apply_line_log_batch(&make_batch(2, 0, 0, vec!["ep2-a".into(), "ep2-b".into()]));
    assert!(handle.apply_mirror_state(&state));
    assert_eq!(term.history_size(), 2);
    let empty = PanelMirrorState::default();
    assert!(handle.apply_mirror_state(&empty));
    assert_eq!(handle.front_debt(), 0);
    assert_eq!(term.history_size(), 0);
    assert_matches_full_rebuild(&term, &handle, &empty, cap, "after empty reset");
}

struct MirrorPipe {
    src: Terminal,
    src_handle: crate::terminal::SyncTerminalHandle,
    mirror: Terminal,
    mirror_handle: SyncMirrorHandle,
    tracker: GridScrollTracker,
    sent: (u64, u64, u64),
    state: PanelMirrorState,
    parser: ansi::Processor<ansi::StdSyncHandler>,
}

impl MirrorPipe {
    fn new(rows: u16, cols: u16, cap: usize) -> Self {
        let (src, _src_h) = Terminal::spawn_synced_mirror(rows, cols, cap);
        let src_handle = src.sync_handle();
        let (mirror, mirror_handle) = Terminal::spawn_synced_mirror(rows, cols, cap);
        Self {
            src,
            src_handle,
            mirror,
            mirror_handle,
            tracker: GridScrollTracker::default(),
            sent: (0, 0, 0),
            state: PanelMirrorState::with_retention("home-a", "p-1", RetentionPolicy::new(cap, usize::MAX)),
            parser: ansi::Processor::<ansi::StdSyncHandler>::default(),
        }
    }

    fn feed_and_sync(&mut self, bytes: &[u8]) {
        {
            let mut term = self.src.term.lock();
            self.parser.advance(&mut *term, bytes);
        }
        loop {
            let (batches, next_line, snap_opt) =
                self.src_handle
                    .export_step("home-a", "p-1", &mut self.tracker, self.sent);
            let progressed = !batches.is_empty() || snap_opt.is_some();
            for batch in batches {
                let wire = encode_envelope(&SyncEnvelope {
                    payload: Some(EnvelopePayload::LineLogBatch(batch)),
                })
                .expect("encode batch");
                let Some(EnvelopePayload::LineLogBatch(clean)) =
                    decode_and_sanitize_envelope(&wire).expect("decode batch").payload
                else {
                    panic!("expected batch");
                };
                let _ = self.state.apply_line_log_batch(&clean);
                let _ = self.mirror_handle.apply_mirror_state(&self.state);
            }
            if let Some(snap) = snap_opt {
                let rev = snap.screen_rev;
                let wire = encode_envelope(&SyncEnvelope {
                    payload: Some(EnvelopePayload::ScreenSnapshot(snap)),
                })
                .expect("encode snap");
                let Some(EnvelopePayload::ScreenSnapshot(clean)) =
                    decode_and_sanitize_envelope(&wire).expect("decode snap").payload
                else {
                    panic!("expected snap");
                };
                self.sent = (self.tracker.epoch, next_line, rev);
                let _ = self.state.apply_screen_snapshot(&clean);
                let _ = self.mirror_handle.apply_mirror_state(&self.state);
            } else {
                self.sent = (self.tracker.epoch, next_line, self.sent.2);
            }
            if !progressed {
                break;
            }
        }
    }
}

#[test]
fn append_path_preserves_attributes_wide_chars_wrapped_lines_and_alt_screen() {
    let cap = 256usize;
    let mut pipe = MirrorPipe::new(6, 24, cap);

    // Push enough rich lines (colours, styles, wide CJK/emoji, box drawing, OSC 8, soft-wrapped long lines)
    // to scroll into history across multiple incremental payloads.
    pipe.feed_and_sync(
        b"\x1b[1;31;42mRED\x1b[0m \x1b[38;5;208m256\x1b[0m \x1b[38;2;10;200;150mRGB\x1b[0m\r\n\
          \x1b[2;3;4;7;9mstyles\x1b[0m \x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\\r\n\
          \xe6\xbc\xa2\xe5\xad\x97\xf0\x9f\x9a\x80 box \xe2\x94\x8c\xe2\x94\x80\xe2\x94\x90\r\n\
          soft-wrapped-line-0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\r\n\
          row-5\r\nrow-6\r\nrow-7\r\n",
    );
    assert_matches_full_rebuild(
        &pipe.mirror,
        &pipe.mirror_handle,
        &pipe.state,
        cap,
        "after initial rich scroll",
    );
    let before = pipe.mirror_handle.replayed_scrollback_lines();
    let hist_before = pipe.mirror.history_size();
    assert!(hist_before > 0);

    // Stream additional rich lines: must append incrementally without replaying prior history.
    pipe.feed_and_sync(
        b"\x1b[38;2;240;60;90mappend-rgb\x1b[0m \xe3\x83\x86\xe3\x82\xb9\xe3\x83\x88\r\n\
          another-very-long-wrapped-line-0123456789abcdefghijklmnopqrstuvwxyz\r\n",
    );
    let hist_after = pipe.mirror.history_size();
    assert!(hist_after > hist_before);
    assert_eq!(
        pipe.mirror_handle.replayed_scrollback_lines() - before,
        (hist_after - hist_before) as u64,
        "streaming rich output must replay only the newly scrolled rows"
    );
    assert_matches_full_rebuild(
        &pipe.mirror,
        &pipe.mirror_handle,
        &pipe.state,
        cap,
        "after incremental rich append",
    );

    // Enter alternate screen and return to primary screen.
    pipe.feed_and_sync(b"\x1b[?1049h\x1b[2J\x1b[H\x1b[7mALT SCREEN MENU\x1b[0m");
    assert!(pipe.mirror.is_synced_mirror_alt_screen());
    assert_matches_full_rebuild(&pipe.mirror, &pipe.mirror_handle, &pipe.state, cap, "in alt screen");

    pipe.feed_and_sync(b"\x1b[?1049l\r\nback-to-primary\r\n");
    assert!(!pipe.mirror.is_synced_mirror_alt_screen());
    assert_matches_full_rebuild(
        &pipe.mirror,
        &pipe.mirror_handle,
        &pipe.state,
        cap,
        "back from alt screen",
    );
}

#[test]
fn scrolled_back_view_stays_in_place_on_append() {
    let cap = 64usize;
    let (mut term, handle) = Terminal::spawn_synced_mirror(4, 32, cap);
    let mut state = PanelMirrorState::with_retention("home-a", "p-1", RetentionPolicy::new(cap, usize::MAX));

    let _ = state.apply_line_log_batch(&make_batch(
        1,
        0,
        0,
        (0..20u64).map(|i| format!("hist-{i:03}")).collect(),
    ));
    let _ = state.apply_screen_snapshot(&make_screen(1, 1, 0, 20, 4, 32, (0, 0, true), 0, vec!["live-0".into()]));
    assert!(handle.apply_mirror_state(&state));

    // Scroll back 10 lines; viewport shows hist-010..hist-013.
    term.set_scrollback(10);
    let pinned_before = term.viewport_text();
    assert_eq!(pinned_before[0], "hist-010");

    let replayed_before = handle.replayed_scrollback_lines();
    let _ = state.apply_line_log_batch(&make_batch(
        1,
        0,
        20,
        (20..25u64).map(|i| format!("hist-{i:03}")).collect(),
    ));
    assert!(handle.apply_mirror_state(&state));
    assert_eq!(handle.replayed_scrollback_lines() - replayed_before, 5);
    assert_eq!(term.scrollback(), 15);
    assert_eq!(term.viewport_text(), pinned_before);

    // Fill to the 64-line cap and keep appending: display_offset clamps cleanly to cap without full replay.
    let _ = state.apply_line_log_batch(&make_batch(
        1,
        0,
        25,
        (25..70u64).map(|i| format!("hist-{i:03}")).collect(),
    ));
    let before_cap = handle.replayed_scrollback_lines();
    assert!(handle.apply_mirror_state(&state));
    assert_eq!(handle.replayed_scrollback_lines() - before_cap, 45);
    assert_eq!(term.history_size(), cap);
    assert_eq!(term.scrollback(), (15 + 45).min(cap));
}

#[derive(Clone, Debug)]
enum StepOp {
    Append {
        count: usize,
        kind_seed: u8,
        floor_step: u64,
    },
    Screen {
        floor_step: u64,
        cursor_row: u32,
        cursor_col: u32,
        cursor_visible: bool,
        input_modes: u32,
        kind_seed: u8,
    },
    Resize {
        rows: u32,
        cols: u32,
        kind_seed: u8,
    },
    Prepend {
        count: usize,
        kind_seed: u8,
    },
    EpochReset {
        kind_seed: u8,
    },
    FloorJump {
        jump: u64,
        kind_seed: u8,
    },
    ToggleAltScreen,
    DuplicateNoop,
    ResetEmpty,
}

fn step_op_strategy() -> impl Strategy<Value = StepOp> {
    prop_oneof![
        6 => (1usize..=8, any::<u8>(), 0u64..=3).prop_map(|(count, kind_seed, floor_step)| StepOp::Append {
            count,
            kind_seed,
            floor_step,
        }),
        4 => (
            0u64..=5,
            0u32..10,
            0u32..36,
            any::<bool>(),
            prop_oneof![
                Just(0u32),
                Just(INPUT_MODE_APP_CURSOR | INPUT_MODE_BRACKETED_PASTE),
                Just(with_kitty_keyboard_flags(INPUT_MODE_APP_KEYPAD, 1)),
                Just(INPUT_MODE_ALT_SCREEN),
            ],
            any::<u8>(),
        )
            .prop_map(|(floor_step, cursor_row, cursor_col, cursor_visible, input_modes, kind_seed)| {
                StepOp::Screen {
                    floor_step,
                    cursor_row,
                    cursor_col,
                    cursor_visible,
                    input_modes,
                    kind_seed,
                }
            }),
        1 => (1u32..=10, 6u32..=36, any::<u8>()).prop_map(|(rows, cols, kind_seed)| StepOp::Resize {
            rows,
            cols,
            kind_seed,
        }),
        1 => (1usize..=6, any::<u8>()).prop_map(|(count, kind_seed)| StepOp::Prepend { count, kind_seed }),
        1 => any::<u8>().prop_map(|kind_seed| StepOp::EpochReset { kind_seed }),
        1 => (1u64..=20, any::<u8>()).prop_map(|(jump, kind_seed)| StepOp::FloorJump { jump, kind_seed }),
        1 => Just(StepOp::ToggleAltScreen),
        1 => Just(StepOp::DuplicateNoop),
        1 => Just(StepOp::ResetEmpty),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn append_path_matches_full_rebuild(
        init_rows in 1u16..=8,
        init_cols in 8u16..=32,
        mirror_cap in 4usize..=48,
        ret_lines in 4usize..=48,
        ops in prop::collection::vec(step_op_strategy(), 1..=45),
    ) {
        let (term, handle) = Terminal::spawn_synced_mirror(init_rows, init_cols, mirror_cap);
        let ret = RetentionPolicy::new(ret_lines, usize::MAX);
        let mut state = PanelMirrorState::with_retention("home-a", "p-1", ret);
        let mut epoch = 1u64;
        let mut screen_rev = 0u64;
        let mut rows = u32::from(init_rows);
        let mut cols = u32::from(init_cols);
        let mut seq = 0u64;
        let mut alt = false;

        for (idx, op) in ops.into_iter().enumerate() {
            match op {
                StepOp::Append { count, kind_seed, floor_step } => {
                    let start = state.tail_line_no();
                    let base = state.base_line_no().saturating_add(floor_step).min(start);
                    let lines: Vec<String> = (0..count)
                        .map(|i| {
                            seq += 1;
                            rich_line(seq, kind_seed.wrapping_add(u8::try_from(i).unwrap_or(0)))
                        })
                        .collect();
                    let _ = state.apply_line_log_batch(&make_batch(epoch, base, start, lines));
                    let _ = handle.apply_mirror_state(&state);
                }
                StepOp::Screen {
                    floor_step,
                    cursor_row,
                    cursor_col,
                    cursor_visible,
                    input_modes,
                    kind_seed,
                } => {
                    screen_rev += 1;
                    alt = (input_modes & INPUT_MODE_ALT_SCREEN) != 0;
                    let base = state.base_line_no().saturating_add(floor_step).min(state.tail_line_no());
                    let lines: Vec<String> = (0..rows as usize)
                        .map(|r| {
                            seq += 1;
                            rich_line(seq, kind_seed.wrapping_add(u8::try_from(r).unwrap_or(0)))
                        })
                        .collect();
                    let _ = state.apply_screen_snapshot(&make_screen(
                        epoch,
                        screen_rev,
                        base,
                        state.tail_line_no(),
                        rows,
                        cols,
                        (cursor_row % rows, cursor_col % cols, cursor_visible),
                        input_modes,
                        lines,
                    ));
                    let _ = handle.apply_mirror_state(&state);
                }
                StepOp::Resize {
                    rows: new_rows,
                    cols: new_cols,
                    kind_seed,
                } => {
                    rows = new_rows;
                    cols = new_cols;
                    screen_rev += 1;
                    let lines = vec![rich_line(seq + 1, kind_seed)];
                    seq += 1;
                    let _ = state.apply_screen_snapshot(&make_screen(
                        epoch,
                        screen_rev,
                        state.base_line_no(),
                        state.tail_line_no(),
                        rows,
                        cols,
                        (0, 0, true),
                        if alt { INPUT_MODE_ALT_SCREEN } else { 0 },
                        lines,
                    ));
                    let _ = handle.apply_mirror_state(&state);
                }
                StepOp::Prepend { count, kind_seed } => {
                    if state.epoch() > 0 && state.base_line_no() > 0 {
                        let take = (count as u64).min(state.base_line_no());
                        let start = state.base_line_no() - take;
                        let lines: Vec<String> = (0..take)
                            .map(|i| {
                                seq += 1;
                                rich_line(seq, kind_seed.wrapping_add(u8::try_from(i % 10).unwrap_or(0)))
                            })
                            .collect();
                        let _ = state.prepend_scrollback_page(&ScrollbackPageResponse {
                            node_id: "home-a".into(),
                            panel_id: "p-1".into(),
                            epoch: state.epoch(),
                            base_line_no: 0,
                            start_line_no: start,
                            lines,
                            has_more_older: start > 0,
                            request_id: seq,
                        });
                        let _ = handle.apply_mirror_state(&state);
                    }
                }
                StepOp::EpochReset { kind_seed } => {
                    epoch += 1;
                    screen_rev = 1;
                    alt = false;
                    seq += 1;
                    let _ = state.apply_screen_snapshot(&make_screen(
                        epoch,
                        screen_rev,
                        0,
                        0,
                        rows,
                        cols,
                        (0, 0, true),
                        0,
                        vec![rich_line(seq, kind_seed)],
                    ));
                    let _ = handle.apply_mirror_state(&state);
                }
                StepOp::FloorJump { jump, kind_seed } => {
                    screen_rev += 1;
                    let new_base = state.tail_line_no().saturating_add(jump);
                    seq += 1;
                    let _ = state.apply_screen_snapshot(&make_screen(
                        epoch,
                        screen_rev,
                        new_base,
                        new_base,
                        rows,
                        cols,
                        (0, 0, true),
                        if alt { INPUT_MODE_ALT_SCREEN } else { 0 },
                        vec![rich_line(seq, kind_seed)],
                    ));
                    let _ = handle.apply_mirror_state(&state);
                }
                StepOp::ToggleAltScreen => {
                    alt = !alt;
                    screen_rev += 1;
                    let _ = state.apply_screen_snapshot(&make_screen(
                        epoch,
                        screen_rev,
                        state.base_line_no(),
                        state.tail_line_no(),
                        rows,
                        cols,
                        (0, 0, true),
                        if alt { INPUT_MODE_ALT_SCREEN } else { 0 },
                        vec![if alt { "alt-view".into() } else { "primary-view".into() }],
                    ));
                    let _ = handle.apply_mirror_state(&state);
                }
                StepOp::DuplicateNoop => {
                    let prev_replayed = handle.replayed_scrollback_lines();
                    let prev_debt = handle.front_debt();
                    let _ = handle.apply_mirror_state(&state);
                    assert_eq!(handle.replayed_scrollback_lines(), prev_replayed);
                    assert_eq!(handle.front_debt(), prev_debt);
                }
                StepOp::ResetEmpty => {
                    state = PanelMirrorState::with_retention("home-a", "p-1", ret);
                    epoch += 1;
                    screen_rev = 0;
                    alt = false;
                    let _ = handle.apply_mirror_state(&state);
                }
            }
            assert_matches_full_rebuild(&term, &handle, &state, mirror_cap, &format!("step {idx}"));
        }
    }
}

use std::fmt::Write as _;
use std::fs;
use std::time::{Duration, Instant};

use alacritty_terminal::term::{self, Term};
use alacritty_terminal::vte::ansi;
use horizon_conversation::reader::CellAttributes;
use horizon_conversation::{AgentKind, document};

use super::super::{
    CONVERSATION_MAX_CELLS_PER_LINE, CONVERSATION_PARSE_WINDOW, ConversationScrollTracker, extract_grid_snapshot,
    extract_grid_snapshot_from_term, extract_terminal_lines,
};
use super::{SimpleDims, conversation_fixtures_root, feed_lines, make_mirror_terminal};

#[test]
fn base_line_stays_stable_across_5000_lines_and_history_eviction() {
    // Case A: large scrollback (> 5,000 lines), window slides across parse cap.
    let terminal_large = make_mirror_terminal(50, 120, 10_000);
    let mut tracker_large = ConversationScrollTracker::default();

    for batch in 0..50usize {
        let mut chunk = String::new();
        for i in 0..100usize {
            let line_no = batch * 100 + i;
            let _ = write!(chunk, "❯ prompt {line_no}\r\n");
        }
        terminal_large.feed_test_bytes(chunk.as_bytes());
        let extracted = extract_terminal_lines(&terminal_large, &mut tracker_large);
        assert!(extracted.lines.len() <= CONVERSATION_PARSE_WINDOW);

        // Verify the absolute ID of the last prompt line matches its true lifetime index.
        let last_idx = (batch + 1) * 100 - 1;
        let expected_text = format!("❯ prompt {last_idx}");
        let found_pos = extracted
            .lines
            .iter()
            .position(|l| l.text == expected_text)
            .expect("latest prompt line must be present");
        assert_eq!(
            extracted.base_line + found_pos as u64,
            last_idx as u64,
            "absolute line ID drifted at batch {batch}"
        );
    }

    // Case B: small scrollback limit (500) that continuously drops old history.
    let terminal_small = make_mirror_terminal(50, 120, 500);
    let mut tracker_small = ConversationScrollTracker::default();

    for batch in 0..100usize {
        let mut chunk = String::new();
        for i in 0..50usize {
            let line_no = batch * 50 + i;
            let _ = write!(chunk, "● answer {line_no}\r\n");
        }
        terminal_small.feed_test_bytes(chunk.as_bytes());
        let extracted = extract_terminal_lines(&terminal_small, &mut tracker_small);

        let last_idx = (batch + 1) * 50 - 1;
        let expected_text = format!("● answer {last_idx}");
        let found_pos = extracted
            .lines
            .iter()
            .position(|l| l.text == expected_text)
            .expect("latest answer line must be present");
        assert_eq!(
            extracted.base_line + found_pos as u64,
            last_idx as u64,
            "absolute line ID drifted under eviction at batch {batch}"
        );
    }
}

#[test]
fn base_line_handles_clear_reset_alt_screen_and_resize() {
    let mut term = Term::new(
        term::Config {
            scrolling_history: 256,
            ..term::Config::default()
        },
        &SimpleDims { rows: 10, cols: 40 },
        alacritty_terminal::event::VoidListener,
    );
    let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();
    let mut tracker = ConversationScrollTracker::default();

    // Feed 25 lines so 15 scroll into history.
    for i in 0..25 {
        parser.advance(&mut term, format!("line {i}\r\n").as_bytes());
    }
    let snap1 = extract_grid_snapshot_from_term(&term, &mut tracker);
    let lines1 = snap1.into_terminal_lines();
    assert_eq!(lines1.base_line, 0);
    assert_eq!(lines1.lines[0].text, "line 0");

    // Enter alternate screen: snapshot reports alt-screen, tracker stays intact.
    parser.advance(&mut term, b"\x1b[?1049hfullscreen app");
    let alt_snap = extract_grid_snapshot_from_term(&term, &mut tracker);
    assert!(alt_snap.is_alternate_screen());

    // Leave alternate screen: primary grid base_line and lines resume unchanged.
    parser.advance(&mut term, b"\x1b[?1049l");
    let after_alt = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert_eq!(after_alt.base_line, 0);
    assert_eq!(after_alt.lines[0].text, "line 0");

    // Clear viewport only (CSI 2 J): scrollback and base_line stay intact.
    parser.advance(&mut term, b"\x1b[2J\x1b[Hafter clear");
    let after_clear = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert_eq!(after_clear.base_line, 0);
    assert_eq!(after_clear.lines[0].text, "line 0");

    // Row-only resize (10 -> 14 rows, same 40 cols): lines pulled from history keep base_line = 0.
    term.resize(SimpleDims { rows: 14, cols: 40 });
    let after_row_grow = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert_eq!(after_row_grow.base_line, 0);
    assert_eq!(after_row_grow.lines[0].text, "line 0");

    // Column resize (40 -> 60 -> 40 cols): logical lines stay intact with stable base_line = 0.
    term.resize(SimpleDims { rows: 14, cols: 60 });
    let after_col_grow = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert_eq!(
        after_col_grow.base_line, 0,
        "widening column resize must keep base_line stable"
    );
    assert_eq!(after_col_grow.lines[0].text, "line 0");

    term.resize(SimpleDims { rows: 14, cols: 20 });
    let after_col_shrink = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert_eq!(
        after_col_shrink.base_line, 0,
        "narrowing column resize must keep base_line stable"
    );
    assert_eq!(after_col_shrink.lines[0].text, "line 0");
    let post_resize_base = after_col_shrink.base_line;

    // Terminal reset (ESC c) + clear scrollback (CSI 3 J): monotonic advance.
    parser.advance(&mut term, b"\x1bc\x1b[3Jfresh start");
    let after_reset = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert!(
        after_reset.base_line > post_resize_base,
        "reset must advance base_line monotonically"
    );
    assert_eq!(after_reset.lines[0].text, "fresh start");
}

#[test]
fn lock_hold_time_for_2000_lines_of_200_cols_meets_budget() {
    const SAMPLES: usize = 5;

    let terminal = make_mirror_terminal(50, 200, 4_096);
    let mut tracker = ConversationScrollTracker::default();
    let body = "a".repeat(190);
    // Stream 2,000 lines in 5 batches of 400 lines so the incremental history
    // cache fills to the full CONVERSATION_PARSE_WINDOW without exceeding the
    // per-lock cell cap on any single update.
    for batch in 0..5usize {
        let mut payload = String::with_capacity(400 * 215);
        for offset in 0..400usize {
            let i = batch * 400 + offset;
            if i > 0 {
                payload.push_str("\r\n");
            }
            let _ = write!(payload, "\x1b[38;5;{}m{:04} {body}\x1b[0m", i % 256, i);
        }
        terminal.feed_test_bytes(payload.as_bytes());
        let warmup = extract_grid_snapshot(&terminal, &mut tracker);
        assert!(!warmup.is_alternate_screen());
    }

    // Take the best of several samples so a single OS scheduling pause on a
    // shared CI runner does not cause a false failure.
    let mut best_elapsed = Duration::MAX;
    let mut last_snapshot = None;
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let snapshot = extract_grid_snapshot(&terminal, &mut tracker);
        best_elapsed = best_elapsed.min(start.elapsed());
        last_snapshot = Some(snapshot);
    }

    let lines = last_snapshot.expect("at least one sample").into_terminal_lines();
    assert_eq!(lines.lines.len(), CONVERSATION_PARSE_WINDOW);

    eprintln!(
        "conversation snapshot lock hold (2000x200, best of {SAMPLES}): {:.3} ms",
        best_elapsed.as_secs_f64() * 1000.0
    );

    if cfg!(debug_assertions) {
        // Measured debug time is ~0.12 ms (steady-state cached scrollback);
        // keep generous headroom (>20x) for busy shared CI runners.
        assert!(
            best_elapsed < Duration::from_millis(50),
            "2000x200 snapshot lock hold best of {SAMPLES} took {best_elapsed:?} in debug build"
        );
    } else {
        assert!(
            best_elapsed < Duration::from_millis(1),
            "2000x200 snapshot lock hold best of {SAMPLES} took {best_elapsed:?}, exceeding 1 ms release target"
        );
    }
}

#[test]
fn wrapped_300_char_prose_line_in_80_col_terminal_is_one_logical_line() {
    let terminal = make_mirror_terminal(24, 80, 256);
    let prose = "Twice a day these sea stars cling to the tide-pool granite while cold Atlantic swells wash across the kelp beds, carrying tiny crustaceans and plankton into every crevice along the shore so that filter feeders and grazers alike can thrive through the changing seasons without ever leaving the shelter of the rock.";
    assert!(prose.len() >= 300, "test prose must be at least 300 chars");
    feed_lines(&terminal, &[prose, "Short second line"]);

    let mut tracker = ConversationScrollTracker::default();
    let extracted = extract_terminal_lines(&terminal, &mut tracker);

    assert_eq!(extracted.base_line, 0);
    assert_eq!(extracted.lines.len(), 2);
    assert_eq!(extracted.lines[0].text, prose);
    assert_eq!(extracted.lines[1].text, "Short second line");
}

#[test]
fn wide_char_at_wrap_column_and_osc8_link_across_wrap_join_cleanly() {
    // 20-column terminal:
    // Line 0: 19 ASCII chars + wide CJK char '你' at col 19 (forces LEADING_WIDE_CHAR_SPACER + WRAPLINE) + "好!"
    // Line 1: styled bold text + OSC 8 link that crosses column 20 into row 2.
    let terminal = make_mirror_terminal(24, 20, 256);
    let wide_wrap = "1234567890123456789你好!";
    let link_uri = "https://example.com/tide-pool/sea-stars";
    let link_wrap = format!("See \x1b[1m\x1b]8;;{link_uri}\x1b\\very-long-tide-pool-link\x1b]8;;\x1b\\\x1b[0m ok");
    feed_lines(&terminal, &[wide_wrap, &link_wrap]);

    let mut tracker = ConversationScrollTracker::default();
    let extracted = extract_terminal_lines(&terminal, &mut tracker);

    assert_eq!(extracted.base_line, 0);
    assert_eq!(extracted.lines.len(), 2);
    assert_eq!(extracted.lines[0].text, wide_wrap);
    assert_eq!(extracted.lines[1].text, "See very-long-tide-pool-link ok");

    let link_run = extracted.lines[1]
        .runs
        .iter()
        .find(|r| &extracted.lines[1].text[r.start..r.end] == "very-long-tide-pool-link")
        .expect("OSC 8 link across wrap must coalesce into one run");
    assert_eq!(link_run.link_uri.as_deref(), Some(link_uri));
    assert!(link_run.attributes.contains(CellAttributes::BOLD));
}

#[test]
fn logical_line_exceeding_cell_cap_is_cut_once_and_tail_is_skipped() {
    let terminal = make_mirror_terminal(30, 80, 1_024);
    let over_cap = format!("{}{}", "a".repeat(CONVERSATION_MAX_CELLS_PER_LINE), "Z".repeat(500));
    feed_lines(&terminal, &["before", &over_cap, "after"]);

    let mut tracker = ConversationScrollTracker::default();
    let extracted = extract_terminal_lines(&terminal, &mut tracker);

    assert_eq!(extracted.base_line, 0);
    assert_eq!(
        extracted.lines.len(),
        3,
        "tail past cell cap must be skipped, not turned into a new logical line"
    );
    assert_eq!(extracted.lines[0].text, "before");
    assert_eq!(extracted.lines[1].text.len(), CONVERSATION_MAX_CELLS_PER_LINE);
    assert!(extracted.lines[1].text.chars().all(|c| c == 'a'));
    assert_eq!(extracted.lines[2].text, "after");
}

#[test]
fn history_eviction_mid_wrapped_line_drops_partial_prefix_and_keeps_base_line_stable() {
    // 20-col, 4-row terminal with scrolling_history = 6 (total capacity 10 grid rows).
    let mut term = Term::new(
        term::Config {
            scrolling_history: 6,
            ..term::Config::default()
        },
        &SimpleDims { rows: 4, cols: 20 },
        alacritty_terminal::event::VoidListener,
    );
    let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();
    let mut tracker = ConversationScrollTracker::default();

    // Logical line 0: 55 chars -> 3 grid rows (20 + 20 + 15).
    // Logical lines 1..=5: short 1-row lines.
    // Total = 8 grid rows (4 in history, 4 on screen), no eviction yet.
    let long0 = "L0-aaaaaaaaaaaaaaaaaL0-bbbbbbbbbbbbbbbbbL0-cccccccccccc";
    assert_eq!(long0.len(), 55);
    parser.advance(&mut term, format!("{long0}\r\n").as_bytes());
    for i in 1..=5 {
        parser.advance(&mut term, format!("short-{i}\r\n").as_bytes());
    }
    let snap0 = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert_eq!(snap0.base_line, 0);
    assert_eq!(snap0.lines[0].text, long0);
    assert_eq!(snap0.lines[1].text, "short-1");
    assert_eq!(snap0.lines[5].text, "short-5");

    // Push 2 more short lines (6, 7): total 11 rows -> 1st row of long0 is evicted!
    // long0 is now partly evicted (2 continuation rows remain at top of history);
    // those continuation rows must be dropped and base_line must advance to 1 ("short-1").
    for i in 6..=7 {
        parser.advance(&mut term, format!("short-{i}\r\n").as_bytes());
    }
    let snap1 = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert_eq!(
        snap1.base_line, 1,
        "partial eviction of logical line 0 must advance base_line to 1"
    );
    assert_eq!(
        snap1.lines[0].text, "short-1",
        "partial tail of logical line 0 must be dropped"
    );
    let pos7 = snap1
        .lines
        .iter()
        .position(|l| l.text == "short-7")
        .expect("short-7 present");
    assert_eq!(snap1.base_line + pos7 as u64, 7);

    // Push 1 more short line (8): evicts 2nd row of long0 (already dropped);
    // base_line must stay 1 and short-1 must still be lines[0].
    parser.advance(&mut term, b"short-8\r\n");
    let snap2 = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert_eq!(snap2.base_line, 1);
    assert_eq!(snap2.lines[0].text, "short-1");

    // Push 1 more short line (9): evicts 3rd (last) row of long0 (already dropped);
    // base_line must still stay 1.
    parser.advance(&mut term, b"short-9\r\n");
    let snap3 = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert_eq!(snap3.base_line, 1);
    assert_eq!(snap3.lines[0].text, "short-1");

    // Push 1 more short line (10): evicts short-1; base_line must advance to 2 ("short-2").
    parser.advance(&mut term, b"short-10\r\n");
    let snap4 = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
    assert_eq!(snap4.base_line, 2);
    assert_eq!(snap4.lines[0].text, "short-2");
    let pos10 = snap4
        .lines
        .iter()
        .position(|l| l.text == "short-10")
        .expect("short-10 present");
    assert_eq!(snap4.base_line + pos10 as u64, 10);
}

#[test]
fn column_resize_200_to_60_to_200_preserves_lines_base_line_and_block_ids() {
    let cases = [
        ("c3-lists-and-tables.txt", AgentKind::Claude),
        ("q1-single-two-options.txt", AgentKind::Claude),
        ("c18-codex.txt", AgentKind::Codex),
        ("c18-opencode-wide.txt", AgentKind::OpenCode),
    ];

    for (file, kind) in cases {
        let fixture_path = conversation_fixtures_root().join("terminal").join(file);
        let raw_text = fs::read_to_string(&fixture_path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", fixture_path.display()));
        let unescaped = raw_text.replace("\\x1b", "\x1b").replace("\\x20", " ");
        let raw_lines: Vec<&str> = unescaped.split('\n').collect();

        let mut term = Term::new(
            term::Config {
                scrolling_history: 4_096,
                ..term::Config::default()
            },
            &SimpleDims { rows: 50, cols: 200 },
            alacritty_terminal::event::VoidListener,
        );
        let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();
        let mut bytes = Vec::new();
        for (idx, line) in raw_lines.iter().enumerate() {
            if idx > 0 {
                bytes.extend_from_slice(b"\x1b[0m\x1b]8;;\x1b\\\r\n");
            }
            bytes.extend_from_slice(line.as_bytes());
        }
        parser.advance(&mut term, &bytes);

        let mut tracker = ConversationScrollTracker::default();
        let lines_200 = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
        let doc_200 = document::build(kind, &lines_200, None);
        assert!(
            !doc_200.blocks.is_empty(),
            "{file} must produce at least one conversation block at 200 cols"
        );

        term.resize(SimpleDims { rows: 50, cols: 60 });
        let lines_60 = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
        let doc_60 = document::build(kind, &lines_60, None);

        term.resize(SimpleDims { rows: 50, cols: 200 });
        let lines_back = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
        let doc_back = document::build(kind, &lines_back, None);

        let texts_200: Vec<&str> = lines_200.lines.iter().map(|l| l.text.as_str()).collect();
        let texts_60: Vec<&str> = lines_60.lines.iter().map(|l| l.text.as_str()).collect();
        let texts_back: Vec<&str> = lines_back.lines.iter().map(|l| l.text.as_str()).collect();

        assert_eq!(
            lines_60.base_line, lines_200.base_line,
            "{file}: base_line changed at 60 cols"
        );
        assert_eq!(
            lines_back.base_line, lines_200.base_line,
            "{file}: base_line changed back at 200 cols"
        );
        assert_eq!(texts_60, texts_200, "{file}: logical line texts changed at 60 cols");
        assert_eq!(
            texts_back, texts_200,
            "{file}: logical line texts changed back at 200 cols"
        );
        assert_eq!(doc_60, doc_200, "{file}: document blocks/ids changed at 60 cols");
        assert_eq!(
            doc_back, doc_200,
            "{file}: document blocks/ids changed back at 200 cols"
        );
    }
}

#[test]
fn property_document_identical_across_scrollback_screen_splits_and_resize_sequences() {
    let fixtures = [
        "c26-claude-plain-answer.txt",
        "c27-claude-perm-bash-open.txt",
        "c28-claude-perm-edit-open.txt",
        "c29-claude-scrollback-redraw.txt",
    ];

    for file in fixtures {
        let fixture_path = conversation_fixtures_root().join("terminal").join(file);
        let raw_text = fs::read_to_string(&fixture_path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", fixture_path.display()));
        let unescaped = raw_text.replace("\\x1b", "\x1b").replace("\\x20", " ");
        let raw_lines: Vec<&str> = unescaped.split('\n').collect();

        let mut bytes = Vec::new();
        for (idx, line) in raw_lines.iter().enumerate() {
            if idx > 0 {
                bytes.extend_from_slice(b"\x1b[0m\x1b]8;;\x1b\\\r\n");
            }
            bytes.extend_from_slice(line.as_bytes());
        }

        let replay_at = |rows: usize, cols: usize| {
            let mut term = Term::new(
                term::Config {
                    scrolling_history: 4_096,
                    ..term::Config::default()
                },
                &SimpleDims { rows, cols },
                alacritty_terminal::event::VoidListener,
            );
            let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();
            parser.advance(&mut term, &bytes);
            let mut tracker = ConversationScrollTracker::default();
            let lines = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
            let doc = document::build(AgentKind::Claude, &lines, None);
            (term, tracker, doc)
        };

        // Reference: tall terminal where all lines sit on screen (zero scrollback).
        let (_, _, ref_doc) = replay_at(200, 160);
        assert!(
            !ref_doc.blocks.is_empty(),
            "{file} must produce conversation blocks in reference replay"
        );

        // Split the exact same terminal content across scrollback and screen at many row heights.
        for rows in [8, 12, 17, 23, 30, 40, 55, 75, 100] {
            let (_, _, split_doc) = replay_at(rows, 160);
            assert_eq!(
                split_doc, ref_doc,
                "{file}: document differed when split across scrollback/screen at rows={rows}"
            );
        }

        // Apply a deterministic sequence of row and column resizes on one live terminal.
        let (mut term, mut tracker, initial_doc) = replay_at(32, 160);
        assert_eq!(initial_doc, ref_doc);

        let mut seed: u64 = 0x5EED_CAFE_1234_5678;
        let mut next_u64 = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for step in 0..30 {
            let rows = 10 + usize::try_from(next_u64() % 70).unwrap_or(0);
            let cols = 52 + usize::try_from(next_u64() % 130).unwrap_or(0);
            term.resize(SimpleDims { rows, cols });
            let lines = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
            let doc = document::build(AgentKind::Claude, &lines, None);
            assert_eq!(
                doc, ref_doc,
                "{file}: document diverged at resize step {step} ({rows}x{cols})"
            );
        }
    }
}

#[test]
fn real_codex_and_claude_recordings_wrapline_join_at_40_60_80_120_cols() {
    use std::fs;
    use std::path::PathBuf;

    use alacritty_terminal::term::{self, Term};
    use alacritty_terminal::vte::ansi;
    use horizon_conversation::{AgentKind, document};

    let fixtures_dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../horizon-conversation/tests/fixtures/terminal");
    let fixtures = [
        (AgentKind::Codex, "codex-picture-ran-session.txt"),
        (AgentKind::Codex, "codex-perm-command-reason.txt"),
        (AgentKind::Claude, "claude-notices-and-tools.txt"),
        (AgentKind::Claude, "claude-webfetch-perm.txt"),
    ];

    for (kind, file) in fixtures {
        let fixture_path = fixtures_dir.join(file);
        let raw_text = fs::read_to_string(&fixture_path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", fixture_path.display()));
        let unescaped = raw_text.replace("\\x1b", "\x1b").replace("\\x20", " ");
        let raw_lines: Vec<&str> = unescaped.split('\n').collect();

        let mut bytes = Vec::new();
        for (idx, line) in raw_lines.iter().enumerate() {
            if idx > 0 {
                bytes.extend_from_slice(b"\x1b[0m\x1b]8;;\x1b\\\r\n");
            }
            bytes.extend_from_slice(line.as_bytes());
        }

        let replay_at = |rows: usize, cols: usize| {
            let mut term = Term::new(
                term::Config {
                    scrolling_history: 4_096,
                    ..term::Config::default()
                },
                &SimpleDims { rows, cols },
                alacritty_terminal::event::VoidListener,
            );
            let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();
            parser.advance(&mut term, &bytes);
            let mut tracker = ConversationScrollTracker::default();
            let lines = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
            let doc = document::build(kind, &lines, None);
            (term, tracker, doc)
        };

        let (mut term, mut tracker, ref_doc) = replay_at(40, 120);
        assert!(ref_doc.has_conversation_form, "{file}: expected conversation form");

        // Fresh replay at narrow widths (40, 60, 80, 120 cols) using grid WRAPLINE joining.
        for cols in [40usize, 60, 80, 120] {
            let (_, _, narrow_doc) = replay_at(40, cols);
            assert_eq!(
                narrow_doc, ref_doc,
                "{file}: fresh WRAPLINE replay diverged at cols={cols}"
            );
        }

        // Live column shrink from 120 -> 80 -> 60 -> 40 cols on one terminal.
        for cols in [80usize, 60, 40] {
            term.resize(SimpleDims { rows: 40, cols });
            let lines = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
            let doc = document::build(kind, &lines, None);
            assert_eq!(doc, ref_doc, "{file}: live column shrink diverged at cols={cols}");
        }
    }
}

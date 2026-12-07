use std::collections::HashMap;
use std::fmt::Write as _;

use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags as CellFlags;
use alacritty_terminal::term::{self, Term};
use alacritty_terminal::vte::ansi;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockId, ConversationDocument, document};

use super::super::{
    CONVERSATION_MAX_CELLS_PER_LINE, CONVERSATION_MAX_SNAPSHOT_ROWS, CONVERSATION_PARSE_WINDOW,
    ConversationScrollTracker, conversation_lock_row_budget, extract_grid_snapshot_from_term,
};
use super::SimpleDims;
use crate::terminal::is_trailing_blank_cell;

fn make_term(
    rows: usize,
    cols: usize,
    scrolling_history: usize,
) -> (Term<alacritty_terminal::event::VoidListener>, ansi::Processor) {
    let term = Term::new(
        term::Config {
            scrolling_history,
            ..term::Config::default()
        },
        &SimpleDims { rows, cols },
        alacritty_terminal::event::VoidListener,
    );
    let parser = ansi::Processor::<ansi::StdSyncHandler>::default();
    (term, parser)
}

fn extract_and_build(
    term: &Term<alacritty_terminal::event::VoidListener>,
    tracker: &mut ConversationScrollTracker,
) -> (TerminalLines, ConversationDocument) {
    let cols = term.grid().columns();
    let lines = extract_grid_snapshot_from_term(term, tracker).into_terminal_lines();
    let budget = conversation_lock_row_budget(cols);
    assert!(
        tracker.last_lock_rows_read() <= budget && budget <= CONVERSATION_MAX_SNAPSHOT_ROWS,
        "lock rows read {} exceeded budget {budget}",
        tracker.last_lock_rows_read()
    );
    let doc = document::build(AgentKind::Claude, &lines, None);
    (lines, doc)
}

fn line_texts(lines: &TerminalLines) -> Vec<&str> {
    lines.lines.iter().map(|l| l.text.as_str()).collect()
}

fn block_ids(doc: &ConversationDocument) -> Vec<BlockId> {
    doc.blocks.iter().map(|b| b.id).collect()
}

fn assert_unchanged(
    before_lines: &TerminalLines,
    before_doc: &ConversationDocument,
    after_lines: &TerminalLines,
    after_doc: &ConversationDocument,
    context: &str,
) {
    assert_eq!(
        after_lines.base_line, before_lines.base_line,
        "{context}: base_line changed"
    );
    assert_eq!(
        line_texts(after_lines),
        line_texts(before_lines),
        "{context}: logical lines changed"
    );
    assert_eq!(
        block_ids(after_doc),
        block_ids(before_doc),
        "{context}: block IDs changed"
    );
    assert_eq!(after_doc, before_doc, "{context}: document changed");
}

/// Straightforward full-grid reference model: scans every row from `-hist` to
/// `screen - 1`, trims trailing blank rows, joins `WRAPLINE`-connected rows
/// into logical lines cut at `CONVERSATION_MAX_CELLS_PER_LINE`, and keeps the
/// trailing `CONVERSATION_PARSE_WINDOW` logical lines.
fn simple_full_grid_model(term: &Term<alacritty_terminal::event::VoidListener>) -> Vec<String> {
    let grid = term.grid();
    let hist = grid.history_size();
    let screen = grid.screen_lines();
    let grid_cols = grid.columns();
    let cols = grid_cols.min(CONVERSATION_MAX_CELLS_PER_LINE);
    if cols == 0 || (hist == 0 && screen == 0) {
        return Vec::new();
    }

    let mut raw_rows: Vec<(String, bool)> = Vec::with_capacity(hist + screen);
    let hist_i32 = i32::try_from(hist).unwrap_or(i32::MAX);
    let screen_i32 = i32::try_from(screen).unwrap_or(i32::MAX);
    for line_idx in -hist_i32..screen_i32 {
        let row = &grid[Line(line_idx)];
        let wrapped = grid_cols > 0 && row[Column(grid_cols - 1)].flags.contains(CellFlags::WRAPLINE);
        let end = if wrapped {
            cols
        } else {
            let mut e = cols;
            while e > 0 && is_trailing_blank_cell(&row[Column(e - 1)]) {
                e -= 1;
            }
            e
        };
        let mut text = String::new();
        for col in 0..end {
            let cell = &row[Column(col)];
            if cell
                .flags
                .intersects(CellFlags::WIDE_CHAR_SPACER | CellFlags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let code = u32::from(cell.c);
            let is_printable_ascii = (0x20..0x7f).contains(&code);
            let hidden =
                cell.flags.contains(CellFlags::HIDDEN) || (!is_printable_ascii && (code < 0x20 || cell.c.is_control()));
            text.push(if hidden { ' ' } else { cell.c });
        }
        raw_rows.push((text, wrapped));
    }

    // Trim trailing blank rows (only when not preceded by a wrapped row).
    while let Some((text, _)) = raw_rows.last() {
        let prev_wrapped = raw_rows.len() >= 2 && raw_rows[raw_rows.len() - 2].1;
        if prev_wrapped || !text.bytes().all(|b| b == b' ') {
            break;
        }
        raw_rows.pop();
    }
    if raw_rows.is_empty() {
        return Vec::new();
    }

    let mut logical = Vec::new();
    let mut current = String::new();
    let mut current_cells = 0usize;
    let total_rows = raw_rows.len();
    for (idx, (text, wrapped)) in raw_rows.into_iter().enumerate() {
        for ch in text.chars() {
            if current_cells >= CONVERSATION_MAX_CELLS_PER_LINE {
                break;
            }
            current.push(ch);
            current_cells += 1;
        }
        let continues = wrapped && idx + 1 < total_rows;
        if !continues {
            logical.push(std::mem::take(&mut current));
            current_cells = 0;
        }
    }

    if logical.len() > CONVERSATION_PARSE_WINDOW {
        logical.drain(..logical.len() - CONVERSATION_PARSE_WINDOW);
    }
    logical
}

fn feed_conversation_turns(
    term: &mut Term<alacritty_terminal::event::VoidListener>,
    parser: &mut ansi::Processor,
    turns: usize,
    long_every: usize,
) {
    for i in 0..turns {
        if i > 0 {
            parser.advance(term, b"\r\n");
        }
        let prompt = if long_every > 0 && i % long_every == 0 {
            format!("❯ Question {i:02} about the tide-pool kelp beds and granite shore shelves")
        } else {
            format!("❯ Question {i:02}")
        };
        let answer = if long_every > 0 && i % long_every == 0 {
            format!("● Answer {i:02} explains how sea stars cling tightly through every Atlantic swell")
        } else {
            format!("● Answer {i:02} ok")
        };
        parser.advance(term, format!("{prompt}\r\n{answer}").as_bytes());
    }
}

#[test]
fn rows_grow_with_less_equal_and_more_history_preserves_ids_and_wrapped_boundary() {
    // 1. Less history than growth (exact review finding: 10 rows, 3 history -> 20 rows),
    //    with a wrapped line straddling the history/screen boundary.
    {
        let (mut term, mut parser) = make_term(10, 30, 128);
        // 3 turns with wrapped lines -> 12-13 rows total (~3 rows in history, 10 on screen).
        feed_conversation_turns(&mut term, &mut parser, 4, 2);
        while term.grid().history_size() < 3 {
            parser.advance(&mut term, "\r\n● filler line".as_bytes());
        }
        let hist_before = term.grid().history_size();
        assert!(
            hist_before > 0 && hist_before < 10,
            "need 0 < hist < 10, got {hist_before}"
        );

        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);
        assert!(!before_doc.blocks.is_empty());

        term.resize(SimpleDims { rows: 20, cols: 30 });
        assert_eq!(term.grid().history_size(), 0);
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(
            &before_lines,
            &before_doc,
            &after_lines,
            &after_doc,
            "rows grow with less history than growth",
        );
    }

    // 2. Equal history to growth (10 rows, 5 history -> 15 rows) with wrapped line at boundary.
    {
        let (mut term, mut parser) = make_term(10, 30, 128);
        feed_conversation_turns(&mut term, &mut parser, 4, 1);
        while term.grid().history_size() < 5 {
            parser.advance(&mut term, "\r\n● pad".as_bytes());
        }
        let hist_before = term.grid().history_size();
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);
        assert!(!before_doc.blocks.is_empty());

        term.resize(SimpleDims {
            rows: 10 + hist_before,
            cols: 30,
        });
        assert_eq!(term.grid().history_size(), 0);
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(
            &before_lines,
            &before_doc,
            &after_lines,
            &after_doc,
            "rows grow with equal history to growth",
        );
    }

    // 3. More history than growth (10 rows, > 10 history -> 14 rows) with wrapped line at boundary.
    {
        let (mut term, mut parser) = make_term(10, 30, 128);
        feed_conversation_turns(&mut term, &mut parser, 8, 1);
        assert!(term.grid().history_size() > 8);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);
        assert!(!before_doc.blocks.is_empty());

        term.resize(SimpleDims { rows: 14, cols: 30 });
        assert!(term.grid().history_size() > 0);
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(
            &before_lines,
            &before_doc,
            &after_lines,
            &after_doc,
            "rows grow with more history than growth",
        );
    }

    // 4. Empty history growth (10 rows, 0 history -> 20 rows) with wrapped lines.
    {
        let (mut term, mut parser) = make_term(10, 30, 128);
        feed_conversation_turns(&mut term, &mut parser, 1, 1);
        assert_eq!(term.grid().history_size(), 0);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);
        assert!(!before_doc.blocks.is_empty());

        term.resize(SimpleDims { rows: 20, cols: 30 });
        assert_eq!(term.grid().history_size(), 0);
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(
            &before_lines,
            &before_doc,
            &after_lines,
            &after_doc,
            "rows grow with empty history",
        );
    }
}

#[test]
fn rows_shrink_cursor_top_middle_and_bottom_preserves_ids_and_wrapped_boundary() {
    // 1. Cursor at top (blank rows trimmed below, hist == 0 and hist > 0).
    for with_history in [false, true] {
        let (mut term, mut parser) = make_term(20, 30, 128);
        if with_history {
            feed_conversation_turns(&mut term, &mut parser, 10, 1);
            // Grow so cursor is near top after CSI 2 J + short output.
            parser.advance(&mut term, b"\x1b[2J\x1b[H");
            feed_conversation_turns(&mut term, &mut parser, 1, 1);
        } else {
            feed_conversation_turns(&mut term, &mut parser, 1, 1);
        }
        let hist_before = term.grid().history_size();
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);
        assert!(!before_doc.blocks.is_empty());

        // Cursor is within top 6 rows; shrinking 20 -> 10 trims blank rows only.
        term.resize(SimpleDims { rows: 10, cols: 30 });
        assert_eq!(term.grid().history_size(), hist_before);
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(
            &before_lines,
            &before_doc,
            &after_lines,
            &after_doc,
            &format!("rows shrink cursor at top (with_history={with_history})"),
        );
    }

    // 2. Cursor in middle (top rows pushed to history + bottom blank rows trimmed),
    //    with wrapped line split across the history/screen boundary.
    {
        let (mut term, mut parser) = make_term(20, 30, 128);
        feed_conversation_turns(&mut term, &mut parser, 2, 1);
        assert_eq!(term.grid().history_size(), 0);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);
        assert!(!before_doc.blocks.is_empty());

        // Cursor is around row 12-15; shrinking 20 -> 8 pushes top rows to history
        // and trims blank bottom rows.
        term.resize(SimpleDims { rows: 8, cols: 30 });
        assert!(term.grid().history_size() > 0);
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(
            &before_lines,
            &before_doc,
            &after_lines,
            &after_doc,
            "rows shrink cursor in middle",
        );
    }

    // 3. Cursor at bottom (top screen rows pushed to history, wrapped line at boundary).
    {
        let (mut term, mut parser) = make_term(12, 30, 128);
        feed_conversation_turns(&mut term, &mut parser, 6, 1);
        let hist_before = term.grid().history_size();
        assert!(hist_before > 0);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);
        assert!(!before_doc.blocks.is_empty());

        term.resize(SimpleDims { rows: 6, cols: 30 });
        assert_eq!(term.grid().history_size(), hist_before + 6);
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(
            &before_lines,
            &before_doc,
            &after_lines,
            &after_doc,
            "rows shrink cursor at bottom",
        );
    }
}

#[test]
fn columns_change_and_rows_plus_columns_change_together_preserve_ids_with_wrapped_boundary() {
    let (mut term, mut parser) = make_term(10, 40, 256);
    feed_conversation_turns(&mut term, &mut parser, 6, 1);
    let mut tracker = ConversationScrollTracker::default();
    let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);
    assert!(!before_doc.blocks.is_empty());

    // Column-only shrink (40 -> 20) and grow (20 -> 100 -> 40).
    for cols in [20, 100, 40] {
        term.resize(SimpleDims { rows: 10, cols });
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(
            &before_lines,
            &before_doc,
            &after_lines,
            &after_doc,
            &format!("column-only resize to {cols}"),
        );
    }

    // Rows and columns change together in a single resize call.
    for (rows, cols) in [(25, 22), (7, 90), (40, 20), (6, 120), (15, 40)] {
        term.resize(SimpleDims { rows, cols });
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(
            &before_lines,
            &before_doc,
            &after_lines,
            &after_doc,
            &format!("simultaneous resize to {rows}x{cols}"),
        );
    }
}

#[test]
fn history_at_limit_while_resizing_rows_and_columns_preserves_surviving_ids() {
    // 1. History at its limit (12 rows) with wrapped lines: row grow by more than limit
    //    pulls all 12 history rows onto screen -> all IDs unchanged.
    {
        let (mut term, mut parser) = make_term(10, 30, 12);
        feed_conversation_turns(&mut term, &mut parser, 8, 1);
        assert_eq!(term.grid().history_size(), 12);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);

        term.resize(SimpleDims { rows: 30, cols: 30 });
        assert_eq!(term.grid().history_size(), 0);
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(
            &before_lines,
            &before_doc,
            &after_lines,
            &after_doc,
            "history at limit, row grow by more than limit",
        );
    }

    // 2. History at its limit (6 rows): row shrink pushing > limit rows evicts row_anchor;
    //    tracker reanchors and preserves surviving line IDs and block IDs.
    {
        let (mut term, mut parser) = make_term(20, 40, 6);
        feed_conversation_turns(&mut term, &mut parser, 14, 2);
        assert_eq!(term.grid().history_size(), 6);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);
        let before_map: HashMap<String, u64> = before_lines
            .lines
            .iter()
            .enumerate()
            .map(|(i, l)| (l.text.clone(), before_lines.base_line + i as u64))
            .collect();
        let before_blocks: HashMap<BlockId, _> = before_doc.blocks.iter().map(|b| (b.id, b.clone())).collect();

        // Shrink 20 -> 6 pushes 14 rows into a 6-row history, completely evicting prev_anchor.
        term.resize(SimpleDims { rows: 6, cols: 40 });
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert!(after_lines.base_line > before_lines.base_line);
        for (idx, line) in after_lines.lines.iter().enumerate() {
            if let Some(&expected_id) = before_map.get(&line.text) {
                assert_eq!(
                    after_lines.base_line + idx as u64,
                    expected_id,
                    "surviving line {:?} drifted after shrink at history limit",
                    line.text
                );
            }
        }
        assert!(!after_doc.blocks.is_empty());
        for block in &after_doc.blocks {
            if let Some(prev_block) = before_blocks.get(&block.id) {
                assert_eq!(block, prev_block);
            }
        }
    }

    // 3. History at its limit (20 rows) + column shrink evicting oldest rows:
    //    surviving lines keep their exact absolute line IDs.
    {
        let (mut term, mut parser) = make_term(10, 80, 20);
        feed_conversation_turns(&mut term, &mut parser, 15, 1);
        assert_eq!(term.grid().history_size(), 20);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, _) = extract_and_build(&term, &mut tracker);
        let before_map: HashMap<String, u64> = before_lines
            .lines
            .iter()
            .enumerate()
            .map(|(i, l)| (l.text.clone(), before_lines.base_line + i as u64))
            .collect();

        term.resize(SimpleDims { rows: 10, cols: 30 });
        let (after_lines, _) = extract_and_build(&term, &mut tracker);
        let mut matched_surviving = 0usize;
        for (idx, line) in after_lines.lines.iter().enumerate() {
            if let Some(&expected_id) = before_map.get(&line.text) {
                assert_eq!(
                    after_lines.base_line + idx as u64,
                    expected_id,
                    "surviving line {:?} drifted after column shrink at history limit",
                    line.text
                );
                matched_surviving += 1;
            }
        }
        assert!(matched_surviving >= 4, "expected at least 4 surviving lines to match");
    }
}

#[test]
fn clear_screen_clear_scrollback_and_reset_follow_transition_table() {
    // 1. Clear screen (CSI 2 J): scrolls viewport into history, NO restart, prior IDs unchanged.
    {
        let (mut term, mut parser) = make_term(10, 30, 128);
        feed_conversation_turns(&mut term, &mut parser, 5, 1);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);

        parser.advance(&mut term, b"\x1b[2J\x1b[H");
        let (after_clear, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(
            &before_lines,
            &before_doc,
            &after_clear,
            &after_doc,
            "CSI 2 J clear screen",
        );
    }

    // 2. Clear scrollback (CSI 3 J) with prev_hist == 0: no-op, NO restart.
    {
        let (mut term, mut parser) = make_term(15, 40, 128);
        feed_conversation_turns(&mut term, &mut parser, 2, 1);
        assert_eq!(term.grid().history_size(), 0);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);

        parser.advance(&mut term, b"\x1b[3J");
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(
            &before_lines,
            &before_doc,
            &after_lines,
            &after_doc,
            "CSI 3 J with empty history",
        );
    }

    // 3. Clear scrollback (CSI 3 J) with prev_hist > 0: documented monotonic RESTART.
    {
        let (mut term, mut parser) = make_term(10, 30, 128);
        feed_conversation_turns(&mut term, &mut parser, 6, 1);
        assert!(term.grid().history_size() > 0);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, _) = extract_and_build(&term, &mut tracker);
        let prev_end = before_lines.base_line + before_lines.lines.len() as u64;

        parser.advance(&mut term, b"\x1b[3J");
        let (after_lines, _) = extract_and_build(&term, &mut tracker);
        assert!(
            after_lines.base_line >= prev_end,
            "CSI 3 J with history must restart monotonically ({} < {prev_end})",
            after_lines.base_line
        );
    }

    // 4. Terminal reset (ESC c) with prev_hist > 0: documented monotonic RESTART.
    {
        let (mut term, mut parser) = make_term(10, 30, 128);
        feed_conversation_turns(&mut term, &mut parser, 6, 1);
        assert!(term.grid().history_size() > 0);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, _) = extract_and_build(&term, &mut tracker);
        let prev_end = before_lines.base_line + before_lines.lines.len() as u64;

        parser.advance(&mut term, "\x1bc❯ Fresh question\r\n● Fresh answer".as_bytes());
        let (after_lines, _) = extract_and_build(&term, &mut tracker);
        assert!(
            after_lines.base_line >= prev_end,
            "ESC c with history must restart monotonically ({} < {prev_end})",
            after_lines.base_line
        );
        assert_eq!(after_lines.lines[0].text, "❯ Fresh question");
    }

    // 5. Terminal reset (ESC c) with prev_hist == 0: live screen only, keeps base_line.
    {
        let (mut term, mut parser) = make_term(15, 40, 128);
        feed_conversation_turns(&mut term, &mut parser, 2, 1);
        assert_eq!(term.grid().history_size(), 0);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, _) = extract_and_build(&term, &mut tracker);

        parser.advance(&mut term, "\x1bc❯ Redrawn screen".as_bytes());
        let (after_lines, _) = extract_and_build(&term, &mut tracker);
        assert_eq!(after_lines.base_line, before_lines.base_line);
        assert_eq!(after_lines.lines[0].text, "❯ Redrawn screen");
    }
}

#[test]
fn alternate_screen_enter_resize_inside_and_leave_preserves_ids() {
    let resize_plans: &[(&str, &[(usize, usize)])] = &[
        ("no resize in alt screen", &[]),
        ("row grow by more than history in alt screen", &[(25, 30)]),
        ("row shrink in alt screen", &[(6, 30)]),
        ("column change in alt screen", &[(10, 60)]),
        ("row+col change in alt screen", &[(18, 22)]),
        // Round-trip column resize inside alt screen reallocates row pointers while
        // returning to the exact original dimensions.
        ("round-trip column resize in alt screen", &[(10, 60), (10, 30)]),
    ];

    for (label, steps) in resize_plans {
        let (mut term, mut parser) = make_term(10, 30, 128);
        feed_conversation_turns(&mut term, &mut parser, 4, 1);
        assert!(term.grid().history_size() > 0 && term.grid().history_size() < 15);
        let mut tracker = ConversationScrollTracker::default();
        let (before_lines, before_doc) = extract_and_build(&term, &mut tracker);
        assert!(!before_doc.blocks.is_empty());

        parser.advance(&mut term, b"\x1b[?1049hfullscreen overlay");
        let alt_snap = extract_grid_snapshot_from_term(&term, &mut tracker);
        assert!(alt_snap.is_alternate_screen());
        assert_eq!(tracker.last_lock_rows_read(), 0);

        for &(rows, cols) in *steps {
            term.resize(SimpleDims { rows, cols });
            let alt_after = extract_grid_snapshot_from_term(&term, &mut tracker);
            assert!(alt_after.is_alternate_screen());
            assert_eq!(tracker.last_lock_rows_read(), 0);
        }

        parser.advance(&mut term, b"\x1b[?1049l");
        let (after_lines, after_doc) = extract_and_build(&term, &mut tracker);
        assert_unchanged(&before_lines, &before_doc, &after_lines, &after_doc, label);
    }
}

#[test]
fn empty_terminal_across_resizes_and_alt_screen_keeps_base_line_zero() {
    let (mut term, mut parser) = make_term(10, 40, 128);
    let mut tracker = ConversationScrollTracker::default();

    let (lines0, _) = extract_and_build(&term, &mut tracker);
    assert_eq!(lines0.base_line, 0);
    assert!(lines0.lines.is_empty());

    for (rows, cols) in [(20, 40), (5, 40), (5, 80), (30, 20), (12, 60)] {
        term.resize(SimpleDims { rows, cols });
        let (lines, _) = extract_and_build(&term, &mut tracker);
        assert_eq!(
            lines.base_line, 0,
            "empty terminal resize {rows}x{cols} changed base_line"
        );
        assert!(lines.lines.is_empty());
    }

    parser.advance(&mut term, b"\x1b[?1049hfullscreen");
    assert!(extract_grid_snapshot_from_term(&term, &mut tracker).is_alternate_screen());
    term.resize(SimpleDims { rows: 25, cols: 50 });
    parser.advance(&mut term, b"\x1b[?1049l");

    let (after_alt, _) = extract_and_build(&term, &mut tracker);
    assert_eq!(after_alt.base_line, 0);
    assert!(after_alt.lines.is_empty());
}

struct XorShift64(u64);

impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        lo + usize::try_from(self.next_u64()).unwrap_or(0) % (hi_inclusive - lo + 1)
    }
}

fn extract_line_tag(text: &str) -> Option<u32> {
    let start = text.find("TAG#")? + 4;
    let digits = text.get(start..start + 5)?;
    digits.parse::<u32>().ok()
}

fn apply_random_op(
    rng: &mut XorShift64,
    term: &mut Term<alacritty_terminal::event::VoidListener>,
    parser: &mut ansi::Processor,
    tracker: &mut ConversationScrollTracker,
    next_tag: &mut u32,
    wrote_any: &mut bool,
) -> (usize, bool, bool) {
    let prev_hist = term.grid().history_size();
    let op = rng.range(0, 99);
    let mut expect_restart = false;
    let mut reset_live_screen_only = false;

    if op < 45 {
        let count = rng.range(1, 3);
        let mut payload = String::new();
        for _ in 0..count {
            if *wrote_any {
                payload.push_str("\r\n");
            }
            *wrote_any = true;
            let tag = *next_tag;
            *next_tag += 1;
            let prefix = if tag.is_multiple_of(2) { "❯ " } else { "● " };
            let body_len = rng.range(1, 150);
            let _ = write!(payload, "{prefix}TAG#{tag:05} ");
            for k in 0..body_len {
                let ch = if k % 11 == 10 {
                    ' '
                } else {
                    char::from(b'a' + u8::try_from((tag as usize + k) % 26).unwrap_or(0))
                };
                payload.push(ch);
            }
        }
        parser.advance(term, payload.as_bytes());
    } else if op < 65 {
        let rows = rng.range(5, 60);
        let cols = term.grid().columns();
        term.resize(SimpleDims { rows, cols });
    } else if op < 80 {
        let rows = term.grid().screen_lines();
        let cols = rng.range(20, 200);
        term.resize(SimpleDims { rows, cols });
    } else if op < 92 {
        let rows = rng.range(5, 60);
        let cols = rng.range(20, 200);
        term.resize(SimpleDims { rows, cols });
    } else if op < 95 {
        parser.advance(term, b"\x1b[2J\x1b[H");
        *wrote_any = false;
    } else if op < 97 {
        parser.advance(term, b"\x1b[3J");
        expect_restart = prev_hist > 0;
    } else if op < 98 {
        parser.advance(term, b"\x1bc");
        *wrote_any = false;
        if prev_hist > 0 {
            expect_restart = true;
        } else {
            reset_live_screen_only = true;
        }
    } else {
        parser.advance(term, b"\x1b[?1049halt");
        assert!(extract_grid_snapshot_from_term(term, tracker).is_alternate_screen());
        assert_eq!(tracker.last_lock_rows_read(), 0);
        let alt_resizes = rng.range(1, 2);
        for _ in 0..alt_resizes {
            let rows = rng.range(5, 60);
            let cols = rng.range(20, 200);
            term.resize(SimpleDims { rows, cols });
        }
        parser.advance(term, b"\x1b[?1049l");
    }

    (op, expect_restart, reset_live_screen_only)
}

fn run_randomized_seed(seed: u64) {
    let mut rng = XorShift64(seed);
    let init_rows = rng.range(5, 60);
    let init_cols = rng.range(20, 200);
    let (mut term, mut parser) = make_term(init_rows, init_cols, 8_192);
    let mut tracker = ConversationScrollTracker::default();

    let mut next_tag = 0u32;
    let mut known_ids: HashMap<u32, u64> = HashMap::new();
    let mut max_end_line = 0u64;
    let mut wrote_any = false;

    for step in 0..200usize {
        let (op, expect_restart, reset_live_screen_only) = apply_random_op(
            &mut rng,
            &mut term,
            &mut parser,
            &mut tracker,
            &mut next_tag,
            &mut wrote_any,
        );

        let cols = term.grid().columns();
        let extracted = extract_grid_snapshot_from_term(&term, &mut tracker).into_terminal_lines();
        let budget = conversation_lock_row_budget(cols);
        assert!(
            tracker.last_lock_rows_read() <= budget && budget <= CONVERSATION_MAX_SNAPSHOT_ROWS,
            "seed={seed:#x} step={step}: lock rows read {} > budget {budget}",
            tracker.last_lock_rows_read()
        );

        let model = simple_full_grid_model(&term);
        let actual: Vec<String> = extracted.lines.iter().map(|l| l.text.clone()).collect();
        assert_eq!(
            actual,
            model,
            "seed={seed:#x} step={step} (op={op}, dims={}x{}, hist={}): extracted lines diverged from full-grid model",
            term.grid().screen_lines(),
            term.grid().columns(),
            term.grid().history_size()
        );

        if expect_restart {
            assert!(
                extracted.base_line >= max_end_line,
                "seed={seed:#x} step={step}: expected monotonic restart >= {max_end_line}, got {}",
                extracted.base_line
            );
            known_ids.clear();
        } else if reset_live_screen_only {
            known_ids.clear();
        }

        for (idx, line) in extracted.lines.iter().enumerate() {
            if let Some(tag) = extract_line_tag(&line.text) {
                let abs_id = extracted.base_line + idx as u64;
                if let Some(&prev_id) = known_ids.get(&tag) {
                    assert_eq!(
                        abs_id, prev_id,
                        "seed={seed:#x} step={step} (op={op}): TAG#{tag:05} ID drifted from {prev_id} to {abs_id}"
                    );
                } else {
                    known_ids.insert(tag, abs_id);
                }
            }
        }

        let end_line = extracted.base_line + extracted.lines.len() as u64;
        max_end_line = max_end_line.max(end_line);
    }
}

#[test]
fn randomized_200_step_sequences_match_full_grid_model_and_preserve_ids() {
    let seeds = [
        0x1a2b_3c4d_5e6f_7081u64,
        0x2b3c_4d5e_6f70_8192,
        0x3c4d_5e6f_7081_92a3,
        0x4d5e_6f70_8192_a3b4,
        0x5e6f_7081_92a3_b4c5,
    ];

    for seed in seeds {
        run_randomized_seed(seed);
    }
}

//! A new clear changes no page and no block that the panel holds.

use horizon_conversation::{Block, BlockId};

use super::*;

fn blocks(source: &ConversationSource) -> Vec<Block> {
    source.history_view().expect("history view").document.blocks.clone()
}

#[test]
fn loaded_pages_and_their_blocks_stay_at_a_new_clear() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(24, 100, 4_096);
    let mut source = ConversationSource::new(PanelId(9_410), PanelKind::Claude);
    source.set_test_paging_limits(96, 24, 8);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "early", 0, 60);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    for _ in 0..3 {
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled
        );
        settle(&mut source, &worker);
    }
    let oldest = source.oldest_loaded_line();
    let before = blocks(&source);

    terminal.feed_test_bytes(b"\r\n");
    feed_lines(
        &terminal,
        &[
            "",
            &terminal.clear_row_for_test(),
            " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99",
            " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max",
            "",
            "❯ Start a new report",
            "",
            "● The new report is empty.",
        ],
    );
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    assert_eq!(source.oldest_loaded_line(), oldest, "a clear drops no loaded page");
    let after = blocks(&source);
    assert_eq!(
        after[..before.len()],
        before[..],
        "each message keeps its ID, so a reading place above the line stays"
    );
    let clear_ids: Vec<BlockId> = after.iter().filter(|b| b.is_clear_divider()).map(|b| b.id).collect();
    assert_eq!(clear_ids, [after[before.len()].id]);
    assert_contiguous_matches_one_shot("new_clear", AgentKind::Claude, &terminal, &source);

    while source.has_more_history_above() {
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled,
            "pages above the line load after the clear"
        );
        settle(&mut source, &worker);
        assert_contiguous_matches_one_shot("page_above_clear", AgentKind::Claude, &terminal, &source);
    }
    assert_eq!(source.oldest_loaded_line(), Some(0));
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn the_line_stays_when_a_resize_brings_the_mark_back_on_the_screen() {
    let worker = ConversationWorker::new();
    let mut terminal = make_mirror_terminal(12, 100, 4_096);
    let mut source = ConversationSource::new(PanelId(9_411), PanelKind::Claude);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "early", 0, 12);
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
    feed_synthetic_claude_turns(&terminal, "late", 0, 4);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    let before = blocks(&source);
    assert_eq!(before.iter().filter(|block| block.is_clear_divider()).count(), 1);

    for (rows, cols) in [(40, 100), (40, 140), (12, 140), (30, 72)] {
        terminal.resize_test_grid(rows, cols);
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
        let bodies = |blocks: &[Block]| blocks.iter().map(|block| block.body.clone()).collect::<Vec<_>>();
        assert_eq!(bodies(&blocks(&source)), bodies(&before), "{rows} rows, {cols} columns");
        assert_contiguous_matches_one_shot("resized", AgentKind::Claude, &terminal, &source);
    }
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

/// The screen of a program that was cleared and answered one message, as it draws it after each new size.
fn new_talk(rows: u16) -> String {
    let rows = usize::from(rows);
    let lines = [
        " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99",
        " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max",
        "",
        "❯ Start a new report",
        "",
        "● The new report is empty.",
    ];
    format!("\x1b[H{}\x1b[H{}", "\x1b[2K\x1b[1B".repeat(rows), lines.join("\r\n"))
}

#[test]
fn a_new_size_after_a_clear_keeps_the_reading_place_and_the_pages_above_it() {
    let worker = ConversationWorker::new();
    let mut terminal = make_mirror_terminal(33, 100, 4_096);
    let mut source = ConversationSource::new(PanelId(9_412), PanelKind::Claude);
    source.set_test_paging_limits(96, 24, 8);
    let mut clock = Instant::now();
    feed_synthetic_claude_turns(&terminal, "early", 0, 60);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    terminal.clear_for_test();
    terminal.feed_test_bytes(new_talk(33).as_bytes());
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(
        source.request_older_page(&terminal, &worker),
        PageRequestStatus::Scheduled
    );
    settle(&mut source, &worker);
    let oldest = source.oldest_loaded_line();
    let before = blocks(&source);
    let line = before.iter().position(Block::is_clear_divider).expect("the line");
    assert!(
        line > 4 && before.len() > line + 2,
        "messages on both sides: {before:#?}"
    );

    let menu = [None, Some(("\x1b[?1049h\x1b[Hmenu", "\x1b[?1049l"))];
    for (rows, menu) in [34, 33, 34, 60, 24, 33]
        .into_iter()
        .flat_map(|rows| menu.map(|menu| (rows, menu)))
    {
        let what = format!("{rows} rows, {menu:?}");
        if let Some((show, _)) = menu {
            terminal.feed_test_bytes(show.as_bytes());
            step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
        }
        terminal.resize_test_grid(rows, 100);
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
        if let Some((_, hide)) = menu {
            terminal.feed_test_bytes(hide.as_bytes());
        }
        terminal.feed_test_bytes(new_talk(rows).as_bytes());
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

        assert_eq!(blocks(&source), before, "{what}");
        assert_eq!(source.oldest_loaded_line(), oldest, "{what}");
        assert!(source.has_more_history_above(), "{what}");
        assert_contiguous_matches_one_shot(&what, AgentKind::Claude, &terminal, &source);
    }

    while source.has_more_history_above() {
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled
        );
        settle(&mut source, &worker);
        assert_contiguous_matches_one_shot("page_above_clear", AgentKind::Claude, &terminal, &source);
    }
    assert_eq!(source.oldest_loaded_line(), Some(0));
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

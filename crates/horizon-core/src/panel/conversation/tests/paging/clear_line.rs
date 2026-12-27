//! A new `/clear` changes no page and no block that the panel holds.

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
            " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99",
            " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max",
            "",
            "\x1b[38;5;250m❯ /clear\x1b[0m",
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

//! The dim suggestion of a waiting agent stays when the screen is written
//! again without a change, and while an older page loads.

use std::time::Instant;

use super::super::{CONVERSATION_MIN_BUILD_INTERVAL, ConversationSource, ConversationWorker, PageRequestStatus};
use super::make_mirror_terminal;
use super::paging::feed_synthetic_claude_turns;
use crate::panel::{PANEL_SCROLLBACK_LIMIT, PanelId, PanelKind};
use crate::terminal::Terminal;

const SUGGESTION: &str = "Check the afternoon tide log";
const INPUT_ROW: &str = "\x1b[38;2;153;153;153m❯\u{a0}\x1b[39;7mC\x1b[27;2mheck the afternoon tide log\x1b[0m";

fn waiting_screen() -> String {
    let border = format!("\x1b[38;2;136;136;136m{}\x1b[39m", "─".repeat(40));
    format!("\r\n{border}\r\n{INPUT_ROW}\r\n{border}\r\n  ? for shortcuts")
}

fn suggestions<'a>(source: &'a ConversationSource, terminal: &Terminal) -> (Option<&'a str>, Option<&'a str>) {
    (
        source.last_prompt_suggestion(terminal),
        source.observed_prompt_suggestion(terminal),
    )
}

#[test]
fn drawn_suggestion_stays_when_the_same_screen_is_written_again() {
    let mut harness = ConversationWorker::new_stepped();
    let terminal = make_mirror_terminal(40, 120, PANEL_SCROLLBACK_LIMIT);
    let mut source = ConversationSource::new(PanelId(23_031), PanelKind::Claude);
    let mut clock = Instant::now();
    feed_synthetic_claude_turns(&terminal, "harbour", 0, 3);
    terminal.feed_test_bytes(waiting_screen().as_bytes());
    source.update_at(&terminal, harness.worker(), true, true, clock);
    assert_eq!(suggestions(&source, &terminal), (None, None), "before the first read");
    harness.drain_all();
    assert!(source.poll());
    assert_eq!(suggestions(&source, &terminal), (Some(SUGGESTION), Some(SUGGESTION)));

    // The agent writes the input row again. No cell changes.
    terminal.feed_test_bytes(format!("\x1b[2A\r{INPUT_ROW}\x1b[2B").as_bytes());
    assert_eq!(
        suggestions(&source, &terminal),
        (Some(SUGGESTION), None),
        "not read yet"
    );
    clock += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, clock);
    assert_eq!(suggestions(&source, &terminal), (Some(SUGGESTION), None), "in the read");
    harness.drain_all();
    source.poll();
    assert_eq!(suggestions(&source, &terminal), (Some(SUGGESTION), Some(SUGGESTION)));
}

#[test]
fn drawn_suggestion_stays_while_an_older_page_loads() {
    let mut harness = ConversationWorker::new_stepped();
    let terminal = make_mirror_terminal(40, 120, PANEL_SCROLLBACK_LIMIT);
    let mut source = ConversationSource::new(PanelId(23_032), PanelKind::Claude);
    feed_synthetic_claude_turns(&terminal, "harbour", 0, 900);
    terminal.feed_test_bytes(waiting_screen().as_bytes());
    source.update_at(&terminal, harness.worker(), true, true, Instant::now());
    harness.drain_all();
    assert!(source.poll());

    assert_eq!(
        source.request_older_page(&terminal, harness.worker()),
        PageRequestStatus::Scheduled
    );
    assert_eq!(suggestions(&source, &terminal), (Some(SUGGESTION), None));
    harness.drain_all();
    source.poll();
    assert_eq!(suggestions(&source, &terminal), (Some(SUGGESTION), Some(SUGGESTION)));
}

#[test]
fn drawn_suggestion_ends_with_the_next_read_another_terminal_and_a_reset() {
    let mut harness = ConversationWorker::new_stepped();
    let terminal = make_mirror_terminal(40, 120, PANEL_SCROLLBACK_LIMIT);
    let other = make_mirror_terminal(40, 120, PANEL_SCROLLBACK_LIMIT);
    let mut source = ConversationSource::new(PanelId(23_033), PanelKind::Claude);
    let mut clock = Instant::now();
    feed_synthetic_claude_turns(&terminal, "harbour", 0, 3);
    terminal.feed_test_bytes(waiting_screen().as_bytes());
    source.update_at(&terminal, harness.worker(), true, true, clock);
    harness.drain_all();
    assert!(source.poll());
    assert_eq!(source.last_prompt_suggestion(&terminal), Some(SUGGESTION));
    assert_eq!(source.last_prompt_suggestion(&other), None, "another terminal");

    // The agent clears the suggestion from its input row.
    terminal.feed_test_bytes("\x1b[2A\r\x1b[2K❯\u{a0}\x1b[2B".as_bytes());
    clock += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, clock);
    harness.drain_all();
    source.poll();
    assert_eq!(suggestions(&source, &terminal), (None, None), "after the next read");

    terminal.feed_test_bytes(format!("\x1b[2A\r{INPUT_ROW}\x1b[2B").as_bytes());
    clock += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, clock);
    harness.drain_all();
    source.poll();
    assert_eq!(source.last_prompt_suggestion(&terminal), Some(SUGGESTION));
    source.reset(Some(harness.worker()));
    assert_eq!(source.last_prompt_suggestion(&terminal), None, "after a restart");
}

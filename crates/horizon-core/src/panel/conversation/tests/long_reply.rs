//! A reply that streams many lines after one answer marker stays a
//! conversation in `ConversationSource` while the reader input holds its
//! marker.

use std::time::{Duration, Instant};

use super::super::{ConversationFallback, ConversationSource, ConversationWorker};
use super::paging::step_update_and_settle;
use super::{feed_lines, make_mirror_terminal};
use crate::panel::{PanelId, PanelKind};
use crate::terminal::Terminal;

const STREAM_STEP_LINES: usize = 20;

fn feed_reply_lines(terminal: &Terminal, start: usize, count: usize) {
    let raw: Vec<String> = (start..start + count)
        .map(|idx| format!("  Station {idx:04} reports a nominal water level."))
        .collect();
    let refs: Vec<&str> = raw.iter().map(String::as_str).collect();
    terminal.feed_test_bytes(b"\r\n");
    feed_lines(terminal, &refs);
}

/// Streams `total_lines` after one answer marker and returns the count of
/// continuation lines at each update where the source reported a fallback.
fn stream_single_marker_reply(panel: u64, total_lines: usize) -> Vec<(usize, ConversationFallback)> {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(30, 120, 4_096);
    let mut source = ConversationSource::new(PanelId(panel), PanelKind::Claude);
    let mut clock = Instant::now();

    feed_lines(
        &terminal,
        &["❯ Describe every tide station", "", "● Station report follows."],
    );
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(
        source.fallback_reason(),
        None,
        "the first answer marker is a conversation"
    );

    let mut fallbacks = Vec::new();
    let mut fed = 0usize;
    while fed < total_lines {
        let count = STREAM_STEP_LINES.min(total_lines - fed);
        feed_reply_lines(&terminal, fed, count);
        fed += count;
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
        if let Some(reason) = source.fallback_reason() {
            fallbacks.push((fed, reason));
        }
    }
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
    fallbacks
}

#[test]
fn streamed_400_line_reply_after_one_marker_never_falls_back_to_terminal() {
    let fallbacks = stream_single_marker_reply(8_231, 400);
    assert_eq!(
        fallbacks,
        Vec::new(),
        "a 400-line reply must stay a conversation at every streamed update"
    );
}

#[test]
fn streamed_reply_of_1900_lines_after_one_marker_never_falls_back_to_terminal() {
    let fallbacks = stream_single_marker_reply(8_232, 1_900);
    assert_eq!(
        fallbacks,
        Vec::new(),
        "a reply inside the reader input must stay a conversation at every streamed update"
    );
}

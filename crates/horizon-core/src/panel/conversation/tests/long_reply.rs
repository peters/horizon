//! A reply that streams many lines after one answer marker stays a
//! conversation in `ConversationSource`, also when its marker leaves the
//! reader input.

use std::time::{Duration, Instant};

use horizon_conversation::{AgentKind, BlockBody};

use super::super::{ConversationFallback, ConversationSource, ConversationWorker, PageRequestStatus};
use super::paging::{assert_contiguous_matches_one_shot, feed_synthetic_claude_turns, settle, step_update_and_settle};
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

const EARLIER_TURNS: usize = 30;
const CUT_REPLY_LINES: usize = 2_600;

struct CutReply {
    worker: ConversationWorker,
    terminal: Terminal,
    source: ConversationSource,
    clock: Instant,
    marker_line: u64,
}

impl CutReply {
    /// Streams short turns and then one reply that is longer than the reader
    /// input. The panel must stay a conversation at each update.
    fn stream(panel: u64) -> Self {
        let worker = ConversationWorker::new();
        let terminal = make_mirror_terminal(30, 120, 8_192);
        let mut source = ConversationSource::new(PanelId(panel), PanelKind::Claude);
        let mut clock = Instant::now();

        feed_synthetic_claude_turns(&terminal, "cut", 0, EARLIER_TURNS);
        terminal.feed_test_bytes(b"\r\n");
        feed_lines(
            &terminal,
            &["❯ Describe every tide station", "", "● Station report follows."],
        );
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
        let marker_line = first_or_last_block_line(&source, false);

        let mut cut = Self {
            worker,
            terminal,
            source,
            clock,
            marker_line,
        };
        let mut fed = 0usize;
        while fed < CUT_REPLY_LINES {
            feed_reply_lines(&cut.terminal, fed, STREAM_STEP_LINES);
            fed += STREAM_STEP_LINES;
            cut.step();
            assert_eq!(
                cut.source.fallback_reason(),
                None,
                "the reply must stay a conversation after {fed} lines"
            );
        }
        cut
    }

    fn step(&mut self) {
        step_update_and_settle(&mut self.source, &self.terminal, &self.worker, &mut self.clock);
    }

    fn finish(self) {
        assert!(self.worker.shutdown_and_wait(Duration::from_secs(2)));
    }
}

fn first_or_last_block_line(source: &ConversationSource, first: bool) -> u64 {
    let Some(document) = source.current() else {
        panic!("the panel must show a conversation");
    };
    let block = if first {
        document.blocks.first()
    } else {
        document.blocks.last()
    };
    block.map_or(u64::MAX, |block| block.id.line())
}

#[test]
fn reply_longer_than_the_reader_input_stays_a_conversation_with_its_marker_id() {
    let mut cut = CutReply::stream(8_233);

    assert!(cut.source.reply_continues_from_above());
    assert_eq!(
        first_or_last_block_line(&cut.source, true),
        cut.marker_line,
        "the visible part keeps the id of the marker that left the reader input"
    );
    assert!(!cut.source.has_more_history_above());
    assert_eq!(
        cut.source.request_older_page(&cut.terminal, &cut.worker),
        PageRequestStatus::NoMoreHistory,
        "older history does not load while the reply continues from above"
    );
    assert_eq!(cut.source.older_page_count(), 0);
    cut.finish();
}

#[test]
fn older_history_loads_again_after_the_cut_reply_leaves_the_reader_input() {
    let mut cut = CutReply::stream(8_234);
    assert!(cut.source.reply_continues_from_above());

    for batch in 0..11 {
        feed_synthetic_claude_turns(&cut.terminal, "after", batch * 50, 50);
        cut.step();
        assert_eq!(cut.source.fallback_reason(), None);
    }
    assert!(!cut.source.reply_continues_from_above());
    assert!(first_or_last_block_line(&cut.source, true) > cut.marker_line);
    assert!(cut.source.has_more_history_above());
    assert_eq!(
        cut.source.request_older_page(&cut.terminal, &cut.worker),
        PageRequestStatus::Scheduled
    );
    settle(&mut cut.source, &cut.worker);
    assert_eq!(cut.source.older_page_count(), 1);
    cut.finish();
}

#[test]
fn clear_keeps_the_continued_reply_above_the_line() {
    let mut cut = CutReply::stream(8_235);
    cut.terminal.feed_test_bytes(b"\r\n");
    let clear_row = cut.terminal.clear_row_for_test();
    feed_lines(
        &cut.terminal,
        &[
            &clear_row,
            " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99",
            " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max",
            "",
            "❯ Start a new report",
            "",
            "● The new report is empty.",
        ],
    );
    cut.step();

    assert_eq!(cut.source.fallback_reason(), None);
    assert!(cut.source.reply_continues_from_above());
    assert_eq!(first_or_last_block_line(&cut.source, true), cut.marker_line);
    let document = cut.source.current().expect("the panel must show a conversation");
    let clear_at = document
        .blocks
        .iter()
        .position(horizon_conversation::Block::is_clear_divider);
    assert_eq!(clear_at, Some(1), "one line stands between the reply and the new turns");
    assert!(
        document.blocks[2..]
            .iter()
            .any(|block| matches!(block.body, BlockBody::Person(_)))
    );

    for batch in 0..11 {
        feed_synthetic_claude_turns(&cut.terminal, "after", batch * 50, 50);
        cut.step();
    }
    assert!(!cut.source.reply_continues_from_above());
    assert_eq!(
        cut.source.request_older_page(&cut.terminal, &cut.worker),
        PageRequestStatus::Scheduled,
        "older pages load again when the reply left the reader input"
    );
    settle(&mut cut.source, &cut.worker);
    cut.finish();
}

#[test]
fn alternate_screen_ends_the_continued_reply() {
    let mut cut = CutReply::stream(8_236);
    cut.terminal.feed_test_bytes(b"\x1b[?1049hfull screen program");
    cut.step();
    assert_eq!(
        cut.source.fallback_reason(),
        Some(ConversationFallback::AlternateScreen)
    );
    assert!(!cut.source.reply_continues_from_above());

    cut.terminal.feed_test_bytes(b"\x1b[?1049l");
    feed_reply_lines(&cut.terminal, 9_000, STREAM_STEP_LINES);
    cut.step();
    assert!(
        cut.source.fallback_reason().is_some(),
        "lines with no marker are not an agent reply after the alternate screen"
    );
    assert!(!cut.source.reply_continues_from_above());
    cut.finish();
}

#[test]
fn cleared_viewport_retains_one_growing_answer_with_latest_line_ids() {
    use horizon_conversation::reader::TerminalLines;
    use horizon_conversation::{AgentKind, BlockBody, document};

    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(42, 120, 4_096);
    let mut source = ConversationSource::new(PanelId(8_199), PanelKind::Claude);
    let mut clock = Instant::now();
    // The first viewport clear pushes the initial empty line into history.
    let mut first = 1;
    for count in 0..=9 {
        let prompt = "❯ Which is the next ferry?";
        let mut frame = vec![
            format!("\x1b[48;2;55;55;55m\x1b[97m{prompt:<120}\x1b[0m"),
            String::new(),
            "● The next ferry leaves from pier 01.".to_owned(),
            String::new(),
        ];
        frame.extend((1..=count).map(|i| format!("  Route {i:04} crosses the north harbor.")));
        frame.extend([
            "─".repeat(120),
            "❯\u{a0}\x1b[7m \x1b[0m".to_owned(),
            "─".repeat(120),
            "  ? for shortcuts".to_owned(),
        ]);
        let bytes = format!("\x1b[?25l\x1b[?2004h\x1b[H\x1b[2J{}", frame.join("\r\n"));
        terminal.feed_test_bytes(bytes.as_bytes());
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
        let doc = source.current().expect("visible reply");
        let expected = document::build(AgentKind::Claude, &TerminalLines::from_raw_lines(first, &frame), None);
        assert!(matches!(expected.blocks[0].body, BlockBody::Person(_)));
        assert!(matches!(expected.blocks[1].body, BlockBody::Agent(_)));
        assert_eq!(doc.blocks.len(), 2, "redraw {count}");
        assert_eq!(doc.blocks, expected.blocks, "redraw {count}");
        super::paging::assert_contiguous_matches_one_shot("growing reply", AgentKind::Claude, &terminal, &source);
        first += frame.len() as u64;
    }
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

/// A wide terminal reads the fewest rows first (CONV-126): a long reply then
/// has no marker in the first read.
#[test]
fn long_reply_in_a_wide_terminal_shows_at_once_and_its_older_history_loads() {
    let rule = "─".repeat(260);
    let codex = [
        "",
        "\x1b[1m›\x1b[22m \x1b[2mAsk Codex to do anything\x1b[22m",
        "",
        "  GPT-6-Luna medium · /home/demo/tide-pool",
    ];
    let claude = ["", &rule, "❯\u{a0}\x1b[7m \x1b[0m", &rule, "  ? for shortcuts"];
    for (panel, preset, kind, marker, frame) in [
        (8_241, PanelKind::Claude, AgentKind::Claude, "●", claude.as_slice()),
        (8_242, PanelKind::Codex, AgentKind::Codex, "•", codex.as_slice()),
    ] {
        let worker = ConversationWorker::new();
        let terminal = make_mirror_terminal(48, 260, 4_096);
        let mut source = ConversationSource::new(PanelId(panel), preset);
        let mut clock = Instant::now();
        feed_lines(&terminal, &[&format!("{marker} Station report follows.")]);
        feed_reply_lines(&terminal, 0, 600);
        terminal.feed_test_bytes(b"\r\n");
        feed_lines(&terminal, frame);
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

        assert_eq!(source.fallback_reason(), None, "{kind:?}");
        assert!(source.has_more_history_above(), "{kind:?}");
        while source.request_older_page(&terminal, &worker) == PageRequestStatus::Scheduled {
            settle(&mut source, &worker);
        }
        assert_contiguous_matches_one_shot("wide reply", kind, &terminal, &source);
        let view = source.history_view().expect("the panel shows the reply");
        let [reply] = view.document.blocks.as_slice() else {
            panic!("{kind:?}: expected one reply, got {}", view.document.blocks.len());
        };
        assert_eq!(reply.id.line(), 0, "{kind:?}");
        assert!(matches!(reply.body, BlockBody::Agent(_)));
        assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
    }
}

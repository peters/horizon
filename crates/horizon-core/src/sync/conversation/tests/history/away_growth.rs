//! A home publisher and an away receiver, joined in one test: the away device loads the complete
//! history, the transcript grows, and the away device loads history again.

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{BlockBody, ConversationDocument, ToolCall};
use horizon_sync_protocol::{
    ConversationBlock, ConversationHistoryOutcome, ConversationHistoryRequest, ConversationResync, EnvelopePayload,
};

use super::super::NODE_ID;
use super::{claude_turns, spawn_claude_terminal_with_scrollback, subscribe, transcript_rows};
use crate::Terminal;
use crate::sync::conversation::receiver::{DeltaApplyOutcome, RemoteConversationState, RemoteConversationStatus};
use crate::sync::conversation::{CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher};
use crate::sync::{SyncPanelKind, SyncPanelRegistration};

const SUBSCRIBER: u64 = 42;

/// The turns of one step of a slow growth: 300 terminal rows. The home follows a step line by line
/// when its rows and the screen are below `conversation_lock_row_budget` (833 rows at 120 columns).
const STEP_TURNS: usize = 50;

struct Link<'a> {
    publisher: ConversationPublisher,
    reg: &'a SyncPanelRegistration,
    panel_id: &'a str,
    wake: crate::RepaintHook,
    now: Instant,
    away: RemoteConversationState,
    next_request_id: u64,
    /// The away device knows the number of a piece of a long tool run (SYNC-205).
    knows_pieces: bool,
}

impl<'a> Link<'a> {
    /// The away device subscribes to the panel of `reg`.
    fn new(reg: &'a SyncPanelRegistration, panel_id: &'a str) -> Self {
        let mut link = Self {
            publisher: ConversationPublisher::default(),
            reg,
            panel_id,
            wake: Arc::new(|| {}),
            now: Instant::now(),
            away: RemoteConversationState::new(),
            next_request_id: 0,
            knows_pieces: true,
        };
        subscribe(&mut link.publisher, reg, panel_id, SUBSCRIBER);
        link
    }

    /// One publisher step. The away receiver takes each message, as the subscriber does.
    fn pump(&mut self) -> Option<ConversationHistoryOutcome> {
        self.now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out, _) = self.publisher.step(NODE_ID, &[self.reg], &self.wake, self.now);
        let mut outcome = None;
        for payload in out {
            match payload {
                EnvelopePayload::ConversationFull(mut full) => {
                    self.forget_numbers(&mut full.blocks);
                    let _ = self.away.apply_full(full).expect("full");
                }
                EnvelopePayload::ConversationDelta(mut delta) => {
                    self.forget_numbers(&mut delta.upsert_blocks);
                    if let DeltaApplyOutcome::NeedsResync {
                        stream_epoch,
                        last_revision,
                    } = self.away.apply_delta(delta).expect("delta")
                    {
                        self.publisher.handle_resync(
                            NODE_ID,
                            &ConversationResync {
                                node_id: NODE_ID.into(),
                                panel_id: self.panel_id.into(),
                                last_revision,
                                subscriber_id: SUBSCRIBER,
                                stream_epoch,
                            },
                        );
                    }
                }
                EnvelopePayload::ConversationHistoryPage(page) => {
                    if let Some(done) = self.away.apply_history_page(page).expect("page") {
                        outcome = Some(done);
                    }
                }
                _ => {}
            }
        }
        outcome
    }

    fn forget_numbers(&self, blocks: &mut [ConversationBlock]) {
        for block in blocks.iter_mut().filter(|_| !self.knows_pieces) {
            block.run = 0;
        }
    }

    fn pump_until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// The away view is at the top of the loaded lines and asks for the page above them.
    fn load_one_older_page(&mut self) -> ConversationHistoryOutcome {
        let before_line = self.away.oldest_loaded_line().expect("loaded lines");
        self.request_older_page(before_line)
    }

    fn request_older_page(&mut self, before_line: u64) -> ConversationHistoryOutcome {
        self.next_request_id += 1;
        let refused = self.publisher.handle_history_request(
            NODE_ID,
            &ConversationHistoryRequest {
                node_id: NODE_ID.into(),
                panel_id: self.panel_id.into(),
                subscriber_id: SUBSCRIBER,
                request_id: self.next_request_id,
                stream_epoch: self.away.stream_epoch(),
                before_line,
            },
        );
        assert!(refused.is_empty(), "the home refused the request at once");
        let mut outcome = None;
        self.pump_until("a history page", |link| {
            outcome = link.pump();
            outcome.is_some()
        });
        outcome.expect("outcome")
    }

    fn load_to_the_start(&mut self) -> usize {
        let mut pages = 0;
        while self.away.has_more_above() {
            let outcome = self.load_one_older_page();
            assert!(
                matches!(
                    outcome,
                    ConversationHistoryOutcome::Ok | ConversationHistoryOutcome::NoMoreHistory
                ),
                "unexpected outcome {outcome:?}"
            );
            pages += 1;
            assert!(pages < 200, "the start of the line space was not reached");
        }
        pages
    }

    /// Write `turns` in steps. The away document has the last row of a step before the next step
    /// starts, so the home never has more than one step to follow, also on a slow computer.
    fn stream_turns(&mut self, term: &Terminal, turns: std::ops::RangeInclusive<usize>, step: usize) {
        let end = *turns.end();
        for first in turns.step_by(step) {
            let last = end.min(first + step - 1);
            term.write_input(claude_turns(first..=last).as_bytes());
            self.pump_until("the last row of the step on the away device", |link| {
                let _ = link.pump();
                has_last_row_of(&link.away, last)
            });
        }
        self.settle(term, |away| has_last_row_of(away, end));
    }

    /// Write `turns` in one burst. The home reads again only after its terminal has the last row, so
    /// it does not follow the burst in small parts, also on a slow computer.
    fn write_burst(&mut self, term: &Terminal, turns: std::ops::RangeInclusive<usize>) {
        let last = *turns.end();
        let last_row = format!("Channel B-{last:04}");
        term.write_input(claude_turns(turns).as_bytes());
        self.pump_until("the last row of the burst in the terminal", |_| {
            term.last_lines_text(10).contains(&last_row)
        });
        self.settle(term, |away| has_last_row_of(away, last));
    }

    /// Wait until the terminal does not change and the away device is `done`.
    fn settle(&mut self, term: &Terminal, done: impl Fn(&RemoteConversationState) -> bool) {
        let mut stable_since = Instant::now();
        let mut generation = term.content_generation();
        self.pump_until("stable terminal content and its last row on the away device", |link| {
            let _ = link.pump();
            let current = term.content_generation();
            if current != generation {
                generation = current;
                stable_since = Instant::now();
            }
            stable_since.elapsed() >= Duration::from_millis(400) && done(&link.away)
        });
    }

    fn drawn_rows(&self) -> Vec<usize> {
        let snap = self.away.snapshot();
        let doc = snap
            .history_document
            .or_else(|| self.away.document())
            .expect("away document");
        transcript_rows(&doc.blocks)
    }
}

fn has_last_row_of(away: &RemoteConversationState, turn: usize) -> bool {
    let doc = away.document();
    doc.is_some_and(|doc| transcript_rows(&doc.blocks).last() == Some(&(turn * 4 + 3)))
}

/// How the transcript grows while the away view stays at the start of the conversation.
#[derive(Clone, Copy)]
enum Growth {
    /// In steps of [`STEP_TURNS`]. The home keeps the line space and the stream epoch.
    Slow,
    /// All turns in one write. The home starts a new line space and a new stream epoch.
    Burst,
}

/// The rule: the away device may show the start of the conversation only when its loaded lines
/// start at the first line of the line space.
fn assert_history_loads_again_after_growth(
    panel_id: &str,
    turns_at_start: usize,
    turns_total: usize,
    growth: Growth,
    scrollback: usize,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut term = spawn_claude_terminal_with_scrollback(dir.path(), turns_at_start, scrollback);
    let reg = SyncPanelRegistration::new(
        panel_id,
        "ws-1",
        "Claude",
        SyncPanelKind::Claude,
        Some(term.sync_handle()),
    );
    let mut link = Link::new(&reg, panel_id);
    link.pump_until("the first document", |link| {
        let _ = link.pump();
        link.away.document().is_some()
    });
    assert!(link.away.has_more_above());

    // The away view goes to the start of the conversation and stays there.
    let pages = link.load_to_the_start();
    assert!(pages > 1);
    assert_eq!(link.drawn_rows().first().copied(), Some(4), "the first turn is loaded");

    let stream_epoch = link.away.stream_epoch();
    match growth {
        Growth::Slow => {
            link.stream_turns(&term, turns_at_start + 1..=turns_total, STEP_TURNS);
            assert_eq!(link.away.stream_epoch(), stream_epoch, "the home followed each step");
        }
        Growth::Burst => {
            link.write_burst(&term, turns_at_start + 1..=turns_total);
            assert_ne!(link.away.stream_epoch(), stream_epoch, "the home followed the burst");
        }
    }

    // The away view goes to the live bottom, which releases the older pages, and goes up again.
    let _ = link.away.release_older_pages();
    let tail_first_row = *link.drawn_rows().first().expect("tail rows");
    assert!(
        tail_first_row > turns_at_start * 4,
        "the live tail must be past the old pages"
    );
    assert!(
        link.away.has_more_above(),
        "after the release, history remains above the live tail (first row {tail_first_row})"
    );
    let outcome = link.load_one_older_page();
    assert_eq!(outcome, ConversationHistoryOutcome::Ok);
    assert!(
        link.drawn_rows().contains(&(tail_first_row - 1)),
        "the page must end directly above the live tail"
    );
    assert!(
        link.away.has_more_above(),
        "the start of the conversation is not above row {:?}",
        link.drawn_rows().first()
    );
    let pages = link.load_to_the_start();
    let rows = link.drawn_rows();
    if turns_total * 5 < scrollback {
        assert_eq!(rows.first().copied(), Some(4), "the first turn is reachable again");
    } else {
        assert!(pages > 1, "the kept history above the live tail is reachable again");
    }

    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

/// The growth is slow, so the home keeps the line space and the stream epoch.
#[test]
fn sync_conversation_history_loads_again_after_the_tail_left_the_loaded_pages() {
    assert_history_loads_again_after_growth("p-grow", 300, 1_050, Growth::Slow, 40_000);
}

/// The home cannot follow one large burst line by line, so it restarts the line space and the
/// stream epoch. The away device then holds only the new live tail, and loads history from there.
#[test]
fn sync_conversation_history_loads_again_after_one_burst_moved_the_tail() {
    assert_history_loads_again_after_growth("p-burst", 300, 1_000, Growth::Burst, 40_000);
}

/// The history source of the home keeps a bounded window of pages. When the away device loads
/// to the start, the source releases the pages next to the live tail, so a gap is directly
/// below the tail.
#[test]
fn sync_conversation_history_loads_again_after_the_home_released_the_pages_below_the_tail() {
    assert_history_loads_again_after_growth("p-window", 4_800, 6_100, Growth::Slow, 40_000);
}

/// The growth moves the oldest lines out of the terminal scrollback.
#[test]
fn sync_conversation_history_loads_again_after_the_scrollback_dropped_the_first_turns() {
    assert_history_loads_again_after_growth("p-cap", 3_800, 4_900, Growth::Slow, 24_000);
}

/// The person clears the conversation on the home while the away device reads or asks for older
/// lines. The home says that history remains above the line, keeps the stream epoch, and serves
/// the pages above it, so the away device reaches the first turn. Pages that the away device
/// held before the clear stay.
#[test]
fn sync_conversation_history_above_a_clear_loads_to_the_first_turn() {
    for away_holds_older_lines in [false, true] {
        let panel_id = "p-clear";
        let dir = tempfile::tempdir().expect("tempdir");
        let mut term = spawn_claude_terminal_with_scrollback(dir.path(), 300, 40_000);
        let reg = SyncPanelRegistration::new(
            panel_id,
            "ws-1",
            "Claude",
            SyncPanelKind::Claude,
            Some(term.sync_handle()),
        );
        let mut link = Link::new(&reg, panel_id);
        link.pump_until("the first document", |link| {
            let _ = link.pump();
            link.away.document().is_some()
        });
        assert!(link.away.has_more_above());
        if away_holds_older_lines {
            assert_eq!(link.load_one_older_page(), ConversationHistoryOutcome::Ok);
            assert!(link.away.has_more_above());
        }
        let stream_epoch = link.away.stream_epoch();
        let before_line = link.away.oldest_loaded_line().expect("loaded lines");

        let mut clear = String::from(
            "\r\n \x1b[38;5;209m\u{2590}\u{259b}\u{2588}\u{2588}\u{2588}\u{259b}\u{2588}\x1b[0m   Claude Code v2.1.99\r\n \
             \x1b[38;5;209m\u{259d}\u{259c}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{259b}\x1b[0m  Opus 5.5 \u{b7} Claude Max\r\n\r\n\
             \x1b[38;5;250m\u{276f} /clear\x1b[0m\r\n\r\n",
        );
        clear.push_str(&claude_turns(301..=302));
        term.write_input(clear.as_bytes());
        link.pump_until("the tail with the clear line", |link| {
            let _ = link.pump();
            link.away.document().is_some_and(|doc| doc.has_clear_divider())
        });
        link.settle(&term, |away| has_last_row_of(away, 302));
        assert_eq!(link.away.stream_epoch(), stream_epoch, "a clear keeps the stream epoch");
        assert!(link.away.has_more_above(), "history remains above the line");
        assert_eq!(
            link.away.snapshot().history_document.is_some(),
            away_holds_older_lines,
            "a clear releases no page"
        );
        if away_holds_older_lines {
            assert_eq!(link.away.oldest_loaded_line(), Some(before_line));
        }

        // A position from before the clear is still valid.
        assert_eq!(link.request_older_page(before_line), ConversationHistoryOutcome::Ok);
        let _ = link.load_to_the_start();
        assert_eq!(
            link.drawn_rows(),
            (4..=302 * 4 + 3).collect::<Vec<_>>(),
            "no row is lost"
        );
        let history = link.away.snapshot().history_document.expect("older pages");
        let prompts = format!("{:?}", history.blocks).matches("Harbour turn ").count();
        assert_eq!(prompts, 302, "no turn is doubled");
        let clears: Vec<usize> = (0..history.blocks.len())
            .filter(|at| history.blocks[*at].is_clear_divider())
            .collect();
        let [clear_at] = clears[..] else {
            panic!("expected one clear line, got {clears:?}");
        };
        assert_eq!(
            transcript_rows(&history.blocks[..clear_at]).last(),
            Some(&(300 * 4 + 3))
        );

        assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
    }
}

/// Keep identical calls, even when a page ends between them.
fn probe_number(n: usize) -> usize {
    match n {
        67 | 238 | 257 => n - 1,
        _ => n,
    }
}

fn check_tool_pages(kind: SyncPanelKind, prompt: &str, header: &str, close: &str, hook: &str, reply: &str) {
    let mut payload = format!("\r\x1b[2K\x1b[2J\x1b[3J\x1b[H\x1b[1;2m{prompt} \x1b[0mInspect\r\n\r\n");
    for i in 1..=513 {
        let n = probe_number(i);
        write!(payload, "{header}probe-{n:03}{close}\r\n  {hook} output-{n:03}\r\n\r\n").expect("text");
    }
    write!(payload, "{reply} Done.\r\n\r\n").expect("text");
    let dir = tempfile::tempdir().expect("tempdir");
    let mut term = super::spawn_transcript_rows(dir.path(), payload, 16_000, 42);
    let panel_id = "tool-pages";
    let reg = SyncPanelRegistration::new(panel_id, "ws", "Tools", kind, Some(term.sync_handle()));
    let mut link = Link::new(&reg, panel_id);
    link.pump_until("live commands", |link| {
        let _ = link.pump();
        link.away.document().is_some()
    });
    let tail = link.away.document().expect("tail");
    assert!(link.load_to_the_start() >= 2);
    check_commands(&link);
    assert!(link.away.release_older_pages());
    assert!(link.load_to_the_start() > 0);
    check_commands(&link);
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
    assert_eq!(link.away.document().as_deref(), Some(tail.as_ref()));
}

fn check_commands(link: &Link<'_>) {
    let doc = link.away.snapshot().history_document.expect("loaded history");
    assert!(matches!(
        doc.blocks.first().map(|b| &b.body),
        Some(BlockBody::Person(_))
    ));
    assert!(matches!(doc.blocks.last().map(|b| &b.body), Some(BlockBody::Agent(_))));
    let mut calls = Vec::new();
    for block in &doc.blocks[1..doc.blocks.len() - 1] {
        let BlockBody::ToolRun(group) = &block.body else {
            panic!("expected tool run");
        };
        calls.extend(group);
    }
    assert_eq!(calls.len(), 513);
    for (i, call) in calls.into_iter().enumerate() {
        let n = probe_number(i + 1);
        assert_eq!(call.argument, format!("probe-{n:03}"));
        assert_eq!(call.preview, [format!("output-{n:03}")]);
    }
}

#[test]
fn sync_history_tool_pages_keep_each_command_and_result_once() {
    check_tool_pages(SyncPanelKind::Codex, "›", "• Ran ", "", "└", "•");
}

#[test]
fn sync_history_tool_pages_keep_each_shell_call_and_result_once() {
    // Shift first the older page and then the live tail onto a result row.
    for reply in ["⏺", "\r\n⏺", "\r\n\r\n⏺"] {
        check_tool_pages(SyncPanelKind::Claude, "❯", "⏺ Bash(", ")", "⎿", reply);
    }
}

/// Rows of the result of one call of [`long_calls`]. The tail then has less than 256 calls.
const RESULT_ROWS: usize = 8;

/// Calls with a long result, so the live tail has more of them than one piece can hold.
fn long_calls(calls: std::ops::RangeInclusive<usize>) -> String {
    let mut rows = String::new();
    for n in calls {
        let result = vec![format!("output-{n:03} {}", "x".repeat(100)); RESULT_ROWS].join("\r\n     ");
        let _ = write!(rows, "⏺ Bash(probe-{n:03})\r\n  ⎿  {result}\r\n\r\n");
    }
    rows
}

/// Line and call numbers of each tool run block, and each call has its own complete result.
fn call_blocks(doc: &ConversationDocument) -> Vec<(u64, Vec<usize>)> {
    let runs = doc.blocks.iter().filter_map(|block| match &block.body {
        BlockBody::ToolRun(calls) => Some((block.id.line(), calls)),
        _ => None,
    });
    let numbers = |calls: &Vec<ToolCall>| {
        let number = |call: &ToolCall| {
            let n = call.argument["probe-".len()..].parse().expect("a number");
            assert!(
                call.preview.len() == RESULT_ROWS
                    && call
                        .preview
                        .iter()
                        .all(|row| row.starts_with(&format!("output-{n:03} ")))
            );
            n
        };
        calls.iter().map(number).collect()
    };
    runs.map(|(line, calls)| (line, numbers(calls))).collect()
}

/// The away device has a tail from the middle of a run, and it loads all calls before the tail.
fn load_the_calls_above_pieces(link: &mut Link<'_>, last_call: usize) {
    let tail = call_blocks(&link.away.document().expect("tail"));
    assert!(tail.len() > 1, "the run is in pieces");
    let (first_line, first_call) = (tail[0].0, tail[0].1[0]);
    assert!(first_call > 1, "the run starts above the tail");
    let RemoteConversationStatus::Document(view) = link.away.snapshot().status else {
        panic!("no document");
    };
    let runs_of_the_tail = if link.knows_pieces { 1 } else { tail.len() };
    assert_eq!(call_blocks(&view).len(), runs_of_the_tail);

    // The first line of the tail is the line of a call. The line of a later piece is not, and the
    // home has no page for it.
    assert_eq!(link.away.oldest_loaded_line(), Some(first_line));
    assert_eq!(
        link.request_older_page(tail[1].0),
        ConversationHistoryOutcome::Unavailable
    );
    assert!(link.away.snapshot().history_document.is_none());

    // The first page ends with the call directly before the tail.
    assert_eq!(link.load_one_older_page(), ConversationHistoryOutcome::Ok);
    let loaded = call_blocks(&link.away.snapshot().history_document.expect("a page"));
    let calls: Vec<usize> = loaded.iter().flat_map(|(_, calls)| calls.clone()).collect();
    assert!(calls[0] < first_call);
    assert_eq!(calls, (calls[0]..=last_call).collect::<Vec<_>>(), "each call one time");

    link.load_to_the_start();
    let loaded = call_blocks(&link.away.snapshot().history_document.expect("all pages"));
    let calls: Vec<usize> = loaded.iter().flat_map(|(_, calls)| calls.clone()).collect();
    assert_eq!(calls, (1..=last_call).collect::<Vec<_>>(), "each call one time");
    let line_of = |call: usize| loaded[0].0 + ((RESULT_ROWS + 2) * (call - 1)) as u64;
    assert_eq!(first_line, line_of(first_call));
    assert_ne!(tail[1].0, line_of(tail[1].1[0]));
    assert!(loaded.ends_with(&call_blocks(&view)), "the live tail stays as it is");
}

/// The live tail starts in the middle of a long tool run and has it in pieces (SYNC-205). A device
/// loads each call above it one time. The run then grows until the loaded pages are far above the
/// tail.
fn check_the_calls_above_pieces(knows_pieces: bool) {
    // The run grows in steps of some calls, because each step has a fixed wait time.
    let (calls, all_calls, step) = (150, 400, 5);
    let payload = format!("❯ Inspect\r\n\r\n{}", long_calls(1..=calls));
    let dir = tempfile::tempdir().expect("tempdir");
    let mut term = super::spawn_transcript_rows(dir.path(), payload, 16_000, 42);
    let panel_id = "pieces";
    let reg = SyncPanelRegistration::new(panel_id, "ws", "Tools", SyncPanelKind::Claude, Some(term.sync_handle()));
    let mut link = Link::new(&reg, panel_id);
    link.knows_pieces = knows_pieces;
    let has_call = |away: &RemoteConversationState, n: usize| {
        let tail = away.document().map(|doc| call_blocks(&doc));
        tail.is_some_and(|tail| tail.last().is_some_and(|(_, calls)| calls.last() == Some(&n)))
    };
    link.settle(&term, |away| has_call(away, calls));
    load_the_calls_above_pieces(&mut link, calls);

    for first in (calls + 1..=all_calls).step_by(step) {
        term.write_input(long_calls(first..=first + step - 1).as_bytes());
        for _ in 0..3 {
            let _ = link.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    link.settle(&term, |away| has_call(away, all_calls));
    let tail = call_blocks(&link.away.document().expect("tail"));
    assert!(tail[0].1[0] > calls + 1, "the loaded pages end above the tail");
    assert!(link.away.release_older_pages());
    load_the_calls_above_pieces(&mut link, all_calls);
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

#[test]
fn sync_history_pages_above_a_tool_run_in_pieces_have_each_call_once() {
    check_the_calls_above_pieces(true);
}

/// The device does not know the number of a piece (SYNC-205).
#[test]
fn sync_history_pages_above_a_tool_run_have_each_call_once_without_its_number() {
    check_the_calls_above_pieces(false);
}

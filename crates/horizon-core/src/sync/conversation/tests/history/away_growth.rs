//! A home publisher and an away receiver, joined in one test: the away device loads the complete
//! history, the transcript grows, and the away device loads history again.

use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    ConversationHistoryOutcome, ConversationHistoryRequest, ConversationResync, EnvelopePayload,
};

use super::super::NODE_ID;
use super::{claude_turns, spawn_claude_terminal_with_scrollback, subscribe, transcript_rows, wait_for_assembled_page};
use crate::Terminal;
use crate::sync::conversation::receiver::{DeltaApplyOutcome, RemoteConversationState};
use crate::sync::conversation::{CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher};
use crate::sync::{SyncPanelKind, SyncPanelRegistration};

const SUBSCRIBER: u64 = 42;

struct Link<'a> {
    publisher: ConversationPublisher,
    reg: &'a SyncPanelRegistration,
    panel_id: &'a str,
    wake: crate::RepaintHook,
    now: Instant,
    away: RemoteConversationState,
    next_request_id: u64,
}

impl Link<'_> {
    /// One publisher step. The away receiver takes each message, as the subscriber does.
    fn pump(&mut self) -> Option<ConversationHistoryOutcome> {
        self.now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out, _) = self.publisher.step(NODE_ID, &[self.reg], &self.wake, self.now);
        let mut outcome = None;
        for payload in out {
            match payload {
                EnvelopePayload::ConversationFull(full) => {
                    let _ = self.away.apply_full(full).expect("full");
                }
                EnvelopePayload::ConversationDelta(delta) => {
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

    /// Write `turns`, and wait until the terminal is stable and the away document has their last row.
    fn stream_turns(&mut self, term: &Terminal, turns: std::ops::RangeInclusive<usize>, batch: usize) {
        let last_row = turns.end() * 4 + 3;
        let all: Vec<usize> = turns.collect();
        for chunk in all.chunks(batch) {
            if let (Some(&first), Some(&last)) = (chunk.first(), chunk.last()) {
                term.write_input(claude_turns(first..=last).as_bytes());
            }
            for _ in 0..3 {
                let _ = self.pump();
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let mut stable_since = Instant::now();
        let mut generation = term.content_generation();
        self.pump_until("stable terminal content and its last row on the away device", |link| {
            let _ = link.pump();
            let current = term.content_generation();
            if current != generation {
                generation = current;
                stable_since = Instant::now();
            }
            let away_last_row = link
                .away
                .document()
                .and_then(|doc| transcript_rows(&doc.blocks).last().copied());
            stable_since.elapsed() >= Duration::from_millis(400) && away_last_row == Some(last_row)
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

/// The rule: the away device may show the start of the conversation only when its loaded lines
/// start at the first line of the line space.
fn assert_history_loads_again_after_growth(
    panel_id: &str,
    turns_at_start: usize,
    turns_total: usize,
    batch: usize,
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
    let mut link = Link {
        publisher: ConversationPublisher::default(),
        reg: &reg,
        panel_id,
        wake: Arc::new(|| {}),
        now: Instant::now(),
        away: RemoteConversationState::new(),
        next_request_id: 0,
    };
    subscribe(&mut link.publisher, &reg, panel_id, SUBSCRIBER);
    link.pump_until("the first document", |link| {
        let _ = link.pump();
        link.away.document().is_some()
    });
    assert!(link.away.has_more_above());

    // The away view goes to the start of the conversation and stays there.
    let pages = link.load_to_the_start();
    assert!(pages > 1);
    assert_eq!(link.drawn_rows().first().copied(), Some(4), "the first turn is loaded");

    link.stream_turns(&term, turns_at_start + 1..=turns_total, batch);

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
    assert_history_loads_again_after_growth("p-grow", 300, 1_050, 5, 40_000);
}

/// The home cannot follow one large burst line by line, so it restarts the line space and the
/// stream epoch. The away device then holds only the new live tail, and loads history from there.
#[test]
fn sync_conversation_history_loads_again_after_one_burst_moved_the_tail() {
    assert_history_loads_again_after_growth("p-burst", 300, 1_000, 700, 40_000);
}

/// The history source of the home keeps a bounded window of pages. When the away device loads
/// to the start, the source releases the pages next to the live tail, so a gap is directly
/// below the tail.
#[test]
fn sync_conversation_history_loads_again_after_the_home_released_the_pages_below_the_tail() {
    assert_history_loads_again_after_growth("p-window", 4_800, 6_100, 5, 40_000);
}

/// The growth moves the oldest lines out of the terminal scrollback.
#[test]
fn sync_conversation_history_loads_again_after_the_scrollback_dropped_the_first_turns() {
    assert_history_loads_again_after_growth("p-cap", 3_800, 4_900, 5, 24_000);
}

const CLEAR_REQUEST_ID: u64 = 700;

/// The away device asks for older lines, and the person clears the conversation on the home
/// before the request arrives there. The lines below the request are from before the clear, so
/// the home sends none of them. This is also true when the history source of the home holds
/// loaded lines from before the clear.
#[test]
fn sync_conversation_history_request_from_before_a_clear_gets_no_lines() {
    for source_holds_older_lines in [false, true] {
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
        let mut link = Link {
            publisher: ConversationPublisher::default(),
            reg: &reg,
            panel_id,
            wake: Arc::new(|| {}),
            now: Instant::now(),
            away: RemoteConversationState::new(),
            next_request_id: 0,
        };
        subscribe(&mut link.publisher, &reg, panel_id, SUBSCRIBER);
        link.pump_until("the first document", |link| {
            let _ = link.pump();
            link.away.document().is_some()
        });
        assert!(link.away.has_more_above());
        if source_holds_older_lines {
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
        link.pump_until("the tail with the clear divider", |link| {
            let _ = link.pump();
            link.away.tail_ends_history()
        });
        assert_eq!(link.away.stream_epoch(), stream_epoch, "a clear keeps the stream epoch");
        assert!(!link.away.has_more_above());
        assert!(link.away.snapshot().history_document.is_none());

        let refused = link.publisher.handle_history_request(
            NODE_ID,
            &ConversationHistoryRequest {
                node_id: NODE_ID.into(),
                panel_id: panel_id.into(),
                subscriber_id: SUBSCRIBER,
                request_id: CLEAR_REQUEST_ID,
                stream_epoch,
                before_line,
            },
        );
        assert!(refused.is_empty(), "the home refused the request at once");
        let page = wait_for_assembled_page(&mut link.publisher, link.reg, &link.wake, &mut link.now);
        assert_eq!(page.request_id, CLEAR_REQUEST_ID);
        assert_eq!(
            page.outcome,
            ConversationHistoryOutcome::NoMoreHistory,
            "source holds older lines = {source_holds_older_lines}"
        );
        assert!(page.blocks.is_empty(), "no line from before the clear leaves the home");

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
    use std::fmt::Write as _;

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
    let mut link = Link {
        publisher: ConversationPublisher::default(),
        reg: &reg,
        panel_id,
        wake: Arc::new(|| {}),
        now: Instant::now(),
        away: RemoteConversationState::new(),
        next_request_id: 0,
    };
    subscribe(&mut link.publisher, &reg, panel_id, SUBSCRIBER);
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
    use horizon_conversation::BlockBody;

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

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    AssembledConversationHistoryPage, ConversationFull, ConversationFullReassembler, ConversationHistoryOutcome,
    ConversationHistoryPageReassembler, ConversationHistoryRequest, ConversationSubscribe, EnvelopePayload,
};

use super::NODE_ID;
use crate::sync::conversation::{CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher};
use crate::sync::{SyncPanelKind, SyncPanelRegistration};
use crate::{Terminal, TerminalSpawnOptions};

fn claude_turns(turns: std::ops::RangeInclusive<usize>) -> String {
    let mut payload = String::with_capacity(turns.clone().count() * 240);
    for turn in turns {
        let _ = write!(
            payload,
            "\x1b[38;2;228;233;244m\u{276f} Harbour turn {turn:04}: check tide gauge.\r\n\r\n\
             \u{23fa} Basin {turn:04} reading nominal.\r\n\
               Channel A-{turn:04}: 1.42 m.\r\n\
               Channel B-{turn:04}: 34.1 psu.\r\n\r\n"
        );
    }
    payload
}

fn spawn_claude_terminal(dir: &std::path::Path, turns: usize) -> Terminal {
    spawn_claude_terminal_with_scrollback(dir, turns, 20_000)
}

fn spawn_claude_terminal_with_scrollback(dir: &std::path::Path, turns: usize, scrollback_limit: usize) -> Terminal {
    spawn_transcript(dir, claude_turns(1..=turns), scrollback_limit)
}

fn spawn_transcript(dir: &std::path::Path, payload: String, scrollback_limit: usize) -> Terminal {
    spawn_transcript_rows(dir, payload, scrollback_limit, 40)
}

fn spawn_transcript_rows(dir: &std::path::Path, payload: String, scrollback_limit: usize, rows: u16) -> Terminal {
    spawn_transcript_grid(dir, payload, scrollback_limit, rows, 120)
}

fn spawn_transcript_grid(
    dir: &std::path::Path,
    payload: String,
    scrollback_limit: usize,
    rows: u16,
    cols: u16,
) -> Terminal {
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "stty -echo raw; exec cat".into()],
        cwd: Some(dir.to_path_buf()),
        rows,
        cols,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit,
        window_id: 1,
        replay_bytes: payload.into_bytes(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn home term")
}

fn wait_for_full_chunk(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    wake: &crate::RepaintHook,
    now: &mut Instant,
) -> ConversationFull {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        *now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out, _) = publisher.step(NODE_ID, &[reg], wake, *now);
        for payload in out {
            if let EnvelopePayload::ConversationFull(full) = payload
                && full.chunk_index + 1 == full.chunk_count
            {
                return full;
            }
        }
        assert!(Instant::now() < deadline, "timed out waiting for ConversationFull");
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// The page comes from a worker thread. A loaded computer gave it up to 11 s after the request.
fn wait_for_assembled_page(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    wake: &crate::RepaintHook,
    now: &mut Instant,
) -> AssembledConversationHistoryPage {
    let mut reassembler = ConversationHistoryPageReassembler::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        *now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out, _) = publisher.step(NODE_ID, &[reg], wake, *now);
        for payload in out {
            if let EnvelopePayload::ConversationHistoryPage(page) = payload
                && let Ok(Some(assembled)) = reassembler.push(page)
            {
                return assembled;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for ConversationHistoryPage"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn assert_invalid_history_requests_rejected(publisher: &mut ConversationPublisher, epoch: u64, before_line: u64) {
    assert!(
        publisher
            .handle_history_request(
                NODE_ID,
                &ConversationHistoryRequest {
                    node_id: "other-node".into(),
                    panel_id: "p-hist".into(),
                    subscriber_id: 42,
                    request_id: 1,
                    stream_epoch: epoch,
                    before_line,
                },
            )
            .is_empty()
    );
    let unsub = publisher.handle_history_request(
        NODE_ID,
        &ConversationHistoryRequest {
            node_id: NODE_ID.into(),
            panel_id: "p-hist".into(),
            subscriber_id: 999,
            request_id: 2,
            stream_epoch: epoch,
            before_line,
        },
    );
    assert!(matches!(
        unsub.as_slice(),
        [EnvelopePayload::ConversationHistoryPage(p)]
            if p.request_id == 2 && p.outcome == ConversationHistoryOutcome::Unavailable as i32
    ));
    let stale = publisher.handle_history_request(
        NODE_ID,
        &ConversationHistoryRequest {
            node_id: NODE_ID.into(),
            panel_id: "p-hist".into(),
            subscriber_id: 42,
            request_id: 3,
            stream_epoch: epoch + 1,
            before_line,
        },
    );
    assert!(matches!(
        stale.as_slice(),
        [EnvelopePayload::ConversationHistoryPage(p)]
            if p.request_id == 3 && p.outcome == ConversationHistoryOutcome::StaleEpoch as i32
    ));
}

#[test]
fn sync_conversation_history_home_serves_older_page_and_enforces_bounds() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let reg = SyncPanelRegistration::new(
        "p-hist",
        "ws-1",
        "Claude",
        SyncPanelKind::Claude,
        Some(term.sync_handle()),
    );

    let mut publisher = ConversationPublisher::default();
    let wake: crate::RepaintHook = Arc::new(|| {});
    let mut now = Instant::now();
    let sub_out = publisher.handle_subscribe(
        NODE_ID,
        &ConversationSubscribe {
            node_id: NODE_ID.into(),
            panel_id: "p-hist".into(),
            last_revision: 0,
            subscriber_id: 42,
            stream_epoch: 0,
            tail: None,
        },
        &[&reg],
    );
    assert!(sub_out.is_empty());

    let full = wait_for_full_chunk(&mut publisher, &reg, &wake, &mut now);
    assert!(full.has_more_above, "600-turn panel must report has_more_above");
    assert!(full.unloaded_older_rows > 1_000);
    assert!(full.loaded_history_rows > 0);
    let epoch = full.stream_epoch;
    let tail_first_line = full.blocks.first().expect("tail first block").id;

    assert_invalid_history_requests_rejected(&mut publisher, epoch, tail_first_line);

    // Two requests from the same subscriber coalesce into one in-flight slot (latest wins).
    for request_id in [10, 11] {
        assert!(
            publisher
                .handle_history_request(
                    NODE_ID,
                    &ConversationHistoryRequest {
                        node_id: NODE_ID.into(),
                        panel_id: "p-hist".into(),
                        subscriber_id: 42,
                        request_id,
                        stream_epoch: epoch,
                        before_line: tail_first_line,
                    },
                )
                .is_empty()
        );
    }

    term.write_input(b"\r\n\xe2\x8f\xba Live streaming update while paging.\r\n");
    let assembled = wait_for_assembled_page(&mut publisher, &reg, &wake, &mut now);
    assert_eq!(assembled.request_id, 11, "latest coalesced request must be served");
    assert_eq!(assembled.outcome, ConversationHistoryOutcome::Ok);
    assert!(!assembled.blocks.is_empty());
    assert!(
        assembled.blocks.iter().all(|b| b.id.line() < tail_first_line),
        "all returned blocks must precede before_line"
    );

    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

#[test]
fn sync_conversation_history_short_panel_reports_loaded_rows_with_no_more_above() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut term = spawn_claude_terminal(dir.path(), 3);
    let reg = SyncPanelRegistration::new(
        "p-short",
        "ws-1",
        "Claude",
        SyncPanelKind::Claude,
        Some(term.sync_handle()),
    );

    let mut publisher = ConversationPublisher::default();
    let wake: crate::RepaintHook = Arc::new(|| {});
    let mut now = Instant::now();
    let _ = publisher.handle_subscribe(
        NODE_ID,
        &ConversationSubscribe {
            node_id: NODE_ID.into(),
            panel_id: "p-short".into(),
            last_revision: 0,
            subscriber_id: 42,
            stream_epoch: 0,
            tail: None,
        },
        &[&reg],
    );

    let full = wait_for_full_chunk(&mut publisher, &reg, &wake, &mut now);
    assert!(!full.has_more_above);
    assert_eq!(full.unloaded_older_rows, 0);
    assert!(
        full.loaded_history_rows > 0,
        "new home must stamp loaded_history_rows > 0 even when has_more_above is false"
    );

    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

/// Position of each synthetic transcript row that `blocks` contain, as `turn * 4 + row`.
fn transcript_rows(blocks: &[horizon_conversation::Block]) -> Vec<usize> {
    const ROW_MARKERS: [&str; 4] = ["Harbour turn ", "Basin ", "Channel A-", "Channel B-"];
    let text = format!("{blocks:?}");
    let mut rows = Vec::new();
    for (row, marker) in ROW_MARKERS.iter().enumerate() {
        for (at, _) in text.match_indices(marker) {
            let digits = &text[at + marker.len()..];
            if let Some(turn) = digits.get(..4).and_then(|d| d.parse::<usize>().ok()) {
                rows.push(turn * 4 + row);
            }
        }
    }
    rows.sort_unstable();
    rows.dedup();
    rows
}

fn wait_for_full_document(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    wake: &crate::RepaintHook,
    now: &mut Instant,
    subscriber_id: u64,
) -> (horizon_conversation::ConversationDocument, ConversationFull) {
    let mut reassembler = ConversationFullReassembler::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        *now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out, _) = publisher.step(NODE_ID, &[reg], wake, *now);
        for payload in out {
            if let EnvelopePayload::ConversationFull(full) = payload
                && full.subscriber_id == subscriber_id
            {
                let mut header = full.clone();
                header.blocks.clear();
                if let Ok(Some(doc)) = reassembler.push(full) {
                    return (doc, header);
                }
            }
        }
        assert!(Instant::now() < deadline, "timed out waiting for ConversationFull");
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Step until the published document has the guess `path` from a tool call. The home publishes it
/// after a look at the file.
fn wait_for_guess(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    wake: &crate::RepaintHook,
    now: &mut Instant,
    path: &str,
) -> Arc<horizon_conversation::ConversationDocument> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(doc) = publisher.current_document(&reg.summary.panel_id)
            && published_guesses(&doc).iter().any(|guess| guess == path)
        {
            return doc;
        }
        assert!(Instant::now() < deadline, "timed out waiting for the guess {path}");
        *now += CONVERSATION_MIN_UPDATE_INTERVAL;
        publisher.step(NODE_ID, &[reg], wake, *now);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn published_guesses(doc: &horizon_conversation::ConversationDocument) -> Vec<String> {
    let mut guesses = Vec::new();
    for block in &doc.blocks {
        horizon_sync_protocol::for_each_block_embed(block, |_, embed| {
            if embed.asset.is_guess() {
                guesses.push(embed.asset.as_str().to_string());
            }
        });
    }
    guesses
}

fn subscribe(publisher: &mut ConversationPublisher, reg: &SyncPanelRegistration, panel_id: &str, subscriber_id: u64) {
    let out = publisher.handle_subscribe(
        NODE_ID,
        &ConversationSubscribe {
            node_id: NODE_ID.into(),
            panel_id: panel_id.into(),
            last_revision: 0,
            subscriber_id,
            stream_epoch: 0,
            tail: None,
        },
        &[reg],
    );
    assert!(out.is_empty());
}

/// Feeds `turns` to the terminal in small batches and steps the publisher between them, then
/// waits until the terminal content is stable and the published document ends at the last turn.
/// The reader has its own thread, so on a busy computer the document can be behind the terminal.
fn stream_live_turns(
    term: &Terminal,
    turns: std::ops::RangeInclusive<usize>,
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    wake: &crate::RepaintHook,
    now: &mut Instant,
) {
    let last_row = turns.end() * 4 + 3;
    let published_last_row = |publisher: &ConversationPublisher| {
        let doc = publisher.current_document(&reg.summary.panel_id)?;
        transcript_rows(&doc.blocks).last().copied()
    };
    let all: Vec<usize> = turns.collect();
    for batch in all.chunks(20) {
        if let (Some(&first), Some(&last)) = (batch.first(), batch.last()) {
            term.write_input(claude_turns(first..=last).as_bytes());
        }
        for _ in 0..4 {
            *now += CONVERSATION_MIN_UPDATE_INTERVAL;
            let _ = publisher.step(NODE_ID, &[reg], wake, *now);
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut stable_since = Instant::now();
    let mut generation = term.content_generation();
    while stable_since.elapsed() < Duration::from_millis(400) || published_last_row(publisher) != Some(last_row) {
        *now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let _ = publisher.step(NODE_ID, &[reg], wake, *now);
        std::thread::sleep(Duration::from_millis(15));
        let current = term.content_generation();
        if current != generation {
            generation = current;
            stable_since = Instant::now();
        }
        assert!(
            Instant::now() < deadline,
            "the terminal did not become stable, or the document did not reach row {last_row}: {:?}",
            published_last_row(publisher)
        );
    }
}

/// The scrollback reaches its limit between the subscribe and the first history request. The
/// page must hold the rows directly above the live tail, in the line numbers of the live tail.
#[test]
fn sync_conversation_history_page_shares_tail_lines_after_scrollback_limit() {
    const SCROLLBACK_LIMIT: usize = 3_000;
    const TURNS_BEFORE_SUBSCRIBE: usize = 300;
    const TURNS_TOTAL: usize = 800;

    let dir = tempfile::tempdir().expect("tempdir");
    let mut term = spawn_claude_terminal_with_scrollback(dir.path(), TURNS_BEFORE_SUBSCRIBE, SCROLLBACK_LIMIT);
    let reg = SyncPanelRegistration::new(
        "p-limit",
        "ws-1",
        "Claude",
        SyncPanelKind::Claude,
        Some(term.sync_handle()),
    );
    let mut publisher = ConversationPublisher::default();
    let wake: crate::RepaintHook = Arc::new(|| {});
    let mut now = Instant::now();

    subscribe(&mut publisher, &reg, "p-limit", 42);
    let _ = wait_for_full_document(&mut publisher, &reg, &wake, &mut now, 42);
    stream_live_turns(
        &term,
        TURNS_BEFORE_SUBSCRIBE + 1..=TURNS_TOTAL,
        &mut publisher,
        &reg,
        &wake,
        &mut now,
    );

    subscribe(&mut publisher, &reg, "p-limit", 43);
    let (tail, header) = wait_for_full_document(&mut publisher, &reg, &wake, &mut now, 43);
    let tail_rows = transcript_rows(&tail.blocks);
    assert_eq!(
        tail_rows.last().copied(),
        Some(TURNS_TOTAL * 4 + 3),
        "the live tail must end at the last streamed row"
    );
    assert!(
        header.has_more_above,
        "rows above the live tail remain in the scrollback"
    );
    let tail_first_row = *tail_rows.first().expect("tail rows");
    let before_line = tail.blocks.first().expect("tail first block").id.line();

    assert!(
        publisher
            .handle_history_request(
                NODE_ID,
                &ConversationHistoryRequest {
                    node_id: NODE_ID.into(),
                    panel_id: "p-limit".into(),
                    subscriber_id: 43,
                    request_id: 7,
                    stream_epoch: header.stream_epoch,
                    before_line,
                },
            )
            .is_empty()
    );
    let page = wait_for_assembled_page(&mut publisher, &reg, &wake, &mut now);
    assert_eq!(page.request_id, 7);
    assert_eq!(page.outcome, ConversationHistoryOutcome::Ok);
    assert!(page.blocks.iter().all(|b| b.id.line() < before_line));
    // The live tail can start in the middle of a block. The page then ends with that complete
    // block, so only the last page block can hold rows of the live tail.
    let (seam_block, above_seam) = page.blocks.split_last().expect("page blocks");
    let above_last_row = *transcript_rows(above_seam).last().expect("page rows");
    assert!(
        above_last_row < tail_first_row,
        "the page repeats live tail rows: row {above_last_row} is in the page, the tail starts at row {tail_first_row}"
    );
    let seam_rows = transcript_rows(std::slice::from_ref(seam_block));
    assert!(
        seam_rows.first().is_some_and(|&row| row < tail_first_row),
        "the last page block must start above the live tail"
    );
    assert!(
        seam_rows.last().is_some_and(|&row| row < tail_first_row + 4),
        "the last page block must not go past the turn that the live tail starts in"
    );
    assert!(
        transcript_rows(&page.blocks).contains(&(tail_first_row - 1)),
        "the page must end directly above the live tail"
    );

    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

fn request_page(
    publisher: &mut ConversationPublisher,
    panel_id: &str,
    request_id: u64,
    stream_epoch: u64,
    before_line: u64,
) -> Vec<EnvelopePayload> {
    publisher.handle_history_request(
        NODE_ID,
        &ConversationHistoryRequest {
            node_id: NODE_ID.into(),
            panel_id: panel_id.into(),
            subscriber_id: 42,
            request_id,
            stream_epoch,
            before_line,
        },
    )
}

/// A `before_line` that is not the top of the published live tail or a line below it gets a
/// typed refusal. The home never returns live tail blocks as an older page.
#[test]
fn sync_conversation_history_refuses_before_line_above_the_live_tail_top() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let reg = SyncPanelRegistration::new(
        "p-inside",
        "ws-1",
        "Claude",
        SyncPanelKind::Claude,
        Some(term.sync_handle()),
    );
    let mut publisher = ConversationPublisher::default();
    let wake: crate::RepaintHook = Arc::new(|| {});
    let mut now = Instant::now();

    subscribe(&mut publisher, &reg, "p-inside", 42);
    let (tail, header) = wait_for_full_document(&mut publisher, &reg, &wake, &mut now, 42);
    let tail_first_line = tail.blocks.first().expect("tail first block").id.line();
    let tail_last_line = tail.blocks.last().expect("tail last block").id.line();
    assert!(tail_first_line < tail_last_line);

    for (request_id, before_line) in [(11, tail_last_line), (12, tail_first_line + 1), (13, u64::MAX)] {
        assert!(request_page(&mut publisher, "p-inside", request_id, header.stream_epoch, before_line).is_empty());
        let page = wait_for_assembled_page(&mut publisher, &reg, &wake, &mut now);
        assert_eq!(page.request_id, request_id);
        assert_eq!(page.outcome, ConversationHistoryOutcome::Unavailable);
        assert!(page.blocks.is_empty());
    }

    assert!(request_page(&mut publisher, "p-inside", 14, header.stream_epoch, tail_first_line).is_empty());
    let page = wait_for_assembled_page(&mut publisher, &reg, &wake, &mut now);
    assert_eq!(page.request_id, 14);
    assert_eq!(page.outcome, ConversationHistoryOutcome::Ok);
    assert!(page.blocks.iter().all(|b| b.id.line() < tail_first_line));

    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

/// A clear of the scrollback restarts the block lines. The home starts a new stream epoch, so
/// a request that holds a line of the old line space gets `StaleEpoch` and no page.
#[test]
fn sync_conversation_history_line_restart_starts_a_new_stream_epoch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let reg = SyncPanelRegistration::new(
        "p-restart",
        "ws-1",
        "Claude",
        SyncPanelKind::Claude,
        Some(term.sync_handle()),
    );
    let mut publisher = ConversationPublisher::default();
    let wake: crate::RepaintHook = Arc::new(|| {});
    let mut now = Instant::now();

    subscribe(&mut publisher, &reg, "p-restart", 42);
    let (tail, header) = wait_for_full_document(&mut publisher, &reg, &wake, &mut now, 42);
    let old_epoch = header.stream_epoch;
    let old_before_line = tail.blocks.first().expect("tail first block").id.line();

    assert!(request_page(&mut publisher, "p-restart", 21, old_epoch, old_before_line).is_empty());
    let page = wait_for_assembled_page(&mut publisher, &reg, &wake, &mut now);
    assert_eq!(page.outcome, ConversationHistoryOutcome::Ok);

    // The terminal clears its scrollback while the publisher does not step.
    let generation = term.content_generation();
    term.write_input(format!("\x1b[3J{}", claude_turns(601..=605)).as_bytes());
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = generation;
    let mut stable_since = Instant::now();
    while seen == generation || stable_since.elapsed() < Duration::from_millis(400) {
        std::thread::sleep(Duration::from_millis(15));
        let current = term.content_generation();
        if current != seen {
            seen = current;
            stable_since = Instant::now();
        }
        assert!(Instant::now() < deadline, "terminal did not take the clear");
    }

    // The publisher has not seen the restart: it accepts the request, then refuses it.
    assert!(request_page(&mut publisher, "p-restart", 22, old_epoch, old_before_line).is_empty());
    let stale = wait_for_assembled_page(&mut publisher, &reg, &wake, &mut now);
    assert_eq!(stale.request_id, 22);
    assert_eq!(stale.outcome, ConversationHistoryOutcome::StaleEpoch);
    assert!(stale.blocks.is_empty());

    subscribe(&mut publisher, &reg, "p-restart", 43);
    let (_, new_header) = wait_for_full_document(&mut publisher, &reg, &wake, &mut now, 43);
    assert_ne!(new_header.stream_epoch, old_epoch);
    let late = request_page(&mut publisher, "p-restart", 23, old_epoch, old_before_line);
    assert!(matches!(
        late.as_slice(),
        [EnvelopePayload::ConversationHistoryPage(p)]
            if p.request_id == 23 && p.outcome == ConversationHistoryOutcome::StaleEpoch as i32
    ));

    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

mod away_growth;
mod other_worktree;
mod own_uploads;
mod reconnect;
mod resume;
mod sent_files;
mod sent_pictures;
mod tail;

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    AssembledConversationHistoryPage, ConversationFull, ConversationHistoryOutcome, ConversationHistoryPageReassembler,
    ConversationHistoryRequest, ConversationSubscribe, EnvelopePayload,
};

use super::NODE_ID;
use crate::sync::conversation::{CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher};
use crate::sync::{SyncPanelKind, SyncPanelRegistration};
use crate::{Terminal, TerminalSpawnOptions};

fn spawn_claude_terminal(dir: &std::path::Path, turns: usize) -> Terminal {
    let mut payload = String::with_capacity(turns * 240);
    for turn in 1..=turns {
        let _ = write!(
            payload,
            "\x1b[38;2;228;233;244m\u{276f} Harbour turn {turn:04}: check tide gauge.\r\n\r\n\
             \u{23fa} Basin {turn:04} reading nominal.\r\n\
               Channel A-{turn:04}: 1.42 m.\r\n\
               Channel B-{turn:04}: 34.1 psu.\r\n\r\n"
        );
    }

    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "stty -echo raw; exec cat".into()],
        cwd: Some(dir.to_path_buf()),
        rows: 40,
        cols: 120,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 20_000,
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

fn wait_for_assembled_page(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    wake: &crate::RepaintHook,
    now: &mut Instant,
) -> AssembledConversationHistoryPage {
    let mut reassembler = ConversationHistoryPageReassembler::new();
    let deadline = Instant::now() + Duration::from_secs(10);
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

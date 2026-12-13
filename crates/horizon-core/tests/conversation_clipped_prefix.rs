//! A clipped tool result belongs to a tool, never to the next reply (CONV-126).

use std::time::{Duration, Instant};

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, DocumentLimits, IncrementalDocumentBuilder, Node, changed_blocks,
};
use horizon_core::sync::RemoteConversationState;
use horizon_core::{
    ConversationSource, ConversationWorker, PanelId, PanelKind, Terminal, conversation_lock_row_budget,
};
use horizon_sync_protocol::{
    EnvelopePayload, SyncEnvelope, conversation_delta_from_diff, conversation_full_chunks_from_document,
    conversation_history_page_chunks_from_blocks, decode_and_sanitize_envelope, encode_envelope,
};

const READERS: [PanelKind; 2] = [PanelKind::Claude, PanelKind::Codex];

fn sample(kind: PanelKind, count: usize, working: bool) -> String {
    let (prompt, tool, first, indent, answer, activity) = match kind {
        PanelKind::Claude => (
            "❯ Check",
            "● Bash(show-stock)",
            "  ⎿  first",
            "     ",
            "● Sorted.",
            "✻ Thinking…",
        ),
        PanelKind::Codex => (
            "› Check",
            "• Ran show-stock",
            "  └ first",
            "    ",
            "• Sorted.",
            "• Working (5s • esc to interrupt)",
        ),
        _ => unreachable!(),
    };
    let mut rows: Vec<_> = [prompt, "", tool, first].map(str::to_owned).into();
    rows.extend((0..count).map(|i| format!("{indent}Shelf {i:04}")));
    rows.extend(["", if working { activity } else { answer }, ""].map(str::to_owned));
    rows.join("\r\n")
}

fn settle(source: &mut ConversationSource, term: &Terminal, worker: &ConversationWorker) {
    let start = Instant::now();
    loop {
        source.update(term, worker, true, true);
        if source.is_settled(term) && !source.is_page_job_in_flight() {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "conversation did not settle");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn round_trip(payload: EnvelopePayload) -> EnvelopePayload {
    let msg = SyncEnvelope { payload: Some(payload) };
    let raw = encode_envelope(&msg).expect("encode");
    decode_and_sanitize_envelope(&raw)
        .expect("decode")
        .payload
        .expect("payload")
}

fn receive_full(doc: &ConversationDocument, source: Option<&ConversationSource>) -> RemoteConversationState {
    let mut peer = RemoteConversationState::new();
    for mut piece in conversation_full_chunks_from_document("node-local", "panel-1", 1, 1001, doc).expect("full") {
        if let Some(source) = source {
            piece.has_more_above = source.has_more_history_above();
            piece.unloaded_older_rows = u32::try_from(source.unloaded_older_rows()).expect("unloaded rows");
            piece.loaded_history_rows = u32::try_from(source.loaded_history_rows()).expect("loaded rows");
        }
        let EnvelopePayload::ConversationFull(chunk) = round_trip(EnvelopePayload::ConversationFull(piece)) else {
            panic!("expected full document");
        };
        peer.apply_full(chunk).expect("apply");
    }
    assert_eq!(peer.document().as_deref(), Some(doc));
    peer
}

fn assert_replies(doc: &ConversationDocument, working: bool) {
    let mut replies = doc.blocks.iter().filter_map(|b| match &b.body {
        BlockBody::Agent(nodes) => Some(nodes),
        _ => None,
    });
    if !working {
        let nodes = replies.next().expect("marked answer");
        assert!(matches!(nodes.as_slice(), [Node::Paragraph(v)] if v.iter().any(|s| s.text.contains("Sorted."))));
    }
    assert!(replies.next().is_none(), "unmarked rows became a reply");
    assert_eq!(doc.agent_sent_files, []);
}

fn check_panel(kind: PanelKind, cols: u16, height: u16, count: usize, stream: bool, working: bool) {
    let worker = ConversationWorker::new();
    let mut source = ConversationSource::new(PanelId(1), kind);
    let bytes = sample(kind, count, working);
    let split = if stream {
        bytes.find("Shelf 0030").expect("cut")
    } else {
        bytes.len()
    };
    let term = Terminal::new_static(height, cols, 24_000, false, &bytes.as_bytes()[..split], false);
    settle(&mut source, &term, &worker);
    if stream {
        term.feed_static_bytes(&bytes.as_bytes()[split..]);
        settle(&mut source, &term, &worker);
    }
    let live = source.current().expect("conversation");
    assert_replies(&live, working);
    assert_eq!(live.blocks.len(), usize::from(!working));
    receive_full(&live, Some(&source));
    assert_eq!(
        source.last_tail_lock_rows_read(),
        conversation_lock_row_budget(usize::from(cols))
    );
    assert!(source.has_more_history_above());
    assert!(!source.reply_continues_from_above());
    for _ in 0..4 {
        if !source.has_more_history_above() {
            break;
        }
        let before = source.unloaded_older_rows();
        let _ = source.request_older_page(&term, &worker);
        settle(&mut source, &term, &worker);
        assert!(source.unloaded_older_rows() < before, "no progress");
        assert_eq!(source.current().as_ref(), Some(&live));
        let page = source.history_view().expect("history").document;
        assert_replies(&page, working);
        if !working {
            assert_eq!(page.blocks.last(), live.blocks.last());
        }
    }
    assert_eq!(source.unloaded_older_rows(), 0);
    let history = source.history_view().expect("loaded").document;
    let tools: Vec<_> = history
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::ToolRun(calls) => Some(calls),
            _ => None,
        })
        .collect();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].len(), 1);
    assert_eq!(tools[0][0].preview.len(), DocumentLimits::MAX_TOOL_PREVIEW_LINES);
    assert_eq!(
        term.full_text_lines(24_000)
            .0
            .iter()
            .filter(|row| row.contains("Shelf"))
            .count(),
        count
    );
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn clipped_tool_rows_are_held_until_a_page_proves_the_header() {
    for kind in READERS {
        for (cols, rows, count) in [(200, 48, 500), (120, 41, 833), (120, 41, 2_100)] {
            for stream in [false, true] {
                check_panel(kind, cols, rows, count, stream, false);
            }
        }
    }
}

#[test]
fn an_unproved_body_with_a_working_status_still_reaches_the_tool() {
    for kind in READERS {
        check_panel(kind, 200, 48, 500, false, true);
    }
}

#[test]
fn the_peer_drops_the_old_answer_and_its_file_when_the_start_is_lost() {
    for (kind, marker) in [(AgentKind::Claude, "●"), (AgentKind::Codex, "•")] {
        let reply = format!("{marker} Sorted.");
        let first = format!("{marker} › [file] ~/work/list.pdf (64 bytes)");
        let whole = TerminalLines::from_raw_lines(17, [&first, "  Full stock list", "", &reply, ""]);
        let mut reader = IncrementalDocumentBuilder::new(kind);
        let before = reader.build(&whole).clone();
        assert_eq!(before.agent_sent_files.len(), 1);
        let mut cut = TerminalLines {
            base_line: 18,
            lines: whole.lines[1..].to_vec(),
        };
        cut.lines[0].mark_preceded();
        let after = reader.build(&cut);
        assert_eq!(after, &build(kind, &cut, Some(&before)));
        assert_eq!(after.blocks, before.blocks[1..]);
        assert_eq!(after.agent_sent_files, []);
        let delta = conversation_delta_from_diff(
            "node-local",
            "panel-1",
            1,
            1001,
            &before,
            after,
            &changed_blocks(&before, after),
        )
        .expect("encode delta")
        .expect("remove previous answer");
        let EnvelopePayload::ConversationDelta(piece) = round_trip(EnvelopePayload::ConversationDelta(delta)) else {
            panic!("expected delta");
        };
        let mut peer = receive_full(&before, None);
        peer.apply_delta(piece).expect("apply delta");
        assert_eq!(peer.document().as_deref(), Some(after));
        receive_full(after, None);
    }
}

fn receive_older_page(
    peer: &mut RemoteConversationState,
    older: &[horizon_conversation::Block],
    cursor: u64,
    page_rows: u32,
) {
    for epoch in [1000, 1001] {
        for page in conversation_history_page_chunks_from_blocks(
            "node-local",
            "panel-1",
            1,
            2,
            epoch,
            cursor,
            older,
            false,
            0,
            page_rows,
        )
        .expect("encode page")
        {
            let EnvelopePayload::ConversationHistoryPage(chunk) =
                round_trip(EnvelopePayload::ConversationHistoryPage(page))
            else {
                panic!("expected page");
            };
            peer.apply_history_page(chunk).expect("apply page");
        }
        if epoch == 1000 {
            assert!(peer.snapshot().history_document.is_none());
            assert_eq!(peer.oldest_loaded_line(), Some(cursor));
        }
    }
}

#[test]
fn the_next_proved_block_lets_the_peer_load_the_whole_earlier_reply() {
    for (panel, kind, prompt, answer, activity) in [
        (
            PanelKind::Claude,
            AgentKind::Claude,
            "❯ Continue",
            "● Sorted.",
            "✻ Thinking…",
        ),
        (
            PanelKind::Codex,
            AgentKind::Codex,
            "› Continue",
            "• Sorted.",
            "• Working (5s • esc to interrupt)",
        ),
    ] {
        let worker = ConversationWorker::new();
        let mut source = ConversationSource::new(PanelId(1), panel);
        let mut rows: Vec<_> = [prompt, "", answer].map(str::to_owned).into();
        rows.extend((0..500).map(|i| format!("  Shelf {i:04}")));
        rows.extend(["", activity, ""].map(str::to_owned));
        let term = Terminal::new_static(48, 200, 24_000, false, rows.join("\r\n").as_bytes(), false);
        settle(&mut source, &term, &worker);
        let first = source.current().expect("status");
        assert_eq!(first.blocks, []);
        assert!(first.status.is_some());
        assert!(source.has_more_history_above());
        let mut peer = receive_full(&first, Some(&source));
        assert!(peer.has_more_above());
        assert_eq!(peer.oldest_loaded_line(), None);
        assert!(
            term.full_text_lines(24_000)
                .0
                .iter()
                .any(|row| row.contains("Shelf 0499"))
        );

        term.feed_static_bytes(format!("\x1b[1A\r\x1b[2K{prompt}\r\n\r\n{answer}\r\n").as_bytes());
        settle(&mut source, &term, &worker);
        let live = source.current().expect("live");
        let mut update = conversation_delta_from_diff(
            "node-local",
            "panel-1",
            1,
            1001,
            &first,
            &live,
            &changed_blocks(&first, &live),
        )
        .expect("encode delta")
        .expect("new reply");
        update.has_more_above = source.has_more_history_above();
        update.unloaded_older_rows = u32::try_from(source.unloaded_older_rows()).expect("unloaded rows");
        update.loaded_history_rows = u32::try_from(source.loaded_history_rows()).expect("loaded rows");
        let EnvelopePayload::ConversationDelta(piece) = round_trip(EnvelopePayload::ConversationDelta(update)) else {
            panic!("expected delta");
        };
        peer.apply_delta(piece).expect("apply delta");
        assert_eq!(peer.document().as_deref(), Some(live.as_ref()));
        let cursor = peer.oldest_loaded_line().expect("first proved block");
        assert!(cursor > 0);
        assert!(peer.has_more_above());
        assert_eq!(cursor, live.blocks[0].id.line());
        let page_rows = u32::try_from(source.unloaded_older_rows()).expect("page rows");
        let _ = source.request_older_page(&term, &worker);
        settle(&mut source, &term, &worker);
        assert_eq!(source.unloaded_older_rows(), 0);
        let history = source.history_view().expect("loaded").document;
        rows.truncate(rows.len() - 2);
        rows.extend([prompt, "", answer, ""].map(str::to_owned));
        let expected = build(kind, &TerminalLines::from_raw_lines(0, rows), None);
        assert_eq!(history.blocks, expected.blocks);
        assert_eq!(history.blocks.len(), 4);
        assert_eq!(live.blocks, history.blocks[2..]);
        receive_older_page(&mut peer, &history.blocks[..2], cursor, page_rows);
        let loaded = peer.snapshot().history_document.expect("peer history");
        assert_eq!(loaded.blocks, history.blocks);
        assert_eq!(peer.document().as_deref(), Some(live.as_ref()));
        assert!(peer.release_older_pages());
        assert_eq!(peer.oldest_loaded_line(), Some(cursor));
        assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
    }
}

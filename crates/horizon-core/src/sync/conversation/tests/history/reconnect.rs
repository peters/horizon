use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    Attention, ConversationDelta, ConversationFallbackReason, ConversationFull, ConversationHistoryOutcome,
    ConversationSubscribe, ConversationUnsubscribe, EnvelopePayload,
};

use super::{
    NODE_ID, claude_turns, request_page, spawn_claude_terminal, spawn_transcript, subscribe, wait_for_full_chunk,
};
use crate::Terminal;
use crate::sync::conversation::{CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher, RemoteConversationState};
use crate::sync::{SyncPanelKind, SyncPanelRegistration};

const PANEL: &str = "reading-bay";

fn registration(term: &Terminal) -> SyncPanelRegistration {
    SyncPanelRegistration::new(
        PANEL,
        "harbour",
        "Reader",
        SyncPanelKind::Claude,
        Some(term.sync_handle()),
    )
}

fn disconnect(home: &mut ConversationPublisher, subscriber_id: u64) {
    home.handle_unsubscribe(
        NODE_ID,
        &ConversationUnsubscribe {
            node_id: NODE_ID.into(),
            panel_id: PANEL.into(),
            subscriber_id,
        },
    );
    assert_eq!(home.panel_count(), 0);
    assert!(!home.worker_is_running());
    assert!(!home.has_active_subscriptions());
}

fn resume_request(base: &ConversationFull) -> ConversationSubscribe {
    ConversationSubscribe {
        node_id: NODE_ID.into(),
        panel_id: PANEL.into(),
        subscriber_id: 43,
        stream_epoch: base.stream_epoch,
        last_revision: base.revision,
        tail: None,
    }
}

fn reconnect(
    home: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    base: &ConversationFull,
) -> ConversationFull {
    assert_eq!(home.handle_subscribe(NODE_ID, &resume_request(base), &[reg]), []);
    let wake: crate::RepaintHook = Arc::new(|| {});
    wait_for_full_chunk(home, reg, &wake, &mut Instant::now())
}

/// The first answer to a cursor that the home still has. A full here is a failure.
fn reconnect_with_delta(
    home: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    base: &ConversationFull,
) -> ConversationDelta {
    assert_eq!(home.handle_subscribe(NODE_ID, &resume_request(base), &[reg]), []);
    let wake: crate::RepaintHook = Arc::new(|| {});
    let mut now = Instant::now();
    let deadline = now + Duration::from_secs(10);
    loop {
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        match home.step(NODE_ID, &[reg], &wake, now).0.into_iter().next() {
            Some(EnvelopePayload::ConversationDelta(delta)) => return delta,
            Some(other) => panic!("expected a delta, got {other:?}"),
            None => {}
        }
        assert!(Instant::now() < deadline, "timed out waiting for the delta");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn receive_page(home: &mut ConversationPublisher, reg: &SyncPanelRegistration, away: &mut RemoteConversationState) {
    let before = away.oldest_loaded_line().expect("loaded line");
    assert_eq!(request_page(home, PANEL, before + 1, away.stream_epoch(), before), []);
    let wake: crate::RepaintHook = Arc::new(|| {});
    let mut now = Instant::now();
    let deadline = now + Duration::from_secs(10);
    loop {
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out, _) = home.step(NODE_ID, &[reg], &wake, now);
        for payload in out {
            if let EnvelopePayload::ConversationHistoryPage(page) = payload
                && let Some(result) = away.apply_history_page(page).expect("history reply")
            {
                assert_eq!(result, ConversationHistoryOutcome::Ok);
                return;
            }
        }
        assert!(Instant::now() < deadline, "timed out waiting for an older page");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn read_page(
    home: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
) -> (RemoteConversationState, ConversationFull) {
    let mut away = RemoteConversationState::new();
    let wake: crate::RepaintHook = Arc::new(|| {});
    subscribe(home, reg, PANEL, 42);
    let initial = wait_for_full_chunk(home, reg, &wake, &mut Instant::now());
    assert!(away.apply_full(initial.clone()).expect("first tail"));
    receive_page(home, reg, &mut away);
    (away, initial)
}

#[test]
fn sync_history_reconnect_keeps_the_loaded_page_on_the_first_delta() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let reg = registration(&term);
    let mut home = ConversationPublisher::default();
    let (mut away, initial) = read_page(&mut home, &reg);
    let before = away.snapshot();
    let first = before.history_document.expect("paged document").blocks[0].id;
    assert!(first.line() < initial.blocks[0].id);

    disconnect(&mut home, 42);
    away.reset_connection();
    let fresh = reconnect_with_delta(&mut home, &reg, &initial);
    assert_eq!(fresh.base_revision, initial.revision);
    assert_eq!((fresh.upsert_blocks.len(), fresh.removed_block_ids.len()), (0, 0));
    away.apply_delta(fresh.clone()).expect("refreshed tail");
    let after = away.snapshot();
    assert_eq!(
        after.history_document.expect("no frame without the page").blocks[0].id,
        first
    );
    assert_eq!(after.history_generation, before.history_generation);
    assert_eq!(after.full_generation, before.full_generation);
    assert_eq!(fresh.stream_epoch, initial.stream_epoch);
    assert!(fresh.revision > initial.revision);
    assert_eq!(fresh.subscriber_id, 43);
    disconnect(&mut home, 43);
    let current = ConversationFull {
        revision: fresh.revision,
        ..initial
    };
    let second = reconnect_with_delta(&mut home, &reg, &current);
    assert_eq!(second.stream_epoch, fresh.stream_epoch);
    assert_eq!(second.base_revision, fresh.revision);
    assert!(second.revision > fresh.revision);
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

#[test]
fn sync_history_reconnect_rejects_a_changed_terminal_or_resume_base() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let reg = registration(&term);
    let mut home = ConversationPublisher::default();
    let (_, mut base) = read_page(&mut home, &reg);
    disconnect(&mut home, 42);
    base.revision += 1;
    assert_ne!(reconnect(&mut home, &reg, &base).stream_epoch, base.stream_epoch);
    disconnect(&mut home, 43);

    let (_, base) = read_page(&mut home, &reg);
    disconnect(&mut home, 42);
    let mut replacement = spawn_claude_terminal(dir.path(), 600);
    let other = registration(&replacement);
    assert_ne!(reconnect(&mut home, &other, &base).stream_epoch, base.stream_epoch);
    disconnect(&mut home, 43);
    assert!(replacement.shutdown_with_timeout(Duration::from_secs(2)));

    let (_, base) = read_page(&mut home, &reg);
    disconnect(&mut home, 42);
    home.reset();
    assert_ne!(reconnect(&mut home, &reg, &base).stream_epoch, base.stream_epoch);
    disconnect(&mut home, 43);

    let (_, base) = read_page(&mut home, &reg);
    disconnect(&mut home, 42);
    let generation = term.content_generation();
    term.write_input(b"\x1b[3J\r\n");
    let deadline = Instant::now() + Duration::from_secs(10);
    while term.content_generation() == generation {
        assert!(Instant::now() < deadline, "terminal did not take the clear");
        std::thread::sleep(Duration::from_millis(15));
    }
    let cleared = reconnect(&mut home, &reg, &base);
    assert_ne!(cleared.stream_epoch, base.stream_epoch);
    assert!(!cleared.has_more_above);
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

#[test]
fn sync_history_reconnect_forgets_a_closed_panel_and_an_ended_agent() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let reg = registration(&term);
    let mut home = ConversationPublisher::default();
    let (_, base) = read_page(&mut home, &reg);
    disconnect(&mut home, 42);
    let reply = home.handle_subscribe(NODE_ID, &resume_request(&base), &[]);
    assert!(
        matches!(reply.as_slice(), [EnvelopePayload::ConversationFallback(f)] if f.reason == ConversationFallbackReason::PanelClosed as i32)
    );
    assert_ne!(reconnect(&mut home, &reg, &base).stream_epoch, base.stream_epoch);
    disconnect(&mut home, 43);

    let (_, base) = read_page(&mut home, &reg);
    disconnect(&mut home, 42);
    let mut ended = reg.clone();
    ended.summary.attention = Attention::Exited as i32;
    assert_eq!(home.handle_subscribe(NODE_ID, &resume_request(&base), &[&ended]), []);
    let wake: crate::RepaintHook = Arc::new(|| {});
    let (reply, _) = home.step(NODE_ID, &[&ended], &wake, Instant::now());
    assert!(
        matches!(reply.as_slice(), [EnvelopePayload::ConversationFallback(f)] if f.reason == ConversationFallbackReason::AgentExited as i32)
    );
    let live = wait_for_full_chunk(&mut home, &reg, &wake, &mut Instant::now());
    assert_ne!(live.stream_epoch, base.stream_epoch);
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

#[test]
fn sync_history_reconnect_reloads_older_pages_with_files() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().display();
    let transcript = format!(
        "❯ Check the tide.\r\n\r\n⏺ Sent it.\r\n\r\n\
         ⏺ \x1b[36m\x1b]8;;file://{path}/tide.pdf\x1b\\› [file] tide.pdf (19 bytes)\x1b]8;;\x1b\\\x1b[0m\r\n\r\n{}",
        claude_turns(1..=600)
    );
    let mut term = spawn_transcript(dir.path(), transcript, 20_000);
    let reg = registration(&term);
    let mut home = ConversationPublisher::default();
    let (mut away, base) = read_page(&mut home, &reg);
    for _ in 0..8 {
        if !away.snapshot().has_more_above {
            break;
        }
        receive_page(&mut home, &reg, &mut away);
    }
    let history = away.snapshot().history_document.expect("loaded history");
    assert!(history.blocks.iter().any(|block| {
        horizon_sync_protocol::find_embed_index_in_block(block, &horizon_conversation::AssetRef::new("tide.pdf"))
            .is_some()
    }));
    disconnect(&mut home, 42);
    let fresh = reconnect(&mut home, &reg, &base);
    assert_ne!(fresh.stream_epoch, base.stream_epoch);
    assert!(away.apply_full(fresh).expect("refreshed tail"));
    assert!(away.snapshot().history_document.is_none());
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

#[test]
fn sync_history_reconnect_keeps_the_warm_tail_after_a_new_reply() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let reg = registration(&term);
    let mut home = ConversationPublisher::default();
    let (mut away, mut base) = read_page(&mut home, &reg);
    let wake: crate::RepaintHook = Arc::new(|| {});
    let original = away.last_revision();
    term.write_input(claude_turns(601..=601).as_bytes());
    let mut now = Instant::now();
    let deadline = now + Duration::from_secs(10);
    while away.last_revision() == original {
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out, _) = home.step(NODE_ID, &[&reg], &wake, now);
        for payload in out {
            match payload {
                EnvelopePayload::ConversationDelta(delta) => {
                    away.apply_delta(delta).expect("new reply");
                }
                EnvelopePayload::ConversationFull(full) => {
                    away.apply_full(full).expect("new tail");
                }
                _ => {}
            }
        }
        assert!(Instant::now() < deadline, "new reply never arrived");
        std::thread::sleep(Duration::from_millis(15));
    }
    let before = away.snapshot();
    assert!(before.history_hole_line().is_none());
    base.revision = away.last_revision();
    disconnect(&mut home, 42);
    away.reset_connection();
    let fresh = reconnect_with_delta(&mut home, &reg, &base);
    assert_eq!(fresh.stream_epoch, base.stream_epoch);
    away.apply_delta(fresh).expect("refreshed tail");
    let after = away.snapshot();
    assert_eq!(after.history_generation, before.history_generation);
    assert!(after.history_hole_line().is_none());
    assert_eq!(
        after.history_document.expect("refreshed history").blocks,
        before.history_document.expect("original history").blocks
    );
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

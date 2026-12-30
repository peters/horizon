//! A client that comes back to a live terminal gets the difference from its cursor (`SYNC-184`).

mod states;

use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::ConversationDocument;
use horizon_sync_protocol::{
    ConversationFallbackReason, ConversationSubscribe, ConversationUnsubscribe, EnvelopePayload, SyncEnvelope,
    encode_envelope,
};

use super::{NODE_ID, claude_turns, spawn_claude_terminal};
use crate::Terminal;
use crate::sync::conversation::{CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher, RemoteConversationState};
use crate::sync::{SyncPanelKind, SyncPanelRegistration};

const PANEL: &str = "reading-bay";

/// Times that a reader can be away and still continue.
const SHORT_LOSS: Duration = Duration::from_secs(3);
const SCREEN_OFF: Duration = Duration::from_mins(20);
const ALMOST_TOO_LONG: Duration = ConversationPublisher::RESUME_LIMIT.saturating_sub(Duration::from_mins(1));

/// One away session: what it holds, and what the last answer cost.
#[derive(Default)]
struct Reader {
    state: RemoteConversationState,
    fulls: usize,
    deltas: usize,
    changed_blocks: usize,
    bytes: usize,
}

impl Reader {
    /// Apply one payload as the away client does. A delta must have the base that the reader has.
    fn apply(&mut self, payload: EnvelopePayload) {
        self.bytes += wire_bytes(&payload);
        match payload {
            EnvelopePayload::ConversationFull(full) => {
                self.fulls += usize::from(full.chunk_index == 0);
                self.state.apply_full(full).expect("full");
            }
            EnvelopePayload::ConversationDelta(delta) => {
                assert_eq!(delta.stream_epoch, self.state.stream_epoch(), "delta of another epoch");
                assert_eq!(
                    delta.base_revision,
                    self.state.last_revision(),
                    "delta without its base"
                );
                self.deltas += 1;
                self.changed_blocks += delta.upsert_blocks.len() + delta.removed_block_ids.len();
                self.state.apply_delta(delta).expect("delta");
            }
            EnvelopePayload::ConversationFallback(fallback) => {
                let reason = ConversationFallbackReason::try_from(fallback.reason).expect("reason");
                self.state.apply_fallback(reason);
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }

    fn document(&self) -> Arc<ConversationDocument> {
        self.state.document().expect("document")
    }

    fn cursor(&self) -> (u64, u64) {
        (self.state.stream_epoch(), self.state.last_revision())
    }

    /// Forget the cost of the earlier answers.
    fn start_count(&mut self) {
        (self.fulls, self.deltas, self.changed_blocks, self.bytes) = (0, 0, 0, 0);
    }
}

fn wire_bytes(payload: &EnvelopePayload) -> usize {
    let envelope = SyncEnvelope {
        payload: Some(payload.clone()),
    };
    encode_envelope(&envelope).expect("payload fits the wire").len()
}

fn registration(term: &Terminal) -> SyncPanelRegistration {
    SyncPanelRegistration::new(
        PANEL,
        "harbour",
        "Reader",
        SyncPanelKind::Claude,
        Some(term.sync_handle()),
    )
}

fn connect(home: &mut ConversationPublisher, reg: &SyncPanelRegistration, subscriber_id: u64, cursor: (u64, u64)) {
    let request = ConversationSubscribe {
        node_id: NODE_ID.into(),
        panel_id: PANEL.into(),
        subscriber_id,
        stream_epoch: cursor.0,
        last_revision: cursor.1,
        tail: None,
    };
    assert_eq!(home.handle_subscribe(NODE_ID, &request, &[reg]), []);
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
}

/// Step the home until `reader` has the terminal content of this moment.
fn settle(home: &mut ConversationPublisher, reg: &SyncPanelRegistration, reader: &mut Reader) {
    let wake: crate::RepaintHook = Arc::new(|| {});
    let mut now = Instant::now();
    let deadline = now + Duration::from_secs(20);
    let mut quiet = 0;
    while quiet < 10 {
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out, _) = home.step(NODE_ID, &[reg], &wake, now);
        let idle = out.is_empty() && reader.fulls + reader.deltas > 0;
        quiet = if idle { quiet + 1 } else { 0 };
        for payload in out {
            reader.apply(payload);
        }
        assert!(Instant::now() < deadline, "the home did not answer");
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// The document that a client without a cursor gets now.
fn fresh_document(home: &mut ConversationPublisher, reg: &SyncPanelRegistration) -> Arc<ConversationDocument> {
    let mut fresh = Reader::default();
    connect(home, reg, 99, (0, 0));
    settle(home, reg, &mut fresh);
    disconnect(home, 99);
    fresh.document()
}

fn write_and_wait(term: &mut Terminal, input: &str) {
    let before = term.content_generation();
    term.write_input(input.as_bytes());
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut last = before;
    loop {
        std::thread::sleep(Duration::from_millis(60));
        let now = term.content_generation();
        if now != before && now == last {
            return;
        }
        last = now;
        assert!(Instant::now() < deadline, "terminal did not take the text");
    }
}

fn assert_same_content(left: &ConversationDocument, right: &ConversationDocument) {
    assert_eq!(left.blocks, right.blocks);
    assert_eq!(left.status, right.status);
    assert_eq!(left.queued_previews, right.queued_previews);
}

/// A terminal, its home, and a reader that got the document and went away.
fn left_reader(term: &Terminal) -> (SyncPanelRegistration, ConversationPublisher, Reader) {
    let reg = registration(term);
    let mut home = ConversationPublisher::default();
    let mut reader = Reader::default();
    connect(&mut home, &reg, 42, (0, 0));
    settle(&mut home, &reg, &mut reader);
    disconnect(&mut home, 42);
    reader.state.reset_connection();
    reader.start_count();
    (reg, home, reader)
}

#[test]
fn sync_resume_of_an_unchanged_terminal_is_one_empty_delta() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let (reg, mut home, mut reader) = left_reader(&term);
    let before = reader.document();
    let epoch = reader.state.stream_epoch();
    for (subscriber_id, pause) in [(43, SHORT_LOSS), (44, SCREEN_OFF), (45, ALMOST_TOO_LONG)] {
        home.age_held_panels(pause);
        assert!(!home.worker_is_running() && !home.has_active_subscriptions());
        connect(&mut home, &reg, subscriber_id, reader.cursor());
        settle(&mut home, &reg, &mut reader);
        assert_eq!((reader.fulls, reader.deltas, reader.changed_blocks), (0, 1, 0));
        assert!(reader.bytes < 1024, "{} bytes after {pause:?}", reader.bytes);
        assert_eq!(reader.state.stream_epoch(), epoch);
        assert!(!reader.state.needs_resync());
        assert_same_content(&reader.document(), &before);
        disconnect(&mut home, subscriber_id);
        reader.state.reset_connection();
        reader.start_count();
    }

    home.age_held_panels(ConversationPublisher::RESUME_LIMIT);
    connect(&mut home, &reg, 46, reader.cursor());
    settle(&mut home, &reg, &mut reader);
    assert_eq!((reader.fulls, reader.deltas), (1, 0));
    assert_ne!(reader.state.stream_epoch(), epoch);
    assert_same_content(&reader.document(), &before);
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

#[test]
fn sync_resume_sends_only_the_new_blocks_of_a_terminal_that_went_on() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let (reg, mut home, mut reader) = left_reader(&term);
    let epoch = reader.state.stream_epoch();
    let blocks = reader.document().blocks.len();
    write_and_wait(&mut term, &claude_turns(601..=602));

    connect(&mut home, &reg, 43, reader.cursor());
    settle(&mut home, &reg, &mut reader);
    assert_eq!(reader.fulls, 0);
    assert_eq!(reader.state.stream_epoch(), epoch);
    assert!(reader.changed_blocks > 0 && reader.changed_blocks < blocks / 2);
    let resumed = reader.document();
    disconnect(&mut home, 43);
    assert_same_content(&resumed, &fresh_document(&mut home, &reg));
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

/// The screen of the away device was off while the agent did some more turns.
#[test]
fn sync_resume_after_twenty_minutes_sends_only_the_turns_of_that_time() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let (reg, mut home, mut reader) = left_reader(&term);
    let before = reader.document();
    let epoch = reader.state.stream_epoch();
    write_and_wait(&mut term, &claude_turns(601..=605));
    home.age_held_panels(SCREEN_OFF);

    connect(&mut home, &reg, 43, reader.cursor());
    settle(&mut home, &reg, &mut reader);
    assert_eq!((reader.fulls, reader.deltas), (0, 1));
    assert_eq!(reader.state.stream_epoch(), epoch);
    let resumed = reader.document();
    let new_or_changed = resumed.blocks.iter().filter(|block| !before.blocks.contains(block));
    let left_the_window = before
        .blocks
        .iter()
        .filter(|old| resumed.blocks.iter().all(|block| block.id != old.id));
    assert_eq!(reader.changed_blocks, new_or_changed.count() + left_the_window.count());
    disconnect(&mut home, 43);

    let mut fresh = Reader::default();
    connect(&mut home, &reg, 44, (0, 0));
    settle(&mut home, &reg, &mut fresh);
    assert_eq!((fresh.fulls, fresh.deltas), (1, 0));
    assert_same_content(&resumed, &fresh.document());
    println!(
        "five new turns: {} bytes, {} blocks; complete document: {} bytes, {} blocks",
        reader.bytes,
        reader.changed_blocks,
        fresh.bytes,
        resumed.blocks.len()
    );
    assert!(reader.bytes * 10 < fresh.bytes);
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

/// More rows than the tracker holds: it cannot prove that a line has the same number.
#[test]
fn sync_resume_after_a_long_burst_starts_a_new_epoch() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = super::spawn_claude_terminal_with_scrollback(dir.path(), 600, 1_000);
    let (reg, mut home, mut reader) = left_reader(&term);
    let epoch = reader.state.stream_epoch();
    write_and_wait(&mut term, &claude_turns(601..=1_800));

    connect(&mut home, &reg, 43, reader.cursor());
    settle(&mut home, &reg, &mut reader);
    assert_eq!((reader.fulls, reader.deltas), (1, 0));
    assert_ne!(reader.state.stream_epoch(), epoch);
    let resumed = reader.document();
    disconnect(&mut home, 43);
    assert_same_content(&resumed, &fresh_document(&mut home, &reg));
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

/// The screen is cleared and written again, as when an agent compacts its conversation.
#[test]
fn sync_resume_after_a_cleared_conversation_never_uses_the_old_base() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let (reg, mut home, mut reader) = left_reader(&term);
    let epoch = reader.state.stream_epoch();
    write_and_wait(
        &mut term,
        &format!("\x1b[2J\x1b[3J\x1b[H{}", claude_turns(9_001..=9_003)),
    );

    connect(&mut home, &reg, 43, reader.cursor());
    settle(&mut home, &reg, &mut reader);
    assert_eq!((reader.fulls, reader.deltas), (1, 0));
    assert_ne!(reader.state.stream_epoch(), epoch);
    let resumed = reader.document();
    assert!(!format!("{:?}", resumed.blocks).contains("turn 0600"));
    disconnect(&mut home, 43);
    assert_same_content(&resumed, &fresh_document(&mut home, &reg));
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

/// The history has the old size again, but each row in it is another one. The taller window takes
/// rows back from the history, which is the one step where a snapshot looks at no history row.
#[test]
fn sync_resume_after_other_text_of_the_same_size_never_uses_the_held_rows() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let (reg, mut home, mut reader) = left_reader(&term);
    let epoch = reader.state.stream_epoch();
    write_and_wait(
        &mut term,
        &format!("\x1b[2J\x1b[3J\x1b[H{}", claude_turns(9_001..=9_600)),
    );
    term.resize_immediately(45, 120, 8, 16);
    home.age_held_panels(SCREEN_OFF);

    connect(&mut home, &reg, 43, reader.cursor());
    settle(&mut home, &reg, &mut reader);
    assert_eq!((reader.fulls, reader.deltas), (1, 0));
    assert_ne!(reader.state.stream_epoch(), epoch);
    let resumed = reader.document();
    assert!(!format!("{:?}", resumed.blocks).contains("turn 0"));
    disconnect(&mut home, 43);
    assert_same_content(&resumed, &fresh_document(&mut home, &reg));
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

#[test]
fn sync_resume_on_the_alternate_screen_gives_up_the_held_epoch() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let (reg, mut home, mut reader) = left_reader(&term);
    let epoch = reader.state.stream_epoch();
    write_and_wait(&mut term, "\x1b[?1049h\x1b[HMenu");

    connect(&mut home, &reg, 43, reader.cursor());
    let wake: crate::RepaintHook = Arc::new(|| {});
    let (out, _) = home.step(NODE_ID, &[&reg], &wake, Instant::now());
    assert!(matches!(out.as_slice(), [EnvelopePayload::ConversationFallback(f)]
            if f.reason == ConversationFallbackReason::AlternateScreen as i32 && f.stream_epoch != epoch));
    for payload in out {
        reader.apply(payload);
    }
    write_and_wait(&mut term, "\x1b[?1049l");
    reader.start_count();
    settle(&mut home, &reg, &mut reader);
    assert_eq!((reader.fulls, reader.deltas), (1, 0));
    assert_ne!(reader.state.stream_epoch(), epoch);
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

/// The link can fail again before the home sends its answer.
#[test]
fn sync_resume_survives_a_second_loss_before_the_answer() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = spawn_claude_terminal(dir.path(), 600);
    let (reg, mut home, mut reader) = left_reader(&term);
    let epoch = reader.state.stream_epoch();
    let wake: crate::RepaintHook = Arc::new(|| {});
    connect(&mut home, &reg, 43, reader.cursor());
    let (out, _) = home.step(NODE_ID, &[&reg], &wake, Instant::now());
    assert_eq!(out, [], "nothing is sent before a new build");
    disconnect(&mut home, 43);

    connect(&mut home, &reg, 44, reader.cursor());
    settle(&mut home, &reg, &mut reader);
    assert_eq!((reader.fulls, reader.deltas, reader.changed_blocks), (0, 1, 0));
    assert_eq!(reader.state.stream_epoch(), epoch);
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

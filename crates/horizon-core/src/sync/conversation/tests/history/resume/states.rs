//! Each event of the held state and its result, on documents that the test makes.
//!
//! The real terminal tests in the parent module show that the publisher reaches these states.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use horizon_conversation::{Block, ConversationDocument};
use horizon_sync_protocol::{ConversationUnsubscribe, EnvelopePayload};

use super::{ALMOST_TOO_LONG, NODE_ID, Reader, SCREEN_OFF, SHORT_LOSS};
use crate::sync::conversation::publisher::SyntheticPanelState;
use crate::sync::conversation::tests::{doc_with, text_block};
use crate::sync::conversation::{
    CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher, MAX_CONVERSATION_REVISION_HISTORY,
};

const PANEL: &str = "chart-room";

/// A publisher whose panels show documents that the test makes.
struct Home {
    publisher: ConversationPublisher,
    live: HashMap<String, SyntheticPanelState>,
    now: Instant,
}

impl Home {
    fn new(doc: Arc<ConversationDocument>) -> Self {
        Self {
            publisher: ConversationPublisher::default(),
            live: HashMap::from([(PANEL.to_owned(), SyntheticPanelState::Doc(doc))]),
            now: Instant::now(),
        }
    }

    fn show(&mut self, doc: Arc<ConversationDocument>) {
        self.live.insert(PANEL.to_owned(), SyntheticPanelState::Doc(doc));
    }

    fn connect_panel(&mut self, panel: &str, subscriber_id: u64, cursor: (u64, u64)) {
        let out = self
            .publisher
            .subscribe_synthetic(NODE_ID, panel, subscriber_id, cursor.0, cursor.1, true);
        assert_eq!(out, []);
    }

    fn connect(&mut self, subscriber_id: u64, cursor: (u64, u64)) {
        self.connect_panel(PANEL, subscriber_id, cursor);
    }

    fn disconnect_panel(&mut self, panel: &str, subscriber_id: u64) {
        self.publisher.handle_unsubscribe(
            NODE_ID,
            &ConversationUnsubscribe {
                node_id: NODE_ID.into(),
                panel_id: panel.into(),
                subscriber_id,
            },
        );
    }

    fn disconnect(&mut self, subscriber_id: u64) {
        self.disconnect_panel(PANEL, subscriber_id);
    }

    /// One publish step after the send interval. Gives the payloads of `subscriber_id`.
    fn step_for(&mut self, subscriber_id: u64) -> Vec<EnvelopePayload> {
        self.now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out, _) = self.publisher.step_synthetic(NODE_ID, &self.live, self.now);
        out.into_iter()
            .filter(|payload| {
                super::super::super::payload_panel_and_sub(payload).is_some_and(|(_, sub)| sub == subscriber_id)
            })
            .collect()
    }

    /// One publish step whose payloads go to `reader`.
    fn answer(&mut self, subscriber_id: u64, reader: &mut Reader) {
        reader.start_count();
        for payload in self.step_for(subscriber_id) {
            reader.apply(payload);
        }
    }

    /// A reader that got the current document and went away.
    fn left_reader(&mut self, subscriber_id: u64) -> Reader {
        let mut reader = Reader::default();
        self.connect(subscriber_id, (0, 0));
        self.answer(subscriber_id, &mut reader);
        assert_eq!(reader.fulls, 1);
        self.disconnect(subscriber_id);
        reader
    }

    fn come_back(&mut self, subscriber_id: u64, reader: &mut Reader) {
        reader.state.reset_connection();
        self.connect(subscriber_id, reader.cursor());
        self.answer(subscriber_id, reader);
    }
}

/// About 1 KB of text for each block.
fn blocks(count: u64) -> Vec<Block> {
    (0..count)
        .map(|id| text_block(id * 10, &format!("reading {id:04} ").repeat(80)))
        .collect()
}

fn document(revision: u64, blocks: &[Block]) -> Arc<ConversationDocument> {
    doc_with(revision, blocks.to_vec(), Some("Ready"))
}

#[test]
fn sync_resume_costs_less_than_one_kilobyte_for_an_unchanged_document() {
    let doc = document(1, &blocks(200));
    let mut home = Home::new(Arc::clone(&doc));
    let mut reader = Reader::default();
    home.connect(1, (0, 0));
    home.answer(1, &mut reader);
    let full_bytes = reader.bytes;
    assert!(full_bytes > 200_000, "the document has only {full_bytes} bytes");
    let epoch = reader.state.stream_epoch();
    home.disconnect(1);

    for (subscriber_id, pause) in [(2, SHORT_LOSS), (3, SCREEN_OFF), (4, ALMOST_TOO_LONG)] {
        let revision = reader.state.last_revision();
        home.publisher.age_held_panels(pause);
        home.come_back(subscriber_id, &mut reader);
        assert_eq!((reader.fulls, reader.deltas, reader.changed_blocks), (0, 1, 0));
        assert!(reader.bytes < 1024, "{} bytes after {pause:?}", reader.bytes);
        assert_eq!(reader.cursor(), (epoch, revision + 1));
        assert_eq!(reader.document().blocks, doc.blocks);
        home.disconnect(subscriber_id);
    }

    home.publisher.age_held_panels(ConversationPublisher::RESUME_LIMIT);
    home.come_back(5, &mut reader);
    assert_eq!((reader.fulls, reader.deltas), (1, 0));
    assert!(reader.bytes > 200_000, "only {} bytes", reader.bytes);
    assert_ne!(reader.state.stream_epoch(), epoch);
}

#[test]
fn sync_resume_sends_three_changed_blocks_and_no_other() {
    let mut text = blocks(200);
    let mut home = Home::new(document(1, &text));
    let mut reader = home.left_reader(1);
    let epoch = reader.state.stream_epoch();
    for index in [3, 90, 199] {
        text[index] = text_block(text[index].id.line(), "corrected");
    }
    home.show(document(1, &text));
    home.come_back(2, &mut reader);
    assert_eq!((reader.fulls, reader.deltas, reader.changed_blocks), (0, 1, 3));
    assert!(reader.bytes < 1024, "{} bytes", reader.bytes);
    assert_eq!(reader.state.stream_epoch(), epoch);
    assert_eq!(reader.document().blocks, text);
}

/// Two readers left at different revisions, and each gets the difference from its own cursor.
#[test]
fn sync_resume_gives_each_client_the_difference_from_its_own_cursor() {
    let mut text = blocks(20);
    let mut home = Home::new(document(1, &text));
    let mut early = Reader::default();
    let mut late = Reader::default();
    home.connect(1, (0, 0));
    home.answer(1, &mut early);
    home.connect(2, (0, 0));
    home.disconnect(1);
    assert_eq!(home.publisher.held_panels().0, 0, "a panel with a subscriber is live");
    home.answer(2, &mut late);

    text[5] = text_block(50, "first change");
    home.show(document(2, &text));
    home.answer(2, &mut late);
    home.disconnect(2);
    assert_eq!(home.publisher.held_panels().0, 1);

    text[6] = text_block(60, "second change");
    home.show(document(1, &text));
    // A client without a cursor comes first. It gets a full and leaves the history as it is.
    let mut fresh = Reader::default();
    home.connect(3, (0, 0));
    home.answer(3, &mut fresh);
    assert_eq!((fresh.fulls, fresh.deltas), (1, 0));
    home.connect(4, early.cursor());
    home.connect(5, late.cursor());
    early.start_count();
    late.start_count();
    home.now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out, _) = home.publisher.step_synthetic(NODE_ID, &home.live, home.now);
    for payload in out {
        match super::super::super::payload_panel_and_sub(&payload) {
            Some((_, 4)) => early.apply(payload),
            Some((_, 5)) => late.apply(payload),
            other => panic!("unexpected receiver: {other:?}"),
        }
    }
    assert_eq!((early.fulls, early.deltas, early.changed_blocks), (0, 1, 2));
    assert_eq!((late.fulls, late.deltas, late.changed_blocks), (0, 1, 1));
    for reader in [&early, &late, &fresh] {
        assert_eq!(reader.cursor(), fresh.cursor());
        assert_eq!(reader.document().blocks, text);
    }
}

/// The home can still have the old session of a client that comes back.
#[test]
fn sync_resume_answers_a_current_cursor_on_a_live_panel_one_time() {
    let text = blocks(20);
    let mut home = Home::new(document(1, &text));
    let mut old = Reader::default();
    home.connect(1, (0, 0));
    home.answer(1, &mut old);
    let revision = old.state.last_revision();

    let mut new = Reader::default();
    std::mem::swap(&mut new.state, &mut old.state);
    home.come_back(2, &mut new);
    assert_eq!((new.fulls, new.deltas, new.changed_blocks), (0, 1, 0));
    assert_eq!(new.state.last_revision(), revision + 1);
    for _ in 0..5 {
        assert_eq!(home.step_for(2), []);
    }
}

#[test]
fn sync_resume_repeated_subscribes_keep_the_revision_history() {
    let mut home = Home::new(document(1, &blocks(20)));
    let mut reader = Reader::default();
    home.connect(1, (0, 0));
    home.answer(1, &mut reader);
    let before = home.publisher.panel_history_len(PANEL);
    // All of these come in one send interval, so the home answers one time.
    let now = home.now + CONVERSATION_MIN_UPDATE_INTERVAL;
    for _ in 0..3 * MAX_CONVERSATION_REVISION_HISTORY {
        let cursor = reader.cursor();
        home.connect(1, cursor);
        let (out, _) = home.publisher.step_synthetic(NODE_ID, &home.live, now);
        for payload in out {
            reader.apply(payload);
        }
    }
    assert_eq!(home.publisher.panel_history_len(PANEL), before + 1);
}

#[test]
fn sync_resume_with_a_cursor_that_left_the_history_gets_a_full_in_the_same_epoch() {
    let mut text = blocks(5);
    let mut home = Home::new(document(1, &text));
    let mut reader = home.left_reader(1);
    let epoch = reader.state.stream_epoch();
    home.connect(2, (0, 0));
    for revision in 0..=MAX_CONVERSATION_REVISION_HISTORY as u64 {
        text[0] = text_block(0, &format!("reading {revision}"));
        home.show(document(revision + 2, &text));
        home.step_for(2);
    }
    home.disconnect(2);
    let revision = reader.state.last_revision();
    home.come_back(3, &mut reader);
    assert_eq!((reader.fulls, reader.deltas), (1, 0));
    assert_eq!(reader.state.stream_epoch(), epoch);
    assert!(reader.state.last_revision() > revision);
    assert_eq!(reader.document().blocks, text);
}

#[test]
fn sync_resume_with_a_cursor_that_the_home_never_sent_gets_a_new_epoch() {
    let mut home = Home::new(document(1, &blocks(5)));
    let reader = home.left_reader(1);
    let (epoch, revision) = reader.cursor();
    home.connect(2, (epoch, revision + 1));
    let mut away = Reader::default();
    home.answer(2, &mut away);
    assert_eq!((away.fulls, away.deltas), (1, 0));
    assert_ne!(away.state.stream_epoch(), epoch);
}

/// A cursor of another epoch gets a full, and the held history stays for the other clients.
#[test]
fn sync_resume_with_another_epoch_keeps_the_history_for_the_next_client() {
    let mut home = Home::new(document(1, &blocks(5)));
    let mut reader = home.left_reader(1);
    let epoch = reader.state.stream_epoch();
    let mut stranger = Reader::default();
    home.connect(2, (epoch + 1, 900));
    home.answer(2, &mut stranger);
    assert_eq!((stranger.fulls, stranger.state.stream_epoch()), (1, epoch));
    home.come_back(3, &mut reader);
    assert_eq!((reader.fulls, reader.deltas, reader.changed_blocks), (0, 1, 0));
}

#[test]
fn sync_resume_after_a_fallback_never_continues_the_held_epoch() {
    for state in [SyntheticPanelState::AlternateScreen, SyntheticPanelState::AgentExited] {
        let text = blocks(5);
        let mut home = Home::new(document(1, &text));
        let mut reader = home.left_reader(1);
        let (epoch, revision) = reader.cursor();
        home.live.insert(PANEL.to_owned(), state);
        home.connect(2, (epoch, revision));
        let out = home.step_for(2);
        assert!(matches!(out.as_slice(), [EnvelopePayload::ConversationFallback(f)] if f.stream_epoch != epoch));
        // The document is the same again, but the client dropped its base with the fallback.
        home.show(document(2, &text));
        home.answer(2, &mut reader);
        assert_eq!((reader.fulls, reader.deltas), (1, 0));
        assert_ne!(reader.state.stream_epoch(), epoch);
    }
}

#[test]
fn sync_resume_holds_nothing_without_a_document_to_compare() {
    // No document yet.
    let mut home = Home::new(document(1, &blocks(5)));
    home.connect(1, (0, 0));
    home.disconnect(1);
    assert_eq!(home.publisher.held_panels(), (0, 0));

    // The last state is the alternate screen.
    home.connect(2, (0, 0));
    home.step_for(2);
    home.live.insert(PANEL.to_owned(), SyntheticPanelState::AlternateScreen);
    home.step_for(2);
    home.disconnect(2);
    assert_eq!(home.publisher.held_panels(), (0, 0));

    // The last document has no conversation form.
    home.show(Arc::new(ConversationDocument {
        has_conversation_form: false,
        revision: 9,
        ..ConversationDocument::default()
    }));
    home.connect(3, (0, 0));
    home.step_for(3);
    home.disconnect(3);
    assert_eq!(home.publisher.held_panels(), (0, 0));
}

#[test]
fn sync_resume_forgets_a_closed_panel_an_ended_session_and_an_old_state() {
    let mut home = Home::new(document(1, &blocks(5)));
    home.left_reader(1);
    let _ = home.publisher.prune_missing(NODE_ID, &HashSet::from([PANEL]));
    assert_eq!(home.publisher.held_panels().0, 1);
    let _ = home.publisher.prune_missing(NODE_ID, &HashSet::new());
    assert_eq!(home.publisher.held_panels(), (0, 0));

    home.left_reader(2);
    home.publisher.reset();
    assert_eq!(home.publisher.held_panels(), (0, 0));

    home.left_reader(3);
    home.publisher.age_held_panels(ALMOST_TOO_LONG);
    let _ = home.publisher.prune_missing(NODE_ID, &HashSet::from([PANEL]));
    assert_eq!(home.publisher.held_panels().0, 1);
    home.publisher
        .age_held_panels(ConversationPublisher::RESUME_LIMIT.saturating_sub(ALMOST_TOO_LONG));
    let _ = home.publisher.prune_missing(NODE_ID, &HashSet::from([PANEL]));
    assert_eq!(home.publisher.held_panels(), (0, 0));
}

#[test]
fn sync_resume_keeps_the_newest_revisions_of_a_large_panel() {
    let mut text = blocks(500);
    let mut home = Home::new(document(1, &text));
    let mut early = Reader::default();
    let mut late = Reader::default();
    home.connect(1, (0, 0));
    home.answer(1, &mut early);
    home.disconnect(1);
    home.connect(2, (0, 0));
    for revision in 2..14 {
        for (index, block) in text.iter_mut().enumerate() {
            *block = text_block(index as u64 * 10, &format!("reading {revision:04} ").repeat(80));
        }
        home.show(document(revision, &text));
        late = Reader::default();
        home.connect(3, (0, 0));
        home.answer(3, &mut late);
        home.disconnect(3);
    }
    home.disconnect(2);
    let (count, bytes) = home.publisher.held_panels();
    assert_eq!(count, 1);
    assert!(bytes <= 4 * 1024 * 1024, "{bytes} bytes");

    home.come_back(4, &mut late);
    assert_eq!((late.fulls, late.deltas, late.changed_blocks), (0, 1, 0));
    home.come_back(5, &mut early);
    assert_eq!((early.fulls, early.deltas), (1, 0));
    assert_eq!(early.document().blocks, text);
}

#[test]
fn sync_resume_memory_stays_below_its_limit_with_fifty_panels() {
    let limit = 16 * 1024 * 1024;
    let mut home = Home::new(document(1, &blocks(1)));
    let mut readers = Vec::new();
    for index in 0..50 {
        let panel = format!("panel-{index}");
        home.live
            .insert(panel.clone(), SyntheticPanelState::Doc(document(1, &blocks(500))));
        let mut reader = Reader::default();
        home.connect_panel(&panel, 1, (0, 0));
        home.answer(1, &mut reader);
        home.disconnect_panel(&panel, 1);
        let (count, bytes) = home.publisher.held_panels();
        assert!(count > 0 && bytes <= limit, "{bytes} bytes for {count} panels");
        readers.push((panel, reader));
    }
    let (count, bytes) = home.publisher.held_panels();
    assert!(count < 50 && bytes > limit / 2, "{bytes} bytes for {count} panels");

    // The oldest panel lost its state and gets a full. The newest one continues.
    let (panel, reader) = &mut readers[49];
    home.connect_panel(panel, 2, reader.cursor());
    home.answer(2, reader);
    assert_eq!((reader.fulls, reader.deltas, reader.changed_blocks), (0, 1, 0));
    home.disconnect_panel(panel, 2);
    let (panel, reader) = &mut readers[0];
    home.connect_panel(panel, 3, reader.cursor());
    home.answer(3, reader);
    assert_eq!((reader.fulls, reader.deltas), (1, 0));
}

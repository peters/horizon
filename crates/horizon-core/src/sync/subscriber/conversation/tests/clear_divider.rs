//! A `/clear` in the same stream epoch, from a home that keeps the history above the line and
//! from an older home that says that no history remains. The history extent alone decides, also
//! when an older peer drops the divider flag.

use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node, changed_blocks,
};
use horizon_sync_protocol::{conversation_delta_from_diff, conversation_full_chunks_from_document};

use super::*;
use crate::sync::conversation::{RemoteConversationState, RemoteConversationStatus};

const EPOCH: u64 = 10;

fn agent_block(line: u64) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
            text: format!("Line {line}"),
            style: InlineStyle::NONE,
            link: None,
        }])]),
    }
}

fn clear_divider(line: u64) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Divider("Conversation cleared".to_owned()),
    }
}

fn tail_doc(revision: u64, blocks: Vec<Block>) -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: true,
        blocks,
        revision,
        ..ConversationDocument::default()
    }
}

/// The tail that `history_ready_state` gives the away device.
fn tail_before_clear() -> ConversationDocument {
    make_history_doc(1, 50_000)
}

/// The tail after the `/clear`: one block from before the clear, the divider, one new block.
fn tail_with_clear(revision: u64) -> ConversationDocument {
    tail_doc(
        revision,
        vec![agent_block(50_000), clear_divider(50_010), agent_block(50_012)],
    )
}

/// The delta as the home sends it. `has_more_above` is the statement of the home for the new
/// tail. An older home says `false` while the tail holds the divider.
fn delta(base: &ConversationDocument, new: &ConversationDocument, has_more_above: bool) -> ConversationDelta {
    let mut delta = conversation_delta_from_diff("node-home", "pa-1", 0, EPOCH, base, new, &changed_blocks(base, new))
        .expect("delta")
        .expect("delta fits one message");
    delta.has_more_above = has_more_above;
    delta.unloaded_older_rows = if has_more_above { 40_000 } else { 0 };
    delta.loaded_history_rows = 200;
    delta
}

fn full(doc: &ConversationDocument, has_more_above: bool) -> ConversationFull {
    let mut full = conversation_full_chunks_from_document("node-home", "pa-1", 0, EPOCH, doc)
        .expect("full")
        .pop()
        .expect("one chunk");
    full.has_more_above = has_more_above;
    full.unloaded_older_rows = if has_more_above { 40_000 } else { 0 };
    full.loaded_history_rows = 200;
    full
}

fn open_request(st: &mut ConversationSubState, now: Instant) -> ConversationHistoryRequest {
    assert!(st.request_older_page("node-home", "pa-1", now));
    history_requests(&st.take_outbound(now)).pop().expect("request")
}

/// The view of an away device after the clear of an older home.
fn assert_history_ended_at_the_clear(st: &mut ConversationSubState, now: Instant) {
    let snap = st.snapshot("node-home", "pa-1").expect("snapshot");
    assert!(!snap.loading_older, "no request stays open across the clear");
    assert!(
        !snap.has_more_above,
        "no history is above a tail that holds the divider"
    );
    assert!(
        snap.history_document.is_none(),
        "no line from before the clear is above the tail"
    );
    assert!(!st.request_older_page("node-home", "pa-1", now));
    assert!(history_requests(&st.take_outbound(now + Duration::from_secs(120))).is_empty());
}

/// The home keeps the history above the line: the open request stays, its page is shown, and
/// the loaded pages stay at the clear.
#[test]
fn away_history_above_a_clear_keeps_its_request_and_its_pages() {
    for clear_arrives_as_full in [false, true] {
        let t0 = Instant::now();
        let mut st = history_ready_state(t0);
        let first = open_request(&mut st, t0);
        st.apply_history_page(make_older_page(first.request_id, EPOCH, 50_000, 49_000, true), t0);
        let open = open_request(&mut st, t0);
        assert_eq!(open.before_line, 49_000);

        if clear_arrives_as_full {
            st.apply_full(full(&tail_with_clear(2), true), t0);
        } else {
            st.apply_delta(delta(&tail_before_clear(), &tail_with_clear(2), true), t0);
        }
        let snap = st.snapshot("node-home", "pa-1").expect("snapshot");
        assert!(snap.loading_older, "the request stays open");
        assert!(snap.has_more_above);
        let history = snap.history_document.expect("the loaded page stays");
        assert_eq!(history.blocks[0].id.0, 49_000);
        assert!(history.has_clear_divider());

        st.apply_history_page(make_older_page(open.request_id, EPOCH, 49_000, 48_000, true), t0);
        let snap = st.snapshot("node-home", "pa-1").expect("snapshot");
        assert!(!snap.loading_older);
        assert!(snap.has_more_above);
        let history = snap.history_document.expect("older pages");
        assert_eq!(history.blocks[0].id.0, 48_000, "full = {clear_arrives_as_full}");
        assert_eq!(open_request(&mut st, t0).before_line, 48_000);
    }
}

/// The clear of an older home arrives while the request is open, then the page of that request
/// arrives.
#[test]
fn away_history_clear_of_an_older_home_ends_the_request_and_drops_the_page() {
    for clear_arrives_as_full in [false, true] {
        let t0 = Instant::now();
        let mut st = history_ready_state(t0);
        let req = open_request(&mut st, t0);

        if clear_arrives_as_full {
            st.apply_full(full(&tail_with_clear(2), false), t0);
        } else {
            st.apply_delta(delta(&tail_before_clear(), &tail_with_clear(2), false), t0);
        }
        assert_history_ended_at_the_clear(&mut st, t0);

        st.apply_history_page(make_older_page(req.request_id, EPOCH, 50_000, 49_000, true), t0);
        assert_history_ended_at_the_clear(&mut st, t0);
        let snap = st.snapshot("node-home", "pa-1").expect("snapshot");
        let RemoteConversationStatus::Document(doc) = snap.status else {
            panic!("the tail document stays");
        };
        assert_eq!(doc.blocks.len(), 3, "full = {clear_arrives_as_full}");
    }
}

#[test]
fn sync_conversation_divider_flag_is_independent_of_history_extent() {
    for (marked, more_above) in [(false, false), (true, true)] {
        let mut frame = full(&tail_with_clear(1), more_above);
        frame.blocks[1].divider = marked;
        let mut state = RemoteConversationState::new();
        assert!(state.apply_full(frame).expect("full"));
        assert_eq!(state.document().expect("document").has_clear_divider(), marked);
        assert_eq!(state.tail_ends_history(), !more_above);
    }
}

/// The receiver state refuses the page by itself, also when the caller still has a request.
#[test]
fn away_history_receiver_drops_an_ok_page_while_the_tail_ends_the_history() {
    let mut state = RemoteConversationState::new();
    assert!(state.apply_full(full(&tail_with_clear(1), false)).expect("full"));
    assert!(state.tail_ends_history());
    let generation = state.snapshot().history_generation;

    let outcome = state
        .apply_history_page(make_older_page(1, EPOCH, 50_000, 49_000, true))
        .expect("page");
    assert_eq!(outcome, Some(ConversationHistoryOutcome::Ok));
    let snap = state.snapshot();
    assert!(snap.history_document.is_none());
    assert!(!snap.has_more_above);
    assert_eq!(snap.history_generation, generation);
}

/// The page arrives and is shown, then the clear of an older home arrives.
#[test]
fn away_history_clear_of_an_older_home_releases_the_page() {
    let t0 = Instant::now();
    let mut st = history_ready_state(t0);
    let req = open_request(&mut st, t0);
    st.apply_history_page(make_older_page(req.request_id, EPOCH, 50_000, 49_000, true), t0);
    let snap = st.snapshot("node-home", "pa-1").expect("snapshot");
    assert_eq!(snap.history_document.expect("older page").blocks[0].id.0, 49_000);
    assert!(snap.has_more_above);

    // A second request is open when the clear arrives.
    let second = open_request(&mut st, t0);
    assert_eq!(second.before_line, 49_000);
    st.apply_delta(delta(&tail_before_clear(), &tail_with_clear(2), false), t0);
    assert_history_ended_at_the_clear(&mut st, t0);
    st.apply_history_page(make_older_page(second.request_id, EPOCH, 49_000, 48_000, true), t0);
    assert_history_ended_at_the_clear(&mut st, t0);
}

/// After the clear of an older home, new content arrives. While the tail holds the divider, the
/// away device asks for nothing. When the tail has moved past the divider and the home says that history
/// remains, a new request works, and the answer to the request from before the clear stays out.
#[test]
fn away_history_loads_again_after_the_tail_moved_past_the_clear_divider() {
    let t0 = Instant::now();
    let mut st = history_ready_state(t0);
    let old_req = open_request(&mut st, t0);
    let cleared = tail_with_clear(2);
    st.apply_delta(delta(&tail_before_clear(), &cleared, false), t0);

    let mut grown = cleared.clone();
    grown.revision = 3;
    grown.blocks.push(agent_block(50_020));
    st.apply_delta(delta(&cleared, &grown, false), t0);
    assert_history_ended_at_the_clear(&mut st, t0);

    let moved = tail_doc(4, vec![agent_block(60_000), agent_block(60_010)]);
    st.apply_delta(delta(&grown, &moved, true), t0);
    let snap = st.snapshot("node-home", "pa-1").expect("snapshot");
    assert!(snap.has_more_above);
    assert!(!snap.loading_older);

    let new_req = open_request(&mut st, t0);
    assert_ne!(new_req.request_id, old_req.request_id);
    assert_eq!((new_req.stream_epoch, new_req.before_line), (EPOCH, 60_000));

    st.apply_history_page(make_older_page(old_req.request_id, EPOCH, 50_000, 49_000, true), t0);
    let snap = st.snapshot("node-home", "pa-1").expect("snapshot");
    assert!(snap.history_document.is_none(), "the old answer is not shown");
    assert!(snap.loading_older, "the new request stays open");

    st.apply_history_page(make_older_page(new_req.request_id, EPOCH, 60_000, 59_000, false), t0);
    let snap = st.snapshot("node-home", "pa-1").expect("snapshot");
    assert_eq!(snap.history_document.expect("older page").blocks[0].id.0, 59_000);
    assert!(!snap.loading_older);
    assert!(!snap.has_more_above);
}

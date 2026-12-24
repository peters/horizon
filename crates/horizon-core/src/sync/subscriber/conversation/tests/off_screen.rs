//! A panel that leaves the screen for a moment keeps its place in the stream.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use horizon_conversation::ConversationDocument;
use horizon_sync_protocol::{
    Attention, BoardSummary, CAPABILITY_CONVERSATION_PICTURES_V1, ConversationDelta, ConversationFallback,
    ConversationPictureChunk, ConversationSubscribe, DeviceRole, EnvelopePayload, NodeSummary, PanelRef, PanelSummary,
    RetentionPolicy, conversation_full_chunks_from_document,
};

use super::super::super::{
    CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT, ConversationPictureAbortReason, ConversationPictureDelivery,
    ConversationPictureFetchRequest, ConversationPictureResult, SharedSub, SubscriberMem, SyncSubscriber,
    SyncSubscriberCache, apply_board_summary, connection,
};
use super::super::held::{HeldConversations, MAX_HELD_BYTES, MAX_HELD_PANELS};
use super::{
    ConversationSubState, conversation_caps, history_ready_state, history_requests, make_history_doc,
    make_multi_chunk_doc, make_older_page,
};
use crate::sync::conversation::RemoteConversationState;

const NODE: &str = "node-home";
const PANEL: &str = "pa-1";

fn panel() -> Vec<PanelRef> {
    vec![PanelRef {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
    }]
}

fn cursors(out: Vec<EnvelopePayload>) -> Vec<(u64, u64)> {
    out.into_iter()
        .filter_map(|payload| match payload {
            EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
                stream_epoch,
                last_revision,
                ..
            }) => Some((stream_epoch, last_revision)),
            _ => None,
        })
        .collect()
}

fn delta(base_revision: u64, revision: u64) -> ConversationDelta {
    ConversationDelta {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        base_revision,
        revision,
        stream_epoch: 10,
        has_more_above: true,
        unloaded_older_rows: 40_000,
        loaded_history_rows: 200,
        ..Default::default()
    }
}

fn page_is_loaded(st: &ConversationSubState) -> bool {
    st.snapshot(NODE, PANEL)
        .is_some_and(|snap| snap.history_document.is_some())
}

fn ready_with_older_page(now: Instant) -> ConversationSubState {
    let mut st = history_ready_state(now);
    assert!(st.request_older_page(NODE, PANEL, now));
    let req = history_requests(&st.take_outbound(now)).pop().expect("page request");
    st.apply_history_page(make_older_page(req.request_id, 10, 50_000, 49_000, true), now);
    assert!(page_is_loaded(&st));
    st
}

/// The panel is off the screen and its unsubscribe is sent.
fn off_screen(now: Instant) -> ConversationSubState {
    let mut st = ready_with_older_page(now);
    leave(&mut st, now);
    st
}

fn leave(st: &mut ConversationSubState, now: Instant) {
    assert!(st.set_desired(Vec::new()));
    assert!(matches!(
        st.take_outbound(now).as_slice(),
        [EnvelopePayload::ConversationUnsubscribe(_)]
    ));
}

/// Bring the panel back and return the cursor of its subscription.
fn come_back(st: &mut ConversationSubState, now: Instant) -> (u64, u64) {
    assert!(st.set_desired(panel()));
    let sent = cursors(st.take_outbound(now));
    assert_eq!(sent.len(), 1, "one subscription");
    sent[0]
}

fn board(online: bool, attention: Attention) -> BoardSummary {
    BoardSummary {
        nodes: vec![NodeSummary {
            node_id: NODE.into(),
            online,
            ..Default::default()
        }],
        panels: vec![PanelSummary {
            node_id: NODE.into(),
            panel_id: PANEL.into(),
            attention: attention as i32,
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// The home keeps the stream of a panel for 30 minutes after its last subscriber leaves. The away
/// device must name that stream when the panel comes back.
#[test]
fn sync_a_panel_back_on_screen_resumes_its_stream_and_keeps_its_page() {
    let t0 = Instant::now();
    let mut st = off_screen(t0);
    assert_eq!(st.snapshot(NODE, PANEL), None, "nothing shows a panel off the screen");
    assert_eq!(come_back(&mut st, t0), (10, 1));
    let shown = st.snapshot(NODE, PANEL).expect("shown at once");
    assert!(
        shown.history_document.is_some() && shown.needs_resync,
        "unconfirmed until the home answers"
    );
    st.apply_delta(delta(1, 2), t0);
    let current = st.snapshot(NODE, PANEL).expect("answered");
    assert!(current.history_document.is_some() && !current.needs_resync);
    assert_eq!(st.held.held(), (0, 0));
}

#[test]
fn sync_a_panel_off_screen_has_no_subscription_and_takes_no_message() {
    let t0 = Instant::now();
    let mut st = ready_with_older_page(t0);
    assert!(st.set_desired(Vec::new()));
    // The home does not know yet that the panel left.
    st.apply_delta(delta(1, 2), t0);
    let full = conversation_full_chunks_from_document(NODE, PANEL, 0, 11, &make_history_doc(7, 60_000)).expect("full");
    st.apply_full(full[0].clone(), t0);
    st.apply_fallback(&ConversationFallback {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        ..Default::default()
    });
    assert_eq!(st.snapshot(NODE, PANEL), None);
    assert!(matches!(
        st.take_outbound(t0).as_slice(),
        [EnvelopePayload::ConversationUnsubscribe(_)]
    ));
    assert_eq!(come_back(&mut st, t0), (10, 1));
}

#[test]
fn sync_a_panel_back_before_its_unsubscribe_went_out_subscribes_again() {
    let t0 = Instant::now();
    let mut st = ready_with_older_page(t0);
    assert!(st.set_desired(Vec::new()));
    st.apply_delta(delta(1, 2), t0);
    assert!(st.set_desired(panel()));
    assert!(matches!(st.take_outbound(t0).as_slice(),
        [EnvelopePayload::ConversationSubscribe(sub)] if (sub.stream_epoch, sub.last_revision) == (10, 1)));
    assert!(page_is_loaded(&st));
}

#[test]
fn sync_a_page_request_that_was_open_can_be_asked_again() {
    let t0 = Instant::now();
    let mut st = ready_with_older_page(t0);
    assert!(st.request_older_page(NODE, PANEL, t0));
    let old = history_requests(&st.take_outbound(t0)).pop().expect("request");
    let before = st.snapshot(NODE, PANEL).expect("shown").history_generation;
    leave(&mut st, t0);
    let _ = come_back(&mut st, t0);
    let back = st.snapshot(NODE, PANEL).expect("shown");
    assert!(!back.loading_older);
    assert_ne!(back.history_generation, before, "the view can ask again");
    assert!(st.request_older_page(NODE, PANEL, t0));
    let new = history_requests(&st.take_outbound(t0)).pop().expect("request");
    assert_ne!(new.request_id, old.request_id);
}

/// A picture that waits when the panel leaves the screen ends at once. After the return, the new
/// request goes out behind the subscription, and a late part of the old one does not extend it.
#[test]
fn sync_a_picture_that_waited_can_be_asked_again_after_the_return() {
    let t0 = Instant::now();
    let mut caps = conversation_caps();
    caps.push(CAPABILITY_CONVERSATION_PICTURES_V1.to_owned());
    let mut st = ConversationSubState::default();
    st.connected(true, &caps, false);
    assert!(st.set_desired(panel()));
    let _ = st.take_outbound(t0);
    let full = conversation_full_chunks_from_document(NODE, PANEL, 0, 10, &make_history_doc(1, 50_000)).expect("full");
    st.apply_full(full[0].clone(), t0);

    let (old, answer) = ask_for_picture(&mut st, t0);
    assert!(matches!(
        st.take_outbound(t0).as_slice(),
        [EnvelopePayload::ConversationPictureRequest(req)] if req.request_id == old
    ));
    assert!(st.set_desired(Vec::new()));
    assert_eq!(
        answer.try_recv().expect("the request ended").result,
        ConversationPictureResult::Aborted(ConversationPictureAbortReason::Unsubscribed)
    );
    assert!(matches!(
        st.take_outbound(t0).as_slice(),
        [EnvelopePayload::ConversationUnsubscribe(_), EnvelopePayload::ConversationPictureCancel(c)]
            if c.request_id == old
    ));

    assert!(st.set_desired(panel()));
    let (new, answer) = ask_for_picture(&mut st, t0);
    assert!(matches!(
        st.take_outbound(t0).as_slice(),
        [EnvelopePayload::ConversationSubscribe(sub), EnvelopePayload::ConversationPictureRequest(req)]
            if (sub.stream_epoch, sub.last_revision) == (10, 1) && req.request_id == new
    ));
    let late = ConversationPictureChunk {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        request_id: old,
        ..Default::default()
    };
    st.apply_picture_chunk(&late, t0 + Duration::from_secs(50));
    assert!(answer.try_recv().is_err(), "the new request still waits");
    assert!(matches!(
        st.take_outbound(t0 + CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT).as_slice(),
        [EnvelopePayload::ConversationPictureCancel(c)] if c.request_id == new
    ));
}

fn ask_for_picture(st: &mut ConversationSubState, now: Instant) -> (u64, Receiver<ConversationPictureDelivery>) {
    let (tx, rx) = channel();
    let req = ConversationPictureFetchRequest {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        stream_epoch: 10,
        revision: 1,
        block_id: 1,
        embed_index: 0,
        max_side: 800,
    };
    let id = st.try_request_picture(req, 7, tx, None, now).expect("accepted");
    (id, rx)
}

#[test]
fn sync_a_held_queue_asks_for_a_full_document() {
    let t0 = Instant::now();
    let mut st = history_ready_state(t0);
    let mut doc = make_history_doc(2, 50_000);
    doc.queued_previews = vec!["The upper path".into()];
    let full = conversation_full_chunks_from_document(NODE, PANEL, 0, 10, &doc).expect("full");
    st.apply_full(full[0].clone(), t0);
    leave(&mut st, t0);
    assert_eq!(come_back(&mut st, t0), (0, 0));
}

/// Automatic save takes a file only from a live update after a baseline. The answer to a return
/// has all that happened while nobody looked, so it is a baseline and not a live update.
#[test]
fn sync_the_answer_to_a_return_is_a_new_baseline_and_the_next_delta_is_not() {
    let t0 = Instant::now();
    let generation = |st: &ConversationSubState| st.snapshot(NODE, PANEL).expect("shown").full_generation;
    let mut st = off_screen(t0);
    let _ = come_back(&mut st, t0);
    let held = generation(&st);
    st.apply_delta(delta(1, 2), t0);
    let answered = generation(&st);
    assert_ne!(answered, held);
    assert!(page_is_loaded(&st));
    st.apply_delta(delta(2, 3), t0);
    assert_eq!(generation(&st), answered);
}

#[test]
fn sync_a_held_conversation_ends_after_its_time() {
    let t0 = Instant::now();
    for (minutes, cursor) in [(29, (10, 1)), (30, (0, 0))] {
        let mut st = off_screen(t0);
        st.held.age(Duration::from_mins(minutes));
        assert_eq!(come_back(&mut st, t0), cursor, "{minutes} minutes");
        assert_eq!(page_is_loaded(&st), minutes == 29);
    }
}

fn state_with(doc: &ConversationDocument) -> RemoteConversationState {
    let mut state = RemoteConversationState::new();
    for chunk in conversation_full_chunks_from_document(NODE, PANEL, 0, 10, doc).expect("full") {
        state.apply_full(chunk).expect("chunk");
    }
    state
}

#[test]
fn sync_held_conversations_stay_below_their_limits() {
    let now = Instant::now();
    let (small, large) = (make_history_doc(1, 50_000), make_multi_chunk_doc(1, 'n'));
    let key = |index: usize| (NODE.to_owned(), format!("pa-{index}"));
    let mut held = HeldConversations::default();
    for index in 0..=MAX_HELD_PANELS {
        held.hold(key(index), state_with(&small), now);
    }
    assert_eq!(held.held().0, MAX_HELD_PANELS);
    assert!(held.take(&key(0), now).is_none(), "the oldest one goes first");
    assert!(held.take(&key(1), now).is_some());

    held.clear();
    let mut count = 0;
    while held.held().0 == count {
        held.hold(key(count), state_with(&large), now);
        count += 1;
    }
    let (left, bytes) = held.held();
    assert!(left > 1 && left < MAX_HELD_PANELS, "{left} panels");
    assert!(bytes <= MAX_HELD_BYTES, "{bytes} bytes");
    assert!(held.take(&key(0), now).is_none());
    assert!(held.take(&key(count - 1), now).is_some());
}

#[test]
fn sync_a_new_connection_ends_each_held_conversation() {
    let t0 = Instant::now();
    let caps = conversation_caps();
    for store_changed in [false, true] {
        let mut st = off_screen(t0);
        // The hub can welcome the device with another role on this connection.
        st.connected(true, &caps, store_changed);
        assert_eq!(st.held.held(), (0, 0));
        assert_eq!(come_back(&mut st, t0), (0, 0));
        assert!(!page_is_loaded(&st));
    }
    let mut st = off_screen(t0);
    st.disconnected();
    assert_eq!(st.held.held(), (0, 0));
    // A panel that leaves while the connection is down is not held.
    let mut st = ready_with_older_page(t0);
    st.disconnected();
    assert!(st.set_desired(Vec::new()));
    assert_eq!(st.held.held(), (0, 0));
}

fn subscriber(conversation: ConversationSubState) -> SyncSubscriber {
    let mut state = SubscriberMem {
        conversation,
        granted_role: Some(DeviceRole::Full),
        ..Default::default()
    };
    state.core.0 = true;
    state.core.3 = Some(board(true, Attention::Idle));
    let config = ("desk".into(), DeviceRole::Full, RetentionPolicy::default());
    SyncSubscriber(Arc::new(SharedSub::new(config, state)), None)
}

#[test]
fn sync_only_a_live_panel_of_the_board_stays_held() {
    let boards = [
        ("live", board(true, Attention::Idle), true),
        ("exited", board(true, Attention::Exited), false),
        ("home offline", board(false, Attention::Idle), false),
        (
            "closed",
            BoardSummary {
                panels: Vec::new(),
                ..board(true, Attention::Idle)
            },
            false,
        ),
    ];
    let dir = tempfile::tempdir().expect("tempdir");
    for (name, summary, stays) in boards {
        let sub = subscriber(off_screen(Instant::now()));
        let mut cache = SyncSubscriberCache::open(
            &dir.path().join(format!("{name}.sqlite")),
            "desk",
            RetentionPolicy::default(),
        )
        .expect("cache");
        apply_board_summary(&mut cache, &sub.0, &summary);
        assert_eq!(sub.0.lock().conversation.held.held().0 == 1, stays, "{name}");
    }
}

#[test]
fn sync_a_removed_device_holds_no_conversation() {
    let sub = subscriber(off_screen(Instant::now()));
    sub.0.lock().last_failure = Some(crate::sync::SyncConnectionFailure::RemovedDevice);
    connection::on_session_disconnected(&sub.0);
    assert_eq!(sub.0.lock().conversation.held.held(), (0, 0));
}

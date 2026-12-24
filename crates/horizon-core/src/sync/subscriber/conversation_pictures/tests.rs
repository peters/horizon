mod limits;

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;

use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_PICTURES_V1, CAPABILITY_CONVERSATION_V1,
};
use proptest::prelude::*;

use super::*;

fn full_caps() -> Vec<String> {
    vec![
        CAPABILITY_CONVERSATION_V1.to_owned(),
        CAPABILITY_CONVERSATION_EPOCH_V1.to_owned(),
        CAPABILITY_CONVERSATION_PICTURES_V1.to_owned(),
    ]
}

fn sample_req(panel_id: &str, stream_epoch: u64, revision: u64) -> ConversationPictureFetchRequest {
    ConversationPictureFetchRequest {
        node_id: "node-1".to_owned(),
        panel_id: panel_id.to_owned(),
        stream_epoch,
        revision,
        block_id: 1,
        embed_index: 0,
        max_side: 800,
    }
}

fn ok_chunk(
    req_id: u64,
    panel_id: &str,
    seq: u32,
    last: bool,
    total_bytes: u32,
    data: Vec<u8>,
) -> ConversationPictureChunk {
    ConversationPictureChunk {
        node_id: "node-1".to_owned(),
        panel_id: panel_id.to_owned(),
        request_id: req_id,
        subscriber_id: 0,
        seq,
        last,
        total_bytes,
        original_width: 800,
        original_height: 600,
        encoded_width: 400,
        encoded_height: 300,
        format: ConversationPictureFormat::Png as i32,
        outcome: ConversationPictureOutcome::Ok as i32,
        data,
    }
}

#[test]
fn late_duplicate_and_wrong_panel_chunks_are_dropped() {
    let now = Instant::now();
    let mut st = ConversationPictureSubState::default();
    st.connected(true, &full_caps());

    let (tx, rx) = mpsc::channel();
    let req_id = st
        .request(sample_req("p1", 1, 1), 101, tx, None, now)
        .expect("accepted");
    let _ = st.take_outbound();

    // Wrong node_id and wrong panel_id chunks must be ignored while keeping request in flight.
    let mut wrong_node = ok_chunk(req_id, "p1", 0, true, 4, vec![1, 2, 3, 4]);
    wrong_node.node_id = "node-other".to_owned();
    st.apply_chunk(&wrong_node, Instant::now());
    assert!(rx.try_recv().is_err());

    let wrong_panel = ok_chunk(req_id, "p2", 0, true, 4, vec![1, 2, 3, 4]);
    st.apply_chunk(&wrong_panel, Instant::now());
    assert!(rx.try_recv().is_err());

    // Valid completion delivers once.
    let valid = ok_chunk(req_id, "p1", 0, true, 4, vec![1, 2, 3, 4]);
    st.apply_chunk(&valid, Instant::now());
    let delivery = rx.try_recv().expect("delivered");
    assert_eq!(delivery.request_id, req_id);
    assert_eq!(delivery.correlation_id, 101);
    assert!(matches!(delivery.result, ConversationPictureResult::Ready { .. }));

    // Duplicate terminal chunk is silently dropped.
    st.apply_chunk(&valid, Instant::now());
    assert!(rx.try_recv().is_err());

    // Cancelled request drops late chunk.
    let (tx2, rx2) = mpsc::channel();
    let req2 = st
        .request(sample_req("p1", 1, 2), 102, tx2, None, now)
        .expect("accepted");
    assert!(st.cancel(req2));
    st.apply_chunk(&ok_chunk(req2, "p1", 0, true, 4, vec![9, 9, 9, 9]), Instant::now());
    assert!(rx2.try_recv().is_err());
}

fn assert_malformed_case(
    st: &mut ConversationPictureSubState,
    now: Instant,
    label: &str,
    make_chunks: impl FnOnce(u64) -> Vec<ConversationPictureChunk>,
) {
    let (tx, rx) = mpsc::channel();
    let req_id = st.request(sample_req("p1", 1, 1), 1, tx, None, now).expect("accepted");
    let _ = st.take_outbound();
    for chunk in make_chunks(req_id) {
        st.apply_chunk(&chunk, Instant::now());
    }
    let delivery = rx
        .try_recv()
        .unwrap_or_else(|e| panic!("{label}: expected failure, got {e}"));
    assert_eq!(
        delivery.result,
        ConversationPictureResult::Failed(ConversationPictureOutcome::NotAPicture),
        "{label}"
    );
    let cancels = st.take_outbound();
    assert!(
        cancels.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationPictureCancel(c) if c.request_id == req_id
        )),
        "{label}: expected cancel frame"
    );
}

#[test]
fn malformed_untrusted_chunks_abort_and_send_cancel() {
    let now = Instant::now();
    let mut st = ConversationPictureSubState::default();
    st.connected(true, &full_caps());

    assert_malformed_case(&mut st, now, "zero original_width", |id| {
        let mut c = ok_chunk(id, "p1", 0, true, 4, vec![1; 4]);
        c.original_width = 0;
        vec![c]
    });
    assert_malformed_case(&mut st, now, "oversized original_width", |id| {
        let mut c = ok_chunk(id, "p1", 0, true, 4, vec![1; 4]);
        c.original_width = CONVERSATION_PICTURE_MAX_ORIGINAL_SIDE + 1;
        vec![c]
    });
    assert_malformed_case(&mut st, now, "oversized original_pixels", |id| {
        let mut c = ok_chunk(id, "p1", 0, true, 4, vec![1; 4]);
        c.original_width = 10_000;
        c.original_height = 10_000;
        vec![c]
    });
    assert_malformed_case(&mut st, now, "oversized encoded_width", |id| {
        let mut c = ok_chunk(id, "p1", 0, true, 4, vec![1; 4]);
        c.encoded_width = CONVERSATION_PICTURE_MAX_SIDE + 1;
        vec![c]
    });
    assert_malformed_case(&mut st, now, "unspecified format", |id| {
        let mut c = ok_chunk(id, "p1", 0, true, 4, vec![1; 4]);
        c.format = ConversationPictureFormat::Unspecified as i32;
        vec![c]
    });
    assert_malformed_case(&mut st, now, "out of order seq", |id| {
        vec![ok_chunk(id, "p1", 1, true, 4, vec![1; 4])]
    });
    assert_malformed_case(&mut st, now, "zero total_bytes", |id| {
        vec![ok_chunk(id, "p1", 0, true, 0, Vec::new())]
    });
    assert_malformed_case(&mut st, now, "oversized total_bytes", |id| {
        vec![ok_chunk(
            id,
            "p1",
            0,
            false,
            u32::try_from(CONVERSATION_PICTURE_MAX_BYTES + 1).expect("u32"),
            vec![1; 4],
        )]
    });
    assert_malformed_case(&mut st, now, "empty non-last chunk", |id| {
        vec![ok_chunk(id, "p1", 0, false, 4, Vec::new())]
    });
    assert_malformed_case(&mut st, now, "non-last reaches total_bytes", |id| {
        vec![ok_chunk(id, "p1", 0, false, 4, vec![1; 4])]
    });
    assert_malformed_case(&mut st, now, "last shorter than total_bytes", |id| {
        vec![ok_chunk(id, "p1", 0, true, 8, vec![1; 4])]
    });
    assert_malformed_case(&mut st, now, "header mismatch on chunk 1", |id| {
        let c0 = ok_chunk(id, "p1", 0, false, 8, vec![1; 4]);
        let mut c1 = ok_chunk(id, "p1", 1, true, 8, vec![2; 4]);
        c1.original_width = 999;
        vec![c0, c1]
    });
}

#[test]
fn in_flight_cap_matches_protocol_limit_and_frees_slots() {
    let now = Instant::now();
    let mut st = ConversationPictureSubState::default();
    st.connected(true, &full_caps());

    let mut ids = Vec::new();
    for i in 0..CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE {
        let (tx, _rx) = mpsc::channel();
        let id = st
            .request(sample_req("p1", 1, (i + 1) as u64), i as u64, tx, None, now)
            .expect("within cap");
        ids.push(id);
    }
    let (tx_extra, _rx_extra) = mpsc::channel();
    assert!(
        st.request(sample_req("p1", 1, 99), 99, tx_extra, None, now).is_none(),
        "request above cap must be rejected without mutating state"
    );

    assert!(st.cancel(ids[0]));
    let (tx_after, _rx_after) = mpsc::channel();
    assert!(
        st.request(sample_req("p1", 1, 100), 100, tx_after, None, now).is_some(),
        "cancelling frees a slot"
    );
}

#[test]
fn panel_unsubscribe_epoch_change_fallback_disconnect_and_timeout_abort_cleanly() {
    let t0 = Instant::now();
    let mut st = ConversationPictureSubState::default();
    st.connected(true, &full_caps());
    let ep1 = st.session_epoch();

    // Epoch change cancels only old-epoch requests for that panel.
    let (tx_old, rx_old) = mpsc::channel();
    let (tx_new, rx_new) = mpsc::channel();
    let (tx_other, rx_other) = mpsc::channel();
    let id_old = st.request(sample_req("p1", 10, 1), 1, tx_old, None, t0).expect("req");
    let id_new = st.request(sample_req("p1", 11, 1), 2, tx_new, None, t0).expect("req");
    let id_other = st.request(sample_req("p2", 10, 1), 3, tx_other, None, t0).expect("req");
    let _ = st.take_outbound();

    st.on_panel_epoch_changed("node-1", "p1", 11);
    assert_eq!(
        rx_old.try_recv().expect("aborted").result,
        ConversationPictureResult::Aborted(ConversationPictureAbortReason::PanelReset)
    );
    assert!(rx_new.try_recv().is_err());
    assert!(rx_other.try_recv().is_err());
    let out = st.take_outbound();
    assert!(out.iter().any(|p| matches!(
        p,
        EnvelopePayload::ConversationPictureCancel(c) if c.request_id == id_old
    )));

    // Unsubscribe aborts p2 only.
    st.on_panel_unsubscribed("node-1", "p2");
    assert_eq!(
        rx_other.try_recv().expect("aborted").result,
        ConversationPictureResult::Aborted(ConversationPictureAbortReason::Unsubscribed)
    );
    let _ = st.take_outbound();

    // Timeout aborts id_new after CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT.
    assert_eq!(st.next_timeout_wait(t0), Some(CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT));
    let t1 = t0 + CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT;
    assert!(st.has_pending_work(t1));
    st.expire_timed_out(t1);
    assert_eq!(
        rx_new.try_recv().expect("timed out").result,
        ConversationPictureResult::Aborted(ConversationPictureAbortReason::TimedOut)
    );
    let out = st.take_outbound();
    assert!(out.iter().any(|p| matches!(
        p,
        EnvelopePayload::ConversationPictureCancel(c) if c.request_id == id_new
    )));

    // Fallback aborts panel requests.
    let (tx_fb, rx_fb) = mpsc::channel();
    let _id_fb = st.request(sample_req("p1", 12, 1), 4, tx_fb, None, t1).expect("req");
    st.on_panel_fallback("node-1", "p1");
    assert_eq!(
        rx_fb.try_recv().expect("fallback").result,
        ConversationPictureResult::Aborted(ConversationPictureAbortReason::PanelReset)
    );

    // Disconnect bumps session_epoch and aborts all remaining requests.
    let (tx_dc, rx_dc) = mpsc::channel();
    let _id_dc = st.request(sample_req("p1", 12, 2), 5, tx_dc, None, t1).expect("req");
    st.disconnected();
    assert!(st.session_epoch() > ep1);
    assert_eq!(
        rx_dc.try_recv().expect("disconnected").result,
        ConversationPictureResult::Aborted(ConversationPictureAbortReason::Disconnected)
    );
    let _ = (id_other,);
}

#[derive(Clone, Debug)]
enum ModelOp {
    Request {
        panel: u8,
        epoch: u8,
        embed: u8,
        unstamped: bool,
    },
    Chunk {
        req_slot: u8,
        bad: bool,
        last: bool,
    },
    ErrorOutcome {
        req_slot: u8,
        busy: bool,
    },
    Cancel {
        req_slot: u8,
    },
    EpochChange {
        panel: u8,
        new_epoch: u8,
    },
    Unsubscribe {
        panel: u8,
    },
    AdvanceTime {
        secs: u8,
    },
    Reconnect,
}

fn arb_op() -> impl Strategy<Value = ModelOp> {
    prop_oneof![
        (0u8..3, 1u8..4, 0u8..3, any::<bool>()).prop_map(|(panel, epoch, embed, unstamped)| ModelOp::Request {
            panel,
            epoch,
            embed,
            unstamped,
        }),
        (0u8..8, any::<bool>(), any::<bool>()).prop_map(|(req_slot, bad, last)| ModelOp::Chunk { req_slot, bad, last }),
        (0u8..8, any::<bool>()).prop_map(|(req_slot, busy)| ModelOp::ErrorOutcome { req_slot, busy }),
        (0u8..8).prop_map(|req_slot| ModelOp::Cancel { req_slot }),
        (0u8..3, 1u8..4).prop_map(|(panel, new_epoch)| ModelOp::EpochChange { panel, new_epoch }),
        (0u8..3).prop_map(|panel| ModelOp::Unsubscribe { panel }),
        (0u8..25).prop_map(|secs| ModelOp::AdvanceTime { secs }),
        Just(ModelOp::Reconnect),
    ]
}

proptest! {
    #[test]
    fn model_property_in_flight_bounds_and_single_delivery_per_request(
        ops in prop::collection::vec(arb_op(), 1..80)
    ) {
        let mut now = Instant::now();
        let mut st = ConversationPictureSubState::default();
        st.connected(true, &full_caps());

        let (tx, rx) = mpsc::channel();
        let mut known_ids: Vec<(u64, String)> = Vec::new();
        let mut expected_corr: HashMap<u64, u64> = HashMap::new();
        let mut req_keys: HashMap<u64, (String, u64, u32, u32)> = HashMap::new();
        let mut active_keys: HashMap<(String, u64, u32, u32), u64> = HashMap::new();
        let mut resolved_unstamped: HashSet<(String, u64, u32, u32)> = HashSet::new();
        let mut delivered: HashSet<u64> = HashSet::new();
        let mut next_corr = 1u64;

        for op in ops {
            match op {
                ModelOp::Request {
                    panel,
                    epoch,
                    embed,
                    unstamped,
                } => {
                    let panel_id = format!("p{panel}");
                    let max_side = if unstamped { CONVERSATION_PICTURE_MAX_SIDE } else { 800 };
                    let key = (panel_id.clone(), u64::from(epoch), u32::from(embed), max_side);
                    // Model the away single-request rule: an unstamped picture resolved in this
                    // (panel, epoch, revision, embed, max_side) never sends a second wire request,
                    // and a panel never submits two concurrent requests for the same key.
                    if (unstamped && resolved_unstamped.contains(&key)) || active_keys.contains_key(&key) {
                        continue;
                    }
                    let mut req = sample_req(&panel_id, u64::from(epoch), 1);
                    req.embed_index = u32::from(embed);
                    req.max_side = max_side;
                    let corr = next_corr;
                    next_corr += 1;
                    if let Some(id) = st.request(req, corr, tx.clone(), None, now) {
                        known_ids.push((id, panel_id));
                        expected_corr.insert(id, corr);
                        req_keys.insert(id, key.clone());
                        active_keys.insert(key, id);
                    }
                }
                ModelOp::Chunk { req_slot, bad, last } => {
                    if !known_ids.is_empty() {
                        let (id, panel_id) = known_ids[usize::from(req_slot) % known_ids.len()].clone();
                        let mut c = ok_chunk(id, &panel_id, 0, last, 4, vec![7; 4]);
                        if bad {
                            c.original_width = 0;
                        }
                        st.apply_chunk(&c, Instant::now());
                    }
                }
                ModelOp::ErrorOutcome { req_slot, busy } => {
                    if !known_ids.is_empty() {
                        let (id, panel_id) = known_ids[usize::from(req_slot) % known_ids.len()].clone();
                        let mut c = ok_chunk(id, &panel_id, 0, true, 0, Vec::new());
                        c.outcome = if busy {
                            ConversationPictureOutcome::Busy as i32
                        } else {
                            ConversationPictureOutcome::NotFound as i32
                        };
                        st.apply_chunk(&c, Instant::now());
                    }
                }
                ModelOp::Cancel { req_slot } => {
                    if !known_ids.is_empty() {
                        let (id, _) = known_ids[usize::from(req_slot) % known_ids.len()];
                        if st.cancel(id)
                            && let Some(key) = req_keys.get(&id)
                        {
                            active_keys.remove(key);
                        }
                    }
                }
                ModelOp::EpochChange { panel, new_epoch } => {
                    st.on_panel_epoch_changed("node-1", &format!("p{panel}"), u64::from(new_epoch));
                }
                ModelOp::Unsubscribe { panel } => {
                    st.on_panel_unsubscribed("node-1", &format!("p{panel}"));
                }
                ModelOp::AdvanceTime { secs } => {
                    now += Duration::from_secs(u64::from(secs));
                    st.expire_timed_out(now);
                }
                ModelOp::Reconnect => {
                    st.disconnected();
                    st.connected(true, &full_caps());
                }
            }

            prop_assert!(st.in_flight.len() <= CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE);
            prop_assert!(st.outbound.len() <= MAX_OUTBOUND_PICTURE_FRAMES);
            let _ = st.take_outbound();

            while let Ok(delivery) = rx.try_recv() {
                prop_assert!(
                    delivered.insert(delivery.request_id),
                    "request {} delivered more than once",
                    delivery.request_id
                );
                prop_assert_eq!(
                    expected_corr.get(&delivery.request_id).copied(),
                    Some(delivery.correlation_id)
                );
                if let Some(key) = req_keys.get(&delivery.request_id) {
                    active_keys.remove(key);
                    if let ConversationPictureResult::Ready {
                        original_size,
                        encoded_size,
                        ..
                    } = &delivery.result
                    {
                        prop_assert!(valid_original_dims(*original_size));
                        prop_assert!(encoded_size[0] <= CONVERSATION_PICTURE_MAX_SIDE);
                        prop_assert!(encoded_size[1] <= CONVERSATION_PICTURE_MAX_SIDE);
                        if key.3 == CONVERSATION_PICTURE_MAX_SIDE {
                            resolved_unstamped.insert(key.clone());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn model_property_away_content_refetches_bounded_by_content_changes(
        events in prop::collection::vec(arb_content_event(), 1..160),
        start_stamped in any::<bool>(),
    ) {
        let mut state = AwayPictureContent::new(start_stamped.then_some(DIMS_A));
        let mut stamp_changes = 0usize;
        let mut stamp_values = usize::from(start_stamped);
        let mut refetches = 0usize;
        let mut mismatch_refetches = 0usize;

        for event in events {
            let prev = state;
            let tr = away_picture_content_transition(prev, event);
            let prev_box = prev.box_source();
            let next_box = tr.next.box_source();

            match (prev, event) {
                (AwayPictureContent::Stamped { stamp, .. }, AwayPictureContentEvent::Stamp(new)) => {
                    if stamp == new {
                        // A stamp that repeats changes nothing and sends nothing.
                        prop_assert_eq!(tr.next, prev);
                        prop_assert_eq!(tr.action, AwayPictureContentAction::Keep);
                    } else {
                        stamp_changes += 1;
                        stamp_values += 1;
                        prop_assert_eq!(tr.action, AwayPictureContentAction::Refetch);
                    }
                    prop_assert_eq!(next_box, AwayPictureBoxSource::Stamp(new));
                }
                (AwayPictureContent::Unstamped { delivered }, AwayPictureContentEvent::Stamp(new)) => {
                    stamp_values += 1;
                    // Better knowledge about the same picture never fetches again.
                    let agrees = delivered.is_none_or(|size| size == new);
                    prop_assert_eq!(tr.action == AwayPictureContentAction::Keep, agrees);
                    if !agrees {
                        mismatch_refetches += 1;
                    }
                    prop_assert_eq!(next_box, AwayPictureBoxSource::Stamp(new));
                }
                (AwayPictureContent::Stamped { stamp, .. }, AwayPictureContentEvent::Delivered(size)) => {
                    if tr.action == AwayPictureContentAction::Refetch {
                        prop_assert_ne!(size, stamp);
                        mismatch_refetches += 1;
                    }
                    // A stamp always wins for the box, so delivered bytes never move it.
                    prop_assert_eq!(next_box, prev_box);
                }
                (AwayPictureContent::Unstamped { delivered }, AwayPictureContentEvent::Delivered(size)) => {
                    prop_assert_eq!(tr.action, AwayPictureContentAction::Keep);
                    prop_assert_eq!(next_box, AwayPictureBoxSource::Delivered(size));
                    prop_assert_eq!(next_box == prev_box, delivered == Some(size));
                }
            }
            if tr.action == AwayPictureContentAction::Refetch {
                refetches += 1;
            }
            // A known stamp never goes away.
            let was_stamped = matches!(prev, AwayPictureContent::Stamped { .. });
            let is_stamped = matches!(tr.next, AwayPictureContent::Stamped { .. });
            prop_assert!(is_stamped || !was_stamped);
            state = tr.next;
        }

        // One refetch for each stamp change, and at most one mismatch refetch for each stamp value.
        prop_assert!(mismatch_refetches <= stamp_values);
        prop_assert_eq!(refetches, stamp_changes + mismatch_refetches);
    }
}

const DIMS_A: [u32; 2] = [800, 600];
const DIMS_B: [u32; 2] = [1200, 400];
const DIMS_C: [u32; 2] = [640, 480];

fn arb_content_dims() -> impl Strategy<Value = [u32; 2]> {
    prop_oneof![Just(DIMS_A), Just(DIMS_B), Just(DIMS_C)]
}

fn arb_content_event() -> impl Strategy<Value = AwayPictureContentEvent> {
    prop_oneof![
        arb_content_dims().prop_map(AwayPictureContentEvent::Stamp),
        arb_content_dims().prop_map(AwayPictureContentEvent::Delivered),
    ]
}

fn stamped_content(stamp: [u32; 2], delivered: Option<[u32; 2]>, mismatch_retried: bool) -> AwayPictureContent {
    AwayPictureContent::Stamped {
        stamp,
        delivered,
        mismatch_retried,
    }
}

fn assert_content_cell(
    state: AwayPictureContent,
    event: AwayPictureContentEvent,
    next: AwayPictureContent,
    action: AwayPictureContentAction,
) {
    let tr = away_picture_content_transition(state, event);
    assert_eq!(tr.next, next, "next state of {state:?} on {event:?}");
    assert_eq!(tr.action, action, "action of {state:?} on {event:?}");
}

#[test]
fn away_content_table_stamp_cells() {
    use AwayPictureContentAction::{Keep, Refetch};
    use AwayPictureContentEvent::Stamp;

    // Unstamped, no bytes: the first stamp is better knowledge.
    assert_content_cell(
        AwayPictureContent::Unstamped { delivered: None },
        Stamp(DIMS_A),
        stamped_content(DIMS_A, None, false),
        Keep,
    );
    // Unstamped, bytes agree with the first stamp.
    assert_content_cell(
        AwayPictureContent::Unstamped {
            delivered: Some(DIMS_A),
        },
        Stamp(DIMS_A),
        stamped_content(DIMS_A, Some(DIMS_A), false),
        Keep,
    );
    // Unstamped, bytes disagree with the first stamp: fetch again one time.
    assert_content_cell(
        AwayPictureContent::Unstamped {
            delivered: Some(DIMS_B),
        },
        Stamp(DIMS_A),
        stamped_content(DIMS_A, None, true),
        Refetch,
    );
    // Stamped: the same stamp changes nothing, for each `delivered` and `mismatch_retried`.
    for delivered in [None, Some(DIMS_A), Some(DIMS_B)] {
        for mismatch_retried in [false, true] {
            let state = stamped_content(DIMS_A, delivered, mismatch_retried);
            assert_content_cell(state, Stamp(DIMS_A), state, Keep);
            // Stamped: a different stamp is a content change.
            assert_content_cell(state, Stamp(DIMS_C), stamped_content(DIMS_C, None, false), Refetch);
        }
    }
}

#[test]
fn away_content_table_delivered_cells() {
    use AwayPictureContentAction::{Keep, Refetch};
    use AwayPictureContentEvent::Delivered;

    for delivered in [None, Some(DIMS_A), Some(DIMS_B)] {
        // Unstamped: each delivery is accepted and gives the box size.
        assert_content_cell(
            AwayPictureContent::Unstamped { delivered },
            Delivered(DIMS_B),
            AwayPictureContent::Unstamped {
                delivered: Some(DIMS_B),
            },
            Keep,
        );
        for mismatch_retried in [false, true] {
            // Stamped: bytes that agree with the stamp are accepted.
            assert_content_cell(
                stamped_content(DIMS_A, delivered, mismatch_retried),
                Delivered(DIMS_A),
                stamped_content(DIMS_A, Some(DIMS_A), mismatch_retried),
                Keep,
            );
        }
        // Stamped: the first bytes that disagree are dropped and fetched again.
        assert_content_cell(
            stamped_content(DIMS_A, delivered, false),
            Delivered(DIMS_B),
            stamped_content(DIMS_A, None, true),
            Refetch,
        );
        // Stamped: after that one refetch, bytes that disagree are accepted. No loop.
        assert_content_cell(
            stamped_content(DIMS_A, delivered, true),
            Delivered(DIMS_B),
            stamped_content(DIMS_A, Some(DIMS_B), true),
            Keep,
        );
    }
}

#[test]
fn away_content_box_source_is_stamp_then_delivered_then_default() {
    assert_eq!(
        AwayPictureContent::new(None).box_source(),
        AwayPictureBoxSource::Default
    );
    assert_eq!(AwayPictureContent::new(None).box_source().dims(), None);
    assert_eq!(
        AwayPictureContent::Unstamped {
            delivered: Some(DIMS_B)
        }
        .box_source(),
        AwayPictureBoxSource::Delivered(DIMS_B)
    );
    assert_eq!(
        AwayPictureContent::new(Some(DIMS_A)).box_source(),
        AwayPictureBoxSource::Stamp(DIMS_A)
    );
    for mismatch_retried in [false, true] {
        assert_eq!(
            stamped_content(DIMS_A, Some(DIMS_B), mismatch_retried)
                .box_source()
                .dims(),
            Some(DIMS_A),
            "a stamp wins over a delivered size"
        );
    }
}

#[test]
fn capacity_full_classifies_distinct_from_final_and_wakes_other_panel_when_slot_frees() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let now = Instant::now();
    let mut st = ConversationPictureSubState::default();
    let (tx, _rx) = mpsc::channel();

    // Class (b): unsupported home / not connected.
    assert_eq!(
        st.try_request(sample_req("p-b", 1, 1), 1, tx.clone(), None, now),
        Err(ConversationPictureRequestRefusal::UnsupportedByHome)
    );

    st.connected(true, &full_caps());

    // Class (b): stream not ready (epoch 0 or revision 0).
    assert_eq!(
        st.try_request(sample_req("p-b", 0, 1), 2, tx.clone(), None, now),
        Err(ConversationPictureRequestRefusal::StreamNotReady)
    );
    assert_eq!(
        st.try_request(sample_req("p-b", 1, 0), 3, tx.clone(), None, now),
        Err(ConversationPictureRequestRefusal::StreamNotReady)
    );

    // Panel A fills the device-wide 4-request limit.
    let mut ids_a = Vec::new();
    for i in 0..CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE {
        let id = st
            .try_request(sample_req("p-a", 1, 1), 10 + i as u64, tx.clone(), None, now)
            .expect("panel A slot");
        ids_a.push(id);
    }
    let _ = st.take_outbound();

    // Panel B hits class (a) CapacityFull and registers its wake hook.
    let wakes_b = Arc::new(AtomicUsize::new(0));
    let wakes_b_hook = Arc::clone(&wakes_b);
    let panel_b_hook: RepaintHook = Arc::new(move || {
        wakes_b_hook.fetch_add(1, Ordering::Release);
    });
    assert_eq!(
        st.try_request(
            sample_req("p-b", 1, 1),
            99,
            tx.clone(),
            Some(Arc::clone(&panel_b_hook)),
            now
        ),
        Err(ConversationPictureRequestRefusal::CapacityFull)
    );
    assert_eq!(wakes_b.load(Ordering::Acquire), 0);

    // Panel A's first request completes: panel B's wake fires and its retry succeeds.
    st.apply_chunk(&ok_chunk(ids_a[0], "p-a", 0, true, 4, vec![1, 2, 3, 4]), Instant::now());
    assert_eq!(wakes_b.load(Ordering::Acquire), 1);
    let id_b = st
        .try_request(
            sample_req("p-b", 1, 1),
            100,
            tx.clone(),
            Some(Arc::clone(&panel_b_hook)),
            now,
        )
        .expect("panel B accepted after panel A completed");

    // Re-fill and verify panel A cancel also wakes a capacity waiter.
    let wakes_b_before_cancel = wakes_b.load(Ordering::Acquire);
    assert_eq!(
        st.try_request(sample_req("p-c", 1, 1), 101, tx, Some(panel_b_hook), now),
        Err(ConversationPictureRequestRefusal::CapacityFull)
    );
    assert!(st.cancel(ids_a[1]));
    assert_eq!(wakes_b.load(Ordering::Acquire), wakes_b_before_cancel + 1);
    assert!(st.cancel(id_b));
}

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
    st.apply_chunk(&wrong_node);
    assert!(rx.try_recv().is_err());

    let wrong_panel = ok_chunk(req_id, "p2", 0, true, 4, vec![1, 2, 3, 4]);
    st.apply_chunk(&wrong_panel);
    assert!(rx.try_recv().is_err());

    // Valid completion delivers once.
    let valid = ok_chunk(req_id, "p1", 0, true, 4, vec![1, 2, 3, 4]);
    st.apply_chunk(&valid);
    let delivery = rx.try_recv().expect("delivered");
    assert_eq!(delivery.request_id, req_id);
    assert_eq!(delivery.correlation_id, 101);
    assert!(matches!(delivery.result, ConversationPictureResult::Ready { .. }));

    // Duplicate terminal chunk is silently dropped.
    st.apply_chunk(&valid);
    assert!(rx.try_recv().is_err());

    // Cancelled request drops late chunk.
    let (tx2, rx2) = mpsc::channel();
    let req2 = st
        .request(sample_req("p1", 1, 2), 102, tx2, None, now)
        .expect("accepted");
    assert!(st.cancel(req2));
    st.apply_chunk(&ok_chunk(req2, "p1", 0, true, 4, vec![9, 9, 9, 9]));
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
        st.apply_chunk(&chunk);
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

    // Timeout aborts id_new after CONVERSATION_PICTURE_REQUEST_TIMEOUT.
    assert_eq!(st.next_timeout_wait(t0), Some(CONVERSATION_PICTURE_REQUEST_TIMEOUT));
    let t1 = t0 + CONVERSATION_PICTURE_REQUEST_TIMEOUT;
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
                        st.apply_chunk(&c);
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
                        st.apply_chunk(&c);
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
    fn model_property_away_entry_requests_bounded_by_content_changes_and_retries(
        events in prop::collection::vec(arb_entry_event(), 1..120)
    ) {
        let mut state = AwayPictureEntryState::new(AwayPictureKnownStamp::None);
        let mut sub = ConversationPictureSubState::default();
        sub.connected(true, &full_caps());
        let (tx, _rx) = mpsc::channel();
        let now = Instant::now();
        let mut active_wire_id: Option<u64> = None;
        let mut next_corr = 1u64;
        let mut epoch = 1u64;
        let mut rev = 1u64;

        let mut sent_in_epoch = 0usize;
        let mut allowed_in_epoch = 0usize;
        let mut initial_fetch_credited = false;
        let mut needs_refetch_after_idle = false;

        for ev in events {
            let prev = state;
            let tr = away_picture_transition(prev, ev);

            // Credit the exact upper bound allowed by the invariant before updating state.
            match (prev.stamp, prev.transfer, ev) {
                (_, _, AwayPictureEvent::EpochOrBindingChanged) => {
                    // New (panel binding, stream epoch) starts a fresh accounting window.
                    prop_assert!(sent_in_epoch <= allowed_in_epoch);
                    sent_in_epoch = 0;
                    allowed_in_epoch = 0;
                    initial_fetch_credited = false;
                    needs_refetch_after_idle = false;
                    epoch += 1;
                    sub.on_panel_epoch_changed("node-1", "p1", epoch);
                }
                (_, AwayPictureTransferState::Idle, AwayPictureEvent::ScrolledIn) => {
                    if !initial_fetch_credited {
                        initial_fetch_credited = true;
                        allowed_in_epoch += 1;
                    } else if needs_refetch_after_idle {
                        needs_refetch_after_idle = false;
                        allowed_in_epoch += 1;
                    }
                }
                (
                    AwayPictureKnownStamp::Dims(a),
                    _,
                    AwayPictureEvent::DocumentRevision(AwayPictureKnownStamp::Dims(b)),
                ) if a != b => {
                    rev += 1;
                    if prev.visible {
                        allowed_in_epoch += 1;
                    } else {
                        needs_refetch_after_idle = true;
                    }
                }
                (
                    AwayPictureKnownStamp::None,
                    AwayPictureTransferState::Delivered { size },
                    AwayPictureEvent::DocumentRevision(AwayPictureKnownStamp::Dims(d)),
                ) if size != d => {
                    rev += 1;
                    if prev.visible {
                        allowed_in_epoch += 1;
                    } else {
                        needs_refetch_after_idle = true;
                    }
                }
                (
                    AwayPictureKnownStamp::Dims(d),
                    AwayPictureTransferState::InFlight,
                    AwayPictureEvent::BytesDelivered { size },
                ) if size != d && !prev.mismatch_retried => {
                    if prev.visible {
                        allowed_in_epoch += 1;
                    } else {
                        needs_refetch_after_idle = true;
                    }
                }
                (
                    _,
                    AwayPictureTransferState::FailedTransient,
                    AwayPictureEvent::Timeout | AwayPictureEvent::DocumentRevision(_),
                ) => {
                    if matches!(ev, AwayPictureEvent::DocumentRevision(_)) {
                        rev += 1;
                    }
                    if prev.visible {
                        allowed_in_epoch += 1;
                    } else {
                        needs_refetch_after_idle = true;
                    }
                }
                (_, AwayPictureTransferState::InFlight, AwayPictureEvent::ScrolledOut)
                | (_, AwayPictureTransferState::InFlight | AwayPictureTransferState::Delivered { .. }, AwayPictureEvent::Evicted) => {
                    needs_refetch_after_idle = true;
                }
                _ => {
                    if matches!(ev, AwayPictureEvent::DocumentRevision(_)) {
                        rev += 1;
                    }
                }
            }

            // Knowledge improvement alone (`None -> Dims(d)` when Idle/InFlight/FailedFinal or matching Delivered)
            // must NEVER send a wire request or drop a matching texture.
            if let (AwayPictureKnownStamp::None, AwayPictureEvent::DocumentRevision(AwayPictureKnownStamp::Dims(d))) =
                (prev.stamp, ev)
            {
                match prev.transfer {
                    AwayPictureTransferState::Idle | AwayPictureTransferState::FailedFinal => {
                        prop_assert_eq!(tr.wire, AwayPictureWireAction::None);
                        prop_assert_eq!(tr.texture, AwayPictureTextureAction::Keep);
                    }
                    AwayPictureTransferState::InFlight => {
                        prop_assert_eq!(tr.wire, AwayPictureWireAction::KeepInFlight);
                        prop_assert_eq!(tr.texture, AwayPictureTextureAction::Keep);
                    }
                    AwayPictureTransferState::Delivered { size } if size == d => {
                        prop_assert_eq!(tr.wire, AwayPictureWireAction::None);
                        prop_assert_eq!(tr.texture, AwayPictureTextureAction::Keep);
                    }
                    _ => {}
                }
            }

            // If the in-flight request completed on the wire (BytesDelivered or TransferFailed),
            // retire it from `sub` before executing any follow-up wire action (such as mismatch refetch).
            if matches!(
                ev,
                AwayPictureEvent::BytesDelivered { .. } | AwayPictureEvent::TransferFailed(_)
            ) && prev.transfer == AwayPictureTransferState::InFlight
                && let Some(id) = active_wire_id.take()
            {
                sub.cancel(id);
            }

            // Drive the wire subscriber state machine alongside the entry transition.
            match tr.wire {
                AwayPictureWireAction::CancelInFlight => {
                    if let Some(id) = active_wire_id.take() {
                        sub.cancel(id);
                    }
                }
                AwayPictureWireAction::CancelAndSend => {
                    if let Some(id) = active_wire_id.take() {
                        sub.cancel(id);
                    }
                    sent_in_epoch += 1;
                    let req = sample_req("p1", epoch, rev);
                    let id = sub.request(req, next_corr, tx.clone(), None, now);
                    next_corr += 1;
                    active_wire_id = id;
                }
                AwayPictureWireAction::Send => {
                    sent_in_epoch += 1;
                    let req = sample_req("p1", epoch, rev);
                    let id = sub.request(req, next_corr, tx.clone(), None, now);
                    next_corr += 1;
                    active_wire_id = id;
                }
                AwayPictureWireAction::None | AwayPictureWireAction::KeepInFlight => {}
            }

            let _ = sub.take_outbound();
            prop_assert!(sub.in_flight.len() <= 1, "one asset must never have >1 in-flight wire request");
            prop_assert!(
                sent_in_epoch <= allowed_in_epoch,
                "sent {sent_in_epoch} wire requests but invariant allows at most {allowed_in_epoch}"
            );

            state = tr.next;
        }
    }
}

fn arb_dims() -> impl Strategy<Value = [u32; 2]> {
    prop_oneof![Just([800, 400]), Just([960, 480]), Just([1_200, 400]),]
}

fn arb_entry_event() -> impl Strategy<Value = AwayPictureEvent> {
    prop_oneof![
        2 => Just(AwayPictureEvent::DocumentRevision(AwayPictureKnownStamp::None)),
        4 => arb_dims().prop_map(|d| AwayPictureEvent::DocumentRevision(AwayPictureKnownStamp::Dims(d))),
        4 => arb_dims().prop_map(|size| AwayPictureEvent::BytesDelivered { size }),
        2 => Just(AwayPictureEvent::TransferFailed(AwayPictureFailureKind::Transient)),
        1 => Just(AwayPictureEvent::TransferFailed(AwayPictureFailureKind::Final)),
        2 => Just(AwayPictureEvent::ScrolledOut),
        4 => Just(AwayPictureEvent::ScrolledIn),
        1 => Just(AwayPictureEvent::Evicted),
        1 => Just(AwayPictureEvent::EpochOrBindingChanged),
        2 => Just(AwayPictureEvent::Timeout),
    ]
}

#[test]
fn away_entry_state_table_direct_send_cells() {
    use AwayPictureEvent as Ev;
    use AwayPictureKnownStamp as St;
    use AwayPictureTextureAction as Tex;
    use AwayPictureTransferState as Tr;
    use AwayPictureWireAction as Wire;

    let d1 = [960, 480];
    let d2 = [1_200, 400];
    let st = |stamp, transfer, visible, mismatch_retried| AwayPictureEntryState {
        stamp,
        transfer,
        visible,
        mismatch_retried,
    };

    // --- Every cell that SENDS a wire request ---
    // 1. ScrolledIn on Idle (both None and Dims).
    for stamp in [St::None, St::Dims(d1)] {
        let tr = away_picture_transition(st(stamp, Tr::Idle, false, false), Ev::ScrolledIn);
        assert_eq!(tr.next, st(stamp, Tr::InFlight, true, false));
        assert_eq!(tr.wire, Wire::Send);
        assert_eq!(tr.texture, Tex::Keep);
    }

    // 2. DocumentRevision(None) on FailedTransient (visible -> Send; off-screen -> Idle/None).
    for stamp in [St::None, St::Dims(d1)] {
        let vis = away_picture_transition(
            st(stamp, Tr::FailedTransient, true, false),
            Ev::DocumentRevision(St::None),
        );
        assert_eq!(vis.next, st(St::None, Tr::InFlight, true, false));
        assert_eq!(vis.wire, Wire::Send);
        let off = away_picture_transition(
            st(stamp, Tr::FailedTransient, false, false),
            Ev::DocumentRevision(St::None),
        );
        assert_eq!(off.next, st(St::None, Tr::Idle, false, false));
        assert_eq!(off.wire, Wire::None);
    }

    // 3. DocumentRevision(Dims(d2)) on (None, Delivered(d1)) when d2 != d1 -> Send + Drop + mismatch_retried=true.
    let tr = away_picture_transition(
        st(St::None, Tr::Delivered { size: d1 }, true, false),
        Ev::DocumentRevision(St::Dims(d2)),
    );
    assert_eq!(tr.next, st(St::Dims(d2), Tr::InFlight, true, true));
    assert_eq!(tr.wire, Wire::Send);
    assert_eq!(tr.texture, Tex::Drop);
    assert_eq!(tr.next.box_size(), Some(d2));

    // 4. DocumentRevision(Dims(d1)) on (None, FailedTransient) -> Send.
    let tr = away_picture_transition(
        st(St::None, Tr::FailedTransient, true, false),
        Ev::DocumentRevision(St::Dims(d1)),
    );
    assert_eq!(tr.next, st(St::Dims(d1), Tr::InFlight, true, false));
    assert_eq!(tr.wire, Wire::Send);

    // 5. DocumentRevision(Dims(d2)) on (Dims(d1), Idle | Delivered | FailedTransient | FailedFinal) when d2 != d1 -> Send + Drop.
    for transfer in [
        Tr::Idle,
        Tr::Delivered { size: d1 },
        Tr::FailedTransient,
        Tr::FailedFinal,
    ] {
        let tr = away_picture_transition(
            st(St::Dims(d1), transfer, true, true),
            Ev::DocumentRevision(St::Dims(d2)),
        );
        assert_eq!(tr.next, st(St::Dims(d2), Tr::InFlight, true, false));
        assert_eq!(tr.wire, Wire::Send);
        assert_eq!(tr.texture, Tex::Drop);
    }

    // 6. DocumentRevision(Dims(d1)) on (Dims(d1), FailedTransient) (same stamp, rev advanced) -> Send + Keep.
    let tr = away_picture_transition(
        st(St::Dims(d1), Tr::FailedTransient, true, false),
        Ev::DocumentRevision(St::Dims(d1)),
    );
    assert_eq!(tr.next, st(St::Dims(d1), Tr::InFlight, true, false));
    assert_eq!(tr.wire, Wire::Send);
    assert_eq!(tr.texture, Tex::Keep);

    // 7. BytesDelivered { size: d1 } on (Dims(d2), InFlight, mr=false) -> mismatch refetch ONCE (Send + Drop, stamp wins box).
    let tr = away_picture_transition(
        st(St::Dims(d2), Tr::InFlight, true, false),
        Ev::BytesDelivered { size: d1 },
    );
    assert_eq!(tr.next, st(St::Dims(d2), Tr::InFlight, true, true));
    assert_eq!(tr.wire, Wire::Send);
    assert_eq!(tr.texture, Tex::Drop);
    assert_eq!(tr.next.box_size(), Some(d2));

    // Second mismatch delivery on mr=true accepts delivered texture and keeps stamp box without refetching again.
    let tr2 = away_picture_transition(tr.next, Ev::BytesDelivered { size: d1 });
    assert_eq!(tr2.next, st(St::Dims(d2), Tr::Delivered { size: d1 }, true, true));
    assert_eq!(tr2.wire, Wire::None);
    assert_eq!(tr2.texture, Tex::AcceptDelivered);
    assert_eq!(tr2.next.box_size(), Some(d2));

    // 8. Timeout on FailedTransient (visible -> Send; off-screen -> Idle/None).
    for stamp in [St::None, St::Dims(d1)] {
        let vis = away_picture_transition(st(stamp, Tr::FailedTransient, true, false), Ev::Timeout);
        assert_eq!(vis.next, st(stamp, Tr::InFlight, true, false));
        assert_eq!(vis.wire, Wire::Send);
        let off = away_picture_transition(st(stamp, Tr::FailedTransient, false, false), Ev::Timeout);
        assert_eq!(off.next, st(stamp, Tr::Idle, false, false));
        assert_eq!(off.wire, Wire::None);
    }
}

#[test]
fn away_entry_state_table_direct_cancel_and_keep_cells() {
    use AwayPictureEvent as Ev;
    use AwayPictureFailureKind as Fail;
    use AwayPictureKnownStamp as St;
    use AwayPictureTextureAction as Tex;
    use AwayPictureTransferState as Tr;
    use AwayPictureWireAction as Wire;

    let d1 = [960, 480];
    let d2 = [1_200, 400];
    let st = |stamp, transfer, visible, mismatch_retried| AwayPictureEntryState {
        stamp,
        transfer,
        visible,
        mismatch_retried,
    };

    // --- Every cell that CANCELS a wire request ---
    // 9. DocumentRevision(Dims(d2)) on (Dims(d1), InFlight) when d2 != d1 -> CancelAndSend (visible) / CancelInFlight (off-screen).
    let vis = away_picture_transition(
        st(St::Dims(d1), Tr::InFlight, true, false),
        Ev::DocumentRevision(St::Dims(d2)),
    );
    assert_eq!(vis.next, st(St::Dims(d2), Tr::InFlight, true, false));
    assert_eq!(vis.wire, Wire::CancelAndSend);
    assert_eq!(vis.texture, Tex::Drop);
    let off = away_picture_transition(
        st(St::Dims(d1), Tr::InFlight, false, false),
        Ev::DocumentRevision(St::Dims(d2)),
    );
    assert_eq!(off.next, st(St::Dims(d2), Tr::Idle, false, false));
    assert_eq!(off.wire, Wire::CancelInFlight);
    assert_eq!(off.texture, Tex::Drop);

    // 10. ScrolledOut on InFlight -> CancelInFlight.
    for stamp in [St::None, St::Dims(d1)] {
        let tr = away_picture_transition(st(stamp, Tr::InFlight, true, false), Ev::ScrolledOut);
        assert_eq!(tr.next, st(stamp, Tr::Idle, false, false));
        assert_eq!(tr.wire, Wire::CancelInFlight);
    }

    // 11. Evicted on InFlight -> CancelInFlight + Drop.
    for stamp in [St::None, St::Dims(d1)] {
        let tr = away_picture_transition(st(stamp, Tr::InFlight, true, false), Ev::Evicted);
        assert_eq!(tr.next, st(stamp, Tr::Idle, true, false));
        assert_eq!(tr.wire, Wire::CancelInFlight);
        assert_eq!(tr.texture, Tex::Drop);
    }

    // 12. EpochOrBindingChanged on InFlight -> CancelInFlight + Drop + reset to (None, Idle).
    for stamp in [St::None, St::Dims(d1)] {
        let tr = away_picture_transition(st(stamp, Tr::InFlight, true, true), Ev::EpochOrBindingChanged);
        assert_eq!(tr.next, st(St::None, Tr::Idle, false, false));
        assert_eq!(tr.wire, Wire::CancelInFlight);
        assert_eq!(tr.texture, Tex::Drop);
    }

    // 13. Timeout on InFlight -> CancelInFlight + FailedTransient.
    for stamp in [St::None, St::Dims(d1)] {
        let tr = away_picture_transition(st(stamp, Tr::InFlight, true, false), Ev::Timeout);
        assert_eq!(tr.next, st(stamp, Tr::FailedTransient, true, false));
        assert_eq!(tr.wire, Wire::CancelInFlight);
    }

    // --- Knowledge improvement cells: NEVER send, NEVER cancel, NEVER drop matching texture ---
    let tr = away_picture_transition(
        st(St::None, Tr::Delivered { size: d1 }, true, false),
        Ev::DocumentRevision(St::Dims(d1)),
    );
    assert_eq!(tr.next, st(St::Dims(d1), Tr::Delivered { size: d1 }, true, false));
    assert_eq!(tr.wire, Wire::None);
    assert_eq!(tr.texture, Tex::Keep);

    let tr = away_picture_transition(
        st(St::None, Tr::InFlight, true, false),
        Ev::DocumentRevision(St::Dims(d1)),
    );
    assert_eq!(tr.next, st(St::Dims(d1), Tr::InFlight, true, false));
    assert_eq!(tr.wire, Wire::KeepInFlight);
    assert_eq!(tr.texture, Tex::Keep);

    let tr = away_picture_transition(
        st(St::None, Tr::FailedFinal, true, false),
        Ev::DocumentRevision(St::Dims(d1)),
    );
    assert_eq!(tr.next, st(St::Dims(d1), Tr::FailedFinal, true, false));
    assert_eq!(tr.wire, Wire::None);
    assert_eq!(tr.texture, Tex::Keep);

    // TransferFailed on InFlight updates state cleanly.
    let tr = away_picture_transition(
        st(St::Dims(d1), Tr::InFlight, true, false),
        Ev::TransferFailed(Fail::Final),
    );
    assert_eq!(tr.next, st(St::Dims(d1), Tr::FailedFinal, true, false));
    assert_eq!(tr.wire, Wire::None);
    assert_eq!(tr.texture, Tex::Drop);
}

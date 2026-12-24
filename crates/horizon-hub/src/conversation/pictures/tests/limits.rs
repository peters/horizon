//! The idle limit and the total limit of a picture relay.

use super::*;

const IDLE: Duration = Duration::from_secs(CONVERSATION_PICTURE_RELAY_IDLE_TIMEOUT_SECS);
const TOTAL: Duration = Duration::from_secs(CONVERSATION_PICTURE_RELAY_TOTAL_TIMEOUT_SECS);
/// One second before each limit.
const BEFORE_IDLE: Duration = Duration::from_secs(CONVERSATION_PICTURE_RELAY_IDLE_TIMEOUT_SECS - 1);
const BEFORE_TOTAL: Duration = Duration::from_secs(CONVERSATION_PICTURE_RELAY_TOTAL_TIMEOUT_SECS - 1);

fn start_relay(st: &mut HubState, id: u64, now: Instant) -> u64 {
    assert!(handle_conversation_picture_request(st, 2, req(id), now));
    st.sessions.get_mut(&1).expect("node").control_queue.clear();
    *st.conversations.pictures.by_client_key.get(&(2, id)).expect("relay")
}

fn part(relay_id: u64, seq: u32, last: bool, total: usize, len: usize) -> ConversationPictureChunk {
    ConversationPictureChunk {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
        request_id: relay_id,
        subscriber_id: 0,
        seq,
        last,
        total_bytes: u32::try_from(total).expect("size"),
        original_width: 800,
        original_height: 600,
        encoded_width: 400,
        encoded_height: 300,
        format: ConversationPictureFormat::Png as i32,
        outcome: ConversationPictureOutcome::Ok as i32,
        data: vec![0; len],
    }
}

fn is_active(st: &HubState, relay_id: u64) -> bool {
    st.conversations.pictures.by_relay_id.contains_key(&relay_id)
}

/// The relay ended: the home gets a cancel, the slot is free and the away device gets `Busy`.
fn assert_ended_with_busy(st: &mut HubState, client_id: u64) {
    assert_eq!(st.conversations.pictures.active_relay_count(), 0);
    assert_eq!(st.conversations.pictures.device_in_flight("away-dev"), 0);
    assert!(matches!(
        st.sessions.get(&1).expect("node").control_queue.front(),
        Some(SyncEnvelope {
            payload: Some(EnvelopePayload::ConversationPictureCancel(c))
        }) if c.panel_id == "panel-1"
    ));
    let chunks = drain_away_chunks(st);
    let end = chunks.last().expect("an answer for the away device");
    assert_eq!(end.request_id, client_id);
    assert_eq!(end.outcome, ConversationPictureOutcome::Busy as i32);
    assert!(end.last);
}

#[test]
fn a_relay_without_parts_ends_at_the_idle_limit_with_busy() {
    let (_dir, mut st, _np, _ap) = make_hub_state();
    let t0 = Instant::now();
    let relay = start_relay(&mut st, 10, t0);
    sweep_expired_picture_relays(&mut st, t0 + BEFORE_IDLE);
    assert!(is_active(&st, relay));
    sweep_expired_picture_relays(&mut st, t0 + IDLE);
    assert_ended_with_busy(&mut st, 10);
}

/// The home sends the parts of a 1.5 MiB picture on a link of 24 kbit/s: 88 seconds each.
#[test]
fn a_relay_whose_parts_still_arrive_is_not_ended_at_the_timeout() {
    const PART: usize = CONVERSATION_PICTURE_CHUNK_BYTES;
    let (_dir, mut st, _np, _ap) = make_hub_state();
    let mut now = Instant::now();
    let relay = start_relay(&mut st, 10, now);
    for seq in 0..6_u32 {
        now += Duration::from_secs(88);
        sweep_expired_picture_relays(&mut st, now);
        assert!(is_active(&st, relay), "the hub ended the relay after {seq} of 6 parts");
        let chunk = part(relay, seq, seq == 5, 6 * PART, PART);
        assert!(handle_conversation_picture_chunk(&mut st, Some("node-1"), chunk, now));
        let sent = drain_away_chunks(&mut st);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].outcome, ConversationPictureOutcome::Ok as i32);
    }
    assert!(!is_active(&st, relay), "the last part completes the relay");
}

#[test]
fn silence_after_a_part_ends_the_relay_at_the_idle_limit() {
    let (_dir, mut st, _np, _ap) = make_hub_state();
    let t0 = Instant::now();
    let relay = start_relay(&mut st, 10, t0);
    let t1 = t0 + BEFORE_IDLE;
    assert!(handle_conversation_picture_chunk(
        &mut st,
        Some("node-1"),
        part(relay, 0, false, 64, 16),
        t1
    ));
    sweep_expired_picture_relays(&mut st, t1 + BEFORE_IDLE);
    assert!(is_active(&st, relay));
    sweep_expired_picture_relays(&mut st, t1 + IDLE);
    assert_ended_with_busy(&mut st, 10);
}

/// The parts of all pictures of a home arrive one after the other on its connection.
#[test]
fn a_part_of_another_relay_of_the_home_starts_the_idle_limit_again() {
    let (_dir, mut st, _np, _ap) = make_hub_state();
    let t0 = Instant::now();
    let first = start_relay(&mut st, 10, t0);
    let second = start_relay(&mut st, 11, t0);
    let t1 = t0 + BEFORE_IDLE;
    assert!(handle_conversation_picture_chunk(
        &mut st,
        Some("node-1"),
        part(first, 0, false, 64, 16),
        t1
    ));
    sweep_expired_picture_relays(&mut st, t0 + IDLE);
    assert!(is_active(&st, second));
    sweep_expired_picture_relays(&mut st, t1 + IDLE);
    assert!(!is_active(&st, second));
}

#[test]
fn a_part_that_is_not_accepted_does_not_move_the_idle_limit_of_the_relay() {
    let (_dir, mut st, _np, _ap) = make_hub_state();
    let t0 = Instant::now();
    let relay = start_relay(&mut st, 10, t0);
    let bad = start_relay(&mut st, 11, t0);
    let t1 = t0 + BEFORE_IDLE;
    // No such relay, and a part with a wrong number.
    let _ = handle_conversation_picture_chunk(&mut st, Some("node-1"), part(9_999, 0, false, 64, 16), t1);
    let _ = handle_conversation_picture_chunk(&mut st, Some("node-1"), part(bad, 3, false, 64, 16), t1);
    assert!(is_active(&st, relay));
    sweep_expired_picture_relays(&mut st, t0 + IDLE);
    assert!(!is_active(&st, relay));
}

/// A home keeps the idle limit away with small parts. The total limit ends the relay.
#[test]
fn small_parts_do_not_hold_a_relay_after_the_total_limit() {
    let (_dir, mut st, _np, _ap) = make_hub_state();
    let t0 = Instant::now();
    let held = start_relay(&mut st, 10, t0);
    let step = BEFORE_IDLE;
    let mut now = t0;
    let mut next_id = 11;
    while now + step < t0 + TOTAL {
        now += step;
        sweep_expired_picture_relays(&mut st, now);
        assert!(is_active(&st, held), "ended before the total limit");
        let other = start_relay(&mut st, next_id, now);
        next_id += 1;
        assert!(handle_conversation_picture_chunk(
            &mut st,
            Some("node-1"),
            part(other, 0, true, 8, 8),
            now
        ));
        assert!(!is_active(&st, other));
        let _ = drain_away_chunks(&mut st);
    }
    sweep_expired_picture_relays(&mut st, t0 + BEFORE_TOTAL);
    assert!(is_active(&st, held));
    sweep_expired_picture_relays(&mut st, t0 + TOTAL);
    assert_ended_with_busy(&mut st, 10);
}

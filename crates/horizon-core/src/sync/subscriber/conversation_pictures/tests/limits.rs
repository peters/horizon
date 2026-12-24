//! The idle limit and the total limit of a picture request on the away side.

use std::sync::mpsc::Receiver;

use super::*;

const IDLE: Duration = CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT;
const TOTAL: Duration = CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT;
/// One second before each limit.
const BEFORE_IDLE: Duration = Duration::from_secs(CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT_SECS - 1);
const BEFORE_TOTAL: Duration = Duration::from_secs(CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT_SECS - 1);
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

fn connected() -> ConversationPictureSubState {
    let mut st = ConversationPictureSubState::default();
    st.connected(true, &full_caps());
    st
}

fn request(
    st: &mut ConversationPictureSubState,
    panel: &str,
    now: Instant,
) -> (u64, Receiver<ConversationPictureDelivery>) {
    let (tx, rx) = mpsc::channel();
    let id = st.request(sample_req(panel, 1, 1), 7, tx, None, now).expect("accepted");
    let _ = st.take_outbound();
    (id, rx)
}

/// Part `seq` with `len` bytes; the first part starts as a PNG file.
fn part(req_id: u64, panel: &str, seq: u32, last: bool, total: usize, len: usize) -> ConversationPictureChunk {
    let mut data = vec![0_u8; len];
    if seq == 0 {
        let magic = PNG_MAGIC.len().min(len);
        data[..magic].copy_from_slice(&PNG_MAGIC[..magic]);
    }
    ok_chunk(req_id, panel, seq, last, u32::try_from(total).expect("size"), data)
}

fn assert_timed_out(rx: &Receiver<ConversationPictureDelivery>) {
    assert_eq!(
        rx.try_recv().expect("the request ended").result,
        ConversationPictureResult::Aborted(ConversationPictureAbortReason::TimedOut)
    );
}

fn assert_waiting(rx: &Receiver<ConversationPictureDelivery>, when: &str) {
    if let Ok(early) = rx.try_recv() {
        panic!("ended {when}: {:?}", early.result);
    }
}

/// A 1.5 MiB picture on a link of 24 kbit/s: one part of 256 KiB takes 88 seconds.
#[test]
fn a_picture_whose_parts_still_arrive_is_not_dropped_at_the_timeout() {
    const PART: usize = CONVERSATION_PICTURE_CHUNK_BYTES;
    let part_time = Duration::from_secs(88);
    let mut now = Instant::now();
    let mut st = connected();
    let (id, rx) = request(&mut st, "p1", now);
    for seq in 0..6_u32 {
        now += part_time;
        st.expire_timed_out(now);
        assert_waiting(&rx, &format!("after {seq} of 6 parts"));
        st.apply_chunk(&part(id, "p1", seq, seq == 5, 6 * PART, PART), now);
    }
    let done = rx.try_recv().expect("the complete picture is delivered");
    assert!(
        matches!(done.result, ConversationPictureResult::Ready { .. }),
        "{:?}",
        done.result
    );
}

#[test]
fn an_accepted_part_starts_the_idle_limit_again_and_silence_ends_the_request() {
    let t0 = Instant::now();
    let mut st = connected();
    let (id, rx) = request(&mut st, "p1", t0);
    assert_eq!(st.next_timeout_wait(t0), Some(IDLE));

    let t1 = t0 + BEFORE_IDLE;
    st.apply_chunk(&part(id, "p1", 0, false, 64, 16), t1);
    assert_eq!(st.next_timeout_wait(t1), Some(IDLE));

    let before = t1 + BEFORE_IDLE;
    assert!(!st.has_pending_work(before));
    st.expire_timed_out(before);
    assert_waiting(&rx, "before the idle limit");

    let end = t1 + IDLE;
    assert!(st.has_pending_work(end));
    st.expire_timed_out(end);
    assert_timed_out(&rx);
    assert!(st.take_outbound().iter().any(|p| matches!(
        p,
        EnvelopePayload::ConversationPictureCancel(c) if c.request_id == id
    )));
}

/// The parts of all pictures arrive one after the other, so the second request waits its turn.
#[test]
fn a_part_of_another_picture_starts_the_idle_limit_again() {
    let t0 = Instant::now();
    let mut st = connected();
    let (first, _rx_first) = request(&mut st, "p1", t0);
    let (_second, rx_second) = request(&mut st, "p2", t0);

    let t1 = t0 + BEFORE_IDLE;
    st.apply_chunk(&part(first, "p1", 0, false, 64, 16), t1);
    st.expire_timed_out(t0 + IDLE);
    assert_waiting(&rx_second, "while the parts of another picture arrive");
    st.expire_timed_out(t1 + IDLE);
    assert_timed_out(&rx_second);
}

#[test]
fn a_part_that_is_not_accepted_does_not_move_the_idle_limit() {
    let t0 = Instant::now();
    let mut st = connected();
    let (id, rx) = request(&mut st, "p1", t0);
    let (bad, rx_bad) = request(&mut st, "p2", t0);

    let t1 = t0 + BEFORE_IDLE;
    // No such request, a wrong panel, and a part with a wrong number.
    st.apply_chunk(&part(9_999, "p1", 0, false, 64, 16), t1);
    st.apply_chunk(&part(id, "p-other", 0, false, 64, 16), t1);
    st.apply_chunk(&part(bad, "p2", 3, false, 64, 16), t1);
    assert!(rx_bad.try_recv().is_ok(), "the wrong number ends its own request");
    assert_eq!(st.next_timeout_wait(t1), Some(Duration::from_secs(1)));
    st.expire_timed_out(t0 + IDLE);
    assert_timed_out(&rx);
}

/// A peer keeps the idle limit away with parts of one byte. The total limit ends the request.
#[test]
fn small_parts_do_not_hold_a_request_after_the_total_limit() {
    let t0 = Instant::now();
    let mut st = connected();
    let (id, rx) = request(&mut st, "p1", t0);
    st.apply_chunk(&part(id, "p1", 0, false, 64, 8), t0);

    let step = BEFORE_IDLE;
    let mut now = t0;
    while now + step < t0 + TOTAL {
        now += step;
        st.expire_timed_out(now);
        assert_waiting(&rx, "before the total limit");
        // Another picture gives a new part each time and completes, so its slot is free again.
        let (other, rx_other) = request(&mut st, "p2", now);
        st.apply_chunk(&part(other, "p2", 0, true, 8, 8), now);
        assert!(rx_other.try_recv().is_ok());
    }
    assert_eq!(
        st.next_timeout_wait(now),
        Some(t0 + TOTAL - now),
        "the total limit is nearer"
    );
    st.expire_timed_out(t0 + BEFORE_TOTAL);
    assert_waiting(&rx, "before the total limit");
    assert!(st.has_pending_work(t0 + TOTAL));
    st.expire_timed_out(t0 + TOTAL);
    assert_timed_out(&rx);
}

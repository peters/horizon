use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    ConversationFileChunk, ConversationFileOutcome, EnvelopePayload, MAX_CONVERSATION_FILE_BYTES,
    MAX_CONVERSATION_FILE_CHUNK_BYTES, conversation_file_error_chunk, conversation_file_too_large_chunk,
};

use super::*;

fn sample_req(max_bytes: u64) -> ConversationFileFetchRequest {
    ConversationFileFetchRequest {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
        stream_epoch: 1,
        revision: 1,
        block_id: 1,
        embed_index: 0,
        max_bytes,
    }
}

fn start_one(
    state: &mut ConversationFileClientState,
    max_bytes: u64,
    now: Instant,
) -> (ConversationFileFetchHandle, u64) {
    let handle = state.enqueue(sample_req(max_bytes), None).expect("enqueue");
    let out = state.take_outbound(now);
    let req_id = match out.as_slice() {
        [EnvelopePayload::ConversationFileRequest(r)] => r.request_id,
        other => panic!("expected single ConversationFileRequest, got {other:?}"),
    };
    assert_eq!(req_id, handle.request_id());
    (handle, req_id)
}

#[test]
fn away_engine_empty_file_emits_started_then_finished_without_chunk_or_ack() {
    let mut state = ConversationFileClientState::default();
    let t0 = Instant::now();
    let (handle, req_id) = start_one(&mut state, 1024, t0);

    state.on_chunk(
        ConversationFileChunk {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: req_id,
            subscriber_id: 0,
            seq: 0,
            data: Vec::new(),
            last: true,
            total_size: 0,
            outcome: ConversationFileOutcome::Ok as i32,
        },
        t0,
    );

    assert_eq!(handle.progress(), (0, 0));
    assert_eq!(
        handle.try_recv(),
        Some(ConversationFileEvent::Started { total_size: 0 })
    );
    assert_eq!(handle.try_recv(), Some(ConversationFileEvent::Finished));
    assert_eq!(handle.try_recv(), None);
    assert!(state.take_outbound(t0).is_empty());
}

#[test]
fn away_engine_memory_bound_sends_ack_only_after_consumer_takes_chunk() {
    let mut state = ConversationFileClientState::default();
    let t0 = Instant::now();
    let (handle, req_id) = start_one(&mut state, 1024, t0);

    // Chunk 0 arrives (not last).
    state.on_chunk(
        ConversationFileChunk {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: req_id,
            subscriber_id: 0,
            seq: 0,
            data: b"hello ".to_vec(),
            last: false,
            total_size: 11,
            outcome: ConversationFileOutcome::Ok as i32,
        },
        t0,
    );
    assert_eq!(handle.progress(), (6, 11));

    // Before consumer takes Started or Chunk, no ack leaves.
    assert!(state.take_outbound(t0).is_empty());
    assert_eq!(
        handle.try_recv(),
        Some(ConversationFileEvent::Started { total_size: 11 })
    );
    // Still no ack after Started alone.
    assert!(state.take_outbound(t0).is_empty());

    // Consumer takes Chunk 0 -> now ack for seq 0 is released!
    assert_eq!(
        handle.try_recv(),
        Some(ConversationFileEvent::Chunk(b"hello ".to_vec()))
    );
    let out = state.take_outbound(t0);
    assert!(matches!(
        out.as_slice(),
        [EnvelopePayload::ConversationFileChunkAck(a)] if a.request_id == req_id && a.seq == 0
    ));

    // Chunk 1 arrives (last).
    state.on_chunk(
        ConversationFileChunk {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: req_id,
            subscriber_id: 0,
            seq: 1,
            data: b"world".to_vec(),
            last: true,
            total_size: 11,
            outcome: ConversationFileOutcome::Ok as i32,
        },
        t0,
    );
    assert_eq!(handle.progress(), (11, 11));
    assert_eq!(handle.try_recv(), Some(ConversationFileEvent::Chunk(b"world".to_vec())));
    assert_eq!(handle.try_recv(), Some(ConversationFileEvent::Finished));
    // No ack after final chunk.
    assert!(state.take_outbound(t0).is_empty());
}

fn client_ok_chunk(request_id: u64, seq: u32, data: Vec<u8>, last: bool, total_size: u64) -> ConversationFileChunk {
    ConversationFileChunk {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
        request_id,
        subscriber_id: 0,
        seq,
        data,
        last,
        total_size,
        outcome: ConversationFileOutcome::Ok as i32,
    }
}

#[test]
fn away_engine_rejects_bad_order_size_pacing_and_sends_wire_cancel() {
    fn noop(_s: &mut ConversationFileClientState, _h: &ConversationFileFetchHandle, _id: u64, _t: Instant) {}
    fn send_first_without_consume(
        s: &mut ConversationFileClientState,
        _h: &ConversationFileFetchHandle,
        id: u64,
        t: Instant,
    ) {
        s.on_chunk(client_ok_chunk(id, 0, vec![1, 2, 3, 4], false, 8), t);
    }
    fn send_first_and_consume(
        s: &mut ConversationFileClientState,
        h: &ConversationFileFetchHandle,
        id: u64,
        t: Instant,
    ) {
        send_first_without_consume(s, h, id, t);
        assert_eq!(h.try_recv(), Some(ConversationFileEvent::Started { total_size: 8 }));
        assert_eq!(h.try_recv(), Some(ConversationFileEvent::Chunk(vec![1, 2, 3, 4])));
        let _ = s.take_outbound(t);
    }

    let t0 = Instant::now();
    let assert_protocol_abort =
        |max_bytes: u64,
         setup: fn(&mut ConversationFileClientState, &ConversationFileFetchHandle, u64, Instant),
         bad_chunk: fn(u64) -> ConversationFileChunk| {
            let mut state = ConversationFileClientState::default();
            let (handle, req_id) = start_one(&mut state, max_bytes, t0);
            setup(&mut state, &handle, req_id, t0);
            state.on_chunk(bad_chunk(req_id), t0);
            let mut got_protocol = false;
            while let Some(ev) = handle.try_recv() {
                if ev == ConversationFileEvent::Failed(ConversationFileFetchError::Protocol) {
                    got_protocol = true;
                }
            }
            assert!(got_protocol, "expected Failed(Protocol)");
            let out = state.take_outbound(t0);
            assert!(matches!(
                out.as_slice(),
                [EnvelopePayload::ConversationFileCancel(c)] if c.request_id == req_id
            ));
        };

    assert_protocol_abort(100, noop, |id| client_ok_chunk(id, 1, vec![1], true, 1));
    assert_protocol_abort(MAX_CONVERSATION_FILE_BYTES, noop, |id| {
        client_ok_chunk(
            id,
            0,
            vec![0; MAX_CONVERSATION_FILE_CHUNK_BYTES + 1],
            true,
            (MAX_CONVERSATION_FILE_CHUNK_BYTES + 1) as u64,
        )
    });
    assert_protocol_abort(10, noop, |id| client_ok_chunk(id, 0, vec![1; 5], false, 11));
    assert_protocol_abort(100, send_first_and_consume, |id| {
        client_ok_chunk(id, 1, vec![5, 6, 7, 8], true, 12)
    });
    assert_protocol_abort(100, noop, |id| client_ok_chunk(id, 0, vec![1, 2], true, 8));
    assert_protocol_abort(100, noop, |id| client_ok_chunk(id, 0, vec![1, 2, 3, 4], false, 4));
    assert_protocol_abort(100, send_first_without_consume, |id| {
        client_ok_chunk(id, 1, vec![5, 6, 7, 8], true, 8)
    });
}

#[test]
fn away_engine_queue_of_8_then_busy_and_fifo_promotion() {
    let mut state = ConversationFileClientState::default();
    let t0 = Instant::now();
    let (active_handle, active_id) = start_one(&mut state, 1024, t0);

    let mut queued = Vec::new();
    for _ in 0..CONVERSATION_FILE_CLIENT_QUEUE_CAPACITY {
        queued.push(state.enqueue(sample_req(1024), None).expect("queued"));
    }
    // 9th waiting request is rejected with Busy.
    assert_eq!(
        state.enqueue(sample_req(1024), None).err(),
        Some(ConversationFileFetchError::Busy)
    );

    // Completing active transfer promotes the first queued transfer.
    state.on_chunk(
        ConversationFileChunk {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: active_id,
            subscriber_id: 0,
            seq: 0,
            data: Vec::new(),
            last: true,
            total_size: 0,
            outcome: ConversationFileOutcome::Ok as i32,
        },
        t0,
    );
    drop(active_handle);
    let out = state.take_outbound(t0);
    assert!(matches!(
        out.as_slice(),
        [EnvelopePayload::ConversationFileRequest(r)] if r.request_id == queued[0].request_id()
    ));
}

#[test]
fn away_engine_idle_and_total_timeouts_with_injected_clock() {
    // 45 s idle timeout.
    let mut state = ConversationFileClientState::default();
    let t0 = Instant::now();
    let (handle, req_id) = start_one(&mut state, 1024, t0);

    assert!(state.take_outbound(t0 + Duration::from_secs(44)).is_empty());
    let out = state.take_outbound(t0 + CONVERSATION_FILE_CLIENT_IDLE_TIMEOUT);
    assert!(matches!(
        out.as_slice(),
        [EnvelopePayload::ConversationFileCancel(c)] if c.request_id == req_id
    ));
    assert_eq!(
        handle.try_recv(),
        Some(ConversationFileEvent::Failed(ConversationFileFetchError::TimedOut))
    );

    // 30 min total timeout despite progress every 30 s.
    let mut now = t0 + Duration::from_secs(100);
    let (handle2, req_id2) = start_one(&mut state, 10_000, now);
    for seq in 0..60u32 {
        now += Duration::from_secs(15);
        state.on_chunk(
            ConversationFileChunk {
                node_id: "node-1".into(),
                panel_id: "panel-1".into(),
                request_id: req_id2,
                subscriber_id: 0,
                seq,
                data: vec![1],
                last: false,
                total_size: 10_000,
                outcome: ConversationFileOutcome::Ok as i32,
            },
            now,
        );
        if seq == 0 {
            assert_eq!(
                handle2.try_recv(),
                Some(ConversationFileEvent::Started { total_size: 10_000 })
            );
        }
        assert_eq!(handle2.try_recv(), Some(ConversationFileEvent::Chunk(vec![1])));
        now += Duration::from_secs(15);
        let out = state.take_outbound(now);
        if seq < 59 {
            assert!(matches!(
                out.as_slice(),
                [EnvelopePayload::ConversationFileChunkAck(a)] if a.seq == seq
            ));
        } else {
            // At 60 * 30s = 1800s == 30 min total timeout!
            assert!(matches!(
                out.as_slice(),
                [EnvelopePayload::ConversationFileCancel(c)] if c.request_id == req_id2
            ));
            assert_eq!(
                handle2.try_recv(),
                Some(ConversationFileEvent::Failed(ConversationFileFetchError::TimedOut))
            );
        }
    }
}

#[test]
fn away_engine_cancel_and_drop_send_wire_cancel() {
    let mut state = ConversationFileClientState::default();
    let t0 = Instant::now();

    // Explicit cancel().
    let (h1, id1) = start_one(&mut state, 1024, t0);
    h1.cancel();
    assert_eq!(
        h1.try_recv(),
        Some(ConversationFileEvent::Failed(ConversationFileFetchError::Cancelled))
    );
    let out1 = state.take_outbound(t0);
    assert!(matches!(
        out1.as_slice(),
        [EnvelopePayload::ConversationFileCancel(c)] if c.request_id == id1
    ));

    // Drop cancels active transfer and sends wire cancel.
    let (h2, id2) = start_one(&mut state, 1024, t0);
    drop(h2);
    let out2 = state.take_outbound(t0);
    assert!(matches!(
        out2.as_slice(),
        [EnvelopePayload::ConversationFileCancel(c)] if c.request_id == id2
    ));
}

#[test]
fn away_engine_maps_every_outcome_to_its_error() {
    let t0 = Instant::now();
    let cases = [
        (
            ConversationFileOutcome::NotAllowed,
            ConversationFileFetchError::NotAllowed,
        ),
        (ConversationFileOutcome::NotFound, ConversationFileFetchError::NotFound),
        (
            ConversationFileOutcome::NotASentFile,
            ConversationFileFetchError::NotASentFile,
        ),
        (ConversationFileOutcome::Refused, ConversationFileFetchError::Refused),
        (
            ConversationFileOutcome::Unavailable,
            ConversationFileFetchError::Unavailable,
        ),
        (
            ConversationFileOutcome::RateLimited,
            ConversationFileFetchError::RateLimited,
        ),
        (ConversationFileOutcome::TimedOut, ConversationFileFetchError::TimedOut),
    ];

    for (outcome, expected) in cases {
        let mut state = ConversationFileClientState::default();
        let (handle, req_id) = start_one(&mut state, 1024, t0);
        state.on_chunk(
            conversation_file_error_chunk("node-1".into(), "panel-1".into(), req_id, 0, outcome),
            t0,
        );
        assert_eq!(handle.try_recv(), Some(ConversationFileEvent::Failed(expected)));
        assert!(state.take_outbound(t0).is_empty());
    }

    // TooLarge preserves total_size.
    let mut state = ConversationFileClientState::default();
    let (handle, req_id) = start_one(&mut state, 1024, t0);
    state.on_chunk(
        conversation_file_too_large_chunk("node-1".into(), "panel-1".into(), req_id, 0, 99_999),
        t0,
    );
    assert_eq!(
        handle.try_recv(),
        Some(ConversationFileEvent::Failed(ConversationFileFetchError::TooLarge {
            total_size: 99_999
        }))
    );
}

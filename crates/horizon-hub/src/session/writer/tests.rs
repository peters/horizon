use std::io::Cursor;
use std::thread::sleep;

use horizon_sync_protocol::MAX_FRAME_BYTES;
use tungstenite::Error;
use tungstenite::protocol::Role;

use super::*;

/// Accepts `room` bytes, then blocks. Keeps what it accepted.
#[derive(Default)]
struct FakeSocket {
    room: usize,
    sent: Vec<u8>,
    incoming: Cursor<Vec<u8>>,
}

impl Read for FakeSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.incoming.read(buf)? {
            0 => Err(ErrorKind::WouldBlock.into()),
            n => Ok(n),
        }
    }
}

impl Write for FakeSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let accepted = self.room.min(buf.len());
        if accepted == 0 {
            return Err(ErrorKind::WouldBlock.into());
        }
        self.room -= accepted;
        self.sent.extend_from_slice(&buf[..accepted]);
        Ok(accepted)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

type FakeSession = WebSocket<CountedStream<FakeSocket>>;

fn session() -> FakeSession {
    WebSocket::from_raw_socket(
        CountedStream::new(FakeSocket::default()),
        Role::Server,
        Some(session_config()),
    )
}

fn socket(ws: &mut FakeSession) -> &mut FakeSocket {
    &mut ws.get_mut().inner
}

fn envelope(name: usize, len: usize) -> SyncEnvelope {
    env_of(fatal_error(&name.to_string(), &"x".repeat(len)))
}

fn encoded(envelope: &SyncEnvelope) -> Vec<u8> {
    encode_envelope(envelope).expect("encode")
}

/// The bytes on the wire as the peer reads them, up to the first incomplete frame.
fn received(ws: &FakeSession) -> Vec<Message> {
    let wire = Cursor::new(ws.get_ref().inner().sent.clone());
    let mut peer = WebSocket::from_raw_socket(wire, Role::Client, None);
    std::iter::from_fn(|| peer.read().ok()).collect()
}

fn received_frames(ws: &FakeSession) -> Vec<Vec<u8>> {
    let binary = |message| match message {
        Message::Binary(bytes) => Some(bytes.to_vec()),
        _ => None,
    };
    received(ws).into_iter().filter_map(binary).collect()
}

fn peer_sends_pings(ws: &mut FakeSession, count: usize) {
    let mut peer = WebSocket::from_raw_socket(Cursor::new(Vec::new()), Role::Client, None);
    for _ in 0..count {
        peer.send(Message::Ping(vec![7u8; 125].into())).expect("ping");
    }
    socket(ws).incoming = Cursor::new(peer.into_inner().into_inner());
}

fn is_blocked(result: &tungstenite::Result<()>) -> bool {
    matches!(result, Err(Error::Io(e)) if would_block(e))
}

/// The rules of the library that `advance` depends on.
#[test]
fn a_websocket_keeps_a_frame_that_the_socket_did_not_accept() {
    for len in [10, 300 * 1024] {
        let mut ws = session();
        socket(&mut ws).room = 5;
        let frame = encoded(&envelope(1, len));
        let written = ws.write(Message::Binary(frame.clone().into()));
        assert!(
            written.is_ok() || is_blocked(&written),
            "a blocked write is not a failure"
        );
        assert!(is_blocked(&ws.flush()));
        socket(&mut ws).room = usize::MAX;
        ws.flush().expect("flush continues the frame");
        assert_eq!(received_frames(&ws), vec![frame], "one frame of {len} bytes");
    }
}

#[test]
fn a_websocket_does_not_keep_a_frame_above_its_buffer_limit() {
    let mut ws = session();
    let first = encoded(&envelope(1, MAX_FRAME_BYTES - 100));
    assert!(is_blocked(&ws.write(Message::Binary(first.clone().into()))));
    let second = vec![0u8; MAX_WAITING_SOCKET_BYTES - first.len()];
    let refused = ws.write(Message::Binary(second.into()));
    assert!(matches!(refused, Err(Error::WriteBufferFull(_))));
    socket(&mut ws).room = usize::MAX;
    ws.flush().expect("flush");
    assert_eq!(received_frames(&ws), vec![first]);
}

#[test]
fn frames_arrive_complete_one_time_and_in_order_through_a_slow_socket() {
    let mut ws = session();
    let mut writer = SessionWriter::default();
    let sizes = [0, 3, 200_000, 127, 65_536, MAX_FRAME_BYTES - 100, 1, 131_072, 40];
    let frames: Vec<_> = sizes.iter().enumerate().map(|(i, &len)| envelope(i, len)).collect();
    for frame in &frames {
        writer.queue(frame).expect("queue");
    }
    let mut turns = 0;
    while !writer.is_empty() {
        socket(&mut ws).room = [1, 0, 9_000, 2, 70_000][turns % 5];
        writer.advance(&mut ws).expect("advance");
        assert_eq!(writer.is_blocked(), !writer.is_empty());
        if turns % 7 == 0 {
            peer_sends_pings(&mut ws, 1);
            assert!(matches!(ws.read(), Ok(Message::Ping(_))));
            writer.request_flush();
        }
        turns += 1;
        assert!(turns < 10_000, "the writer must finish");
    }
    assert_eq!(received_frames(&ws), frames.iter().map(encoded).collect::<Vec<_>>());
    let pongs = received(&ws).iter().filter(|m| matches!(m, Message::Pong(_))).count();
    assert!(pongs > 1, "a pong goes between two frames, not into one");
}

#[test]
fn the_stall_time_starts_again_with_each_accepted_byte() {
    const STEP: Duration = Duration::from_millis(40);
    let mut ws = session();
    let mut writer = SessionWriter::default();
    assert_eq!(writer.stalled_for(), Duration::ZERO);
    writer.queue(&envelope(1, 1_000)).expect("queue");
    writer.advance(&mut ws).expect("advance");
    sleep(STEP);
    writer.advance(&mut ws).expect("advance");
    let stalled = writer.stalled_for();
    assert!(stalled >= STEP, "a try without an accepted byte is not progress");

    socket(&mut ws).room = 1;
    writer.advance(&mut ws).expect("advance");
    assert!(writer.is_blocked());
    assert!(writer.stalled_for() < stalled, "one accepted byte is progress");

    socket(&mut ws).room = usize::MAX;
    writer.advance(&mut ws).expect("advance");
    assert!(writer.is_empty() && !writer.is_blocked());
    assert_eq!(writer.stalled_for(), Duration::ZERO);
}

#[test]
fn an_ending_session_completes_only_the_frame_that_started() {
    let mut ws = session();
    let mut writer = SessionWriter::default();
    let (started, dropped, last) = (envelope(1, 200_000), envelope(2, 10), envelope(3, 10));
    writer.queue(&started).expect("queue");
    writer.queue(&dropped).expect("queue");
    socket(&mut ws).room = 100;
    writer.advance(&mut ws).expect("advance");

    writer.drop_waiting();
    assert!(!writer.is_empty(), "the started frame must stay");
    writer.queue(&last).expect("queue");
    socket(&mut ws).room = usize::MAX;
    writer.advance(&mut ws).expect("advance");
    assert_eq!(received_frames(&ws), vec![encoded(&started), encoded(&last)]);
}

#[test]
fn pings_of_a_peer_that_does_not_read_cannot_fill_the_memory() {
    let mut ws = session();
    let mut writer = SessionWriter::default();
    let frame = envelope(1, 1_000);
    writer.queue(&frame).expect("queue");
    writer.advance(&mut ws).expect("advance");
    let more_than_fits = MAX_WAITING_SOCKET_BYTES / 127 + 1_000;
    peer_sends_pings(&mut ws, more_than_fits);
    for _ in 0..more_than_fits {
        assert!(matches!(ws.read(), Ok(Message::Ping(_))));
    }
    socket(&mut ws).room = usize::MAX;
    writer.request_flush();
    writer.advance(&mut ws).expect("advance");
    assert!(ws.get_ref().inner().sent.len() <= MAX_WAITING_SOCKET_BYTES);
    assert_eq!(received_frames(&ws), vec![encoded(&frame)]);
}

#[test]
fn sync_direct_desktop_writer_rechecks_a_grant_waiting_behind_a_blocked_frame() {
    use horizon_sync_protocol::{DirectDesktopOutcome, DirectDesktopReply};
    let mut ws = session();
    let mut writer = SessionWriter::default();
    let first = envelope(1, 32);
    let last = envelope(3, 32);
    let grant = env_of(EnvelopePayload::DirectDesktopReply(DirectDesktopReply {
        request_id: 2,
        outcome: DirectDesktopOutcome::Ready as i32,
        ..Default::default()
    }));
    for item in [&first, &grant, &last] {
        writer.queue(item).expect("queue");
    }
    socket(&mut ws).room = 3;
    writer.advance_checked(&mut ws, |_| true).expect("blocked write");
    assert!(writer.is_blocked());
    socket(&mut ws).room = usize::MAX;
    writer.advance_checked(&mut ws, |_| false).expect("resume after revoke");
    assert_eq!(received_frames(&ws), vec![encoded(&first), encoded(&last)]);
}

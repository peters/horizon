//! Event-driven WebSocket polling via `mio::Poll` and `mio::Waker`.
//!
//! Keeps sync publisher and subscriber loops asleep when idle while waking
//! immediately on either socket readability or local state changes (queued
//! inputs, PTY output, catalog updates, or shutdown).

use std::io::{self, ErrorKind};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Error as WsErr, Message, WebSocket};

/// Apply standard sync TCP nodelay, handshake timeouts, and keepalive settings.
pub(super) fn configure_sync_tcp(stream: &TcpStream, timeout: Duration) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let ka = TcpKeepalive::new()
        .with_time(Duration::from_secs(15))
        .with_interval(Duration::from_secs(5));
    let _ = SockRef::from(stream).set_tcp_keepalive(&ka);
}

/// Bounded WebSocket frame configuration shared by sync publisher and subscriber sockets.
pub(super) fn ws_client_config(max_frame_bytes: usize) -> WebSocketConfig {
    let cap = max_frame_bytes.saturating_add(4_096);
    let mut cfg = WebSocketConfig::default();
    (cfg.max_message_size, cfg.max_frame_size) = (Some(cap), Some(cap));
    cfg
}

const SOCK_TOKEN: mio::Token = mio::Token(0);
const WAKE_TOKEN: mio::Token = mio::Token(1);

/// Thread-safe holder for the active session's [`mio::Waker`].
#[derive(Default)]
pub(crate) struct WsWakeSlot(Mutex<Option<Arc<mio::Waker>>>);

impl WsWakeSlot {
    pub(crate) fn attach(&self, waker: Arc<mio::Waker>) -> WsWakeGuard<'_> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
        WsWakeGuard(self)
    }

    pub(crate) fn clear(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub(crate) fn wake(&self) {
        let waker = self.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(w) = waker {
            let _ = w.wake();
        }
    }
}

/// Clears a [`WsWakeSlot`] when the owning WebSocket session exits.
pub(crate) struct WsWakeGuard<'a>(&'a WsWakeSlot);

impl Drop for WsWakeGuard<'_> {
    fn drop(&mut self) {
        self.0.clear();
    }
}

/// What one [`WsPoll::read`] found.
#[derive(Debug, PartialEq)]
pub(crate) enum WsRead {
    Message(Message),
    /// No message is complete, and the socket has no more bytes. `part_arrived` tells that this
    /// read took bytes of a message that is not complete.
    Empty {
        part_arrived: bool,
    },
    /// The peer closed the connection, or the connection failed.
    Ended,
}

/// Polls a WebSocket's underlying TCP socket alongside a [`mio::Waker`].
pub(crate) struct WsPoll {
    poll: mio::Poll,
    events: mio::Events,
    waker: Arc<mio::Waker>,
    _mio_stream: mio::net::TcpStream,
}

impl WsPoll {
    pub(crate) fn new(ws: &WebSocket<TcpStream>) -> io::Result<Self> {
        let poll = mio::Poll::new()?;
        let waker = Arc::new(mio::Waker::new(poll.registry(), WAKE_TOKEN)?);
        let cloned = ws.get_ref().try_clone()?;
        let mut mio_stream = mio::net::TcpStream::from_std(cloned);
        poll.registry()
            .register(&mut mio_stream, SOCK_TOKEN, mio::Interest::READABLE)?;
        Ok(Self {
            poll,
            events: mio::Events::with_capacity(8),
            waker,
            _mio_stream: mio_stream,
        })
    }

    pub(crate) fn waker(&self) -> Arc<mio::Waker> {
        Arc::clone(&self.waker)
    }

    pub(crate) fn prepare_read(ws: &WebSocket<TcpStream>) {
        let _ = ws.get_ref().set_nonblocking(true);
    }

    /// Reads the next message and never waits for bytes.
    ///
    /// The peek only sets `part_arrived`. The read always follows, because the WebSocket can hold
    /// a complete message in its own buffer while the socket is empty. A read reports an empty
    /// socket only after it took all bytes, so a byte that the peek saw counts one time. An error
    /// of the peek is no sign of life: the read reports the end of the connection.
    pub(crate) fn read(ws: &mut WebSocket<TcpStream>) -> WsRead {
        Self::prepare_read(ws);
        let part_arrived = ws.get_ref().peek(&mut [0]).is_ok_and(|count| count > 0);
        match ws.read() {
            Ok(message) => WsRead::Message(message),
            Err(WsErr::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                WsRead::Empty { part_arrived }
            }
            Err(_) => WsRead::Ended,
        }
    }

    pub(crate) fn restore_blocking(ws: &WebSocket<TcpStream>) {
        let _ = ws.get_ref().set_nonblocking(false);
    }

    pub(crate) fn wait(&mut self, timeout: Option<Duration>) {
        let _ = self.poll.poll(&mut self.events, timeout);
    }
}

/// The peer of a WebSocket in a test, which sends one message in parts.
#[cfg(test)]
pub(crate) mod parts {
    use std::io::Write as _;
    use std::net::TcpStream;
    use std::time::{Duration, Instant};

    use horizon_sync_protocol::{EnvelopePayload, SyncEnvelope, encode_envelope};
    use tungstenite::WebSocket;

    /// The bytes that a hub writes for `payload`, which must be short.
    pub(crate) fn hub_frame(payload: EnvelopePayload) -> Vec<u8> {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
        let len = u8::try_from(bytes.len()).expect("a short message");
        assert!(len < 126, "a longer message has another header");
        [&[0x82, len], bytes.as_slice()].concat()
    }

    /// Writes `bytes` and waits until the empty socket of `ws` holds all of them.
    pub(crate) fn deliver(peer: &mut TcpStream, ws: &WebSocket<TcpStream>, bytes: &[u8]) {
        peer.write_all(bytes).expect("write");
        let socket = ws.get_ref();
        socket.set_nonblocking(false).expect("blocking");
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut held = vec![0; bytes.len()];
        while socket.peek(&mut held).expect("bytes") < bytes.len() {
            assert!(Instant::now() < deadline, "the bytes did not arrive");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tungstenite::protocol::Role;
    use tungstenite::{Message, WebSocket};

    use super::parts::deliver;
    use super::{SOCK_TOKEN, WAKE_TOKEN, WsPoll, WsRead, WsWakeSlot};

    /// Two complete messages of a hub.
    const FIRST: [u8; 6] = [0x82, 4, 1, 2, 3, 4];
    const SECOND: [u8; 4] = [0x82, 2, 5, 6];
    const NOTHING: WsRead = WsRead::Empty { part_arrived: false };
    const PART: WsRead = WsRead::Empty { part_arrived: true };

    fn message(bytes: &'static [u8]) -> WsRead {
        WsRead::Message(Message::Binary(bytes.into()))
    }

    fn client_and_hub() -> (WebSocket<TcpStream>, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let (hub, _) = listener.accept().expect("accept");
        hub.set_nodelay(true).expect("nodelay");
        (WebSocket::from_raw_socket(client, Role::Client, None), hub)
    }

    #[test]
    fn sync_part_of_a_message_counts_one_time() {
        let (mut client, mut hub) = client_and_hub();
        // The header, then two parts of the content.
        for part in [&FIRST[..1], &FIRST[1..3], &FIRST[3..5]] {
            deliver(&mut hub, &client, part);
            assert_eq!(WsPoll::read(&mut client), PART);
            for _ in 0..3 {
                assert_eq!(
                    WsPoll::read(&mut client),
                    NOTHING,
                    "the same bytes must not count again"
                );
            }
        }
        deliver(&mut hub, &client, &FIRST[5..]);
        assert_eq!(WsPoll::read(&mut client), message(&FIRST[2..]));
        assert_eq!(WsPoll::read(&mut client), NOTHING);
    }

    #[test]
    fn sync_message_in_the_buffer_is_read_while_the_socket_is_empty() {
        let (mut client, mut hub) = client_and_hub();
        deliver(&mut hub, &client, &[&FIRST[..], &SECOND, &FIRST[..3]].concat());
        assert_eq!(WsPoll::read(&mut client), message(&FIRST[2..]));
        // The first read took all bytes, so the second message is only in the WebSocket.
        let peeked = client.get_ref().peek(&mut [0]).map_err(|e| e.kind());
        assert_eq!(peeked, Err(ErrorKind::WouldBlock));
        assert_eq!(WsPoll::read(&mut client), message(&SECOND[2..]));
        assert_eq!(
            WsPoll::read(&mut client),
            NOTHING,
            "these bytes came with the first message"
        );
        deliver(&mut hub, &client, &FIRST[3..]);
        assert_eq!(WsPoll::read(&mut client), message(&FIRST[2..]));
    }

    #[test]
    fn sync_read_without_bytes_does_not_wait() {
        let (mut client, _hub) = client_and_hub();
        // The state after a write: the socket blocks, and a read waits for the read timeout.
        client.get_ref().set_nonblocking(false).expect("blocking");
        client
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let started = Instant::now();
        assert_eq!(WsPoll::read(&mut client), NOTHING);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "waited {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn sync_end_of_a_connection_is_no_sign_of_life() {
        for reset in [false, true] {
            let (mut client, mut hub) = client_and_hub();
            deliver(&mut hub, &client, &FIRST[..3]);
            assert_eq!(WsPoll::read(&mut client), PART);
            if reset {
                socket2::SockRef::from(&hub)
                    .set_linger(Some(Duration::ZERO))
                    .expect("linger");
            }
            drop(hub);
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match WsPoll::read(&mut client) {
                    WsRead::Ended => break,
                    other => assert_eq!(other, NOTHING, "reset: {reset}"),
                }
                assert!(Instant::now() < deadline, "the end was not seen, reset: {reset}");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    #[test]
    fn wake_slot_wakes_poll_immediately_and_clears_on_guard_drop() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let client = TcpStream::connect(addr).expect("connect");
        let (_server, _) = listener.accept().expect("accept");

        let poll = mio::Poll::new().expect("poll");
        let waker = Arc::new(mio::Waker::new(poll.registry(), WAKE_TOKEN).expect("waker"));
        let mut mio_stream = mio::net::TcpStream::from_std(client);
        poll.registry()
            .register(&mut mio_stream, SOCK_TOKEN, mio::Interest::READABLE)
            .expect("register");

        let slot = WsWakeSlot::default();
        let guard = slot.attach(waker);

        let mut ws_poll = WsPoll {
            poll,
            events: mio::Events::with_capacity(8),
            waker: Arc::new(mio::Waker::new(mio::Poll::new().expect("p").registry(), WAKE_TOKEN).expect("w")),
            _mio_stream: mio_stream,
        };

        // Pre-signal the wake slot before wait: poll must return immediately instead of blocking 2 s.
        slot.wake();
        let started = Instant::now();
        ws_poll.wait(Some(Duration::from_secs(2)));
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "poll did not wake promptly on WsWakeSlot::wake: {:?}",
            started.elapsed()
        );

        drop(guard);
        // After guard drop, wake is a safe no-op.
        slot.wake();
    }

    #[test]
    fn socket_readability_wakes_poll_promptly() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let client = TcpStream::connect(addr).expect("connect");
        let (mut server, _) = listener.accept().expect("accept");

        let poll = mio::Poll::new().expect("poll");
        let waker = Arc::new(mio::Waker::new(poll.registry(), WAKE_TOKEN).expect("waker"));
        let mut mio_stream = mio::net::TcpStream::from_std(client);
        poll.registry()
            .register(&mut mio_stream, SOCK_TOKEN, mio::Interest::READABLE)
            .expect("register");
        let mut ws_poll = WsPoll {
            poll,
            events: mio::Events::with_capacity(8),
            waker,
            _mio_stream: mio_stream,
        };

        server.write_all(b"x").expect("write");
        let started = Instant::now();
        ws_poll.wait(Some(Duration::from_secs(2)));
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "poll did not wake promptly on socket bytes: {:?}",
            started.elapsed()
        );
    }
}

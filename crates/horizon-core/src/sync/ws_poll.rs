//! Event-driven WebSocket polling via `mio::Poll` and `mio::Waker`.
//!
//! Keeps sync publisher and subscriber loops asleep when idle while waking
//! immediately on either socket readability or local state changes (queued
//! inputs, PTY output, catalog updates, or shutdown).

use std::io;
use std::net::TcpStream;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use tungstenite::WebSocket;
use tungstenite::protocol::WebSocketConfig;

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

    pub(crate) fn restore_blocking(ws: &WebSocket<TcpStream>) {
        let _ = ws.get_ref().set_nonblocking(false);
    }

    pub(crate) fn wait(&mut self, timeout: Option<Duration>) {
        let _ = self.poll.poll(&mut self.events, timeout);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{SOCK_TOKEN, WAKE_TOKEN, WsPoll, WsWakeSlot};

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

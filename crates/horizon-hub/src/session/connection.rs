//! One connection of a session: the handshake, the loop that writes and reads,
//! and the end. The loop never waits for the peer in a write.

use std::net::{Shutdown, TcpStream};
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{DeviceRole, EnvelopePayload, Hello, Ping, decode_hello_frame};
use socket2::{SockRef, TcpKeepalive};
use tungstenite::Message;

use super::outbound::collect_outbound_step;
use super::writer::{CountedStream, SessionSocket, SessionWriter, fatal_error, refuse, session_config, would_block};
use super::{
    SessionEnd, SessionFlow, env_of, handle_inbound_binary, has_outbound_pending, register_session,
    touch_session_device, unregister_session,
};
use crate::auth::UpgradeCallback;
use crate::server::SharedHub;
use crate::{DeviceInfo, Result, unix_now_ms};

const POLL_READ_TIMEOUT: Duration = Duration::from_millis(15);
/// A session that ends waits at most this time for a peer that does not read.
const LAST_WRITE_LIMIT: Duration = Duration::from_millis(250);
/// Data that the kernel holds for a client before it sends it. An urgent message waits behind it.
#[cfg(target_os = "linux")]
const UNSENT_LIMIT: u32 = 32 * 1024;
const CONN_SOCK_TOKEN: mio::Token = mio::Token(0);
const CONN_WAKE_TOKEN: mio::Token = mio::Token(1);

struct ConnCtx<'a> {
    ws: SessionSocket,
    writer: SessionWriter,
    poll: mio::Poll,
    events: mio::Events,
    _mio_stream: mio::net::TcpStream,
    shared: &'a Arc<SharedHub>,
    conn_id: u64,
    disconnect: Arc<AtomicBool>,
    stop: &'a AtomicBool,
    ping_iv: Duration,
    silence_to: Duration,
    write_stall_to: Duration,
    last_rx: Instant,
    last_ping: Instant,
    ping_seq: u64,
    /// Why the loop ended. `unregister_session` keeps an earlier cause that the hub gave the slot.
    end: SessionEnd,
}

pub(crate) fn run_socket(stream: TcpStream, shared: &Arc<SharedHub>, stop: &AtomicBool) {
    let Some(mut ctx) = open_session(stream, shared, stop) else {
        return;
    };
    let last_frame = ctx.io_loop();
    unregister_session(shared, ctx.conn_id, ctx.end);
    ctx.finish(last_frame);
}

/// The handshake uses a blocking socket. From the result on, the socket never blocks.
fn open_session<'a>(mut stream: TcpStream, shared: &'a Arc<SharedHub>, stop: &'a AtomicBool) -> Option<ConnCtx<'a>> {
    let (hello_to, ping_iv, silence_to, write_stall_to) = {
        let st = shared.lock();
        (
            st.config.hello_timeout,
            st.config.ping_interval,
            st.config.silence_timeout,
            st.config.write_stall_timeout,
        )
    };
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(hello_to));
    let _ = stream.set_write_timeout(Some(hello_to));
    let ka = TcpKeepalive::new()
        .with_time(Duration::from_secs(15))
        .with_interval(Duration::from_secs(5));
    let _ = SockRef::from(&stream).set_tcp_keepalive(&ka);

    if crate::probe::try_serve_probe(&mut stream, shared.as_ref(), hello_to) {
        return None;
    }

    let peer_ip = stream.peer_addr().ok().map(|a| a.ip());
    let mut auth_dev = None;
    let cb = UpgradeCallback {
        shared: shared.as_ref(),
        peer_ip,
        authenticated: &mut auth_dev,
    };
    let mut ws = tungstenite::accept_hdr_with_config(CountedStream::new(stream), cb, Some(session_config())).ok()?;
    let auth = auth_dev?;
    let hello = read_verified_hello(&mut ws, &auth.info)?;
    if hello.node_id.is_empty() {
        limit_unsent_data(ws.get_ref().inner());
    }

    let poll = mio::Poll::new().ok()?;
    let waker = mio::Waker::new(poll.registry(), CONN_WAKE_TOKEN).map(Arc::new).ok()?;
    let mut mio_stream = mio::net::TcpStream::from_std(ws.get_ref().inner().try_clone().ok()?);
    let interest = mio::Interest::READABLE | mio::Interest::WRITABLE;
    poll.registry()
        .register(&mut mio_stream, CONN_SOCK_TOKEN, interest)
        .ok()?;

    let disconnect = Arc::new(AtomicBool::new(false));
    let conn_id = register_session(shared, &auth, &hello, Arc::clone(&disconnect), waker, &mut ws)?;
    if ws.get_ref().inner().set_nonblocking(true).is_err() {
        unregister_session(shared, conn_id, SessionEnd::ConnectionLost);
        return None;
    }
    Some(ConnCtx {
        ws,
        writer: SessionWriter::default(),
        poll,
        events: mio::Events::with_capacity(8),
        _mio_stream: mio_stream,
        shared,
        conn_id,
        disconnect,
        stop,
        ping_iv,
        silence_to,
        write_stall_to,
        last_rx: Instant::now(),
        last_ping: Instant::now(),
        ping_seq: 0,
        end: SessionEnd::HubStopped,
    })
}

/// Keeps the data that waits for a slow link in the queues of the hub, where an urgent message
/// can pass it. The socket works without the limit, but then the send buffer holds more.
#[cfg(target_os = "linux")]
fn limit_unsent_data(stream: &TcpStream) {
    if let Err(error) = SockRef::from(stream).set_tcp_notsent_lowat(UNSENT_LIMIT) {
        tracing::debug!(%error, "the system refused the limit for unsent data");
    }
}

#[cfg(not(target_os = "linux"))]
fn limit_unsent_data(_stream: &TcpStream) {}

impl ConnCtx<'_> {
    fn io_loop(&mut self) -> Option<EnvelopePayload> {
        while !self.stop.load(Ordering::Acquire) && !self.disconnect.load(Ordering::Acquire) {
            if let ControlFlow::Break(last_frame) = self.turn() {
                return last_frame;
            }
        }
        None
    }

    /// Writes what the socket accepts, reads what arrived, and waits when neither is possible.
    fn turn(&mut self) -> SessionFlow {
        // A large frame can arrive for longer than the limit, and a complete one can wait for its turn.
        let last_sign_of_life = self.last_rx.max(self.ws.get_ref().last_arrival());
        if last_sign_of_life.elapsed() >= self.silence_to {
            return self.break_with(SessionEnd::Silent, None);
        }
        // The next step stays in the bounded queues of the slot until nothing waits here.
        if self.writer.is_empty() && self.queue_next_step().is_err() {
            return self.break_with(SessionEnd::InternalError, None);
        }
        let had_output = !self.writer.is_empty();
        let permits_direct = |payload: &EnvelopePayload| {
            self.shared
                .lock()
                .direct_desktops
                .permits_queued(self.conn_id, Some(payload))
        };
        if self.writer.advance_checked(&mut self.ws, permits_direct).is_err() {
            return self.break_with(SessionEnd::ConnectionLost, None);
        }
        if self.writer.stalled_for() >= self.write_stall_to {
            return self.break_with(SessionEnd::WriteStalled, None);
        }
        let no_more_input = self.read_available()?;
        let idle = || !had_output && self.writer.is_empty() && !has_outbound_pending(self.shared, self.conn_id);
        if no_more_input && (self.writer.is_blocked() || idle()) {
            let _ = self.poll.poll(&mut self.events, Some(POLL_READ_TIMEOUT));
        }
        ControlFlow::Continue(())
    }

    fn break_with<T>(&mut self, cause: SessionEnd, last_frame: Option<EnvelopePayload>) -> SessionFlow<T> {
        self.end = cause;
        ControlFlow::Break(last_frame)
    }

    fn queue_next_step(&mut self) -> Result {
        if self.last_ping.elapsed() >= self.ping_iv {
            (self.ping_seq, self.last_ping) = (self.ping_seq.saturating_add(1), Instant::now());
            self.writer.queue(&env_of(EnvelopePayload::Ping(Ping {
                seq: self.ping_seq,
                sent_at_ms: unix_now_ms(),
                node_health: None,
            })))?;
        }
        for env in collect_outbound_step(self.shared, self.conn_id)? {
            self.writer.queue(&env)?;
        }
        Ok(())
    }

    /// Handles a limited number of messages. The result is `true` when no more input is there.
    fn read_available(&mut self) -> SessionFlow<bool> {
        for _ in 0..16 {
            let message = match self.ws.read() {
                Ok(message) => message,
                Err(tungstenite::Error::Io(ref e)) if would_block(e) => return ControlFlow::Continue(true),
                Err(_) => return self.break_with(SessionEnd::ConnectionLost, None),
            };
            match message {
                Message::Binary(bytes) => {
                    self.last_rx = Instant::now();
                    if let ControlFlow::Break(last_frame) = handle_inbound_binary(self.shared, self.conn_id, &bytes) {
                        return self.break_with(SessionEnd::Refused, last_frame);
                    }
                }
                Message::Ping(_) => {
                    self.last_rx = Instant::now();
                    touch_session_device(self.shared, self.conn_id);
                    self.writer.request_flush();
                }
                Message::Pong(_) => {
                    self.last_rx = Instant::now();
                    touch_session_device(self.shared, self.conn_id);
                }
                Message::Text(_) => {
                    let error = fatal_error("binary_required", "text WebSocket frames are not permitted");
                    return self.break_with(SessionEnd::Refused, Some(error));
                }
                Message::Frame(_) => {}
                Message::Close(_) => return self.break_with(SessionEnd::ClosedByPeer, None),
            }
        }
        ControlFlow::Continue(false)
    }

    /// Completes a frame that started, sends the last frame and closes, all in one short limit.
    fn finish(&mut self, last_frame: Option<EnvelopePayload>) {
        let deadline = Instant::now() + LAST_WRITE_LIMIT;
        self.writer.drop_waiting();
        if let Some(payload) = last_frame {
            let _ = self.writer.queue(&env_of(payload));
        }
        let mut closing = false;
        while self.writer.advance(&mut self.ws).is_ok() {
            if self.writer.is_empty() {
                if closing {
                    break;
                }
                closing = true;
                let _ = self.ws.close(None);
                self.writer.request_flush();
                continue;
            }
            let rest = deadline.saturating_duration_since(Instant::now());
            if rest.is_zero() {
                break;
            }
            let _ = self.poll.poll(&mut self.events, Some(rest.min(POLL_READ_TIMEOUT)));
        }
        let _ = self.ws.get_ref().inner().shutdown(Shutdown::Both);
    }
}

fn read_verified_hello(ws: &mut SessionSocket, dev: &DeviceInfo) -> Option<Hello> {
    let Message::Binary(bytes) = ws.read().ok()? else {
        refuse(ws, "binary_required", "expected binary Hello frame");
        return None;
    };
    let hello = match decode_hello_frame(&bytes) {
        Ok(h) => h,
        Err(err) => {
            refuse(ws, "invalid_hello", &err.to_string());
            return None;
        }
    };
    let node_ok = hello.node_id == dev.node_id
        || (dev.role == DeviceRole::Full && !dev.node_id.is_empty() && hello.node_id.is_empty());
    if DeviceRole::try_from(hello.role).ok() != Some(dev.role) || hello.device_id != dev.device_id || !node_ok {
        refuse(
            ws,
            "identity_mismatch",
            "Hello device_id, node_id, or role violates token grant",
        );
        return None;
    }
    Some(hello)
}

#[cfg(test)]
mod tests;

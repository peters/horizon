//! The write side of a hub session. The socket never blocks the session thread:
//! the bytes that the peer cannot take yet wait here, and the loop goes on.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{EnvelopePayload, MAX_FRAME_BYTES, ProtocolError, SyncEnvelope, encode_envelope};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

use super::env_of;
use crate::{Result, ws_transport_config};

pub(super) type SessionSocket = WebSocket<CountedStream<TcpStream>>;

/// Bytes that can wait in the socket of a session: one frame of the largest size
/// and the answers to WebSocket pings. A peer that sends pings but never reads
/// cannot make the buffer larger; tungstenite then keeps only the last answer.
const MAX_WAITING_SOCKET_BYTES: usize = 2 * MAX_FRAME_BYTES;

pub(super) fn session_config() -> WebSocketConfig {
    ws_transport_config().max_write_buffer_size(MAX_WAITING_SOCKET_BYTES)
}

/// Counts the bytes that the socket accepts. The count is in the stream because
/// `WebSocket::read` can write too. The stream also sees the bytes of a frame
/// that is not complete, which `WebSocket::read` does not report.
pub(super) struct CountedStream<S> {
    inner: S,
    accepted: u64,
    last_arrival: Instant,
}

impl<S> CountedStream<S> {
    pub(super) fn new(inner: S) -> Self {
        Self {
            inner,
            accepted: 0,
            last_arrival: Instant::now(),
        }
    }

    pub(super) fn inner(&self) -> &S {
        &self.inner
    }

    /// The time when the last bytes of the peer arrived.
    pub(super) fn last_arrival(&self) -> Instant {
        self.last_arrival
    }
}

impl<S: Read> Read for CountedStream<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        if read > 0 {
            self.last_arrival = Instant::now();
        }
        Ok(read)
    }
}

impl<S: Write> Write for CountedStream<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.accepted = self.accepted.wrapping_add(written as u64);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct PendingFrame {
    bytes: Vec<u8>,
    direct: Option<Box<EnvelopePayload>>,
}

/// The frames of a session in their order, and what the socket did with them.
///
/// One frame at a time goes to the `WebSocket`, which keeps the part that the
/// socket did not accept. That frame continues with `flush`; a second `write`
/// of it would put it on the wire twice.
#[derive(Default)]
pub(super) struct SessionWriter {
    frames: VecDeque<PendingFrame>,
    unflushed: bool,
    blocked: Option<Blocked>,
}

struct Blocked {
    accepted: u64,
    since: Instant,
}

impl SessionWriter {
    /// # Errors
    /// Returns a protocol error when the payload is larger than a frame can be.
    pub(super) fn queue(&mut self, envelope: &SyncEnvelope) -> Result {
        let direct = match &envelope.payload {
            Some(p @ (EnvelopePayload::DirectDesktopRequest(_) | EnvelopePayload::DirectDesktopReply(_))) => {
                Some(Box::new(p.clone()))
            }
            _ => None,
        };
        self.frames.push_back(PendingFrame {
            bytes: encode_envelope(envelope)?,
            direct,
        });
        Ok(())
    }

    /// The `WebSocket` has bytes of its own to send, for example a pong.
    pub(super) fn request_flush(&mut self) {
        self.unflushed = true;
    }

    /// Drops the frames that did not start. A frame that started stays, because
    /// the peer cannot read what follows an incomplete frame.
    pub(super) fn drop_waiting(&mut self) {
        self.frames.clear();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.frames.is_empty() && !self.unflushed
    }

    pub(super) fn is_blocked(&self) -> bool {
        self.blocked.is_some()
    }

    /// The time in which the socket accepted no byte although bytes waited. A
    /// peer can read all this time: its system opens the receive window again
    /// only when a large part of the receive queue is empty.
    pub(super) fn stalled_for(&self) -> Duration {
        self.blocked.as_ref().map_or(Duration::ZERO, |b| b.since.elapsed())
    }

    /// Writes until nothing waits or the socket accepts no more. A socket that
    /// accepts no more is not an error.
    ///
    /// # Errors
    /// Returns the error of a socket that failed or closed.
    pub(super) fn advance<S: Read + Write>(&mut self, ws: &mut WebSocket<CountedStream<S>>) -> Result {
        self.advance_checked(ws, |_| false)
    }

    /// Another frame can block the writer after it takes a grant from the control queue.
    pub(super) fn advance_checked<S: Read + Write>(
        &mut self,
        ws: &mut WebSocket<CountedStream<S>>,
        permits_direct: impl Fn(&EnvelopePayload) -> bool,
    ) -> Result {
        loop {
            if self.unflushed {
                if !accepted_all(ws.flush())? {
                    self.note_blocked(ws.get_ref().accepted);
                    return Ok(());
                }
                self.unflushed = false;
            }
            let Some(frame) = self.frames.pop_front() else {
                self.blocked = None;
                return Ok(());
            };
            if frame.direct.as_deref().is_some_and(|p| !permits_direct(p)) {
                continue;
            }
            self.unflushed = true;
            accepted_all(ws.write(Message::Binary(frame.bytes.into())))?;
        }
    }

    fn note_blocked(&mut self, accepted: u64) {
        if self.blocked.as_ref().is_none_or(|b| b.accepted != accepted) {
            self.blocked = Some(Blocked {
                accepted,
                since: Instant::now(),
            });
        }
    }
}

/// `Ok(false)` means that the socket did not accept all bytes yet.
fn accepted_all(result: tungstenite::Result<()>) -> Result<bool> {
    match result {
        Ok(()) => Ok(true),
        Err(tungstenite::Error::Io(e)) if would_block(&e) => Ok(false),
        Err(e) => Err(Box::new(e).into()),
    }
}

pub(super) fn would_block(err: &io::Error) -> bool {
    matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

pub(crate) fn fatal_error(code: &str, message: &str) -> EnvelopePayload {
    EnvelopePayload::Error(ProtocolError {
        code: code.into(),
        message: message.into(),
        fatal: true,
    })
}

/// Refuses a session that is not open yet. The handshake has a blocking socket
/// with its own time limit.
pub(super) fn refuse(ws: &mut SessionSocket, code: &str, message: &str) {
    if let Ok(bytes) = encode_envelope(&env_of(fatal_error(code, message))) {
        let _ = ws.send(Message::Binary(bytes.into()));
    }
    let _ = ws.close(None);
}

#[cfg(test)]
mod tests;

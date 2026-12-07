use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{NETWORK_STREAM_INITIAL_WINDOW_BYTES, NetworkStreamOutcome, ProtocolValidationError};
use thiserror::Error;

use crate::server::SharedHub;

use super::{grant_device_window, local_close_stream};

/// Grant a window update once the local reader has consumed at least 64 KiB.
const WINDOW_CREDIT_THRESHOLD: u32 = 65_536;
/// Also grant when the receive buffer drains to empty after at least 32 KiB.
const WINDOW_CREDIT_MIN_DRAIN: u32 = 32_768;
/// Bounded local-to-hub write buffer per stream (matches one full initial window).
pub(crate) const STREAM_TX_BUFFER_CAP: usize = NETWORK_STREAM_INITIAL_WINDOW_BYTES as usize;

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum NetworkStreamOpenError {
    #[error("no away device is currently sharing a network")]
    NoActiveShare,
    #[error("invalid network stream target: {0}")]
    InvalidTarget(#[from] ProtocolValidationError),
    #[error("target address is outside the shared network ranges")]
    RefusedScope,
    #[error("maximum concurrent network streams reached")]
    StreamLimit,
    #[error("network share ended while opening stream")]
    ShareClosed,
    #[error("device refused stream open: {0:?}")]
    Outcome(NetworkStreamOutcome),
}

struct RxQueue {
    bytes: VecDeque<u8>,
    closed: bool,
    pending_credit: u32,
}

pub(crate) struct StreamRx {
    queue: Mutex<RxQueue>,
    cv: Condvar,
}

impl StreamRx {
    pub(crate) fn new() -> Self {
        Self {
            queue: Mutex::new(RxQueue {
                bytes: VecDeque::new(),
                closed: false,
                pending_credit: 0,
            }),
            cv: Condvar::new(),
        }
    }

    pub(crate) fn push_bytes(&self, data: &[u8]) {
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if q.closed {
            return;
        }
        q.bytes.extend(data);
        self.cv.notify_one();
    }

    pub(crate) fn mark_closed(&self) {
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        q.closed = true;
        self.cv.notify_all();
    }

    fn read_into(&self, dst: &mut [u8], timeout: Option<Duration>) -> io::Result<(usize, u32)> {
        if dst.is_empty() {
            return Ok((0, 0));
        }
        let deadline = timeout.map(|d| Instant::now() + d);
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        while q.bytes.is_empty() && !q.closed {
            if let Some(dl) = deadline {
                let rem = dl.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    return Err(io::Error::new(ErrorKind::TimedOut, "network stream read timed out"));
                }
                let (next, _) = self.cv.wait_timeout(q, rem).unwrap_or_else(PoisonError::into_inner);
                q = next;
            } else {
                q = self.cv.wait(q).unwrap_or_else(PoisonError::into_inner);
            }
        }
        let mut count = 0;
        while count < dst.len() {
            let Some(byte) = q.bytes.pop_front() else {
                break;
            };
            dst[count] = byte;
            count += 1;
        }
        let mut credit = 0u32;
        if count > 0 {
            let added = u32::try_from(count).unwrap_or(u32::MAX);
            q.pending_credit = q.pending_credit.saturating_add(added);
            if !q.closed
                && (q.pending_credit >= WINDOW_CREDIT_THRESHOLD
                    || (q.bytes.is_empty() && q.pending_credit >= WINDOW_CREDIT_MIN_DRAIN))
            {
                credit = std::mem::take(&mut q.pending_credit);
            }
        }
        Ok((count, credit))
    }
}

struct TxQueue {
    bytes: VecDeque<u8>,
    closed: bool,
    local_eof: bool,
    close_after_drain: bool,
}

pub(crate) struct StreamTx {
    queue: Mutex<TxQueue>,
    cv: Condvar,
}

impl StreamTx {
    pub(crate) fn new() -> Self {
        Self {
            queue: Mutex::new(TxQueue {
                bytes: VecDeque::new(),
                closed: false,
                local_eof: false,
                close_after_drain: false,
            }),
            cv: Condvar::new(),
        }
    }

    /// Pop up to `max_bytes` for outbound framing. Returns `(chunk, close_now)` where `close_now`
    /// is `true` only when the stream is closed or all local handles were dropped and buffered
    /// outbound bytes have finished draining.
    pub(crate) fn pop_chunk(&self, max_bytes: usize) -> (Vec<u8>, bool) {
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if q.closed {
            return (Vec::new(), true);
        }
        let take = q.bytes.len().min(max_bytes);
        let mut out = Vec::with_capacity(take);
        for _ in 0..take {
            if let Some(b) = q.bytes.pop_front() {
                out.push(b);
            }
        }
        if take > 0 {
            self.cv.notify_all();
        }
        let close_now = q.close_after_drain && q.bytes.is_empty();
        (out, close_now)
    }

    pub(crate) fn mark_closed(&self) {
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        q.closed = true;
        q.local_eof = true;
        q.close_after_drain = true;
        q.bytes.clear();
        self.cv.notify_all();
    }

    /// Mark local write side closed while keeping the stream open for reads until full close or
    /// drop of the last handle.
    pub(crate) fn mark_local_eof(&self) {
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        q.local_eof = true;
        self.cv.notify_all();
    }

    /// Mark local write side closed and request stream close once buffered bytes finish draining.
    /// Returns `true` if no buffered bytes remain (or the stream is already closed).
    pub(crate) fn mark_close_after_drain(&self) -> bool {
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        q.local_eof = true;
        q.close_after_drain = true;
        self.cv.notify_all();
        q.closed || q.bytes.is_empty()
    }

    fn write_from(&self, src: &[u8], timeout: Option<Duration>) -> io::Result<usize> {
        if src.is_empty() {
            return Ok(0);
        }
        let deadline = timeout.map(|d| Instant::now() + d);
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        while q.bytes.len() >= STREAM_TX_BUFFER_CAP && !q.closed && !q.local_eof {
            if let Some(dl) = deadline {
                let rem = dl.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    return Err(io::Error::new(ErrorKind::TimedOut, "network stream write timed out"));
                }
                let (next, _) = self.cv.wait_timeout(q, rem).unwrap_or_else(PoisonError::into_inner);
                q = next;
            } else {
                q = self.cv.wait(q).unwrap_or_else(PoisonError::into_inner);
            }
        }
        if q.closed || q.local_eof {
            return Err(io::Error::new(ErrorKind::BrokenPipe, "network stream is closed"));
        }
        let space = STREAM_TX_BUFFER_CAP.saturating_sub(q.bytes.len());
        let count = src.len().min(space);
        q.bytes.extend(&src[..count]);
        Ok(count)
    }
}

struct NetworkStreamInner {
    shared: Arc<SharedHub>,
    share_gen: u64,
    stream_id: u64,
    rx: Arc<StreamRx>,
    tx: Arc<StreamTx>,
}

impl Drop for NetworkStreamInner {
    fn drop(&mut self) {
        self.rx.mark_closed();
        let immediate = self.tx.mark_close_after_drain();
        if immediate {
            local_close_stream(&self.shared, self.share_gen, self.stream_id);
        }
    }
}

/// Bidirectional byte stream relayed by the hub through the active sharing away device.
pub struct NetworkStream {
    inner: Arc<NetworkStreamInner>,
    read_timeout: Option<Duration>,
    write_timeout: Option<Duration>,
}

impl NetworkStream {
    pub(crate) fn new(
        shared: Arc<SharedHub>,
        share_gen: u64,
        stream_id: u64,
        rx: Arc<StreamRx>,
        tx: Arc<StreamTx>,
    ) -> Self {
        Self {
            inner: Arc::new(NetworkStreamInner {
                shared,
                share_gen,
                stream_id,
                rx,
                tx,
            }),
            read_timeout: None,
            write_timeout: None,
        }
    }

    #[must_use]
    pub fn stream_id(&self) -> u64 {
        self.inner.stream_id
    }

    /// Create another handle to the same stream so one thread can read while another writes.
    #[must_use]
    pub fn try_clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            read_timeout: self.read_timeout,
            write_timeout: self.write_timeout,
        }
    }

    pub fn set_read_timeout(&mut self, timeout: Option<Duration>) {
        self.read_timeout = timeout;
    }

    pub fn set_write_timeout(&mut self, timeout: Option<Duration>) {
        self.write_timeout = timeout;
    }

    /// Half-close the local write direction while keeping the stream open for device-to-home reads.
    ///
    /// Buffered outbound bytes still drain to the sharing device, and further writes fail with
    /// `BrokenPipe`. Because the wire protocol has no half-close frame (`NetworkStreamClose` closes
    /// both directions), the hub does not send `NetworkStreamClose` after the drain finishes while
    /// a handle stays alive; the stream remains open until the device closes it, [`Self::close`] is
    /// called, the last handle is dropped, or the active share ends.
    pub fn shutdown_write(&self) {
        self.inner.tx.mark_local_eof();
    }

    /// Immediately close the stream in both directions and notify the sharing device.
    pub fn close(&self) {
        self.inner.rx.mark_closed();
        self.inner.tx.mark_closed();
        local_close_stream(&self.inner.shared, self.inner.share_gen, self.inner.stream_id);
    }
}

impl Read for NetworkStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (n, credit) = self.inner.rx.read_into(buf, self.read_timeout)?;
        if credit > 0 {
            grant_device_window(&self.inner.shared, self.inner.share_gen, self.inner.stream_id, credit);
        }
        Ok(n)
    }
}

impl Write for NetworkStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.tx.write_from(buf, self.write_timeout)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

//! A stop in the output of a program, exactly between two of its bytes.
//!
//! The event loop of `alacritty_terminal` parses all bytes that one read gives it, so its owner cannot act on the grid
//! between two bytes of one read. [`OutputStop`] names a marker of the program and what to do at its end. The reader of
//! the panel then gives the bytes up to the last byte of the marker, keeps the rest, and runs the action when three
//! things are true: the parser took the marker, the event loop let go of the grid, and no byte after the marker is out.
//!
//! The reader works inside `EventLoop::pty_read`, and it uses these properties of that function:
//!
//! - It offers the free part of one buffer. The offer is shorter after bytes that it did not parse, and has the full
//!   length again after it parsed them. So the length of the offer says whether the parser took the marker. A count of
//!   the reads does not say it, because the function reads again each time that it does not get the lock of the grid.
//! - It lets go of the grid when it returns, and a read that would block makes it return. The first read of the next
//!   call has the grid free, and only the lease of the lock is held.
//! - The poller calls it again only when a source is readable. So one end of a socket pair is readable from a marker
//!   until its action ran and the kept bytes are out.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A sequence of bytes to find in the output of a program, also when its reads split it.
#[derive(Clone, Debug)]
pub struct OutputMarker {
    bytes: Arc<[u8]>,
    /// The first bytes of the marker that the output ended with.
    matched: usize,
}

impl OutputMarker {
    /// The marker `bytes`, or `None` when the first byte is missing or occurs in it again.
    ///
    /// With one such byte, a byte that breaks a match can only start a new one, so the search takes one pass.
    #[must_use]
    pub fn new(bytes: &[u8]) -> Option<Self> {
        let (first, rest) = bytes.split_first()?;
        (!rest.contains(first)).then(|| Self {
            bytes: bytes.into(),
            matched: 0,
        })
    }

    /// Continue the search with the next `output`. Returns the length up to the last byte of the marker, and `None` when
    /// the marker does not end in it. The search goes on after that byte.
    pub fn end_in(&mut self, output: &[u8]) -> Option<usize> {
        let mut at = 0;
        while at < output.len() {
            if self.matched == 0 {
                at += output[at..].iter().position(|byte| *byte == self.bytes[0])?;
            }
            if output[at] != self.bytes[self.matched] {
                self.matched = 0;
                continue;
            }
            self.matched += 1;
            at += 1;
            if self.matched == self.bytes.len() {
                self.matched = 0;
                return Some(at);
            }
        }
        None
    }
}

/// The markers that are on their way through the parser. The reader of the output and the owner of the grid share them.
///
/// A parser can report two different sequences with one event. Only the reader sees the bytes, so the owner of the grid
/// asks here whether a title came from a marker.
#[derive(Clone, Debug, Default)]
pub struct OpenMarkers(Arc<AtomicUsize>);

impl OpenMarkers {
    /// The next bytes for the parser end with a marker.
    pub fn add(&self) {
        self.0.fetch_add(1, Ordering::AcqRel);
    }

    /// The parser reported the content of a marker. Returns whether a marker was open, and closes it.
    #[must_use]
    pub fn take(&self) -> bool {
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |open| open.checked_sub(1))
            .is_ok()
    }

    /// Whether the parser took all markers.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.load(Ordering::Acquire) == 0
    }

    /// Forget the markers that a parser held back when it ended.
    pub fn clear(&self) {
        self.0.store(0, Ordering::Release);
    }
}

/// What a panel does at a marker in the output of its program.
pub struct OutputStop {
    marker: OutputMarker,
    open: OpenMarkers,
    action: Box<dyn FnMut() + Send>,
}

impl OutputStop {
    /// Run `action` after each `marker`. It runs on the thread of the event loop, which holds the lease of the lock of
    /// the grid then, so it must take that lock without a lease.
    ///
    /// The reader adds each marker to `open`, and the owner of the grid takes it when its parser reports it. A marker that
    /// stays open was not a sequence of its own, for example in a synchronized update, and the action does not run.
    pub fn new(marker: OutputMarker, open: OpenMarkers, action: impl FnMut() + Send + 'static) -> Self {
        Self {
            marker,
            open,
            action: Box::new(action),
        }
    }
}

/// Where the reader is with a marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// No marker is open.
    Open,
    /// The marker is with the event loop, whose buffer had `free` bytes left after it.
    Given { free: usize },
    /// The parser took the marker, and the event loop lets go of the grid now.
    Parsed,
}

/// The reader part of an [`OutputStop`].
pub(crate) struct StoppedReader {
    stop: OutputStop,
    phase: Phase,
    /// The bytes after a marker, and how many of them are out.
    kept: Vec<u8>,
    given: usize,
    /// The program ended, and the event loop reads one time more.
    ended: bool,
    wake: Wake,
}

impl StoppedReader {
    /// # Errors
    ///
    /// Returns why the wake of the event loop cannot be made.
    pub(crate) fn new(stop: OutputStop) -> io::Result<Self> {
        Ok(Self {
            stop,
            phase: Phase::Open,
            kept: Vec::new(),
            given: 0,
            ended: false,
            wake: Wake::new()?,
        })
    }

    /// The source that is readable while the event loop must read this reader again.
    pub(crate) fn wake_source(&self) -> &UnixStream {
        &self.wake.watch
    }

    /// Read `output` into `buffer`, and stop at the end of a marker.
    pub(crate) fn read(&mut self, buffer: &mut [u8], output: &mut impl Read) -> io::Result<usize> {
        if self.ended {
            return self.read_last(buffer, output);
        }
        match self.phase {
            Phase::Open => {}
            // The event loop waits for the lock of the grid, and tries it again after this answer.
            Phase::Given { free } if buffer.len() <= free => return Err(io::ErrorKind::WouldBlock.into()),
            Phase::Given { .. } if self.marker_is_parsed() => {
                self.phase = Phase::Parsed;
                return Err(io::ErrorKind::WouldBlock.into());
            }
            Phase::Given { .. } => self.phase = Phase::Open,
            Phase::Parsed => self.act(),
        }
        let is_kept = self.given < self.kept.len();
        let got = if is_kept {
            self.take_kept(buffer)
        } else {
            self.rest();
            output.read(buffer)?
        };
        let Some(end) = self.stop.marker.end_in(&buffer[..got]) else {
            return Ok(got);
        };
        if !self.wake.raise() {
            self.stop.open.add();
            self.pass(&buffer[end..got]);
            return Ok(got);
        }
        if is_kept {
            self.given -= got - end;
        } else {
            self.kept.extend_from_slice(&buffer[end..got]);
        }
        self.stop.open.add();
        self.phase = Phase::Given {
            free: buffer.len() - end,
        };
        Ok(end)
    }

    /// The program ended. The event loop holds no lock now and reads one time more, so an open marker gets its action
    /// here, and the reader stops at no other marker.
    pub(crate) fn end(&mut self) {
        let waits = match self.phase {
            Phase::Open => false,
            Phase::Given { .. } => self.marker_is_parsed(),
            Phase::Parsed => true,
        };
        if waits {
            self.act();
        }
        self.ended = true;
    }

    /// Give the kept bytes and the output after them in one read, because the event loop can end after it.
    fn read_last(&mut self, buffer: &mut [u8], output: &mut impl Read) -> io::Result<usize> {
        let mut got = self.take_kept(buffer);
        if got == 0 {
            got = output.read(buffer)?;
        } else {
            while got < buffer.len() {
                match output.read(&mut buffer[got..]) {
                    Ok(0) => break,
                    Ok(more) => got += more,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        }
        self.pass(&buffer[..got]);
        Ok(got)
    }

    /// Give `output` to the parser without a stop. Its markers are still markers.
    fn pass(&mut self, mut output: &[u8]) {
        while let Some(end) = self.stop.marker.end_in(output) {
            self.stop.open.add();
            output = &output[end..];
        }
    }

    fn marker_is_parsed(&self) -> bool {
        self.stop.open.is_empty()
    }

    fn act(&mut self) {
        self.phase = Phase::Open;
        (self.stop.action)();
    }

    fn take_kept(&mut self, buffer: &mut [u8]) -> usize {
        let left = &self.kept[self.given..];
        let take = left.len().min(buffer.len());
        buffer[..take].copy_from_slice(&left[..take]);
        self.given += take;
        take
    }

    /// Nothing waits any more, so the event loop needs no wake.
    fn rest(&mut self) {
        self.kept = Vec::new();
        self.given = 0;
        self.wake.lower();
    }
}

/// A source that is readable on request, so that the event loop reads without new output.
struct Wake {
    signal: UnixStream,
    watch: UnixStream,
    raised: bool,
}

impl Wake {
    fn new() -> io::Result<Self> {
        let (signal, watch) = UnixStream::pair()?;
        signal.set_nonblocking(true)?;
        watch.set_nonblocking(true)?;
        Ok(Self {
            signal,
            watch,
            raised: false,
        })
    }

    /// Make the source readable. Returns whether it is.
    fn raise(&mut self) -> bool {
        self.raised = self.raised || self.signal.write(&[0]).is_ok_and(|written| written == 1);
        self.raised
    }

    fn lower(&mut self) {
        if self.raised && self.watch.read(&mut [0]).is_ok() {
            self.raised = false;
        }
    }
}

#[cfg(test)]
mod tests;

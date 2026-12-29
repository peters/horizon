//! One authenticated connection owns exactly one native capture. The listener
//! never starts the adapter after an invitation or an unauthenticated request.
use rustix::event::{PollFd, PollFlags};
use std::io;
use std::process::{Child, ChildStdin};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::super::{Bridge, Frame, Frames, Grant, Peer, frames, invalid, mode};
use crate::{
    CONSENT_LIMIT,
    adapter::{self, Adapter},
    pipe::Writer,
    protocol::Command,
};

pub(super) struct Setup {
    child: Child,
    start: Instant,
    pub control: bool,
}

impl Setup {
    pub fn start(control: bool) -> io::Result<Self> {
        Ok(Self {
            child: adapter::personal_consent(Some(control))?,
            start: Instant::now(),
            control,
        })
    }

    pub fn ready(&mut self) -> io::Result<bool> {
        use std::io::Read;
        if self.start.elapsed() >= CONSENT_LIMIT {
            return Err(invalid());
        }
        let Some(status) = self.child.try_wait()? else {
            return Ok(false);
        };
        let mut reply = Vec::new();
        self.child
            .stdout
            .take()
            .ok_or_else(invalid)?
            .take(20)
            .read_to_end(&mut reply)?;
        if status.success() && reply == format!("READY {}\n", mode(self.control)).as_bytes() {
            Ok(true)
        } else {
            Err(invalid())
        }
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn forget() -> io::Result<()> {
    let mut child = adapter::personal_consent(None)?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if let Some(status) = child.try_wait()? {
            return if status.success() { Ok(()) } else { Err(invalid()) };
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(io::ErrorKind::TimedOut.into())
}

pub(super) struct Live {
    pub device: String,
    grant: Grant,
    bridge: Arc<Bridge>,
    start: Instant,
    stopped: Arc<AtomicBool>,
    ready: bool,
    pauses: u8,
    native: Option<Writer<ChildStdin>>,
    // Drop the receiver and the adapter before waiting for a blocked producer.
    frames: Option<Frames>,
    adapter: Option<Adapter>,
    reader: Option<JoinHandle<io::Result<()>>>,
}

impl Live {
    pub fn start(peer: Peer, device: String, control: bool, input: adapter::Source) -> io::Result<Self> {
        let (adapter, commands, source) = input;
        let native = Writer::new(commands, Duration::from_millis(500))?;
        let (tx, frames) = frames::channel()?;
        let bridge = Arc::new(Bridge::new(control));
        let stopped = Arc::new(AtomicBool::new(false));
        let reader = crate::start_capture(&bridge, &stopped, source, tx)?;
        let start = Instant::now();
        Ok(Self {
            device,
            grant: Grant::paired(peer, control, start),
            bridge,
            start,
            stopped,
            ready: false,
            pauses: 0,
            native: Some(native),
            frames: Some(frames),
            adapter: Some(adapter),
            reader: Some(reader),
        })
    }

    pub fn poll<'a>(&'a self, fds: &mut Vec<PollFd<'a>>) {
        if let Some(peer) = &self.grant.peer {
            fds.push(super::super::peer_poll(peer));
        }
        if let Some(rx) = &self.frames
            && self.grant.can_accept_picture()
        {
            fds.push(PollFd::new(&rx.wake, PollFlags::IN));
        }
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    pub fn advance(&mut self) -> io::Result<bool> {
        if self.reader.as_ref().is_none_or(JoinHandle::is_finished)
            || self.adapter.as_mut().ok_or_else(invalid)?.exited()?
            || (!self.ready && self.start.elapsed() >= CONSENT_LIMIT)
        {
            return Err(invalid());
        }
        self.grant.drive(Instant::now())?;
        if self.ready {
            let writer = self.native.as_ref().ok_or_else(invalid)?;
            self.bridge.release_idle(writer, &self.stopped)?;
            let keep = self.grant.commands(self.pauses > 0, |command, line| {
                self.bridge.forward(command, line, writer, &self.stopped)?;
                if command == Command::Rate(0) {
                    self.pauses = self.pauses.checked_add(1).ok_or_else(invalid)?;
                }
                Ok(())
            })?;
            if !keep {
                return Ok(false);
            }
        } else if self.peer()?.read(&mut [0; 1])? != 0 {
            return Err(invalid());
        }
        if self.grant.can_accept_picture() {
            let rx = self.frames.as_mut().ok_or_else(invalid)?;
            let mut fds = [PollFd::new(&rx.wake, PollFlags::IN)];
            super::wait(&mut fds, Duration::ZERO)?;
            if fds[0].revents().contains(PollFlags::IN) {
                let frame = rx.next()?;
                self.publish(frame)?;
            }
        }
        Ok(true)
    }

    fn peer(&mut self) -> io::Result<&mut Peer> {
        self.grant.peer.as_mut().ok_or_else(invalid)
    }
    fn publish(&mut self, frame: Frame) -> io::Result<()> {
        match frame {
            Frame::Ready if !self.ready => {
                let control = self.grant.control;
                self.peer()?.queue(format!("READY {}\n", mode(control)).as_bytes())?;
                self.ready = true;
            }
            Frame::Paused if self.pauses != 0 => {
                self.pauses -= 1;
                self.peer()?.queue(b"PAUSED\n")?;
            }
            Frame::Image {
                video,
                width,
                height,
                bytes,
            } if self.ready => {
                if self.pauses == 0 {
                    self.grant.image(video, width, height, &bytes)?;
                }
            }
            _ => return Err(invalid()),
        }
        self.peer()?.flush()
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        drop(self.grant.peer.take());
        drop(self.frames.take());
        drop(self.native.take());
        drop(self.adapter.take());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

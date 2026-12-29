//! SSH owns the lifetime and can authorize a viewer. Only that viewer's pinned
//! TLS connection can receive a picture or send an input command.
mod control;
mod flow;
mod frames;
mod grant;
pub(crate) mod personal;
mod socket;

use std::collections::VecDeque;
use std::io;
use std::net::SocketAddrV4;
use std::os::fd::AsFd;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use crate::bridge::Bridge;
use crate::pipe::{self, Writer};
use crate::{Access, CONSENT_LIMIT, adapter};

use self::control::{Command, invalid, mode};
use self::frames::{Frame, Frames};
use self::grant::{Grant, LEASE};
use self::socket::Peer;

pub(super) fn run(access: &mut Access, stopped: &Arc<AtomicBool>) -> io::Result<()> {
    let addr = socket::address()?;
    let (mut picker, commands, frames) = adapter::Adapter::start(access, true)?;
    let native = Writer::new(commands, Duration::from_millis(500))?;
    let ssh = Writer::new(io::stdout(), Duration::from_millis(500))?;
    let bridge = Arc::new(Bridge::for_access(access));
    let (tx, mut rx) = frames::channel()?;
    let worker = crate::start_capture(&bridge, stopped, frames, tx)?;
    let mut session = Session::new(addr, &bridge, native, ssh, stopped);
    let start = Instant::now();
    let limit = access.limit();
    let mut watch = Watch {
        limit: access.unwatched_limit(),
        last: start,
    };
    let result = (|| {
        let stdin = io::stdin();
        while !stopped.load(Ordering::Acquire) && start.elapsed() < limit {
            #[cfg(target_os = "linux")]
            access.check()?;
            if worker.is_finished() || picker.exited()? {
                return Err(io::Error::other("desktop sharing ended"));
            }
            if !session.ready && start.elapsed() >= CONSENT_LIMIT {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if watch.abandoned(session.grant.is_some(), Instant::now()) {
                break;
            }
            if !session.step(&stdin, &io::stdout(), &mut rx)? {
                break;
            }
        }
        Ok(())
    })();
    stopped.store(true, Ordering::Release);
    // Drop the receiver before joining a producer blocked on the one-item queue.
    drop(session);
    drop(rx);
    drop(picker);
    let _ = worker.join();
    result
}

struct Watch {
    limit: Option<Duration>,
    last: Instant,
}

impl Watch {
    /// A grant needs a renewal from the Home, so it also ends when the Home disappears.
    fn abandoned(&mut self, granted: bool, now: Instant) -> bool {
        if granted {
            self.last = now;
        }
        self.limit.is_some_and(|limit| now.duration_since(self.last) >= limit)
    }
}

struct Session<'a, N: AsFd, S: AsFd> {
    addr: SocketAddrV4,
    bridge: &'a Bridge,
    native: Writer<N>,
    ssh: Writer<S>,
    stopped: &'a AtomicBool,
    ready: bool,
    partial: Vec<u8>,
    grant: Option<Grant>,
    // A replacement may connect before the native picker acknowledges the old pause.
    // Never let an image or a pause notification cross that boundary.
    barriers: VecDeque<Option<u64>>,
}

fn peer_poll(peer: &Peer) -> PollFd<'_> {
    let flags = if peer.pending() {
        PollFlags::IN | PollFlags::OUT
    } else {
        PollFlags::IN
    };
    PollFd::new(&peer.socket, flags)
}

impl<'a, N: AsFd, S: AsFd> Session<'a, N, S> {
    fn new(addr: SocketAddrV4, bridge: &'a Bridge, native: Writer<N>, ssh: Writer<S>, stopped: &'a AtomicBool) -> Self {
        Self {
            addr,
            bridge,
            native,
            ssh,
            stopped,
            ready: false,
            partial: Vec::new(),
            grant: None,
            barriers: VecDeque::new(),
        }
    }

    fn step(&mut self, input: &impl AsFd, output: &impl AsFd, frames: &mut Frames) -> io::Result<bool> {
        let can_pull = !self.barriers.is_empty() || self.grant.as_ref().is_none_or(Grant::can_accept_picture);
        let (control, picture) = {
            let mut fds = Vec::with_capacity(8);
            fds.push(PollFd::new(input, PollFlags::IN));
            fds.push(PollFd::new(output, PollFlags::empty()));
            fds.push(PollFd::new(
                &frames.wake,
                if can_pull { PollFlags::IN } else { PollFlags::empty() },
            ));
            if let Some(grant) = &self.grant {
                if let Some(peer) = &grant.peer {
                    fds.push(peer_poll(peer));
                }
                if let Some(invitation) = &grant.invitation {
                    if invitation.accepting() {
                        fds.push(PollFd::new(&invitation.listener, PollFlags::IN));
                    }
                    fds.extend(invitation.candidates().iter().map(peer_poll));
                }
            }
            let timeout = Timespec::try_from(pipe::TICK).map_err(|_| invalid())?;
            match poll(&mut fds, Some(&timeout)) {
                Err(Errno::INTR) => return Ok(true),
                Err(e) => return Err(e.into()),
                Ok(_) => {}
            }
            let closed = PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL;
            if fds[..3].iter().any(|fd| fd.revents().intersects(closed)) {
                return Ok(false);
            }
            (
                fds[0].revents().contains(PollFlags::IN),
                fds[2].revents().contains(PollFlags::IN),
            )
        };
        if self.stopped.load(Ordering::Acquire) {
            return Ok(false);
        }
        if self.grant.as_ref().is_some_and(|g| g.expired(Instant::now())) {
            self.close()?;
        }
        if control && !self.control(input)? {
            return Ok(false);
        }
        self.bridge.release_idle(&self.native, self.stopped)?;
        // A failed viewer loses only its own grant. Do not start a new local picker.
        if self.drive_peer().is_err() {
            self.close()?;
        }
        if picture {
            let event = frames.next()?;
            self.publish(event)?;
        }
        Ok(true)
    }

    fn control(&mut self, input: &impl AsFd) -> io::Result<bool> {
        let mut bytes = [0; 512];
        let count = rustix::io::read(input, &mut bytes[..])?;
        if !self.ready {
            return Err(invalid());
        }
        for &byte in &bytes[..count] {
            if byte == b'\n' {
                let cmd = control::parse(&self.partial)?;
                self.partial.clear();
                self.apply(cmd, Instant::now())?;
            } else if self.partial.len() < control::LINE_LIMIT {
                self.partial.push(byte);
            } else {
                return Err(invalid());
            }
        }
        Ok(count != 0)
    }

    fn apply(&mut self, cmd: Command, now: Instant) -> io::Result<()> {
        let text = match cmd {
            Command::Open { id, control, digest } => {
                if self.grant.is_some() || (control && !self.bridge.control) {
                    format!("UNAVAILABLE {id}\n")
                } else if let Ok((grant, reply)) = Grant::new(id, control, self.addr, digest, now) {
                    self.grant = Some(grant);
                    reply
                } else {
                    format!("UNAVAILABLE {id}\n")
                }
            }
            Command::Renew(id) => {
                if let Some(grant) = self.grant.as_mut().filter(|g| g.id == id && !g.expired(now)) {
                    grant.deadline = now + LEASE;
                    format!("RENEWED {id}\n")
                } else {
                    format!("CLOSED {id}\n")
                }
            }
            Command::Close(id) => {
                if self.grant.as_ref().is_some_and(|grant| grant.id == id) {
                    return self.close();
                }
                format!("CLOSED {id}\n")
            }
        };
        self.ssh.send(text.as_bytes(), self.stopped)
    }

    fn drive_peer(&mut self) -> io::Result<()> {
        let Some(grant) = &mut self.grant else { return Ok(()) };
        grant.drive(Instant::now())?;
        let id = grant.id;
        let keep = grant.commands(!self.barriers.is_empty(), |command, line| {
            self.bridge.forward(command, line, &self.native, self.stopped)?;
            if command == crate::protocol::Command::Rate(0) {
                self.barriers.push_back(Some(id));
            }
            Ok(())
        })?;
        if !keep {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        Ok(())
    }

    fn close(&mut self) -> io::Result<()> {
        let Some(grant) = self.grant.take() else { return Ok(()) };
        let id = grant.id;
        let connected = grant.peer.is_some();
        let reset_format = grant.jpeg_only;
        drop(grant);
        if connected {
            self.barriers.push_back(None);
            self.bridge.forward(
                crate::protocol::Command::Rate(0),
                if reset_format {
                    b"rate 0\nformat video\n"
                } else {
                    b"rate 0\n"
                },
                &self.native,
                self.stopped,
            )?;
        }
        self.ssh.send(format!("CLOSED {id}\n").as_bytes(), self.stopped)
    }

    fn publish(&mut self, event: Frame) -> io::Result<()> {
        match event {
            Frame::Ready => {
                if self.ready {
                    return Err(invalid());
                }
                let header = format!("READY {} {}\n", self.bridge.direct_profile(), mode(self.bridge.control));
                self.ssh.send(header.as_bytes(), self.stopped)?;
                self.ready = true;
            }
            Frame::Paused => {
                let owner = self.barriers.pop_front().ok_or_else(invalid)?;
                if let Some(peer) = self
                    .grant
                    .as_mut()
                    .filter(|g| Some(g.id) == owner)
                    .and_then(|g| g.peer.as_mut())
                    && peer.queue(b"PAUSED\n").is_err()
                {
                    self.close()?;
                }
            }
            Frame::Image {
                video,
                width,
                height,
                bytes,
            } => {
                if self.barriers.is_empty()
                    && let Some(grant) = &mut self.grant
                    && grant.image(video, width, height, &bytes).is_err()
                {
                    self.close()?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

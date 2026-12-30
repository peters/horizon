//! All viewers of one approved desktop. They share the capture, and each has its own
//! grant, connection and flow. A viewer that leaves or fails must not stop the others.
use std::io;
use std::net::SocketAddrV4;
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use super::control::{self, Command, invalid, mode};
use super::frames::{Frame, Frames};
use super::grant::{Grant, LEASE};
use super::peer_poll;
use super::socket::{Identity, Invitation};
use super::source::{Source, Wish};
use crate::bridge::Bridge;
use crate::pipe::{self, Writer};
use crate::protocol::Command as Input;

pub(super) const MAX_VIEWERS: usize = 8;
/// A viewer that lost a picture gets a complete one after this time.
const RESYNC: Duration = Duration::from_secs(5);

pub(super) struct Session<'a, N: AsFd, S: AsFd> {
    addr: SocketAddrV4,
    bridge: &'a Bridge,
    native: Writer<N>,
    ssh: Writer<S>,
    stopped: &'a AtomicBool,
    pub ready: bool,
    partial: Vec<u8>,
    pub viewers: Vec<Grant>,
    /// Open only while a grant waits for its viewer.
    pub door: Option<Invitation>,
    source: Source,
    /// A viewer left with a key or a button down.
    release: bool,
}

impl<'a, N: AsFd, S: AsFd> Session<'a, N, S> {
    pub fn new(
        addr: SocketAddrV4,
        bridge: &'a Bridge,
        native: Writer<N>,
        ssh: Writer<S>,
        stopped: &'a AtomicBool,
    ) -> Self {
        Self {
            addr,
            bridge,
            native,
            ssh,
            stopped,
            ready: false,
            partial: Vec::new(),
            viewers: Vec::new(),
            door: None,
            source: Source::default(),
            release: false,
        }
    }

    pub fn watched(&self) -> bool {
        !self.viewers.is_empty()
    }

    pub fn step(&mut self, input: &impl AsFd, output: &impl AsFd, frames: &mut Frames) -> io::Result<bool> {
        let can_pull = self.can_pull(Instant::now());
        let (control, picture) = {
            let mut fds = Vec::with_capacity(16);
            fds.push(PollFd::new(input, PollFlags::IN));
            fds.push(PollFd::new(output, PollFlags::empty()));
            fds.push(PollFd::new(
                &frames.wake,
                if can_pull { PollFlags::IN } else { PollFlags::empty() },
            ));
            fds.extend(self.viewers.iter().filter_map(|v| v.peer.as_ref()).map(peer_poll));
            if let Some(door) = &self.door {
                if door.accepting() {
                    fds.push(PollFd::new(&door.listener, PollFlags::IN));
                }
                fds.extend(door.candidates().iter().map(peer_poll));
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
        let now = Instant::now();
        self.close_where(|viewer| viewer.expired(now))?;
        if control && !self.control(input)? {
            return Ok(false);
        }
        self.bridge.release_idle(&self.native, self.stopped)?;
        self.admit(now)?;
        self.drive_viewers()?;
        if picture {
            let event = frames.next()?;
            self.publish(event)?;
        }
        self.follow(Instant::now())?;
        Ok(true)
    }

    /// Without a viewer that takes the next picture, leave it with the adapter. The adapter
    /// then drops old screens before it encodes them.
    fn can_pull(&self, now: Instant) -> bool {
        if !self.source.settled() {
            return true;
        }
        let fresh = self.source.fresh();
        let mut waiting = self
            .viewers
            .iter()
            .filter(|v| v.plays() && (fresh || v.synced))
            .peekable();
        if waiting.peek().is_none() {
            return true;
        }
        let mut accepted = false;
        for viewer in waiting {
            if viewer.can_accept_picture() {
                accepted = true;
            } else if !viewer.flow.behind(now) {
                return false;
            }
        }
        accepted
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

    pub fn apply(&mut self, cmd: Command, now: Instant) -> io::Result<()> {
        let text = match cmd {
            Command::Open { id, control, digest } => self
                .open(id, control, digest, now)
                .unwrap_or_else(|| format!("UNAVAILABLE {id}\n")),
            Command::Renew(id) => {
                if let Some(viewer) = self.viewers.iter_mut().find(|v| v.id == id && !v.expired(now)) {
                    viewer.deadline = now + LEASE;
                    format!("RENEWED {id}\n")
                } else {
                    format!("CLOSED {id}\n")
                }
            }
            Command::Close(id) => {
                if self.viewers.iter().any(|v| v.id == id) {
                    return self.close_where(|v| v.id == id);
                }
                format!("CLOSED {id}\n")
            }
        };
        self.ssh.send(text.as_bytes(), self.stopped)
    }

    fn open(&mut self, id: u64, control: bool, digest: [u8; 32], now: Instant) -> Option<String> {
        if self.viewers.len() >= MAX_VIEWERS
            || (control && !self.bridge.control)
            || self.viewers.iter().any(|v| v.id == id || v.expects(&digest))
        {
            return None;
        }
        if self.door.is_none() {
            self.door = Some(Invitation::listen(self.addr, &Identity::generate().ok()?).ok()?);
        }
        let fingerprint = self.door.as_ref()?.fingerprint;
        self.viewers.push(Grant::invited(id, control, digest, now));
        Some(control::offer(id, *self.addr.ip(), fingerprint, control))
    }

    fn shut_door(&mut self) {
        if !self.viewers.iter().any(Grant::waits_for_peer) {
            self.door = None;
        }
    }

    fn admit(&mut self, now: Instant) -> io::Result<()> {
        let Some(door) = &mut self.door else { return Ok(()) };
        let viewers = &self.viewers;
        let admitted = door.admit_matching(now, |digest| viewers.iter().position(|v| v.expects(digest)));
        match admitted {
            Ok(None) => Ok(()),
            Ok(Some((peer, index))) => {
                let id = self.viewers[index].id;
                let result = self.viewers[index].admit(peer);
                self.shut_door();
                if result.is_err() {
                    self.close_where(|v| v.id == id)?;
                }
                Ok(())
            }
            Err(_) => self.close_where(Grant::waits_for_peer),
        }
    }

    /// A viewer that fails loses only its own grant. Do not start a new local picker.
    fn drive_viewers(&mut self) -> io::Result<()> {
        let mut failed = Vec::new();
        for index in 0..self.viewers.len() {
            if self.drive(index).is_err() {
                failed.push(self.viewers[index].id);
            }
        }
        self.close_where(|v| failed.contains(&v.id))
    }

    fn drive(&mut self, index: usize) -> io::Result<()> {
        let viewer = &mut self.viewers[index];
        viewer.shared_rate = Some(self.source.rate());
        viewer.drive(Instant::now())?;
        let synced = viewer.synced;
        let mut held = std::mem::take(&mut viewer.held);
        let mut pauses = 0;
        let keep = viewer.commands(!self.source.settled(), |command, line| {
            match command {
                // The viewers share one rate. `follow` sends it.
                Input::Rate(0) => pauses += 1,
                Input::Rate(_) => {}
                _ if synced => {
                    held.follow(command);
                    self.bridge.forward(command, line, &self.native, self.stopped)?;
                }
                // This viewer lost a picture, so the person looks at an old screen.
                _ => {}
            }
            Ok(())
        });
        viewer.held = held;
        if pauses != 0 {
            viewer.synced = false;
            viewer.sync_after = Instant::now();
            self.release |= std::mem::take(&mut viewer.held).any();
            // No picture of this capture can follow until the viewer asks for one again.
            if let Some(peer) = &mut viewer.peer {
                for _ in 0..pauses {
                    peer.queue(b"PAUSED\n")?;
                }
                peer.flush()?;
            }
        }
        if keep? {
            Ok(())
        } else {
            Err(io::ErrorKind::ConnectionAborted.into())
        }
    }

    fn close_where(&mut self, ends: impl Fn(&Grant) -> bool) -> io::Result<()> {
        let mut closed = Vec::new();
        self.viewers.retain(|viewer| {
            let end = ends(viewer);
            if end {
                self.release |= viewer.held.any();
                closed.push(viewer.id);
            }
            !end
        });
        if closed.is_empty() {
            return Ok(());
        }
        self.shut_door();
        for id in closed {
            self.ssh.send(format!("CLOSED {id}\n").as_bytes(), self.stopped)?;
        }
        Ok(())
    }

    /// The slowest viewer sets the rate, because no viewer can skip a picture that the next one needs.
    fn wish(&self, now: Instant) -> Wish {
        let playing = || self.viewers.iter().filter(|v| v.plays());
        let Some(rate) = playing().map(|v| v.flow.active()).min() else {
            return Wish {
                jpeg: self.viewers.iter().any(|v| v.jpeg_only),
                ..Wish::default()
            };
        };
        Wish {
            rate,
            jpeg: playing().any(|v| v.jpeg_only),
            restart: self.release || playing().any(|v| !v.synced && now >= v.sync_after && v.can_accept_picture()),
        }
    }

    fn follow(&mut self, now: Instant) -> io::Result<()> {
        for (command, line) in self.source.follow(self.wish(now)) {
            if command == Input::Rate(0) {
                // The adapter releases all input in a pause.
                self.release = false;
                for viewer in &mut self.viewers {
                    viewer.held = super::grant::Held::default();
                }
            }
            self.bridge
                .forward(command, line.as_bytes(), &self.native, self.stopped)?;
        }
        if self.source.rate() == 0 {
            self.release = false;
        }
        Ok(())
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
                Ok(())
            }
            Frame::Paused => self.source.paused().then_some(()).ok_or_else(invalid),
            Frame::Image {
                video,
                width,
                height,
                bytes,
            } => {
                // A picture from before the last pause can belong to an earlier format or viewer.
                if !self.source.settled() {
                    return Ok(());
                }
                let complete = self.source.fresh() || !video;
                let now = Instant::now();
                let mut failed = Vec::new();
                // A viewer without video can start just before a video picture. It waits for `follow`
                // to change the format.
                let takes = |v: &Grant| v.plays() && !(video && v.jpeg_only) && (complete || v.synced);
                for viewer in self.viewers.iter_mut().filter(|v| takes(v)) {
                    viewer.synced = viewer.can_accept_picture();
                    if !viewer.synced {
                        viewer.sync_after = now + RESYNC;
                    } else if viewer.image(video, width, height, &bytes).is_err() {
                        failed.push(viewer.id);
                    }
                }
                self.source.delivered();
                self.close_where(|v| failed.contains(&v.id))
            }
        }
    }
}

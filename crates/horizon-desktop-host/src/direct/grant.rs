//! A connection-specific credential is spent after the first successful handshake.
//! A new viewer must use a fresh grant even if the previous socket just disappeared.
use std::io;
use std::net::SocketAddrV4;
use std::time::{Duration, Instant};

use super::control::{self, invalid, number};
use super::flow::Flow;
use super::socket::{Invitation, Peer};
use crate::protocol::{self, Command};

pub(super) const LEASE: Duration = Duration::from_secs(12);
const ADMIT: Duration = Duration::from_secs(9);

pub(super) struct Grant {
    pub id: u64,
    pub control: bool,
    pub deadline: Instant,
    admit_until: Instant,
    pub invitation: Option<Invitation>,
    pub peer: Option<Peer>,
    pub flow: Flow,
    pub jpeg_only: bool,
    started: bool,
    line: Vec<u8>,
}

impl Grant {
    pub fn new(
        id: u64,
        control: bool,
        addr: SocketAddrV4,
        digest: [u8; 32],
        now: Instant,
    ) -> io::Result<(Self, String)> {
        let invitation = Invitation::bind(addr, digest)?;
        let reply = control::offer(id, *addr.ip(), invitation.fingerprint, control);
        Ok((
            Self {
                id,
                control,
                deadline: now + LEASE,
                admit_until: now + ADMIT,
                invitation: Some(invitation),
                peer: None,
                flow: Flow::default(),
                jpeg_only: false,
                started: false,
                line: Vec::new(),
            },
            reply,
        ))
    }

    /// One paired viewer owns its connection until local revocation or the session limit.
    pub fn paired(peer: Peer, control: bool, now: Instant) -> Self {
        Self {
            id: 1,
            control,
            deadline: now + crate::SESSION_LIMIT,
            admit_until: now,
            invitation: None,
            peer: Some(peer),
            flow: Flow::default(),
            jpeg_only: false,
            started: false,
            line: Vec::new(),
        }
    }

    pub fn expired(&self, now: Instant) -> bool {
        now >= self.deadline || (self.peer.is_none() && now >= self.admit_until) || self.flow.stalled(now)
    }

    pub fn drive(&mut self, now: Instant) -> io::Result<()> {
        if self.expired(now) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if let Some(invitation) = &mut self.invitation {
            if let Some(mut peer) = invitation.admit(now)? {
                self.invitation = None;
                peer.queue(if self.control {
                    b"READY control\n"
                } else {
                    b"READY view\n"
                })?;
                peer.flush()?;
                self.peer = Some(peer);
            }
        } else if let Some(peer) = &mut self.peer {
            peer.pump()?;
            // Between two pictures only, and never behind a picture that still waits.
            if peer.wants_stats()
                && !peer.pending()
                && let Some(report) = self.flow.report(now)
            {
                peer.queue(format!("STATS {} {}\n", report.rate, report.delay.as_millis()).as_bytes())?;
                peer.flush()?;
            }
        }
        Ok(())
    }

    /// Keep a strict command boundary even if one TLS record carries several events.
    pub fn commands(
        &mut self,
        mut paused: bool,
        mut forward: impl FnMut(Command, &[u8]) -> io::Result<()>,
    ) -> io::Result<bool> {
        let Some(peer) = self.peer.as_mut() else {
            return Ok(true);
        };
        let mut bytes = [0; 16384];
        let count = peer.read(&mut bytes)?;
        for &byte in &bytes[..count] {
            if byte != b'\n' {
                if self.line.len() >= protocol::COMMAND_LIMIT {
                    return Err(invalid());
                }
                self.line.push(byte);
                continue;
            }
            let now = Instant::now();
            if now >= self.deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if let Some(field) = self.line.strip_prefix(b"ack ") {
                let seq = number(str::from_utf8(field).map_err(|_| invalid())?)?;
                if let Some(rate) = self.flow.acknowledge(seq, now, paused)? {
                    forward(Command::Rate(rate), format!("rate {rate}\n").as_bytes())?;
                }
                self.line.clear();
                continue;
            }
            if self.line == b"format jpeg" && !self.started && !self.jpeg_only {
                self.jpeg_only = true;
                self.line.clear();
                continue;
            }
            let command = protocol::parse(&self.line)?;
            match command {
                Command::Stop => return Ok(false),
                Command::Rate(rate) => {
                    if !self.started && self.jpeg_only {
                        self.line.splice(..0, b"format jpeg\n".iter().copied());
                    }
                    self.started = true;
                    self.flow.request(rate, now);
                    paused |= rate == 0;
                }
                _ if !self.control => return Err(io::ErrorKind::PermissionDenied.into()),
                _ if paused || !self.flow.may_control() => {
                    self.line.clear();
                    continue;
                }
                _ => {}
            }
            self.line.push(b'\n');
            forward(command, &self.line)?;
            self.line.clear();
        }
        Ok(true)
    }

    pub fn can_accept_picture(&self) -> bool {
        self.peer
            .as_ref()
            .is_none_or(|peer| !peer.pending() && self.flow.may_send())
    }

    pub fn image(&mut self, video: bool, width: usize, height: usize, bytes: &[u8]) -> io::Result<()> {
        if self.expired(Instant::now()) {
            return Err(invalid());
        }
        if let Some(peer) = self.peer.as_mut() {
            if !self.started || video && self.jpeg_only {
                return Err(invalid());
            }
            let kind = if video { "H264" } else { "JPEG" };
            let seq = self.flow.sent(Instant::now());
            peer.queue(format!("{kind} {width} {height} {} {seq}\n", bytes.len()).as_bytes())?;
            peer.queue(bytes)?;
            peer.flush()?;
        }
        Ok(())
    }
}

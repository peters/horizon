//! A connection-specific credential is spent after the first successful handshake.
//! A new viewer must use a fresh grant even if the previous socket just disappeared.
use std::collections::BTreeSet;
use std::io;
use std::time::{Duration, Instant};

use subtle::ConstantTimeEq;

use super::control::{invalid, number};
use super::flow::Flow;
use super::socket::{PROOF_SIZE, Peer};
use crate::protocol::{self, Command};

pub(super) const LEASE: Duration = Duration::from_secs(12);
const ADMIT: Duration = Duration::from_secs(9);

/// What a viewer presses now. If it leaves, the desktop must not keep the key or the button down.
#[derive(Default)]
pub(super) struct Held {
    keys: BTreeSet<u32>,
    buttons: u8,
}

impl Held {
    pub fn follow(&mut self, command: Command) {
        match command {
            Command::Key(symbol, true) => {
                self.keys.insert(symbol);
            }
            Command::Key(symbol, false) => {
                self.keys.remove(&symbol);
            }
            // The wheel buttons have no pressed state.
            Command::Pointer(mask) => self.buttons = mask & 7,
            _ => {}
        }
    }

    pub fn any(&self) -> bool {
        !self.keys.is_empty() || self.buttons != 0
    }
}

pub(super) struct Grant {
    pub id: u64,
    pub control: bool,
    pub deadline: Instant,
    admit_until: Instant,
    proof: Option<[u8; PROOF_SIZE]>,
    pub peer: Option<Peer>,
    pub flow: Flow,
    pub jpeg_only: bool,
    /// The viewer has each picture since the last complete one, so it can decode the next.
    pub synced: bool,
    /// A viewer that lost a picture must wait, or it restarts the capture of the others too often.
    pub sync_after: Instant,
    /// The rate of a capture that several viewers share.
    pub shared_rate: Option<u32>,
    pub held: Held,
    started: bool,
    line: Vec<u8>,
}

impl Grant {
    pub fn invited(id: u64, control: bool, digest: [u8; PROOF_SIZE], now: Instant) -> Self {
        Self {
            id,
            control,
            deadline: now + LEASE,
            admit_until: now + ADMIT,
            proof: Some(digest),
            peer: None,
            flow: Flow::default(),
            jpeg_only: false,
            synced: false,
            sync_after: now,
            shared_rate: None,
            held: Held::default(),
            started: false,
            line: Vec::new(),
        }
    }

    /// One paired viewer owns its connection until local revocation or the session limit.
    pub fn paired(peer: Peer, control: bool, now: Instant) -> Self {
        Self {
            deadline: now + crate::SESSION_LIMIT,
            proof: None,
            peer: Some(peer),
            ..Self::invited(1, control, [0; PROOF_SIZE], now)
        }
    }

    pub fn waits_for_peer(&self) -> bool {
        self.proof.is_some()
    }

    pub fn expects(&self, digest: &[u8; PROOF_SIZE]) -> bool {
        self.proof.is_some_and(|proof| bool::from(proof.ct_eq(digest)))
    }

    /// The proof is spent here. A second connection with it finds no grant.
    pub fn admit(&mut self, mut peer: Peer) -> io::Result<()> {
        self.proof = None;
        peer.queue(if self.control {
            b"READY control\n"
        } else {
            b"READY view\n"
        })?;
        peer.flush()?;
        self.peer = Some(peer);
        Ok(())
    }

    /// The viewer is connected and asks for pictures.
    pub fn plays(&self) -> bool {
        self.peer.is_some() && self.started && self.flow.requested() != 0
    }

    pub fn expired(&self, now: Instant) -> bool {
        now >= self.deadline || (self.peer.is_none() && now >= self.admit_until) || self.flow.stalled(now)
    }

    pub fn drive(&mut self, now: Instant) -> io::Result<()> {
        if self.expired(now) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if let Some(peer) = &mut self.peer {
            peer.pump()?;
            // Between two pictures only, and never behind a picture that still waits.
            if peer.wants_stats()
                && !peer.pending()
                && let Some(report) = self.flow.report(now)
            {
                let rate = self.shared_rate.unwrap_or(report.rate);
                peer.queue(format!("STATS {rate} {}\n", report.delay.as_millis()).as_bytes())?;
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

//! One command reader and one encoder. No frame queue between the picker and SSH.
use std::collections::{BTreeSet, VecDeque};
use std::io::{self, BufRead};
use std::os::fd::AsFd;
use std::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use crate::pipe::Writer;
use crate::protocol::{self, Command, Event};

const HOLD_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct State {
    ready: bool,
    rate: u32,
    delivered: bool,
    // A private idle release uses the same native barrier without a viewer acknowledgement.
    pauses: VecDeque<bool>,
    keys: BTreeSet<u32>,
    buttons: u8,
    release_at: Option<Instant>,
}

impl State {
    fn active(&self) -> bool {
        self.rate > 0 && self.pauses.is_empty()
    }

    fn pause(&mut self, external: bool) -> io::Result<()> {
        if self.pauses.len() >= 128 {
            return Err(io::Error::other("too many pending pauses"));
        }
        self.pauses.push_back(external);
        self.delivered = false;
        self.keys.clear();
        self.buttons = 0;
        self.release_at = None;
        Ok(())
    }

    fn command(&mut self, command: Command, control: bool, now: Instant) -> io::Result<bool> {
        if !self.ready {
            return Err(io::Error::other("wait for local consent"));
        }
        match command {
            Command::Rate(rate) => {
                if rate == 0 {
                    self.pause(true)?;
                }
                self.rate = rate;
                return Ok(true);
            }
            _ if !control || !self.active() || !self.delivered => return Ok(false),
            Command::Key(symbol, true) => {
                self.keys.insert(symbol);
                if self.keys.len() > 64 {
                    return Err(io::Error::other("too many held keys"));
                }
            }
            Command::Key(symbol, false) => {
                self.keys.remove(&symbol);
            }
            Command::Pointer(mask) => self.buttons = mask & 7,
            Command::Scroll | Command::Text => {}
            Command::Stop => return Ok(false),
        }
        self.release_at = (!self.keys.is_empty() || self.buttons != 0).then(|| now + HOLD_TIMEOUT);
        Ok(true)
    }

    fn release_idle(&mut self, now: Instant) -> io::Result<Option<u32>> {
        if self.release_at.is_some_and(|deadline| now >= deadline) {
            self.pause(false)?;
            return Ok(Some(self.rate));
        }
        Ok(None)
    }
}

pub struct Bridge {
    control: bool,
    #[cfg(target_os = "linux")]
    managed: bool,
    state: Mutex<State>,
}

impl Bridge {
    pub fn new(control: bool) -> Self {
        Self {
            control,
            #[cfg(target_os = "linux")]
            managed: false,
            state: Mutex::default(),
        }
    }

    pub(super) fn for_access(access: &super::Access) -> Self {
        match access {
            super::Access::Attended(control) => Self::new(*control),
            #[cfg(target_os = "linux")]
            super::Access::Managed(session) => Self {
                managed: true,
                ..Self::new(session.control())
            },
        }
    }

    fn state(&self) -> io::Result<MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| io::Error::other("desktop session failed"))
    }

    pub fn ready(&self) -> io::Result<bool> {
        Ok(self.state()?.ready)
    }

    pub fn release_idle(&self, native: &Writer<impl AsFd>, stopped: &AtomicBool) -> io::Result<()> {
        let resume = self.state()?.release_idle(Instant::now())?;
        if let Some(rate) = resume {
            native.send(format!("rate 0\nrate {rate}\n").as_bytes(), stopped)?;
        }
        Ok(())
    }

    pub fn input(
        &self,
        data: &[u8],
        line: &mut Vec<u8>,
        native: &Writer<impl AsFd>,
        stopped: &AtomicBool,
    ) -> io::Result<bool> {
        for &byte in data {
            if byte == b'\n' {
                let cmd = protocol::parse(line)?;
                if cmd == Command::Stop {
                    return Ok(false);
                }
                let forward = self.state()?.command(cmd, self.control, Instant::now())?;
                if forward {
                    line.push(byte);
                    native.send(line, stopped)?;
                }
                line.clear();
            } else if line.len() < protocol::COMMAND_LIMIT {
                line.push(byte);
            } else {
                return Err(io::Error::other("desktop command too long"));
            }
        }
        Ok(true)
    }

    pub fn stream(&self, mut reader: impl BufRead, viewer: &Writer<impl AsFd>, stopped: &AtomicBool) -> io::Result<()> {
        let ready = protocol::handshake(&mut reader, self.control)?;
        // A managed client must never accept an attended worker, or vice versa.
        #[cfg(target_os = "linux")]
        let ready: &[u8] = match (self.managed, self.control) {
            (true, true) => b"READY managed-v1 control\n",
            (true, false) => b"READY managed-v1 view\n",
            (false, _) => ready,
        };
        let mut encoder = protocol::compressor()?;
        self.state()?.ready = true;
        viewer.send(ready, stopped)?;
        let mut pixels = Vec::new();
        let mut delivered_size = None;
        while !stopped.load(Ordering::Acquire) {
            match protocol::read_event(&mut reader, &mut pixels)? {
                Event::Paused => {
                    // A viewer pause and a local idle release both require a fresh first image.
                    delivered_size = None;
                    pixels.clear();
                    let external = self
                        .state()?
                        .pauses
                        .pop_front()
                        .ok_or_else(|| io::Error::other("unexpected pause"))?;
                    if external {
                        viewer.send(b"PAUSED\n", stopped)?;
                    }
                }
                Event::Frame {
                    width,
                    height,
                    unchanged,
                } if self.state()?.active() => {
                    if unchanged && delivered_size == Some((width, height)) {
                        continue;
                    }
                    let jpeg = protocol::encode(&mut encoder, &pixels, width, height)?;
                    if !self.state()?.active() {
                        continue;
                    }
                    // Finish any in-flight JPEG before its PAUSED marker. Only this thread can
                    // consume markers, so a concurrent pause always invalidates this frame.
                    let header = format!("JPEG {width} {height} {}\n", jpeg.len());
                    viewer.send(header.as_bytes(), stopped)?;
                    viewer.send(&jpeg, stopped)?;
                    delivered_size = Some((width, height));
                    let mut state = self.state()?;
                    state.delivered = state.active();
                }
                Event::Frame { .. } => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

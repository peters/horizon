//! One command reader and one encoder. Preserve the order of pictures and pause markers.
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

pub(crate) trait Output {
    fn ready(&self, header: &[u8], stopped: &AtomicBool) -> io::Result<()>;
    fn paused(&self, stopped: &AtomicBool) -> io::Result<()>;
    fn picture(
        &self,
        frame: Picture<'_>,
        stopped: &AtomicBool,
        queued: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()>;
}

pub(crate) struct Picture<'a> {
    pub width: usize,
    pub height: usize,
    pub data: &'a [u8],
    pub video: bool,
}

impl<T: AsFd> Output for Writer<T> {
    fn ready(&self, header: &[u8], stopped: &AtomicBool) -> io::Result<()> {
        self.send(header, stopped)
    }
    fn paused(&self, stopped: &AtomicBool) -> io::Result<()> {
        self.send(b"PAUSED\n", stopped)
    }
    fn picture(
        &self,
        frame: Picture<'_>,
        stopped: &AtomicBool,
        queued: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let Picture {
            width,
            height,
            data,
            video,
        } = frame;
        if video {
            return Err(io::Error::other("unexpected video from image adapter"));
        }
        self.send(format!("JPEG {width} {height} {}\n", data.len()).as_bytes(), stopped)?;
        self.send(data, stopped)?;
        queued()
    }
}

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

/// A client accepts only the reply of the authority that it asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Profile {
    Attended,
    #[cfg(target_os = "linux")]
    Managed,
    #[cfg(target_os = "linux")]
    Unattended,
}

pub struct Bridge {
    pub(crate) control: bool,
    profile: Profile,
    state: Mutex<State>,
}

impl Bridge {
    pub fn new(control: bool) -> Self {
        Self {
            control,
            profile: Profile::Attended,
            state: Mutex::default(),
        }
    }

    pub(super) fn for_access(access: &super::Access) -> Self {
        match access {
            super::Access::Attended(control) => Self::new(*control),
            #[cfg(target_os = "linux")]
            super::Access::Managed(session) => Self {
                profile: Profile::Managed,
                ..Self::new(session.control())
            },
            #[cfg(target_os = "linux")]
            super::Access::Unattended => Self {
                profile: Profile::Unattended,
                ..Self::new(true)
            },
        }
    }

    pub(crate) fn direct_profile(&self) -> &'static str {
        match self.profile {
            Profile::Attended => "direct-v1",
            #[cfg(target_os = "linux")]
            Profile::Managed => "managed-direct-v1",
            #[cfg(target_os = "linux")]
            Profile::Unattended => "unattended-direct-v1",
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
                line.push(byte);
                self.forward(cmd, line, native, stopped)?;
                line.clear();
            } else if line.len() < protocol::COMMAND_LIMIT {
                line.push(byte);
            } else {
                return Err(io::Error::other("desktop command too long"));
            }
        }
        Ok(true)
    }

    pub fn forward(
        &self,
        command: Command,
        line: &[u8],
        native: &Writer<impl AsFd>,
        stopped: &AtomicBool,
    ) -> io::Result<()> {
        if self.state()?.command(command, self.control, Instant::now())? {
            native.send(line, stopped)?;
        }
        Ok(())
    }

    fn picture_queued(&self) -> io::Result<()> {
        let mut state = self.state()?;
        state.delivered = state.active();
        Ok(())
    }

    pub fn stream(&self, mut reader: impl BufRead, viewer: &impl Output, stopped: &AtomicBool) -> io::Result<()> {
        let ready = protocol::handshake(&mut reader, self.control)?;
        // A managed client must never accept an attended worker, or vice versa.
        #[cfg(target_os = "linux")]
        let ready: &[u8] = match (self.profile, self.control) {
            (Profile::Managed, true) => b"READY managed-v1 control\n",
            (Profile::Managed, false) => b"READY managed-v1 view\n",
            _ => ready,
        };
        let mut encoder = protocol::compressor()?;
        self.state()?.ready = true;
        viewer.ready(ready, stopped)?;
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
                        viewer.paused(stopped)?;
                    }
                }
                Event::Video { width, height, data } => {
                    delivered_size = None;
                    if self.state()?.active() {
                        viewer.picture(
                            Picture {
                                width,
                                height,
                                data: &data,
                                video: true,
                            },
                            stopped,
                            || self.picture_queued(),
                        )?;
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
                    viewer.picture(
                        Picture {
                            width,
                            height,
                            data: &jpeg,
                            video: false,
                        },
                        stopped,
                        || self.picture_queued(),
                    )?;
                    delivered_size = Some((width, height));
                }
                Event::Frame { .. } => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

//! One viewer for a direct desktop. The worker owns the socket and decoder.
//! No input, image, proof or socket is handed to the Sync outbox.
mod picture;
mod socket;
mod stream;

use std::collections::VecDeque;
use std::io;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Instant;

use horizon_sync_protocol::{DIRECT_DESKTOP_LEASE, DeviceAction};
use zeroize::Zeroizing;

use super::attended::protocol;
use super::{DeviceEventWaker, DeviceInputCommand};

const MAX_COMMANDS: usize = 128;
type FrameSink = Arc<dyn Fn(u32, u32, Vec<u8>) -> bool + Send + Sync>;

pub(crate) struct DirectOffer {
    pub ipv4: Ipv4Addr,
    pub certificate_sha256: [u8; 32],
    pub proof: Zeroizing<[u8; 32]>,
    pub control: bool,
    pub decoder_path: Option<PathBuf>,
    pub deadline: Instant,
}

pub(crate) struct DirectViewer(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    control: bool,
    waker: OnceLock<Weak<mio::Waker>>,
}

struct State {
    stopped: bool,
    deadline: Instant,
    rate: u32,
    size: Option<(u32, u32)>,
    inputs: VecDeque<DeviceInputCommand>,
    buttons: u8,
    tail_is_motion: bool,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl State {
    fn active(&self, now: Instant) -> bool {
        !self.stopped && self.deadline > now
    }

    fn stop(&mut self) {
        self.stopped = true;
        self.size = None;
        self.inputs.clear();
    }

    fn queue(&mut self, command: DeviceInputCommand) -> bool {
        if !self.active(Instant::now()) {
            return false;
        }
        let Some(dims) = self.size else { return false };
        if !protocol::valid(&command, dims) {
            return false;
        }
        // Coalesce motion only. A button or key edge must never overtake a click.
        let motion = if let DeviceInputCommand::Pointer { button_mask, .. } = &command {
            let motion = *button_mask == self.buttons;
            self.buttons = *button_mask & 7;
            motion
        } else {
            false
        };
        if motion && self.tail_is_motion {
            self.inputs.pop_back();
        }
        self.tail_is_motion = motion;
        if self.inputs.len() >= MAX_COMMANDS {
            // End the grant to release held inputs instead of dropping a key-up.
            self.stop();
            return false;
        }
        self.inputs.push_back(command);
        true
    }
}

impl Shared {
    fn new(control: bool, rate: u32, deadline: Instant) -> Self {
        Self {
            state: Mutex::new(State {
                stopped: !(1..=60).contains(&rate),
                rate,
                deadline: deadline.min(Instant::now() + DIRECT_DESKTOP_LEASE),
                size: None,
                inputs: VecDeque::new(),
                buttons: 0,
                tail_is_motion: false,
            }),
            control,
            waker: OnceLock::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn notify(&self) {
        if let Some(waker) = self.waker.get().and_then(Weak::upgrade) {
            let _ = waker.wake();
        }
    }

    fn deadline(&self) -> io::Result<Instant> {
        let state = self.lock();
        if state.active(Instant::now()) {
            Ok(state.deadline)
        } else {
            Err(io::ErrorKind::TimedOut.into())
        }
    }
}

impl DirectViewer {
    pub(crate) fn connect(offer: DirectOffer, fps: u32, frame: FrameSink, wake: DeviceEventWaker) -> Self {
        let shared = Arc::new(Shared::new(offer.control, fps, offer.deadline));
        let worker = Arc::clone(&shared);
        if std::thread::Builder::new()
            .name("desktop-viewer".into())
            .spawn(move || {
                // Report only a disconnected viewer. Keep protocol errors and live details private.
                let _ = stream::run(&worker, offer, &frame);
                worker.lock().stop();
                wake();
            })
            .is_err()
        {
            shared.lock().stop();
        }
        Self(shared)
    }

    pub(crate) fn send_action(&self, action: &DeviceAction) -> bool {
        let Some(size) = self.0.lock().size else {
            return false;
        };
        DeviceInputCommand::from_device_action(action, size).is_some_and(|command| self.send_input(command))
    }

    pub(crate) fn send_input(&self, command: DeviceInputCommand) -> bool {
        if !self.0.control {
            return false;
        }
        let accepted = self.0.lock().queue(command);
        self.0.notify();
        accepted
    }

    pub(crate) fn set_fps(&self, fps: u32) {
        if !(1..=60).contains(&fps) {
            self.close();
            return;
        }
        let mut state = self.0.lock();
        if state.rate != fps {
            state.rate = fps;
            drop(state);
            self.0.notify();
        }
    }

    pub(crate) fn set_deadline(&self, deadline: Instant) {
        let now = Instant::now();
        let mut state = self.0.lock();
        if !state.active(now) || deadline <= now {
            state.stop();
        } else {
            state.deadline = deadline.min(now + DIRECT_DESKTOP_LEASE);
        }
        drop(state);
        self.0.notify();
    }

    pub(crate) fn stopped(&self) -> bool {
        !self.0.lock().active(Instant::now())
    }

    pub(crate) fn close(&self) {
        self.0.lock().stop();
        self.0.notify();
    }

    #[cfg(test)]
    pub(crate) fn test_session(control: bool) -> Self {
        let shared = Arc::new(Shared::new(control, 30, Instant::now() + DIRECT_DESKTOP_LEASE));
        shared.lock().size = Some((2, 2));
        Self(shared)
    }
}

impl Drop for DirectViewer {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod loopback_tests;
#[cfg(test)]
mod tests;

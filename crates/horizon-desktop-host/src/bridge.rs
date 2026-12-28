//! Bound all queued input and separate frame generations with an acknowledged pause.
use std::collections::BTreeSet;
use std::io::{self, BufReader, BufWriter, Write};
use std::process::{ChildStdin, ChildStdout};
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender},
};
use std::thread;
use std::time::{Duration, Instant};

use horizon_core::sync::{DESKTOP_STREAM_PANEL_ID, SyncDeviceHandle, SyncDevicePanelMeta, SyncPanelRegistration};
use horizon_core::{DeviceInputCommand, DeviceSessionBridge};
use horizon_desktop::MAX_FPS;

use crate::protocol::{self, Event};

const HOLD_TIMEOUT: Duration = Duration::from_secs(10);

enum Command {
    Rate(u32),
    Input(u64, DeviceInputCommand),
}

#[derive(Default)]
struct State {
    generation: u64,
    outstanding: u64,
    dims: Option<(u32, u32)>,
    keys: BTreeSet<u32>,
    buttons: u8,
    release_at: Option<Instant>,
}

pub struct Bridge {
    device: Arc<DeviceSessionBridge>,
    state: Mutex<State>,
    control: bool,
    queue: SyncSender<Command>,
    pub stopped: Arc<AtomicBool>,
    pub ready: AtomicBool,
}

impl Bridge {
    fn new(control: bool, stopped: Arc<AtomicBool>) -> (Arc<Self>, Receiver<Command>) {
        let (queue, rx) = mpsc::sync_channel(128);
        let source = Arc::new(Self {
            device: Arc::default(),
            state: Mutex::default(),
            control,
            queue,
            stopped,
            ready: AtomicBool::new(false),
        });
        let weak = Arc::downgrade(&source);
        source.device.set_sync_rate_listener(Some(Arc::new(move |rate| {
            if let Some(owner) = weak.upgrade() {
                owner.rate(rate);
            }
        })));
        if control {
            let weak = Arc::downgrade(&source);
            source.device.set_input_dispatcher(Some(Arc::new(move |input| {
                weak.upgrade().is_some_and(|owner| owner.input(input))
            })));
        }
        (source, rx)
    }

    pub fn spawn(
        control: bool,
        stopped: Arc<AtomicBool>,
        stdin: ChildStdin,
        stdout: ChildStdout,
    ) -> io::Result<Arc<Self>> {
        let (source, rx) = Self::new(control, stopped);
        let writer = Arc::clone(&source);
        thread::Builder::new().name("desktop-input".into()).spawn(move || {
            let _ = writer.write_commands(&rx, stdin);
            writer.stop();
        })?;
        let reader = Arc::clone(&source);
        thread::Builder::new().name("desktop-screen".into()).spawn(move || {
            let _ = reader.receive(stdout);
            reader.stop();
        })?;
        Ok(source)
    }

    fn send(&self, command: Command) -> bool {
        if self.stopped.load(Ordering::Acquire) {
            return false;
        }
        if self.queue.try_send(command).is_err() {
            // Losing a release would leave a drag or modifier active. End the whole session instead.
            self.stopped.store(true, Ordering::Release);
            return false;
        }
        true
    }

    fn clear(&self, state: &mut State) {
        state.dims = None;
        state.keys.clear();
        state.buttons = 0;
        state.release_at = None;
        state.generation = state.generation.wrapping_add(1);
        self.device.frame_slot().clear();
        self.device.set_cached_dims(0, 0);
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.clear(&mut state);
    }

    fn rate(&self, announced: u32) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.change_rate(&mut state, announced);
    }

    // A viewer can lose input access while its passive watch stays live.
    pub fn release_idle_input(&self, now: Instant) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.release_at.is_some_and(|deadline| now >= deadline) {
            self.change_rate(&mut state, 0);
        }
    }

    fn change_rate(&self, state: &mut State, announced: u32) {
        let fps = self.device.sync_demanded_fps().min(MAX_FPS);
        if announced == 0 || fps == 0 {
            self.clear(state);
            state.outstanding = state.outstanding.saturating_add(1);
            self.send(Command::Rate(0));
        }
        if fps > 0 {
            self.send(Command::Rate(fps));
        }
    }

    fn input(&self, input: DeviceInputCommand) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.control || state.dims.is_none() || self.device.sync_demanded_fps() == 0 {
            return false;
        }
        match &input {
            DeviceInputCommand::Key { keysym, down: true } => {
                state.keys.insert(*keysym);
                if state.keys.len() > 64 {
                    self.stopped.store(true, Ordering::Release);
                    return false;
                }
            }
            DeviceInputCommand::Key { keysym, down: false } => {
                state.keys.remove(keysym);
            }
            DeviceInputCommand::Pointer { button_mask, .. } => state.buttons = *button_mask & 7,
            DeviceInputCommand::Text(_) | DeviceInputCommand::Scroll { .. } => {}
        }
        state.release_at = (!state.keys.is_empty() || state.buttons != 0).then(|| Instant::now() + HOLD_TIMEOUT);
        self.send(Command::Input(state.generation, input))
    }

    fn write_commands(&self, rx: &Receiver<Command>, stdin: ChildStdin) -> io::Result<()> {
        let mut out = BufWriter::new(stdin);
        while !self.stopped.load(Ordering::Acquire) {
            let cmd = match rx.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(cmd) => cmd,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            if self.stopped.load(Ordering::Acquire) {
                break;
            }
            match cmd {
                Command::Rate(fps) => writeln!(out, "rate {fps}")?,
                Command::Input(generation, input) => {
                    if self.state.lock().unwrap_or_else(PoisonError::into_inner).generation != generation {
                        continue;
                    }
                    protocol::write_input(&mut out, &input)?;
                }
            }
            out.flush()?;
        }
        writeln!(out, "stop")?;
        out.flush()
    }

    fn receive(&self, stdout: ChildStdout) -> io::Result<()> {
        let mut reader = BufReader::new(stdout);
        protocol::handshake(&mut reader, self.control)?;
        self.ready.store(true, Ordering::Release);
        while !self.stopped.load(Ordering::Acquire) {
            self.accept(protocol::read_event(&mut reader)?)?;
        }
        Ok(())
    }

    fn accept(&self, event: Event) -> io::Result<()> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            Event::Paused => {
                state.outstanding = state
                    .outstanding
                    .checked_sub(1)
                    .ok_or_else(|| io::Error::other("unexpected pause"))?;
            }
            Event::Frame(frame)
                if !self.stopped.load(Ordering::Acquire)
                    && self.device.sync_demanded_fps() > 0
                    && state.outstanding == 0 =>
            {
                if !self
                    .device
                    .frame_slot()
                    .store_rgba(frame.width, frame.height, frame.rgba)
                {
                    return Err(io::Error::other("invalid desktop frame"));
                }
                state.dims = Some((frame.width, frame.height));
                self.device.set_cached_dims(frame.width, frame.height);
                drop(state);
                self.device.notify_live_frame();
            }
            Event::Frame(_) => {}
        }
        Ok(())
    }

    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).dims
    }

    pub fn registration(&self, workspace: &str) -> SyncPanelRegistration {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (framebuffer_width, framebuffer_height) = state.dims.unwrap_or_default();
        let connected = self.ready.load(Ordering::Acquire) && !self.stopped.load(Ordering::Acquire);
        let grant = connected && self.control;
        let meta = SyncDevicePanelMeta {
            framebuffer_width,
            framebuffer_height,
            connected,
            view_only: !grant,
            desktop_control: grant,
            desktop_name: String::new(),
        };
        let handle = SyncDeviceHandle::new(Arc::clone(&self.device), !grant);
        SyncPanelRegistration::new_device(DESKTOP_STREAM_PANEL_ID, workspace, "Shared desktop", meta, handle)
    }
}

#[cfg(test)]
mod tests;

//! One explicitly requested desktop session on a private SSH channel.
mod managed;
pub(super) mod protocol;
mod transport;

use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use super::{DeviceEventWaker, DeviceFrame, DeviceFrameSlot, DeviceInputCommand, DeviceSessionBridge};
use crate::ssh::SshConnection;

pub use managed::ManagedTargetId;

/// Managed requests carry only a local alias. Only the worker may resolve its route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopTarget {
    Attended(SshConnection),
    Managed(ManagedTargetId),
}

impl From<SshConnection> for DesktopTarget {
    fn from(ssh: SshConnection) -> Self {
        Self::Attended(ssh)
    }
}

const MAX_FPS: u32 = 60;
const HOLD_TIMEOUT: Duration = Duration::from_secs(10);
const QUEUE_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, thiserror::Error)]
enum Failure {
    #[error("Desktop sharing requires a direct SSH host and optional user and port.")]
    Destination,
    #[error("Cannot start the desktop session worker.")]
    Worker,
    #[error("Cannot start SSH for desktop sharing.")]
    Launch,
    #[error("Desktop sharing did not start. Check SSH trust, the installed helper and local approval.")]
    Approval,
    #[error("Managed desktop unavailable. Check the local target setup and its permitted access.")]
    ManagedTarget,
    #[error("Managed desktop did not start. Check the pinned SSH host, operator key and administrator policy.")]
    ManagedAccess,
    #[error("The desktop helper sent an invalid response.")]
    Protocol,
    #[error("The desktop connection closed.")]
    Closed,
    #[error("The desktop helper did not respond in time.")]
    Timeout,
    #[error("Too much pending desktop input. The session ended to release held controls.")]
    Overflow,
}

/// Metadata only. Inspection must not activate a watcher or expose pixels to an agent.
#[derive(Clone, Copy, Debug)]
pub struct AttendedProgress {
    pub paused: bool,
    pub sequence: u64,
    pub last_frame: Option<Instant>,
}

/// The sole owner of one desktop connection. A bridge retained by Sync cannot keep it running.
pub struct AttendedDesktop {
    session: Arc<Session>,
}

impl AttendedDesktop {
    /// Start after an explicit user request, with a bridge dedicated to this session.
    /// The worker never retries. The remote helper must approve the exact requested access.
    #[must_use]
    pub fn start(
        target: impl Into<DesktopTarget>,
        control: bool,
        bridge: Arc<DeviceSessionBridge>,
        wake: DeviceEventWaker,
    ) -> Self {
        let target = target.into();
        let session = Session::new(control, bridge, wake);
        let worker = Arc::clone(&session);
        if thread::Builder::new()
            .name("attended-desktop".into())
            .spawn(move || transport::run(&worker, &target))
            .is_err()
        {
            session.end(Some(Failure::Worker));
        }
        Self { session }
    }

    #[must_use]
    pub fn connected(&self) -> bool {
        self.session.lock().ready
    }

    #[must_use]
    pub fn stopped(&self) -> bool {
        self.session.lock().stopped
    }

    /// Safe for display. Never includes SSH diagnostics, hostnames or remote output.
    #[must_use]
    pub fn error(&self) -> Option<String> {
        self.session.lock().error.map(|error| error.to_string())
    }

    #[must_use]
    pub fn progress(&self) -> AttendedProgress {
        let state = self.session.lock();
        AttendedProgress {
            paused: !state.ready || state.rate() == 0 || state.pending_pauses > 0,
            sequence: state.sequence,
            last_frame: state.last_frame,
        }
    }

    /// Use zero when hidden. The worker services any remaining Sync watchers independently.
    pub fn set_local_fps(&self, fps: u32) {
        self.session.demand(Some(fps.min(MAX_FPS)), false);
    }

    #[must_use]
    pub fn latest_frame(&self) -> Option<Arc<DeviceFrame>> {
        self.session.frame(Viewer::Local)
    }

    #[must_use]
    pub fn input(&self, command: DeviceInputCommand) -> bool {
        self.session.input(Viewer::Local, command)
    }

    /// Release a drag or modifier when the panel loses focus or interaction is disabled.
    pub fn release_input(&self) {
        self.session.release(None);
    }

    /// Invalidate the panel now. Only the worker waits for SSH to exit.
    pub fn stop(&self) {
        self.session.end(None);
    }
}

impl Drop for AttendedDesktop {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone, Copy)]
enum Viewer {
    Local,
    Sync,
}

enum Command {
    Rate(u32),
    Input(DeviceInputCommand),
}

#[derive(Default)]
struct State {
    ready: bool,
    stopped: bool,
    error: Option<Failure>,
    local: u32,
    sync: u32,
    queue: VecDeque<Command>,
    pending_pauses: usize,
    sent_pauses: usize,
    generation: u64,
    sequence: u64,
    last_frame: Option<Instant>,
    keys: BTreeSet<u32>,
    buttons: u8,
    release_at: Option<Instant>,
}

impl State {
    fn rate(&self) -> u32 {
        self.local.max(self.sync)
    }

    fn enqueue(&mut self, command: Command) -> bool {
        if self.queue.len() >= QUEUE_LIMIT {
            return false;
        }
        self.queue.push_back(command);
        true
    }

    fn clear_held_input(&mut self) {
        self.keys.clear();
        self.buttons = 0;
        self.release_at = None;
    }

    fn track(&mut self, input: &DeviceInputCommand) -> bool {
        match input {
            DeviceInputCommand::Key { keysym, down: true } => {
                self.keys.insert(*keysym);
                if self.keys.len() > 64 {
                    return false;
                }
            }
            DeviceInputCommand::Key { keysym, down: false } => {
                self.keys.remove(keysym);
            }
            DeviceInputCommand::Pointer { button_mask, .. } => self.buttons = *button_mask & 7,
            DeviceInputCommand::Text(_) | DeviceInputCommand::Scroll { .. } => {}
        }
        self.release_at = (!self.keys.is_empty() || self.buttons != 0).then(|| Instant::now() + HOLD_TIMEOUT);
        true
    }
}

struct Session {
    control: bool,
    bridge: Arc<DeviceSessionBridge>,
    // No external waker on this slot. Publish and invalidate under the same lock as the gate.
    frames: DeviceFrameSlot,
    state: Mutex<State>,
    worker: OnceLock<Weak<mio::Waker>>,
    wake: DeviceEventWaker,
}

impl Session {
    fn new(control: bool, bridge: Arc<DeviceSessionBridge>, wake: DeviceEventWaker) -> Arc<Self> {
        bridge.detach_live_source();
        bridge.frame_slot().clear();
        let session = Arc::new(Self {
            control,
            bridge,
            frames: DeviceFrameSlot::new(),
            state: Mutex::default(),
            worker: OnceLock::new(),
            wake,
        });
        let reader = Arc::downgrade(&session);
        let live = reader.clone();
        session.bridge.attach_live_arc_source(
            move || reader.upgrade()?.frame(Viewer::Sync),
            Arc::new(move || live.upgrade().is_some_and(|s| s.lock().ready)),
        );
        let listener = Arc::downgrade(&session);
        session.bridge.set_sync_rate_listener(Some(Arc::new(move |fps| {
            if let Some(session) = listener.upgrade() {
                session.demand(None, fps == 0);
            }
        })));
        if control {
            let input = Arc::downgrade(&session);
            session.bridge.set_input_dispatcher(Some(Arc::new(move |command| {
                input.upgrade().is_some_and(|s| s.input(Viewer::Sync, command))
            })));
        }
        session
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn active(&self, state: &State, viewer: Viewer) -> bool {
        state.ready
            && state.pending_pauses == 0
            && match viewer {
                Viewer::Local => state.local > 0,
                Viewer::Sync => state.sync > 0 && self.bridge.sync_demanded_fps() > 0,
            }
    }

    fn frame(&self, viewer: Viewer) -> Option<Arc<DeviceFrame>> {
        let state = self.lock();
        if self.active(&state, viewer) {
            self.frames.latest()
        } else {
            None
        }
    }

    fn signal(&self) {
        if let Some(worker) = self.worker.get().and_then(Weak::upgrade)
            && let Err(error) = worker.wake()
        {
            tracing::warn!(kind = ?error.kind(), "Cannot wake the desktop worker");
        }
    }

    fn end(&self, error: Option<Failure>) {
        let mut state = self.lock();
        if state.stopped {
            return;
        }
        state.stopped = true;
        state.ready = false;
        state.error = error;
        state.queue.clear();
        state.clear_held_input();
        self.frames.clear();
        drop(state);
        self.bridge.detach_live_source();
        self.signal();
        (self.wake)();
    }

    fn ready(&self) {
        let mut state = self.lock();
        if state.stopped {
            return;
        }
        state.ready = true;
        let fps = state.rate();
        if fps > 0 {
            state.queue.push_back(Command::Rate(fps));
        }
        drop(state);
        (self.wake)();
    }

    fn demand(&self, local: Option<u32>, sync_paused: bool) {
        let mut state = self.lock();
        if state.stopped {
            return;
        }
        let previous = state.rate();
        let local = local.unwrap_or(state.local);
        let sync = self.bridge.sync_demanded_fps().min(MAX_FPS);
        // Sync callbacks can overlap. Preserve each announced pause, then reconcile demand.
        let transition = sync_paused || (state.local == 0) != (local == 0) || (state.sync == 0) != (sync == 0);
        state.local = local;
        state.sync = sync;
        let fps = state.rate();
        if !state.ready {
            return;
        }
        if previous > 0 && transition {
            self.pause(state);
        } else if fps != previous {
            let accepted = state.enqueue(Command::Rate(fps));
            drop(state);
            self.queued(accepted);
        }
    }

    fn release(&self, expired: Option<Instant>) {
        let state = self.lock();
        if !state.ready || state.rate() == 0 {
            return;
        }
        if let Some(now) = expired
            && state.release_at.is_none_or(|deadline| now < deadline)
        {
            return;
        }
        self.pause(state);
    }

    fn pause(&self, mut state: MutexGuard<'_, State>) {
        self.frames.clear();
        self.bridge.cached_dims_slot().store(0, Ordering::Release);
        state.clear_held_input();
        // A pause invalidates every unsent input, including a queued button press.
        state.queue.retain(|cmd| matches!(cmd, Command::Rate(0)));
        state.generation = state.generation.wrapping_add(1);
        state.pending_pauses += 1;
        let fps = state.rate();
        let accepted = state.pending_pauses <= QUEUE_LIMIT
            && state.enqueue(Command::Rate(0))
            && (fps == 0 || state.enqueue(Command::Rate(fps)));
        drop(state);
        self.queued(accepted);
    }

    fn queued(&self, accepted: bool) {
        if accepted {
            self.signal();
        } else {
            // Dropping a release could leave a drag or modifier active.
            self.end(Some(Failure::Overflow));
        }
    }

    fn input(&self, viewer: Viewer, command: DeviceInputCommand) -> bool {
        let mut state = self.lock();
        if !self.control || !self.active(&state, viewer) {
            return false;
        }
        let Some(dims) = self.frames.latest_dims() else {
            return false;
        };
        if !protocol::valid(&command, dims) {
            if state.release_at.is_some() {
                self.pause(state);
            }
            return false;
        }
        let accepted = state.track(&command) && state.enqueue(Command::Input(command));
        drop(state);
        self.queued(accepted);
        accepted
    }

    fn accept(&self, event: protocol::Event) -> io::Result<()> {
        let mut state = self.lock();
        match event {
            protocol::Event::Paused => {
                if state.sent_pauses == 0 {
                    return Err(protocol::invalid());
                }
                state.sent_pauses -= 1;
                state.pending_pauses -= 1;
            }
            protocol::Event::Frame { width, height, rgba }
                if state.ready && state.rate() > 0 && state.pending_pauses == 0 =>
            {
                if !self.frames.store_rgba(width, height, rgba) {
                    return Err(protocol::invalid());
                }
                state.sequence = state.sequence.saturating_add(1);
                state.last_frame = Some(Instant::now());
                self.bridge.set_cached_dims(width, height);
                let local = state.local > 0;
                let sync = state.sync > 0;
                drop(state);
                if sync {
                    self.bridge.notify_live_frame();
                }
                if local {
                    (self.wake)();
                }
            }
            protocol::Event::Frame { .. } if state.pending_pauses > 0 || state.stopped => {}
            protocol::Event::Frame { .. } => return Err(protocol::invalid()),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

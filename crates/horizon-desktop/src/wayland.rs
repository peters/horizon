//! Capture one named Sway output on a dedicated Wayland connection.
mod pixels;

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with};
use thiserror::Error;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{wl_buffer, wl_callback, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{Event, Flags, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

use self::pixels::{Layout, SharedBuffer};
use crate::{CaptureLease, Frame};

const RESPONSE_LIMIT: Duration = Duration::from_secs(3);

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("set WAYLAND_DISPLAY explicitly for the capture worker")]
    MissingDisplay,
    #[error("could not connect to Wayland")]
    Connect(#[from] wayland_client::ConnectError),
    #[error("Wayland event dispatch failed")]
    Dispatch(#[from] wayland_client::DispatchError),
    #[error("Wayland connection failed")]
    Connection(#[from] WaylandError),
    #[error("Wayland capture I/O failed")]
    Io(#[from] io::Error),
    #[error("Wayland output discovery timed out")]
    DiscoveryTimeout,
    #[error("Wayland did not supply the requested desktop frame in time")]
    FrameTimeout,
    #[error("Wayland capture cancelled")]
    Cancelled,
    #[error("the requested Wayland output is unavailable or ambiguous")]
    OutputUnavailable,
    #[error("capture requires wl_shm and wlr-screencopy version 2 or later")]
    UnsupportedCompositor,
    #[error("the compositor did not offer a supported 32-bit shared memory format")]
    UnsupportedFormat,
    #[error("invalid or oversized Wayland frame")]
    InvalidLayout,
    #[error("the compositor could not copy the selected output")]
    CopyFailed,
}

fn display_path(display: &Path, runtime: &Path) -> Result<PathBuf, CaptureError> {
    if display.is_absolute() {
        return Ok(display.to_path_buf());
    }
    if display.as_os_str().is_empty() || !runtime.is_absolute() {
        return Err(CaptureError::MissingDisplay);
    }
    Ok(runtime.join(display))
}

fn connect_display() -> Result<Connection, CaptureError> {
    // Never consume an inherited socket or attach to a display chosen by a fallback.
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        return Err(CaptureError::MissingDisplay);
    }
    let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_default();
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default();
    let path = display_path(Path::new(&display), Path::new(&runtime))?;
    // A stalled compositor can fill the accept queue before the first sync deadline starts.
    let address = SocketAddrUnix::new(path).map_err(io::Error::from)?;
    let socket = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )
    .map_err(io::Error::from)?;
    connect(&socket, &address).map_err(io::Error::from)?;
    Ok(Connection::from_socket(socket.into())?)
}

/// A single outstanding copy and a shared buffer reused across frames of the same size and format.
pub struct WaylandCapture {
    lease: CaptureLease,
    queue: EventQueue<State>,
    state: State,
}

impl WaylandCapture {
    /// Connect to the worker's explicit `WAYLAND_DISPLAY` and start the first copy.
    /// The output name must match the name from `wl_output` version 4 exactly.
    ///
    /// # Errors
    /// Fails if the display, requested output or required capture interfaces are unavailable.
    pub fn connect(output_name: &str, lease: CaptureLease) -> Result<Self, CaptureError> {
        if output_name.trim().is_empty() {
            return Err(CaptureError::OutputUnavailable);
        }
        if !lease.is_current() {
            return Err(CaptureError::Cancelled);
        }
        let started = Instant::now();
        let connection = connect_display()?;
        let queue = connection.new_event_queue();
        let handle = queue.handle();
        let display = connection.display();
        let state = State {
            requested: output_name.to_owned(),
            ..State::default()
        };
        let mut capture = Self { lease, queue, state };
        display.get_registry(&handle, ());
        // The first sync discovers globals. The second gets the names of the bound outputs.
        for _ in 0..2 {
            capture.state.synced = false;
            display.sync(&handle, ());
            let remaining = RESPONSE_LIMIT.saturating_sub(started.elapsed());
            if !capture.wait_until(remaining, |state| state.synced)? {
                return Err(CaptureError::DiscoveryTimeout);
            }
        }
        capture.request_frame()?;
        Ok(capture)
    }

    /// Wait for the next complete image. Only a request for damage may wait indefinitely.
    ///
    /// # Errors
    /// Discard this session on a protocol, format, output or shared memory error.
    pub fn capture(&mut self) -> Result<Frame, CaptureError> {
        if !self.wait_until(RESPONSE_LIMIT, |state| state.copy == CopyState::Ready)? {
            return Err(CaptureError::FrameTimeout);
        }
        let inverted = self.state.inverted;
        // Overlap negotiation with conversion. The next copy cannot start until this
        // worker dispatches the buffer events again, after the read has finished.
        self.request_frame()?;
        let buffer = self.state.buffer.as_ref().ok_or(CaptureError::CopyFailed)?;
        buffer.read(inverted)
    }

    fn request_frame(&mut self) -> Result<(), CaptureError> {
        let manager = self.state.manager.as_ref().ok_or(CaptureError::UnsupportedCompositor)?;
        if self.state.shm.is_none() {
            return Err(CaptureError::UnsupportedCompositor);
        }
        let output = self.state.output.as_ref().ok_or(CaptureError::OutputUnavailable)?;
        self.state.copy = CopyState::Pending;
        self.state.inverted = false;
        self.state.layout = None;
        manager.capture_output(1, output, &self.queue.handle(), ());
        self.queue.flush()?;
        Ok(())
    }

    fn wait_until(&mut self, timeout: Duration, done: impl Fn(&State) -> bool) -> Result<bool, CaptureError> {
        let mut deadline = Some(Instant::now() + timeout);
        loop {
            if !self.lease.is_current() {
                return Err(CaptureError::Cancelled);
            }
            self.queue.dispatch_pending(&mut self.state)?;
            if let Some(error) = self.state.error.take() {
                return Err(error);
            }
            if done(&self.state) {
                return Ok(true);
            }
            self.queue.flush()?;
            let wait = if self.state.copy == CopyState::WaitingForDamage {
                // A static screen is healthy. Only the compositor and a pause or stop wake this worker.
                deadline = None;
                None
            } else {
                // A mode change ends the unbounded wait even if the old copy never completes.
                let end = deadline.get_or_insert_with(|| Instant::now() + timeout);
                let Some(remaining) = end.checked_duration_since(Instant::now()) else {
                    return Ok(false);
                };
                Some(Timespec::try_from(remaining).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?)
            };
            let Some(reader) = self.queue.prepare_read() else {
                continue;
            };
            let mut fds = [
                PollFd::from_borrowed_fd(reader.connection_fd(), PollFlags::IN),
                PollFd::new(self.lease.wake_fd(), PollFlags::IN),
            ];
            match poll(&mut fds, wait.as_ref()) {
                Ok(0) => return Ok(false),
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(io::Error::from(error).into()),
            }
            if !fds[1].revents().is_empty() {
                self.lease.drain_wake()?;
                continue;
            }
            match reader.read() {
                Ok(_) => {}
                Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

#[derive(Default, PartialEq, Eq)]
enum CopyState {
    #[default]
    Pending,
    WaitingForDamage,
    Ready,
}

#[derive(Default)]
struct State {
    requested: String,
    output: Option<wl_output::WlOutput>,
    manager: Option<ZwlrScreencopyManagerV1>,
    shm: Option<wl_shm::WlShm>,
    synced: bool,
    layout: Option<Layout>,
    buffer: Option<SharedBuffer>,
    copy: CopyState,
    inverted: bool,
    error: Option<CaptureError>,
}

impl State {
    fn submit(&mut self, frame: &ZwlrScreencopyFrameV1, queue: &QueueHandle<Self>) -> Result<(), CaptureError> {
        let layout = self.layout.take().ok_or(CaptureError::UnsupportedFormat)?;
        let shm = self.shm.as_ref().ok_or(CaptureError::UnsupportedCompositor)?;
        if let Some(buffer) = self.buffer.as_ref().filter(|buffer| buffer.matches(layout)) {
            self.copy = CopyState::WaitingForDamage;
            frame.copy_with_damage(buffer.buffer());
        } else {
            // A new layout needs a complete image even if the screen is static.
            let buffer = SharedBuffer::new(layout, shm, queue)?;
            frame.copy(buffer.buffer());
            self.buffer = Some(buffer);
        }
        Ok(())
    }

    fn handle_frame(
        &mut self,
        frame: &ZwlrScreencopyFrameV1,
        event: &Event,
        queue: &QueueHandle<Self>,
    ) -> Result<(), CaptureError> {
        match *event {
            Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                let WEnum::Value(format) = format else {
                    return Err(CaptureError::UnsupportedFormat);
                };
                self.layout = Some(Layout::new(format, width, height, stride)?);
                if frame.version() < 3 {
                    self.submit(frame, queue)?;
                }
            }
            Event::BufferDone => self.submit(frame, queue)?,
            Event::Flags { flags } => {
                let WEnum::Value(flags) = flags else {
                    return Err(CaptureError::UnsupportedFormat);
                };
                self.inverted = flags.contains(Flags::YInvert);
            }
            Event::Ready { .. } => {
                frame.destroy();
                self.copy = CopyState::Ready;
            }
            Event::Failed => {
                frame.destroy();
                return Err(CaptureError::CopyFailed);
            }
            _ => {}
        }
        Ok(())
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        frame: &ZwlrScreencopyFrameV1,
        event: Event,
        _data: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if state.error.is_none() {
            state.error = state.handle_frame(frame, &event, queue).err();
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_output" if version >= 4 => {
                    registry.bind::<wl_output::WlOutput, _, _>(name, 4, queue, name);
                }
                "wl_shm" => state.shm = Some(registry.bind(name, 1, queue, ())),
                "zwlr_screencopy_manager_v1" if version >= 2 => {
                    state.manager = Some(registry.bind(name, version.min(3), queue, ()));
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name }
                if state.output.as_ref().and_then(Proxy::data::<u32>) == Some(&name) =>
            {
                state.error = Some(CaptureError::OutputUnavailable);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_output::Event::Name { name } if name == state.requested => {
                if state.output.is_some() {
                    state.error = Some(CaptureError::OutputUnavailable);
                } else {
                    state.output = Some(output.clone());
                }
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                ..
            } if state.output.as_ref() == Some(output)
                && flags.contains(wl_output::Mode::Current)
                && state.copy == CopyState::WaitingForDamage =>
            {
                state.copy = CopyState::Pending;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _data: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.synced = true;
    }
}

delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore ZwlrScreencopyManagerV1);

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn only_explicit_socket_paths_can_select_a_display() {
        let runtime = Path::new("/run/user/123");
        let socket = Path::new("wayland-7");
        let absolute = runtime.join(socket);
        assert_eq!(display_path(socket, runtime).unwrap(), absolute);
        assert_eq!(display_path(&absolute, Path::new("")).unwrap(), absolute);
        assert!(display_path(Path::new(""), runtime).is_err());
        assert!(display_path(socket, Path::new("relative")).is_err());
    }

    #[test]
    fn blank_output_never_opens_a_default_display() {
        for name in ["", "  "] {
            assert!(matches!(
                WaylandCapture::connect(name, CaptureLease::for_test().unwrap()),
                Err(CaptureError::OutputUnavailable)
            ));
        }
    }

    #[test]
    fn static_output_waits_without_a_timer_but_pause_interrupts_it() -> Result<(), CaptureError> {
        let (client, _server) = UnixStream::pair()?;
        let connection = Connection::from_socket(client)?;
        let lease = CaptureLease::for_test()?;
        let mut capture = WaylandCapture {
            lease: lease.clone(),
            queue: connection.new_event_queue(),
            state: State {
                copy: CopyState::WaitingForDamage,
                ..State::default()
            },
        };
        let pause = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            lease.cancel_for_test();
        });
        let result = capture.wait_until(Duration::from_millis(1), |state| state.copy == CopyState::Ready);
        pause.join().unwrap();
        assert!(matches!(result, Err(CaptureError::Cancelled)));
        Ok(())
    }

    #[test]
    fn timeout_keeps_a_pending_wayland_request() -> Result<(), CaptureError> {
        use std::io::{Read, Write};

        let (client, mut server) = UnixStream::pair()?;
        server.set_read_timeout(Some(Duration::from_secs(1)))?;
        let connection = Connection::from_socket(client)?;
        let mut capture = WaylandCapture {
            lease: CaptureLease::for_test()?,
            queue: connection.new_event_queue(),
            state: State::default(),
        };
        connection.display().sync(&capture.queue.handle(), ());
        assert!(!capture.wait_until(Duration::from_millis(1), |state| state.synced)?);
        // Return wl_callback.done for the original wl_display.sync on the private socket.
        let mut sync = [0; 12];
        server.read_exact(&mut sync)?;
        let mut done = [0; 12];
        done[..4].copy_from_slice(&sync[8..]);
        done[4..8].copy_from_slice(&(12_u32 << 16).to_ne_bytes());
        server.write_all(&done)?;
        assert!(capture.wait_until(Duration::from_secs(1), |state| state.synced)?);
        Ok(())
    }
}

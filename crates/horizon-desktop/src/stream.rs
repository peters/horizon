use std::io;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{EventfdFlags, eventfd};
use rustix::io::{read, retry_on_intr, write};

use crate::wayland::WaylandCapture;
use crate::{Frame, MAX_FPS};

// A change to zero invalidates a copy in flight even if a viewer rejoins before it finishes.
const RATE_MASK: u64 = 0xff;
const EPOCH: u64 = RATE_MASK + 1;
const STOPPED: u64 = u64::MAX;

struct Demand {
    state: AtomicU64,
    interrupt: OwnedFd,
}

impl Demand {
    fn new() -> io::Result<Self> {
        Ok(Self {
            state: AtomicU64::new(0),
            interrupt: eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?,
        })
    }

    fn set(&self, fps: u32) -> bool {
        let rate = u64::from(fps.min(MAX_FPS));
        let mut old = self.load();
        while old != STOPPED && old & RATE_MASK != rate {
            let generation = old & !RATE_MASK;
            let next = if rate == 0 {
                generation.wrapping_add(EPOCH)
            } else {
                generation | rate
            };
            match self
                .state
                .compare_exchange_weak(old, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => {
                    if rate == 0 {
                        self.interrupt();
                    }
                    return true;
                }
                Err(actual) => old = actual,
            }
        }
        false
    }

    fn load(&self) -> u64 {
        self.state.load(Ordering::Acquire)
    }

    fn interrupt(&self) {
        // A full counter is already readable. The generation, never the wake, determines cancellation.
        let _ = retry_on_intr(|| write(&self.interrupt, &1_u64.to_ne_bytes()));
    }
}

/// Identifies the uninterrupted watch that produced an image. Rate changes preserve it.
#[derive(Clone)]
pub struct CaptureLease {
    demand: Arc<Demand>,
    epoch: u64,
}

impl CaptureLease {
    /// Check this under the lock that protects publication and clears the previous watch.
    #[must_use]
    pub fn is_current(&self) -> bool {
        self.rate(self.demand.load()).is_some()
    }

    fn rate(&self, state: u64) -> Option<u64> {
        let rate = state & RATE_MASK;
        (state != STOPPED && rate != 0 && state & !RATE_MASK == self.epoch).then_some(rate)
    }

    // A failure from a cancelled connection must never stop its replacement.
    fn stop_if_current(&self) -> bool {
        self.demand
            .state
            .try_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                self.rate(state).map(|_| STOPPED)
            })
            .is_ok()
    }

    pub(super) fn wake_fd(&self) -> &OwnedFd {
        &self.demand.interrupt
    }

    pub(super) fn drain_wake(&self) -> io::Result<()> {
        retry_on_intr(|| read(self.wake_fd(), &mut [0_u8; 8]))?;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn cancel_for_test(&self) {
        self.demand.set(0);
    }

    #[cfg(test)]
    pub(super) fn for_test() -> io::Result<Self> {
        let demand = Arc::new(Demand::new()?);
        demand.set(30);
        Ok(Self { demand, epoch: 0 })
    }
}

/// A worker that opens a named display only on demand. No queue of stale images.
/// Drop signals cancellation without blocking the calling thread.
pub struct Stream {
    demand: Arc<Demand>,
    worker: thread::Thread,
}

impl Stream {
    /// Start paused. The callbacks run on the capture thread. Keep them short.
    /// Check the lease before publishing an image. The error callback reports a terminal capture error.
    ///
    /// # Errors
    /// Returns an error if the output name is empty or the worker cannot start.
    pub fn wayland(
        output_name: String,
        on_frame: impl Fn(Frame, CaptureLease) + Send + 'static,
        on_error: impl Fn(String) + Send + 'static,
    ) -> io::Result<Self> {
        if output_name.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a Wayland output name is required",
            ));
        }
        Self::start(
            move |lease| WaylandCapture::connect(&output_name, lease),
            WaylandCapture::capture,
            on_frame,
            on_error,
        )
    }

    fn start<C, E: std::fmt::Display>(
        connect: impl Fn(CaptureLease) -> Result<C, E> + Send + 'static,
        capture: impl Fn(&mut C) -> Result<Frame, E> + Send + 'static,
        on_frame: impl Fn(Frame, CaptureLease) + Send + 'static,
        on_error: impl Fn(String) + Send + 'static,
    ) -> io::Result<Self> {
        let demand = Arc::new(Demand::new()?);
        let control = Arc::clone(&demand);
        let join = thread::Builder::new().name("desktop-capture".into()).spawn(move || {
            loop {
                let state = control.load();
                if state == STOPPED {
                    break;
                }
                if state & RATE_MASK == 0 {
                    thread::park();
                    continue;
                }
                let lease = CaptureLease {
                    demand: Arc::clone(&control),
                    epoch: state & !RATE_MASK,
                };
                let result =
                    connect(lease.clone()).and_then(|mut source| pump(&lease, || capture(&mut source), &on_frame));
                if let Err(error) = result
                    && lease.stop_if_current()
                {
                    on_error(error.to_string());
                    break;
                }
            }
        })?;
        Ok(Self {
            demand,
            worker: join.thread().clone(),
        })
    }

    /// Set a maximum rate. Zero releases the display connection. A later request
    /// opens a new connection and starts with a complete image, even on an idle screen.
    pub fn set_rate(&self, fps: u32) {
        if self.demand.set(fps) {
            self.worker.unpark();
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.demand.state.store(STOPPED, Ordering::Release);
        self.demand.interrupt();
        self.worker.unpark();
    }
}

fn pump<E>(
    lease: &CaptureLease,
    mut capture: impl FnMut() -> Result<Frame, E>,
    deliver: &impl Fn(Frame, CaptureLease),
) -> Result<(), E> {
    let mut last_start: Option<Instant> = None;
    while let Some(rate) = lease.rate(lease.demand.load()) {
        let interval = Duration::from_nanos(1_000_000_000_u64.div_ceil(rate));
        if let Some(wait) = last_start.and_then(|start| interval.checked_sub(start.elapsed())) {
            thread::park_timeout(wait);
            continue;
        }
        let started = Instant::now();
        let frame = capture()?;
        if lease.is_current() {
            // No catch-up burst after a slow capture or delivery.
            last_start = Some(started);
            deliver(frame, lease.clone());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, sync_channel};

    const WAIT: Duration = Duration::from_secs(3);

    #[test]
    fn zero_rate_invalidates_in_flight_work_even_after_resume() {
        let old = CaptureLease::for_test().unwrap();
        let demand = &old.demand;
        assert!(demand.set(u32::MAX));
        assert!(!demand.set(MAX_FPS));
        assert_eq!(demand.load(), u64::from(MAX_FPS));
        demand.set(5);
        assert!(old.is_current());
        demand.set(0);
        demand.set(30);
        assert!(!old.is_current());
        assert!(!old.stop_if_current());
        let next = CaptureLease {
            demand: Arc::clone(demand),
            epoch: EPOCH,
        };
        assert!(next.is_current());
        assert!(next.stop_if_current());
        assert!(!next.is_current());
        assert!(!demand.set(30));
    }

    #[test]
    fn pause_discards_stale_copy_and_resume_reopens_source() {
        let (entered, next) = channel();
        let (release, wait) = sync_channel(0);
        let (frames, received) = channel();
        let stream = Stream::start(
            |_| Ok::<_, &'static str>(()),
            move |()| {
                entered.send(()).map_err(|_| "closed")?;
                let pixel = wait.recv_timeout(WAIT).map_err(|_| "closed")?;
                Frame::new(1, 1, vec![pixel; 4]).ok_or("geometry")
            },
            move |f, lease| {
                let _ = frames.send((f.rgba[0], lease));
            },
            |_| {},
        )
        .unwrap();
        assert!(next.recv_timeout(Duration::from_millis(25)).is_err());
        stream.set_rate(1);
        next.recv_timeout(WAIT).unwrap();
        stream.set_rate(0);
        stream.set_rate(1);
        release.send(1).unwrap();
        next.recv_timeout(WAIT).unwrap();
        release.send(2).unwrap();
        let (pixel, lease) = received.recv_timeout(WAIT).unwrap();
        assert_eq!(pixel, 2);
        assert!(lease.is_current());
        drop(stream);
        assert!(!lease.is_current());
        assert!(received.recv_timeout(WAIT).is_err());
    }

    #[test]
    fn capture_failure_is_terminal() {
        let (errors, received) = channel();
        let stream = Stream::start(
            |_| Err::<(), _>("unavailable"),
            |()| panic!("unavailable source"),
            |_, _| panic!("unexpected frame"),
            move |error| errors.send(error).unwrap(),
        )
        .unwrap();
        stream.set_rate(60);
        assert_eq!(received.recv_timeout(WAIT).unwrap(), "unavailable");
        stream.set_rate(30);
        assert!(received.recv_timeout(WAIT).is_err());
    }
}

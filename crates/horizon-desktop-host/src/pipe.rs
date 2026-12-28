//! Keep disconnects, cancellation and time limits effective under backpressure.
use std::io;
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{FileType, OFlags, fcntl_getfl, fcntl_setfl, fstat};
use rustix::io::Errno;

pub const TICK: Duration = Duration::from_millis(50);

pub fn is_transport(fd: &impl AsFd) -> io::Result<bool> {
    Ok(matches!(
        FileType::from_raw_mode(fstat(fd)?.st_mode),
        FileType::Fifo | FileType::Socket
    ))
}

fn wait(fds: &mut [PollFd<'_>], timeout: Duration) -> io::Result<()> {
    let ts = Timespec::try_from(timeout).map_err(|_| io::Error::other("invalid timeout"))?;
    poll(fds, Some(&ts))?;
    Ok(())
}

pub enum Status {
    Closed,
    Idle,
    Data,
}

pub fn status(input: &impl AsFd, output: &impl AsFd, timeout: Duration) -> io::Result<Status> {
    let mut fds = [
        PollFd::new(input, PollFlags::IN),
        PollFd::new(output, PollFlags::empty()),
    ];
    wait(&mut fds, timeout)?;
    if fds.iter().any(|fd| {
        fd.revents()
            .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL)
    }) {
        return Ok(Status::Closed);
    }
    Ok(if fds[0].revents().contains(PollFlags::IN) {
        Status::Data
    } else {
        Status::Idle
    })
}

pub struct Writer<T> {
    fd: T,
    timeout: Duration,
}

impl<T: AsFd> Writer<T> {
    pub fn new(fd: T, timeout: Duration) -> io::Result<Self> {
        fcntl_setfl(&fd, fcntl_getfl(&fd)? | OFlags::NONBLOCK)?;
        Ok(Self { fd, timeout })
    }

    pub fn send(&self, mut bytes: &[u8], stopped: &AtomicBool) -> io::Result<()> {
        let start = Instant::now();
        while !bytes.is_empty() {
            if stopped.load(Ordering::Acquire) || start.elapsed() >= self.timeout {
                return Err(io::Error::other("desktop pipe stopped or stalled"));
            }
            match rustix::io::write(&self.fd, bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(sent) => bytes = &bytes[sent..],
                Err(Errno::AGAIN) => wait(&mut [PollFd::new(&self.fd, PollFlags::OUT)], TICK)?,
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

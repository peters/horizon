//! SSH owns the lifetime and authorizes each viewer. Only the pinned TLS connection of
//! an authorized viewer can receive a picture or send an input command.
mod control;
mod flow;
mod frames;
mod grant;
pub(crate) mod personal;
mod session;
mod socket;
mod source;

use std::io;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags};

use crate::bridge::Bridge;
use crate::pipe::Writer;
use crate::{Access, CONSENT_LIMIT, adapter};

use self::control::{invalid, mode};
use self::frames::{Frame, Frames};
use self::grant::Grant;
use self::session::Session;
use self::socket::Peer;

pub(super) fn run(access: &mut Access, stopped: &Arc<AtomicBool>) -> io::Result<()> {
    let addr = socket::address()?;
    let (mut picker, commands, frames) = adapter::Adapter::start(access, true)?;
    let native = Writer::new(commands, Duration::from_millis(500))?;
    let ssh = Writer::new(io::stdout(), Duration::from_millis(500))?;
    let bridge = Arc::new(Bridge::for_access(access));
    let (tx, mut rx) = frames::channel()?;
    let worker = crate::start_capture(&bridge, stopped, frames, tx)?;
    let mut session = Session::new(addr, &bridge, native, ssh, stopped);
    let start = Instant::now();
    let limit = access.limit();
    let mut watch = Watch {
        limit: access.unwatched_limit(),
        last: start,
    };
    let result = (|| {
        let stdin = io::stdin();
        while !stopped.load(Ordering::Acquire) && start.elapsed() < limit {
            #[cfg(target_os = "linux")]
            access.check()?;
            if worker.is_finished() || picker.exited()? {
                return Err(io::Error::other("desktop sharing ended"));
            }
            if !session.ready && start.elapsed() >= CONSENT_LIMIT {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if watch.abandoned(session.watched(), Instant::now()) {
                break;
            }
            if !session.step(&stdin, &io::stdout(), &mut rx)? {
                break;
            }
        }
        Ok(())
    })();
    stopped.store(true, Ordering::Release);
    // Drop the receiver before joining a producer blocked on the one-item queue.
    drop(session);
    drop(rx);
    drop(picker);
    let _ = worker.join();
    result
}

struct Watch {
    limit: Option<Duration>,
    last: Instant,
}

impl Watch {
    /// A grant needs a renewal from the Home, so it also ends when the Home disappears.
    fn abandoned(&mut self, granted: bool, now: Instant) -> bool {
        if granted {
            self.last = now;
        }
        self.limit.is_some_and(|limit| now.duration_since(self.last) >= limit)
    }
}

fn peer_poll(peer: &Peer) -> PollFd<'_> {
    let flags = if peer.pending() {
        PollFlags::IN | PollFlags::OUT
    } else {
        PollFlags::IN
    };
    PollFd::new(&peer.socket, flags)
}

#[cfg(test)]
mod tests;

//! One proxied connection: its two sockets, its two lanes and the threads between them.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, Scope};
use std::time::Duration;

use socket2::SockRef;

use super::lane::{Lane, MAX_PIECE_BYTES, Parcel, Step};
use super::link::Link;
use super::sockets;
use crate::model::ns_to_duration;
use crate::profile::{Direction, GapSchedule, NetworkProfile};

/// Longest time that a thread waits in one socket call before it looks at the link again.
const SOCKET_SLICE: Duration = Duration::from_millis(250);

/// Why the threads of a connection stop.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Halt {
    /// Its sockets are closed.
    Severed,
    /// Its path is dead: the sockets stay open, and nobody reads or writes them again.
    Stranded,
}

struct SharedLane {
    state: Mutex<Lane>,
    changed: Condvar,
}

impl SharedLane {
    fn new(lane: Lane) -> Self {
        Self {
            state: Mutex::new(lane),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Lane> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut Lane)) {
        change(&mut self.lock());
        self.changed.notify_all();
    }
}

pub(super) struct Connection {
    client: TcpStream,
    upstream: OnceLock<TcpStream>,
    up: SharedLane,
    down: SharedLane,
    halt: OnceLock<Halt>,
}

impl Connection {
    pub(super) fn new(client: TcpStream, profile: NetworkProfile, seed: u64, gap: Option<GapSchedule>) -> Self {
        let _ = sockets::size_buffers(&SockRef::from(&client), profile);
        let lane = |direction| SharedLane::new(Lane::new(profile, direction, seed, gap));
        Self {
            client,
            upstream: OnceLock::new(),
            up: lane(Direction::Up),
            down: lane(Direction::Down),
            halt: OnceLock::new(),
        }
    }

    const fn lane(&self, direction: Direction) -> &SharedLane {
        match direction {
            Direction::Up => &self.up,
            Direction::Down => &self.down,
        }
    }

    /// Wakes every thread of the connection after a change of the link.
    pub(super) fn wake(&self) {
        self.up.update(|_| ());
        self.down.update(|_| ());
    }

    pub(super) fn set_profile(&self, profile: NetworkProfile, gap: Option<GapSchedule>) {
        for socket in [Some(&self.client), self.upstream.get()].into_iter().flatten() {
            let _ = sockets::size_buffers(&SockRef::from(socket), profile);
        }
        self.up.update(|lane| lane.set_profile(profile, gap));
        self.down.update(|lane| lane.set_profile(profile, gap));
    }

    /// Leaves the connection open and silent. Its buffers fill, as on a real dead path.
    pub(super) fn strand(&self) {
        if self.halt.set(Halt::Stranded).is_ok() {
            self.wake();
        }
    }

    pub(super) fn is_stranded(&self) -> bool {
        self.halt.get() == Some(&Halt::Stranded)
    }

    /// Closes a connection that is not stranded.
    pub(super) fn sever(&self) {
        let _ = self.halt.set(Halt::Severed);
        if !self.is_stranded() {
            self.close();
        }
    }

    /// Closes the connection, also a stranded one.
    pub(super) fn close(&self) {
        let _ = self.halt.set(Halt::Severed);
        let _ = self.client.shutdown(Shutdown::Both);
        if let Some(upstream) = self.upstream.get() {
            let _ = upstream.shutdown(Shutdown::Both);
        }
        self.wake();
    }

    /// Waits until `look` returns a value. Returns `None` when the lane or the connection ends.
    fn wait_for<T>(
        &self,
        link: &Link,
        direction: Direction,
        mut look: impl FnMut(&mut Lane, u64) -> Step<T>,
    ) -> Option<T> {
        let shared = self.lane(direction);
        let mut lane = shared.lock();
        loop {
            if self.halt.get().is_some() || lane.is_closed() {
                return None;
            }
            let now_ns = link.clock.now_ns();
            lane = match look(&mut lane, now_ns) {
                Step::Ready(value) => return Some(value),
                Step::Wait(None) => shared.changed.wait(lane).unwrap_or_else(PoisonError::into_inner),
                Step::Wait(Some(at_ns)) => {
                    let pause = ns_to_duration(at_ns.saturating_sub(now_ns));
                    let pause = link.clock.max_wait_slice().map_or(pause, |slice| pause.min(slice));
                    let (lane, _) = shared
                        .changed
                        .wait_timeout(lane, pause)
                        .unwrap_or_else(PoisonError::into_inner);
                    lane
                }
            };
        }
    }

    /// Runs the connection until both directions have ended or the connection halts.
    pub(super) fn run(&self, link: &Link, target: SocketAddr) {
        let _ = self.client.set_nodelay(true);
        set_slices(&self.client);
        thread::scope(|scope| {
            // The client may send, wait or leave before the target answers.
            let upstream = spawn(scope, "up-r", || self.read_from(link, Direction::Up, &self.client))
                .then(|| self.open_upstream(link, target))
                .flatten();
            let Some(upstream) = upstream else {
                self.sever();
                return;
            };
            link.record_open();
            let started = spawn(scope, "down-r", || self.read_from(link, Direction::Down, upstream))
                && spawn(scope, "down-w", || self.write_to(link, Direction::Down, &self.client));
            if started {
                self.write_to(link, Direction::Up, upstream);
            } else {
                self.sever();
            }
        });
    }

    /// Connects to the target when the link carries data.
    fn open_upstream(&self, link: &Link, target: SocketAddr) -> Option<&TcpStream> {
        let mut was_frozen = false;
        let client_left = self.wait_for(link, Direction::Up, |lane, _| {
            if link.is_frozen() {
                was_frozen = true;
                return Step::Wait(None);
            }
            Step::Ready(was_frozen && lane.holds_end())
        })?;
        // No packet of a client that gave up in an outage ever reaches the target.
        if client_left {
            return None;
        }
        let upstream = sockets::connect(target, link.profile()).ok()?;
        let _ = upstream.set_nodelay(true);
        set_slices(&upstream);
        Some(self.upstream.get_or_init(|| upstream))
    }

    /// Reads one side into its lane while the lane has room.
    fn read_from(&self, link: &Link, direction: Direction, mut source: &TcpStream) {
        let mut buf = [0u8; MAX_PIECE_BYTES];
        while let Some(room) = self.wait_for(link, direction, |lane, _| lane.room()) {
            let end = match source.read(&mut buf[..room]) {
                Ok(0) => Shutdown::Write,
                Ok(len) => {
                    let bytes = buf[..len].to_vec();
                    let now_ns = link.clock.now_ns();
                    self.lane(direction)
                        .update(|lane| lane.push_data(now_ns, bytes, link.stalls_enabled()));
                    link.record_scheduled(len);
                    continue;
                }
                Err(err) if is_slice_end(&err) => continue,
                Err(_) => Shutdown::Both,
            };
            self.lane(direction).update(|lane| lane.push_end(end));
            return;
        }
    }

    /// Writes one lane to its receiver, and then the end of the stream.
    fn write_to(&self, link: &Link, direction: Direction, receiver: &TcpStream) {
        let end = loop {
            let next = self.wait_for(link, direction, |lane, now_ns| {
                if link.is_frozen() {
                    Step::Wait(None)
                } else {
                    lane.next_due(now_ns)
                }
            });
            match next {
                Some(Parcel::Data { bytes, decision }) => {
                    if !self.write_all(link, direction, receiver, &bytes) {
                        break Shutdown::Both;
                    }
                    link.record_delivered(direction, bytes.len() as u64, decision);
                    // The lane has room again.
                    self.lane(direction).changed.notify_all();
                }
                Some(Parcel::End(how)) => break how,
                None => break Shutdown::Both,
            }
        };
        if !self.is_stranded() {
            let _ = receiver.shutdown(end);
        }
        self.lane(direction).update(Lane::close);
    }

    /// Writes one piece in slices, because a receiver that does not read must not hide an outage.
    fn write_all(&self, link: &Link, direction: Direction, mut receiver: &TcpStream, mut bytes: &[u8]) -> bool {
        while !bytes.is_empty() {
            let open = self.wait_for(link, direction, |_, _| {
                if link.is_frozen() {
                    Step::Wait(None)
                } else {
                    Step::Ready(())
                }
            });
            if open.is_none() {
                return false;
            }
            match receiver.write(bytes) {
                Ok(0) => return false,
                Ok(len) => bytes = &bytes[len..],
                Err(err) if is_slice_end(&err) => {}
                Err(_) => return false,
            }
        }
        true
    }
}

/// Runs a connection in its own thread, if the link accepts it, and forgets it when it has ended.
pub(super) fn start(link: &Arc<Link>, client: TcpStream, target: SocketAddr) {
    let Some((id, connection)) = link.admit(client) else {
        return;
    };
    let owner = Arc::clone(link);
    let started = thread::Builder::new()
        .name("horizon-netsim-up-w".to_owned())
        .spawn(move || {
            connection.run(&owner, target);
            // A stranded connection keeps its sockets open until the proxy stops.
            if !connection.is_stranded() {
                owner.remove(id);
            }
        });
    if started.is_err() {
        link.remove(id);
    }
}

fn spawn<'scope>(scope: &'scope Scope<'scope, '_>, name: &str, work: impl FnOnce() + Send + 'scope) -> bool {
    thread::Builder::new()
        .name(format!("horizon-netsim-{name}"))
        .spawn_scoped(scope, work)
        .is_ok()
}

fn set_slices(socket: &TcpStream) {
    let _ = socket.set_read_timeout(Some(SOCKET_SLICE));
    let _ = socket.set_write_timeout(Some(SOCKET_SLICE));
}

fn is_slice_end(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

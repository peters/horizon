//! Local owner commands and the network viewer are separate trust boundaries.
//! A viewer cannot request enrollment, select a screen or change permission.
mod live;
mod pairing;
mod store;

use std::io;
use std::net::SocketAddrV4;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

use super::{
    invalid, mode, peer_poll,
    socket::{self, Invitation},
};
use crate::pipe::{self, Writer};
use live::{Live, Setup};
use pairing::{Offer, Pending, hex};
use store::{Enrollment, Store};

type DigestBytes = [u8; 32];

fn device_id(digest: &DigestBytes) -> String {
    hex(&digest[..6])
}

fn wait(fds: &mut [PollFd<'_>], timeout: Duration) -> io::Result<()> {
    let timeout = Timespec::try_from(timeout).map_err(|_| invalid())?;
    match poll(fds, Some(&timeout)) {
        Ok(_) | Err(Errno::INTR) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

struct Link {
    endpoint: SocketAddrV4,
    listener: Invitation,
}

enum Activity {
    Idle,
    Setup(Setup),
    Offering(Offer),
    Comparing(Box<Pending>),
    Active(Box<Live>),
}

struct Host<W: AsFd> {
    store: Store,
    enrollment: Option<Enrollment>,
    link: Option<Link>,
    activity: Activity,
    next_check: Instant,
    stopped: Arc<AtomicBool>,
    output: Option<Writer<W>>,
    partial: Vec<u8>,
    address: fn() -> io::Result<SocketAddrV4>,
    capture: fn(bool) -> io::Result<crate::adapter::Source>,
}

impl<W: AsFd> Host<W> {
    fn send(&self, message: &str) -> io::Result<()> {
        if let Some(output) = &self.output {
            output.send(message.as_bytes(), &self.stopped)?;
        }
        Ok(())
    }

    fn status(&self) -> io::Result<()> {
        if let Some(state) = &self.enrollment {
            self.send(&format!("ON {}\n", mode(state.control)))?;
            for hash in &state.devices {
                self.send(&format!("DEVICE {}\n", device_id(hash)))?;
            }
        } else {
            self.send("OFF\n")?;
        }
        self.send("IDLE\n")
    }

    fn finish(&mut self, reason: Option<&str>) -> io::Result<()> {
        self.activity = Activity::Idle;
        if let Some(link) = &mut self.link {
            link.listener.reset();
        }
        if let Some(reason) = reason {
            self.send(&format!("ERROR {reason}\n"))?;
        }
        self.send("IDLE\n")
    }

    fn listen(&mut self) -> io::Result<()> {
        let Some(state) = &self.enrollment else {
            return Ok(());
        };
        let now = Instant::now();
        self.next_check = now + Duration::from_secs(2);
        let addr = (self.address)().ok();
        if self.link.as_ref().is_some_and(|link| Some(link.endpoint) == addr) {
            return Ok(());
        }
        if self.link.take().is_some() {
            self.finish(Some("NETWORK"))?;
            return Ok(());
        }
        let Some(endpoint) = addr else { return Ok(()) };
        if let Ok(listener) = Invitation::listen(endpoint, &state.identity) {
            self.link = Some(Link { endpoint, listener });
            self.status()?;
        }
        Ok(())
    }

    fn serve(&mut self, input: &impl AsFd) -> io::Result<()> {
        self.next_check = Instant::now();
        self.listen()?;
        if self.link.is_none() {
            self.status()?;
            if self.enrollment.is_some() {
                self.finish(Some("NETWORK"))?;
            }
        }
        while !self.stopped.load(Ordering::Acquire) {
            if self.enrollment.is_some() && Instant::now() >= self.next_check {
                self.listen()?;
            }
            if !self.step(input)? {
                break;
            }
        }
        Ok(())
    }

    fn step(&mut self, input: &impl AsFd) -> io::Result<bool> {
        let ready = {
            let mut fds = Vec::with_capacity(8);
            fds.push(PollFd::new(input, PollFlags::IN));
            let busy = matches!(self.activity, Activity::Active(_) | Activity::Comparing(_));
            if busy && let Some(link) = &self.link {
                fds.push(PollFd::new(&link.listener.listener, PollFlags::IN));
            }
            match &self.activity {
                Activity::Active(live) => live.poll(&mut fds),
                Activity::Comparing(pending) => fds.push(peer_poll(&pending.peer)),
                Activity::Idle | Activity::Offering(_) => {
                    if let Some(link) = &self.link {
                        if link.listener.accepting() {
                            fds.push(PollFd::new(&link.listener.listener, PollFlags::IN));
                        }
                        fds.extend(link.listener.candidates().iter().map(peer_poll));
                    }
                }
                Activity::Setup(_) => {}
            }
            let timeout = if matches!(self.activity, Activity::Idle) {
                Duration::from_millis(500)
            } else {
                pipe::TICK
            };
            wait(&mut fds, timeout)?;
            let event = fds[0].revents();
            if event.intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL) {
                return Ok(false);
            }
            if busy
                && fds.get(1).is_some_and(|fd| fd.revents().contains(PollFlags::IN))
                && let Some(link) = &self.link
            {
                // Refuse concurrent viewers immediately. Do not start a pending
                // connection as soon as the owner stops the current session.
                let _ = link.listener.listener.accept();
            }
            event.contains(PollFlags::IN)
        };
        if self.stopped.load(Ordering::Acquire) {
            return Ok(false);
        }
        if ready && !self.read_local(input)? {
            return Ok(false);
        }
        self.advance(Instant::now())?;
        Ok(true)
    }

    fn read_local(&mut self, input: &impl AsFd) -> io::Result<bool> {
        let mut buf = [0; 512];
        let count = rustix::io::read(input, &mut buf)?;
        for byte in &buf[..count] {
            if *byte == b'\n' {
                let bytes = std::mem::take(&mut self.partial);
                let line = str::from_utf8(&bytes).map_err(|_| invalid())?;
                self.command(line)?;
            } else if self.partial.len() < 128 && (32..=126).contains(byte) {
                self.partial.push(*byte);
            } else {
                return Err(invalid());
            }
        }
        Ok(count != 0)
    }

    fn command(&mut self, line: &str) -> io::Result<()> {
        if line == "DISABLE" {
            self.activity = Activity::Idle;
            self.link = None;
            self.enrollment = None;
            self.store.remove()?;
            let result = live::forget();
            self.send("OFF\n")?;
            return self.finish(result.err().map(|_| "PERMISSION"));
        }
        if let Some(id) = line.strip_prefix("REVOKE ") {
            let state = self.enrollment.as_mut().ok_or_else(invalid)?;
            let Some(index) = state.devices.iter().position(|hash| device_id(hash) == id) else {
                return self.finish(Some("INVALID"));
            };
            self.activity = Activity::Idle;
            state.devices.remove(index);
            self.store.write(state)?;
            self.send(&format!("REMOVED {id}\n"))?;
            return self.finish(None);
        }
        match (&self.activity, line) {
            (Activity::Idle, "ENABLE view" | "ENABLE control") if self.enrollment.is_none() => {
                if (self.address)().is_err() {
                    return self.finish(Some("NETWORK"));
                }
                let control = line == "ENABLE control";
                match live::forget().and_then(|()| Setup::start(control)) {
                    Ok(setup) => self.activity = Activity::Setup(setup),
                    Err(_) => return self.finish(Some("PERMISSION")),
                }
            }
            (Activity::Idle, _) if line.starts_with("INVITE ") => return self.invite(&line[7..]),
            (Activity::Comparing(_), _) if line.starts_with("ALLOW ") => return self.approve(&line[6..]),
            (_, "CANCEL" | "STOP") => return self.finish(None),
            _ => return self.finish(Some("INVALID")),
        }
        Ok(())
    }

    fn invite(&mut self, name: &str) -> io::Result<()> {
        let Some(state) = &self.enrollment else {
            return self.finish(Some("PERMISSION"));
        };
        if state.devices.len() >= store::MAX_DEVICES {
            return self.finish(Some("FULL"));
        }
        let Some(link) = &mut self.link else {
            return self.finish(Some("NETWORK"));
        };
        link.listener.reset();
        let Ok((offer, payload)) = Offer::new(
            *link.endpoint.ip(),
            &link.listener.fingerprint,
            name,
            state.control,
            Instant::now(),
        ) else {
            return self.finish(Some("INVALID"));
        };
        self.activity = Activity::Offering(offer);
        self.send(&payload)
    }

    fn approve(&mut self, code: &str) -> io::Result<()> {
        let Activity::Comparing(mut pending) = std::mem::replace(&mut self.activity, Activity::Idle) else {
            return Err(invalid());
        };
        let Ok(hash) = pending.confirm(code, Instant::now()) else {
            return self.finish(Some("INVALID"));
        };
        let state = self.enrollment.as_mut().ok_or_else(invalid)?;
        if state.add(hash).is_err() {
            return self.finish(Some("INVALID"));
        }
        self.store.write(state)?;
        self.send(&format!("DEVICE {}\n", device_id(&hash)))?;
        let _ = pending.peer.queue(b"SAVED\n").and_then(|()| pending.peer.flush());
        self.finish(None)
    }

    fn advance(&mut self, now: Instant) -> io::Result<()> {
        match &mut self.activity {
            Activity::Setup(setup) => {
                let control = setup.control;
                match setup.ready() {
                    Ok(false) => (),
                    Ok(true) => {
                        let state = Enrollment::new(control)?;
                        self.store.write(&state)?;
                        self.enrollment = Some(state);
                        self.activity = Activity::Idle;
                        self.listen()?;
                        if self.link.is_none() {
                            self.status()?;
                            self.finish(Some("NETWORK"))?;
                        }
                    }
                    Err(_) => self.finish(Some("PERMISSION"))?,
                }
            }
            Activity::Offering(offer) if now >= offer.expires => self.finish(Some("EXPIRED"))?,
            Activity::Comparing(candidate) => {
                if now >= candidate.offer.expires {
                    return self.finish(Some("EXPIRED"));
                }
                match candidate.advance() {
                    Ok(true) => {
                        let text = format!("VERIFY {}\n", candidate.number);
                        self.send(&text)?;
                    }
                    Ok(false) => (),
                    Err(_) => return self.finish(Some("INVALID")),
                }
            }
            Activity::Active(live) => match live.advance() {
                Ok(true) => (),
                Err(_) if !live.ready() => self.finish(Some("PERMISSION"))?,
                _ => self.finish(None)?,
            },
            Activity::Idle | Activity::Offering(_) => self.accept(now)?,
        }
        Ok(())
    }

    fn accept(&mut self, now: Instant) -> io::Result<()> {
        let (Some(link), Some(state)) = (&mut self.link, &self.enrollment) else {
            return Ok(());
        };
        let candidate = link.listener.admit_matching(now, |digest| match &self.activity {
            Activity::Offering(offer) => offer.matches(digest).then_some(None),
            Activity::Idle => state.lookup(digest).map(Some),
            _ => None,
        })?;
        let Some((peer, id)) = candidate else { return Ok(()) };
        link.listener.reset();
        if let Some(id) = id {
            let Ok(live) =
                (self.capture)(state.control).and_then(|source| Live::start(peer, id, state.control, source))
            else {
                return self.finish(Some("PERMISSION"));
            };
            self.send(&format!("ACTIVE {}\n", live.device))?;
            self.activity = Activity::Active(Box::new(live));
        } else {
            let Activity::Offering(offer) = std::mem::replace(&mut self.activity, Activity::Idle) else {
                return Err(invalid());
            };
            let Ok(candidate) = Pending::new(offer, peer, state.control) else {
                return self.finish(Some("INVALID"));
            };
            self.activity = Activity::Comparing(Box::new(candidate));
        }
        Ok(())
    }
}

fn local_user() -> bool {
    let uid = rustix::process::geteuid();
    !uid.is_root()
        && uid == rustix::process::getuid()
        && ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
            .iter()
            .all(|key| std::env::var_os(key).is_none())
}

pub(crate) fn run(detached: bool) -> io::Result<()> {
    if !local_user() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let stopped = Arc::new(AtomicBool::new(false));
    for signal in [SIGHUP, SIGINT, SIGTERM] {
        signal_hook::flag::register(signal, Arc::clone(&stopped))?;
    }
    let input = io::stdin();
    let output = io::stdout();
    let controller = if detached {
        None
    } else {
        if !pipe::is_transport(&input)? || !pipe::is_transport(&output)? {
            return Err(invalid());
        }
        Some(Writer::new(output, Duration::from_millis(500))?)
    };
    let home = std::env::home_dir().ok_or_else(invalid)?;
    let store = Store::open(&home);
    let result = store.and_then(|store| {
        let enrollment = store.read()?;
        if detached && enrollment.as_ref().is_none_or(|state| state.devices.is_empty()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut host = Host {
            store,
            enrollment,
            link: None,
            activity: Activity::Idle,
            next_check: Instant::now(),
            stopped: Arc::clone(&stopped),
            output: controller,
            partial: vec![],
            address: socket::address,
            capture: crate::adapter::Adapter::personal,
        };
        if detached {
            let (parked, _keep_alive) = UnixStream::pair()?;
            host.serve(&parked)
        } else {
            host.serve(&input)
        }
    });
    if let Err(error) = &result
        && !detached
    {
        let message = if error.kind() == io::ErrorKind::WouldBlock {
            b"ERROR BUSY\n".as_slice()
        } else {
            b"ERROR STORAGE\n"
        };
        let _ = rustix::io::write(io::stdout(), message);
    }
    result.map_err(|_| io::Error::other("personal desktop unavailable"))
}

#[cfg(test)]
mod tests;

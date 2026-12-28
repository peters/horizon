//! A single panel worker handles SSH lifetime, decoding and bounded, interruptible duplex I/O.
use std::io::{self, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command as Process, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use mio::{Events, Interest, Poll, Token, Waker};

use super::{Command, DesktopTarget, Failure, Session, SshConnection, managed, protocol};
use crate::machines_file::{validate_ssh_host, validate_ssh_user};

const APPROVAL_LIMIT: Duration = Duration::from_mins(2);
const STALL_LIMIT: Duration = Duration::from_secs(10);

fn ssh_command(ssh: &SshConnection, control: bool) -> Result<Process, Failure> {
    if validate_ssh_host(&ssh.host).is_err()
        || ssh.user.as_deref().is_some_and(|user| validate_ssh_user(user).is_err())
        || ssh.port == Some(0)
        || ssh.remote_command.is_some()
        || ssh.identity_file.is_some()
        || ssh.proxy_jump.is_some()
        || !ssh.extra_args.is_empty()
    {
        return Err(Failure::Destination);
    }
    // A user config could silently add a proxy, local command or a multiplexed connection.
    let mut command = Process::new("ssh");
    command.args(["-F", "none", "-T"]);
    for option in [
        "StrictHostKeyChecking=yes",
        "UpdateHostKeys=no",
        "ClearAllForwardings=yes",
        "ForwardAgent=no",
        "ForwardX11=no",
        "PermitLocalCommand=no",
        "EscapeChar=none",
    ] {
        command.args(["-o", option]);
    }
    command.args(ssh.ssh_probe_transport_args(10)).arg(if control {
        r#"exec "$HOME/.local/lib/horizon/horizon-desktop-host" --stdio --control"#
    } else {
        r#"exec "$HOME/.local/lib/horizon/horizon-desktop-host" --stdio"#
    });
    Ok(command)
}

fn launch(session: &Session, target: &DesktopTarget, peer: UnixStream) -> Result<Child, Failure> {
    let mut command = match target {
        DesktopTarget::Attended(ssh) => ssh_command(ssh, session.control)?,
        DesktopTarget::Managed(id) => managed::ssh_command(id, session.control)?,
    };
    let input = peer.try_clone().map_err(|_| Failure::Launch)?;
    command
        .stdin(Stdio::from(OwnedFd::from(input)))
        .stdout(Stdio::from(OwnedFd::from(peer)))
        .stderr(Stdio::null());
    if session.lock().stopped {
        return Err(Failure::Closed);
    }
    command.spawn().map_err(|_| Failure::Launch)
}

pub(super) fn run(session: &Session, target: &DesktopTarget) {
    let open = || {
        let (local, peer) = UnixStream::pair().map_err(|_| Failure::Launch)?;
        let channel = Channel::new(session, local).map_err(|_| Failure::Worker)?;
        let child = launch(session, target, peer)?;
        Ok((channel, child))
    };
    match open() {
        Ok((mut channel, mut child)) => {
            let error = channel.receive(target).err();
            session.end(error);
            channel.close();
            reap(&mut child);
        }
        Err(error) => session.end(Some(error)),
    }
}

fn reap(child: &mut Child) {
    // Stdin EOF also cancels an outstanding approval prompt. Allow time for remote releases.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(kind = ?error.kind(), "Cannot check desktop SSH process");
                break;
            }
        }
    }
    if let Err(error) = child.kill() {
        tracing::warn!(kind = ?error.kind(), "Cannot stop desktop SSH process");
    }
    if let Err(error) = child.wait() {
        tracing::warn!(kind = ?error.kind(), "Cannot reap desktop SSH process");
    }
}

struct Channel<'a> {
    session: &'a Session,
    stream: mio::net::UnixStream,
    _wake: Arc<Waker>,
    poll: Poll,
    events: Events,
    output: Vec<u8>,
    sent: usize,
    generation: Option<u64>,
    approved: bool,
    approval_deadline: Instant,
    stall_deadline: Option<Instant>,
}

impl<'a> Channel<'a> {
    fn new(session: &'a Session, stream: UnixStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        let mut stream = mio::net::UnixStream::from_std(stream);
        let poll = Poll::new()?;
        poll.registry()
            .register(&mut stream, Token(0), Interest::READABLE | Interest::WRITABLE)?;
        let waker = Arc::new(Waker::new(poll.registry(), Token(1))?);
        session
            .worker
            .set(Arc::downgrade(&waker))
            .map_err(|_| io::Error::other("duplicate worker"))?;
        Ok(Self {
            session,
            stream,
            _wake: waker,
            poll,
            events: Events::with_capacity(4),
            output: Vec::new(),
            sent: 0,
            generation: None,
            approved: false,
            approval_deadline: Instant::now() + APPROVAL_LIMIT,
            stall_deadline: None,
        })
    }

    fn receive(&mut self, target: &DesktopTarget) -> Result<(), Failure> {
        let session = self.session;
        let mut reader = BufReader::new(self);
        protocol::handshake(&mut reader, target, session.control).map_err(|error| {
            if error.kind() == io::ErrorKind::TimedOut {
                Failure::Timeout
            } else if matches!(target, DesktopTarget::Managed(_)) {
                Failure::ManagedAccess
            } else {
                Failure::Approval
            }
        })?;
        // A conforming helper waits for demand. Reject any record prefetched before our first rate.
        if !reader.buffer().is_empty() {
            return Err(Failure::Protocol);
        }
        reader.get_mut().approved = true;
        session.ready();
        let mut decoder = protocol::Decoder::new().map_err(|_| Failure::Worker)?;
        while !session.lock().stopped {
            let event = decoder.read(&mut reader).map_err(|error| match error.kind() {
                io::ErrorKind::InvalidData => Failure::Protocol,
                io::ErrorKind::TimedOut => Failure::Timeout,
                _ => Failure::Closed,
            })?;
            session.accept(event).map_err(|_| Failure::Protocol)?;
        }
        Ok(())
    }

    fn close(&mut self) {
        if self.approved
            && self.sent == 0
            && let Err(error) = self.stream.write_all(b"stop\n")
        {
            tracing::debug!(kind = ?error.kind(), "Desktop stop unavailable, closing SSH stdin");
        }
        if let Err(error) = self.stream.shutdown(Shutdown::Write) {
            tracing::debug!(kind = ?error.kind(), "Desktop SSH channel already closed");
        }
    }

    fn write_pending(&mut self) -> io::Result<()> {
        loop {
            let mut state = self.session.lock();
            if state.stopped {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            if self.generation.is_some_and(|g| g != state.generation) {
                // A partially written old input must never become a valid command after a pause.
                if self.sent > 0 {
                    return Err(io::ErrorKind::ConnectionAborted.into());
                }
                self.output.clear();
                self.generation = None;
            }
            if self.output.is_empty() {
                let Some(command) = state.queue.pop_front() else {
                    return Ok(());
                };
                self.generation = (!matches!(command, Command::Rate(0))).then_some(state.generation);
                drop(state);
                protocol::encode(&mut self.output, &command)?;
                continue;
            }
            // Only a nonblocking write occurs under the lock, linearized against a pause.
            match self.stream.write(&self.output[self.sent..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(size) => self.sent += size,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) => return Err(error),
            }
            if self.sent == self.output.len() {
                if self.output.as_slice() == b"rate 0\n" {
                    state.sent_pauses += 1;
                }
                self.output.clear();
                self.sent = 0;
                self.generation = None;
            }
        }
    }

    fn service(&mut self) -> io::Result<Option<Duration>> {
        let now = Instant::now();
        if self.approved {
            self.session.release(Some(now));
            self.write_pending()?;
        }
        let state = self.session.lock();
        if state.stopped {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        let stalled = state.sent_pauses > 0 || !self.output.is_empty();
        if stalled {
            self.stall_deadline.get_or_insert(now + STALL_LIMIT);
        } else {
            self.stall_deadline = None;
        }
        let deadline = if self.approved {
            self.stall_deadline
        } else {
            Some(self.approval_deadline)
        };
        if deadline.is_some_and(|limit| now >= limit) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(deadline
            .into_iter()
            .chain(state.release_at)
            .min()
            .map(|limit| limit.saturating_duration_since(now)))
    }
}

// BufReader and read_exact can wait on partial records while still servicing stop, pause and input.
impl Read for Channel<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let timeout = self.service()?;
            match self.stream.read(buf) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.poll.poll(&mut self.events, timeout)?;
                }
                result => return result,
            }
        }
    }
}

#[cfg(test)]
mod tests;

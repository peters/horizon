//! Restricted SSH endpoint. The socket unit selects the policy and the worker owns the protocol.
use std::ffi::OsStr;
use std::io;
use std::ops::Range;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{FileType, OFlags, fcntl_getfl, fcntl_setfl, fstat};
use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with, sockopt};
use rustix::process::{Uid, geteuid, getuid};

use crate::pipe;

const CHUNK_SIZE: usize = 8192;
const GRACE: Duration = Duration::from_secs(5);
const STALL: Duration = Duration::from_secs(10);

fn requested_control(command: Option<&OsStr>, real: Uid, effective: Uid) -> io::Result<bool> {
    if real.is_root() || real != effective {
        return Err(super::denied());
    }
    match command.map(OsStrExt::as_bytes) {
        Some(b"horizon-desktop managed-v1 view") => Ok(false),
        Some(b"horizon-desktop managed-v1 control") => Ok(true),
        _ => Err(io::ErrorKind::InvalidInput.into()),
    }
}

fn prepare(fd: &impl AsFd, access: OFlags) -> io::Result<()> {
    let flags = fcntl_getfl(fd)?;
    let allowed = match FileType::from_raw_mode(fstat(fd)?.st_mode) {
        FileType::Fifo => flags & OFlags::ACCMODE == access,
        FileType::Socket => {
            sockopt::socket_domain(fd)? == AddressFamily::UNIX && sockopt::socket_type(fd)? == SocketType::STREAM
        }
        _ => false,
    };
    if !allowed || flags.contains(OFlags::PATH) {
        return Err(io::Error::other(
            "managed relay requires SSH pipes or local stream sockets",
        ));
    }
    fcntl_setfl(fd, flags | OFlags::NONBLOCK)?;
    Ok(())
}

fn prepare_channel(input: &impl AsFd, output: &impl AsFd) -> io::Result<()> {
    prepare(input, OFlags::RDONLY)?;
    prepare(output, OFlags::WRONLY)?;
    if !matches!(pipe::status(input, output, Duration::ZERO)?, pipe::Status::Idle) {
        return Err(io::Error::other("managed relay requires a live, empty channel"));
    }
    Ok(())
}

fn connect_worker(control: bool) -> io::Result<UnixStream> {
    // A blocking UnixStream::connect could wait indefinitely on a full activation backlog.
    let fd = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?;
    connect(&fd, &SocketAddrUnix::new(super::socket_path(control))?)?;
    if !sockopt::socket_peercred(&fd)?.uid.is_root() {
        return Err(super::denied());
    }
    Ok(UnixStream::from(fd))
}

pub(crate) fn relay() -> io::Result<()> {
    let control = requested_control(std::env::var_os("SSH_ORIGINAL_COMMAND").as_deref(), getuid(), geteuid())?;
    let input = io::stdin();
    let output = io::stdout();
    prepare_channel(&input, &output)?;
    let worker = connect_worker(control)?;
    forward(
        &input,
        &output,
        &worker,
        crate::CONSENT_LIMIT + GRACE,
        crate::SESSION_LIMIT + GRACE,
        STALL,
    )
}

/// One bounded chunk per direction. Never wait for a write at the expense of the opposite flow.
struct Chunk {
    bytes: [u8; CHUNK_SIZE],
    pending: Range<usize>,
    deadline: Option<Instant>,
}

impl Chunk {
    fn new() -> Self {
        Self {
            bytes: [0; CHUNK_SIZE],
            pending: 0..0,
            deadline: None,
        }
    }

    fn reads(&self) -> PollFlags {
        // Keep watching for EOF even while the destination is blocked.
        if self.pending.is_empty() {
            PollFlags::IN | PollFlags::RDHUP
        } else {
            PollFlags::RDHUP
        }
    }

    fn writes(&self) -> PollFlags {
        if self.pending.is_empty() {
            PollFlags::empty()
        } else {
            PollFlags::OUT
        }
    }

    fn pump(
        &mut self,
        source: &impl AsFd,
        dest: &impl AsFd,
        read: PollFlags,
        write: PollFlags,
        stall: Duration,
    ) -> io::Result<bool> {
        if self.pending.is_empty() {
            if !read.contains(PollFlags::IN) {
                return Ok(true);
            }
            match rustix::io::read(source, &mut self.bytes[..]) {
                Ok(0) => return Ok(false),
                Ok(n) => self.pending = 0..n,
                Err(Errno::AGAIN | Errno::INTR) => return Ok(true),
                Err(error) => return Err(error.into()),
            }
            self.deadline = Some(Instant::now() + stall);
        } else if !write.contains(PollFlags::OUT) {
            return Ok(true);
        }
        match rustix::io::write(dest, &self.bytes[self.pending.clone()]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => self.pending.start += n,
            Err(Errno::AGAIN | Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
        if self.pending.is_empty() {
            self.deadline = None;
        }
        Ok(true)
    }
}

fn forward(
    input: &impl AsFd,
    output: &impl AsFd,
    worker: &UnixStream,
    startup: Duration,
    session: Duration,
    stall: Duration,
) -> io::Result<()> {
    let start = Instant::now();
    let mut limit = start + startup.min(session);
    let mut commands = Chunk::new();
    let mut frames = Chunk::new();
    loop {
        let mut fds = [
            PollFd::new(input, commands.reads()),
            PollFd::new(worker, commands.writes() | frames.reads()),
            PollFd::new(output, frames.writes()),
        ];
        let due = limit
            .min(commands.deadline.unwrap_or(limit))
            .min(frames.deadline.unwrap_or(limit));
        let remaining = due.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let timeout = Timespec::try_from(remaining).map_err(|_| io::ErrorKind::InvalidInput)?;
        match poll(&mut fds, Some(&timeout)) {
            Err(Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
            Ok(_) if Instant::now() >= due => return Err(io::ErrorKind::TimedOut.into()),
            Ok(_) => {}
        }
        // On either disconnect, discard pending input and frames even if IN is also set.
        let closed = PollFlags::HUP | PollFlags::RDHUP | PollFlags::ERR | PollFlags::NVAL;
        if fds.iter().any(|fd| fd.revents().intersects(closed)) {
            return Ok(());
        }
        let [up, local, down] = fds.map(|fd| fd.revents());
        if local.contains(PollFlags::IN) {
            // A static screen is allowed to be silent after the worker starts.
            limit = start + session;
        }
        if !commands.pump(input, worker, up, local, stall)? || !frames.pump(worker, output, local, down, stall)? {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::os::unix::net::UnixDatagram;

    const WAIT: Duration = Duration::from_secs(3);

    #[test]
    fn only_exact_original_commands_from_a_nonroot_operator() {
        let operator = Uid::from_raw(2001);
        let view = Some(OsStr::new("horizon-desktop managed-v1 view"));
        let control = Some(OsStr::new("horizon-desktop managed-v1 control"));
        assert!(!requested_control(view, operator, operator).unwrap());
        assert!(requested_control(control, operator, operator).unwrap());
        assert!(requested_control(control, Uid::ROOT, Uid::ROOT).is_err());
        assert!(requested_control(control, operator, Uid::ROOT).is_err());
        assert!(requested_control(control, operator, Uid::from_raw(2002)).is_err());
        for command in [
            None,
            Some(OsStr::new("")),
            Some(OsStr::new("horizon-desktop managed-v1 control\n")),
            Some(OsStr::new("horizon-desktop managed-v1 view ")),
            Some(OsStr::new(" horizon-desktop managed-v1 view")),
            Some(OsStr::new("horizon-desktop managed-v1 view --control")),
            Some(OsStr::new("horizon-desktop managed-v1 control; exit")),
            Some(OsStr::from_bytes(b"horizon-desktop managed-v1 view\xff")),
        ] {
            assert!(requested_control(command, operator, operator).is_err());
        }
    }

    #[test]
    fn only_live_empty_ssh_transports_are_accepted() {
        let (input, mut sender) = io::pipe().unwrap();
        let (_receiver, output) = io::pipe().unwrap();
        prepare_channel(&input, &output).unwrap();
        assert!(prepare_channel(&output, &input).is_err());
        sender.write_all(b"early").unwrap();
        assert!(prepare_channel(&input, &output).is_err());

        let (ssh, peer) = UnixStream::pair().unwrap();
        prepare_channel(&ssh, &ssh).unwrap();
        drop(peer);
        assert!(prepare_channel(&ssh, &ssh).is_err());
        let (datagram, _) = UnixDatagram::pair().unwrap();
        assert!(prepare_channel(&datagram, &datagram).is_err());
        let file = File::open(std::env::current_exe().unwrap()).unwrap();
        assert!(prepare_channel(&file, &output).is_err());
        let null = File::open("/dev/null").unwrap();
        assert!(prepare_channel(&input, &null).is_err());
    }

    fn pair() -> (UnixStream, UnixStream) {
        let (local, peer) = UnixStream::pair().unwrap();
        local.set_nonblocking(true).unwrap();
        peer.set_read_timeout(Some(WAIT)).unwrap();
        peer.set_write_timeout(Some(WAIT)).unwrap();
        (local, peer)
    }

    #[test]
    fn forwards_binary_frames_and_commands_until_client_eof() {
        let (ssh, mut client) = pair();
        let (worker, mut service) = pair();
        std::thread::scope(|scope| {
            let relay = scope.spawn(|| forward(&ssh, &ssh, &worker, WAIT, WAIT, WAIT));
            let frame: Vec<_> = (0..=255u8).cycle().take(2 * CHUNK_SIZE + 1).collect();
            service.write_all(&frame).unwrap();
            let mut received = vec![0; frame.len()];
            client.read_exact(&mut received).unwrap();
            assert_eq!(frame, received);
            client.write_all(b"stop\n").unwrap();
            let mut command = [0; 5];
            service.read_exact(&mut command).unwrap();
            assert_eq!(&command, b"stop\n");
            client.shutdown(Shutdown::Write).unwrap();
            relay.join().unwrap().unwrap();
        });
    }

    fn block_writes(fd: &UnixStream) {
        for _ in 0..4096 {
            match rustix::io::write(fd, &[0; CHUNK_SIZE]) {
                Err(Errno::AGAIN) => return,
                Ok(_) => {}
                Err(error) => panic!("socket fill failed: {error}"),
            }
        }
        panic!("socket did not fill");
    }

    #[test]
    fn stalled_frames_do_not_block_commands_or_worker_eof() {
        let (ssh, mut client) = pair();
        let (worker, mut service) = pair();
        block_writes(&ssh);
        service.write_all(b"frame").unwrap();
        std::thread::scope(|scope| {
            let relay = scope.spawn(|| forward(&ssh, &ssh, &worker, WAIT, WAIT, WAIT));
            client.write_all(b"stop\n").unwrap();
            let mut command = [0; 5];
            service.read_exact(&mut command).unwrap();
            assert_eq!(&command, b"stop\n");
            service.shutdown(Shutdown::Write).unwrap();
            relay.join().unwrap().unwrap();
        });
    }

    #[test]
    fn stalled_writes_and_silent_startup_have_deadlines() {
        let (ssh, _client) = pair();
        let (worker, mut service) = pair();
        let brief = Duration::from_millis(10);
        let startup = forward(&ssh, &ssh, &worker, brief, WAIT, WAIT).unwrap_err();
        assert_eq!(startup.kind(), io::ErrorKind::TimedOut);
        block_writes(&ssh);
        service.write_all(b"frame").unwrap();
        let start = Instant::now();
        let stall = forward(&ssh, &ssh, &worker, WAIT, WAIT, brief).unwrap_err();
        assert_eq!(stall.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < WAIT);
    }
}

//! The holder of a panel: a process of its own that owns one terminal and the
//! program that runs in it.
//!
//! A holder keeps a program alive when Horizon ends. It opens the terminal,
//! starts the program, and keeps the newest output in a ring. Horizon talks to it
//! over a private Unix socket of its home and attaches again after a restart. A
//! client that goes away detaches: the program keeps running and the ring keeps
//! filling.
//!
//! The launch document reaches the holder on its standard input, never in its
//! arguments, because the environment of an agent panel holds secrets and the
//! arguments of a process are visible to every process of the computer. The holder
//! starts its own session, so the end of Horizon does not send it a hangup.
//!
//! The bytes of the program, and any process of the same user, are untrusted
//! here. [`docs/review/trust-boundaries/panel-holder.md`] states the boundary, and
//! [`docs/architecture/panel-holder.md`] states the protocol and the life of a
//! holder.

mod launch;
mod placement;
mod serve;

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use horizon_pty_tap::frames;
use sha2::{Digest, Sha256};
use socket2::{Domain, SockAddr, Socket, Type};

use crate::program_path::installed_program;
use crate::util::spawn_stand_in;
use crate::{HorizonHome, HorizonHomeError};

use self::placement::Placement;

pub use self::launch::Launch;
pub use horizon_pty_tap::frames::Hello;

/// The link to the program of the holder of one panel, whose hello and replay
/// this value took: a terminal attaches to `socket` and reads the output of the
/// program from there.
pub struct Linked {
    /// The socket of the holder, whose hello and replay this value took.
    pub socket: UnixStream,
    /// The pid and the start time of the program of the holder.
    pub hello: Hello,
    /// The newest output of the program from before this link.
    pub replay: Vec<u8>,
}

/// The argument that starts the mode of a holder.
pub const PANEL_HOLDER_ARG: &str = "--panel-holder";

/// The folder of the holders of a home, beside its sessions.
const HOLDER_DIR: &str = "panel-holders";
/// The mode of that folder: its owner alone reads it.
const DIR_MODE: u32 = 0o700;
/// The mode of one socket: its owner alone reaches it. Every process of that
/// owner can still connect, and the boundary page states that limit.
const SOCKET_MODE: u32 = 0o600;
/// The longest socket path that this build writes. macOS keeps 104 bytes with its
/// end, so this bound sits below the bound of every system.
const MAX_SOCKET_PATH: usize = 100;
/// The time that a start waits for the hello of its holder.
const START_BOUND: Duration = Duration::from_secs(5);
/// The wait between the two sizes of an attach that needs a full repaint. Pi reads
/// its size in its event loop, some time after the signal.
pub(crate) const REPAINT_PAUSE: Duration = Duration::from_millis(250);
/// The time that a probe or attach waits for the answer of a holder.
pub(crate) const READ_BOUND: Duration = Duration::from_secs(2);
/// The time that a holder has to end its link after a `Close`: `panel/termination.rs`.
const END_BOUND: Duration = Duration::from_secs(6);
/// The pause between two probes of a start.
const WAIT_PAUSE: Duration = Duration::from_millis(10);
/// The most sockets that one start reads, so that a home with many holders costs a
/// bounded time.
const MAX_SOCKETS: usize = 64;

/// Why a holder cannot serve, start or answer.
#[derive(Debug, thiserror::Error)]
pub enum HolderError {
    #[error("the holder of a panel: {0}")]
    Io(#[from] io::Error),
    #[error("the home of a holder: {0}")]
    Home(#[from] HorizonHomeError),
    #[error("the terminal of a holder: {0}")]
    Terminal(String),
    #[error("the launch document of a holder: {0}")]
    Document(#[from] serde_json::Error),
    #[error(
        "the launch document of a holder is above the bound of {} bytes",
        launch::MAX_DOCUMENT
    )]
    DocumentTooLong,
    #[error("the socket path {} is longer than {MAX_SOCKET_PATH} bytes", .0.display())]
    PathTooLong(PathBuf),
    #[error("the holder of this panel already serves {}", .0.display())]
    AlreadyServing(PathBuf),
    #[error("no holder answered at {} within {START_BOUND:?}", .0.display())]
    NoAnswer(PathBuf),
    #[error("the holder of this panel ended before it answered, with {0:?}")]
    StartExited(Option<i32>),
    #[error("the holder of this panel serves another client")]
    Busy,
    #[error(transparent)]
    Frame(#[from] horizon_pty_tap::frames::FrameError),
    #[error("the answer of a holder has the kind {0}, which is no hello")]
    NoHello(u8),
}

/// The private folder and the socket of the holder of one panel.
/// The file name of the socket of `local_id`: 32 hexadecimal characters of the
/// SHA-256 of the id. The escaped form of a real id is 73 characters, which
/// passes the bound of a socket path in every home.
pub(crate) fn socket_stem(local_id: &str) -> String {
    use std::fmt::Write as _;
    Sha256::digest(local_id.as_bytes())[..16]
        .iter()
        .fold(String::with_capacity(32), |mut stem, byte| {
            let _ = write!(stem, "{byte:02x}");
            stem
        })
}

#[derive(Clone, Debug)]
struct Paths {
    socket: PathBuf,
    folder: PathBuf,
}

impl Paths {
    /// The socket path of `local_id`, which holds no path part of the id.
    fn of(home: &HorizonHome, local_id: &str) -> Result<Self, HolderError> {
        let folder = home.root().join(HOLDER_DIR);
        let socket = folder.join(format!("{}.sock", socket_stem(local_id)));
        if socket.as_os_str().len() > MAX_SOCKET_PATH {
            return Err(HolderError::PathTooLong(socket));
        }
        Ok(Self { socket, folder })
    }

    fn socket(&self) -> &Path {
        &self.socket
    }

    /// Makes the folder that holds the sockets of this home private.
    fn prepare(&self) -> Result<(), HolderError> {
        fs::create_dir_all(&self.folder)?;
        fs::set_permissions(&self.folder, fs::Permissions::from_mode(DIR_MODE))?;
        Ok(())
    }

    /// Binds the socket of this holder.
    ///
    /// A socket that answers belongs to a live holder, and this bind refuses
    /// instead of replacing it. A socket that no process listens on is what a
    /// holder that was killed left, so it is removed first.
    fn bind(&self) -> Result<UnixListener, HolderError> {
        loop {
            match UnixStream::connect(&self.socket) {
                Ok(_) => return Err(HolderError::AlreadyServing(self.socket.clone())),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    return Err(HolderError::AlreadyServing(self.socket.clone()));
                }
                Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                    break;
                }
                Err(error) => return Err(error.into()),
            }
        }
        match fs::symlink_metadata(&self.socket) {
            Ok(metadata) if metadata.file_type().is_socket() => fs::remove_file(&self.socket)?,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let listener = UnixListener::bind(&self.socket)?;
        fs::set_permissions(&self.socket, fs::Permissions::from_mode(SOCKET_MODE))?;
        Ok(listener)
    }

    fn remove_socket(&self) -> Result<(), HolderError> {
        match fs::remove_file(&self.socket) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

/// Runs the mode of a holder: reads its launch document from the standard input,
/// makes the session of a holder, and serves the socket of its panel.
///
/// # Errors
///
/// Returns why the holder cannot read its launch or serve its panel.
pub fn serve() -> Result<(), HolderError> {
    let launch = Launch::read(&mut io::stdin().lock())?;
    // The holder leads its own session, so the end of the Horizon that started it
    // sends it no hangup of a terminal.
    if let Err(error) = rustix::process::setsid() {
        tracing::warn!(%error, "the holder of a panel could not start its own session");
    }
    let home = HorizonHome::prepare()?;
    serve::serve(&home, &launch, serve::RING_LIMIT)
}

/// Starts the holder of `launch` and answers its hello.
///
/// The holder leads its own session and outlives this Horizon, so a thread of
/// this Horizon waits for its end and the system reaps it. A Horizon that runs as
/// a service of a systemd user manager starts the holder in a scope of its own, so
/// a stop or restart of that service does not end it (`placement.rs`). This
/// starts a process and waits for a socket, so only a worker calls it.
///
/// # Errors
///
/// Returns why the holder cannot start or does not answer.
pub fn start(home: &HorizonHome, launch: &Launch) -> Result<Hello, HolderError> {
    let exe = installed_program()?;
    start_with(&exe, Placement::current(), home, launch)
}

/// Starts `exe` in the mode of a holder. A test names a stand-in program.
///
/// A scope that the user manager refuses, or a computer with no `systemd-run`,
/// starts the holder in the control group of this Horizon. That holder works, and
/// only a stop or restart of the service of Horizon ends it.
fn start_with(exe: &Path, placement: Placement, home: &HorizonHome, launch: &Launch) -> Result<Hello, HolderError> {
    if placement == Placement::UserScope {
        match start_command(holder_command(exe, placement, &launch.local_id), home, launch) {
            Err(HolderError::StartExited(status)) => {
                tracing::warn!(
                    ?status,
                    "the holder of a panel could not start in a systemd scope of its own; a restart of the service of Horizon ends it"
                );
            }
            // No `systemd-run`, or a `systemd-run` that ended before it read the
            // launch document.
            Err(HolderError::Io(error))
                if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::BrokenPipe) =>
            {
                tracing::warn!(
                    %error,
                    "the holder of a panel starts in the control group of Horizon; a restart of the service of Horizon ends it"
                );
            }
            answer => return answer,
        }
    }
    start_command(
        holder_command(exe, Placement::Inherited, &launch.local_id),
        home,
        launch,
    )
}

fn start_command(mut command: Command, home: &HorizonHome, launch: &Launch) -> Result<Hello, HolderError> {
    let mut child = spawn_stand_in(|| command.spawn())?;
    let answer = start_document(&mut child, home, launch);
    if answer.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return answer;
    }
    thread::Builder::new()
        .name("panel-holder-reap".to_owned())
        .spawn(move || {
            let _ = child.wait();
        })?;
    answer
}

fn start_document(child: &mut Child, home: &HorizonHome, launch: &Launch) -> Result<Hello, HolderError> {
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("the holder of a panel has no standard input"))?;
    stdin.write_all(&launch.document()?)?;
    drop(stdin);
    wait_for_holder(child, home, &launch.local_id)
}

/// The command that runs the holder of a panel: the same binary in the mode of a
/// holder, with no argument that carries the launch, in `placement`.
fn holder_command(exe: &Path, placement: Placement, local_id: &str) -> Command {
    let mut command = placement.command(exe, &[PANEL_HOLDER_ARG], &socket_stem(local_id));
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// Whether a probe error can occur transiently while a holder is still starting
/// up (for example, bound before its accept loop starts or briefly busy).
fn is_transient_probe_error(error: &HolderError) -> bool {
    match error {
        HolderError::Busy => true,
        HolderError::Frame(frames::FrameError::Io(io_error)) => matches!(
            io_error.kind(),
            io::ErrorKind::WouldBlock
                | io::ErrorKind::TimedOut
                | io::ErrorKind::UnexpectedEof
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::BrokenPipe
        ),
        _ => false,
    }
}

/// Waits until the holder of `local_id` answers, and answers its hello.
fn wait_for_holder(child: &mut Child, home: &HorizonHome, local_id: &str) -> Result<Hello, HolderError> {
    let socket = Paths::of(home, local_id)?.socket().to_path_buf();
    let deadline = Instant::now() + START_BOUND;
    loop {
        match probe(home, local_id) {
            Ok(Some(hello)) => return Ok(hello),
            Ok(None) if Instant::now() >= deadline => return Err(HolderError::NoAnswer(socket)),
            Ok(None) => {}
            Err(error) if is_transient_probe_error(&error) && Instant::now() < deadline => {}
            Err(error) => return Err(error),
        }
        if let Some(status) = child.try_wait()? {
            return Err(HolderError::StartExited(status.code()));
        }
        std::thread::sleep(WAIT_PAUSE);
    }
}

/// Connects to a holder Unix socket with `SO_RCVTIMEO` already configured.
///
/// Configuring the read timeout before `connect` prevents a macOS/BSD race
/// where `setsockopt(SO_RCVTIMEO)` returns `EINVAL` if the peer writes its
/// reply (such as `Frame::Refusal` or `Frame::Hello` and `Frame::Replay`) and
/// closes before the client sets the timeout.
pub(crate) fn connect_with_read_timeout(path: &Path, timeout: Duration) -> io::Result<UnixStream> {
    let socket = Socket::new(Domain::UNIX, Type::STREAM, None)?;
    socket.set_read_timeout(Some(timeout))?;
    socket.connect(&SockAddr::unix(path)?)?;
    Ok(UnixStream::from(std::os::fd::OwnedFd::from(socket)))
}

/// Applies `SO_RCVTIMEO` to an already-connected holder socket unless it is
/// already set or the peer has already disconnected.
///
/// On macOS/BSD, `setsockopt(SO_RCVTIMEO)` and `getpeername` both return
/// `EINVAL` (or `ENOTCONN`) on a peer-closed `AF_UNIX` stream even while
/// buffered bytes remain readable. Once the peer has closed, reads drain the
/// kernel buffer and reach EOF without blocking, so proceeding is bounded.
pub(crate) fn apply_read_timeout(socket: &UnixStream, timeout: Duration) -> io::Result<()> {
    if socket.read_timeout().ok().flatten() == Some(timeout) {
        return Ok(());
    }
    match socket.set_read_timeout(Some(timeout)) {
        Ok(()) => Ok(()),
        Err(error)
            if error.kind() == io::ErrorKind::InvalidInput
                && matches!(
                    socket.peer_addr().err().map(|peer_err| peer_err.kind()),
                    Some(io::ErrorKind::InvalidInput | io::ErrorKind::NotConnected)
                ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// Answers the hello of the live holder of `local_id`, or `None` when no holder
/// listens on its socket.
///
/// A holder that serves another client answers a refusal, which is
/// [`HolderError::Busy`]. This connects to a socket and waits for its answer, so
/// only a worker calls it.
///
/// # Errors
///
/// Returns why the socket cannot be reached, or that the answer is no hello.
pub fn probe(home: &HorizonHome, local_id: &str) -> Result<Option<Hello>, HolderError> {
    let paths = Paths::of(home, local_id)?;
    let Ok(mut stream) = connect_with_read_timeout(paths.socket(), READ_BOUND) else {
        return Ok(None);
    };
    match frames::read_one(&mut stream)? {
        frames::Frame::Hello(hello) => Ok(Some(hello)),
        frames::Frame::Refusal => Err(HolderError::Busy),
        frame => Err(HolderError::NoHello(frame.kind())),
    }
}

/// Links to the holder of `local_id` and answers its hello and its replay, or
/// `None` when no holder listens on its socket.
///
/// A holder that still serves the client of a probe answers a refusal, so this
/// tries again until its read bound passes. This connects to a socket, so only a
/// worker calls it.
///
/// # Errors
///
/// Returns why the socket cannot be reached, or why the holder answers no hello.
pub fn linked(home: &HorizonHome, local_id: &str) -> Result<Option<Linked>, HolderError> {
    let deadline = Instant::now() + READ_BOUND;
    loop {
        let mut socket = match connect_with_read_timeout(Paths::of(home, local_id)?.socket(), READ_BOUND) {
            Ok(socket) => socket,
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        match crate::terminal::holder_hello(&mut socket) {
            Ok((hello, replay)) => return Ok(Some(Linked { socket, hello, replay })),
            // The client of a probe, or a holder that is going, holds the link for
            // one more turn of its loop.
            Err(_) if Instant::now() < deadline => thread::sleep(WAIT_PAUSE),
            Err(error) => return Err(HolderError::Terminal(error.to_string())),
        }
    }
}

/// The holders whose panel no board shows, as a start left them.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnshownHolders {
    /// The holders whose program ended and whose socket is gone.
    pub ended: usize,
    /// The holders that answered and did not end, so their program still runs.
    pub alive: usize,
}

/// Ends the program of every holder of `home` whose panel is not in `shown`, and
/// answers how many ended and how many still run. A socket that nobody listens on
/// is removed, and a home with more sockets than this build reads keeps the rest.
///
/// This connects to a socket and waits for its holder, so only a worker calls it.
///
/// # Errors
///
/// Returns why the folder of the holders cannot be read.
pub fn close_unshown(home: &HorizonHome, shown: &BTreeSet<String>) -> Result<UnshownHolders, HolderError> {
    let folder = home.root().join(HOLDER_DIR);
    let entries = match fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(UnshownHolders::default()),
        Err(error) => return Err(error.into()),
    };
    let mut found = UnshownHolders::default();
    for entry in entries.take(MAX_SOCKETS) {
        let path = entry?.path();
        let Some(stem) = path.file_stem().and_then(std::ffi::OsStr::to_str) else {
            continue;
        };
        if path.extension().and_then(std::ffi::OsStr::to_str) != Some("sock")
            || shown.iter().any(|local_id| socket_stem(local_id) == stem)
        {
            continue;
        }
        match end_holder(&path) {
            Some(true) => found.ended += 1,
            Some(false) => found.alive += 1,
            None => {}
        }
    }
    if found.alive > 0 {
        tracing::warn!(alive = found.alive, "holders that no panel shows could not be ended");
    }
    Ok(found)
}

/// Ends the holder of `path` and answers whether it ended, or `None` when nobody
/// listens there or another client shows its panel. The socket of a holder that
/// answered is never removed here: nothing could find that holder again.
fn end_holder(path: &Path) -> Option<bool> {
    let deadline = Instant::now() + READ_BOUND;
    loop {
        let Ok(mut stream) = connect_with_read_timeout(path, READ_BOUND) else {
            let _ = fs::remove_file(path);
            return None;
        };
        match frames::read_one(&mut stream) {
            Ok(frames::Frame::Hello(_)) if frames::write(&mut stream, &frames::Frame::Close).is_ok() => {
                return Some(link_ended(stream) && UnixStream::connect(path).is_err());
            }
            // The client of a probe holds the link for one more turn of the loop,
            // and a holder whose loop is behind closes a link with no hello.
            _ if Instant::now() < deadline => thread::sleep(WAIT_PAUSE),
            Ok(frames::Frame::Refusal) => return None,
            _ => return Some(false),
        }
    }
}

/// Takes the replay and the output of a holder after a `Close`, because a holder
/// detaches a client that takes nothing, and answers whether its link ended in time.
fn link_ended(mut stream: UnixStream) -> bool {
    let deadline = Instant::now() + END_BOUND;
    let mut taken = vec![0u8; 64 * 1024];
    while Instant::now() < deadline {
        match stream.read(&mut taken) {
            Ok(0) => return true,
            Err(error) if !matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return true,
            _ => {}
        }
    }
    false
}

/// Serves `launch` on a thread of this process, so that a test of the workspace
/// starts no holder process.
#[doc(hidden)]
pub fn serve_on_a_thread(home: &HorizonHome, launch: &Launch) -> Result<Hello, HolderError> {
    let owned = home.clone();
    let served = launch.clone();
    thread::Builder::new()
        .name("panel-holder-of-a-test".to_owned())
        .spawn(move || {
            let _ = serve::serve(&owned, &served, serve::RING_LIMIT);
        })?;
    let deadline = Instant::now() + START_BOUND;
    loop {
        match probe(home, &launch.local_id) {
            Ok(Some(hello)) => return Ok(hello),
            Ok(None) if Instant::now() >= deadline => {
                return Err(HolderError::NoAnswer(
                    Paths::of(home, &launch.local_id)?.socket().to_path_buf(),
                ));
            }
            Ok(None) => thread::sleep(WAIT_PAUSE),
            Err(error) if is_transient_probe_error(&error) && Instant::now() < deadline => {
                thread::sleep(WAIT_PAUSE);
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests;

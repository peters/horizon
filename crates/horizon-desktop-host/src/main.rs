//! One desktop stream or an explicitly enabled, locally paired viewer.
#![forbid(unsafe_code)]

mod adapter;
mod bridge;
mod direct;
#[cfg(target_os = "linux")]
mod managed;
mod pipe;
mod protocol;

use std::ffi::OsString;
use std::io::{self, BufReader};
use std::process::ExitCode;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

use bridge::Bridge;
use pipe::{Status, Writer};

const SESSION_LIMIT: Duration = Duration::from_hours(1);
// Work on a remote computer can last a day. The SSH channel still ends the session at once.
#[cfg(target_os = "linux")]
const UNATTENDED_LIMIT: Duration = Duration::from_hours(12);
// A dead network can hide the end of SSH for hours. Never leave the screen open for nobody.
#[cfg(target_os = "linux")]
const UNWATCHED_LIMIT: Duration = Duration::from_mins(2);
const CONSENT_LIMIT: Duration = Duration::from_mins(2);
const USAGE: &str = "Usage: horizon-desktop-host --stdio [--control]\n\
    Or: horizon-desktop-host --direct [--control]\n\
    --direct keeps only viewer authorization on standard I/O.\n\
    Share one locally selected display for at most one hour.\n\
    --control also requests local permission for pointer and keyboard input.";

fn print_usage() {
    eprintln!("{USAGE}");
    eprintln!("Use --personal with a private local controller for desktop pairing.");
    eprintln!("Use --personal-serve to accept paired devices without a controller.");
    #[cfg(target_os = "linux")]
    eprintln!(
        "Usage: horizon-desktop-host --remember-control\n\
         Allow GNOME to remember future control permission.\n\
         Usage: horizon-desktop-host --forget-control\n\
         Stop remembering control permission and forget the saved grant.\n\
         For administered installations only, --managed-session needs a system socket,\n\
         and --managed-relay needs a restricted SSH account.\n\
         Use --managed-direct-session only on an authorized local service socket.\n\
         --unattended-direct controls the desktop of this account over SSH without a person\n\
         at the computer. It unlocks the screen and locks it again at the end."
    );
}

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Personal,
    PersonalServe,
    Help,
    Stdio {
        control: bool,
    },
    Direct {
        control: bool,
    },
    #[cfg(target_os = "linux")]
    Preference(adapter::ControlPreference),
    #[cfg(target_os = "linux")]
    ManagedSession,
    #[cfg(target_os = "linux")]
    ManagedDirect,
    #[cfg(target_os = "linux")]
    ManagedRelay,
    #[cfg(target_os = "linux")]
    Unattended,
}

fn parse(args: &[OsString]) -> Option<Mode> {
    match args {
        [flag] if flag == "--personal" => Some(Mode::Personal),
        [flag] if flag == "--personal-serve" => Some(Mode::PersonalServe),
        [help] if help == "-h" || help == "--help" => Some(Mode::Help),
        [mode] if mode == "--direct" => Some(Mode::Direct { control: false }),
        [mode, grant] if mode == "--direct" && grant == "--control" => Some(Mode::Direct { control: true }),
        [mode] if mode == "--stdio" => Some(Mode::Stdio { control: false }),
        [mode, grant] if mode == "--stdio" && grant == "--control" => Some(Mode::Stdio { control: true }),
        #[cfg(target_os = "linux")]
        [flag] if flag == "--remember-control" => Some(Mode::Preference(adapter::ControlPreference::Remember)),
        #[cfg(target_os = "linux")]
        [flag] if flag == "--forget-control" => Some(Mode::Preference(adapter::ControlPreference::Forget)),
        #[cfg(target_os = "linux")]
        [flag] if flag == "--managed-direct-session" => Some(Mode::ManagedDirect),
        #[cfg(target_os = "linux")]
        [flag] if flag == "--managed-session" => Some(Mode::ManagedSession),
        #[cfg(target_os = "linux")]
        [flag] if flag == "--managed-relay" => Some(Mode::ManagedRelay),
        #[cfg(target_os = "linux")]
        [flag] if flag == "--unattended-direct" => Some(Mode::Unattended),
        _ => None,
    }
}

enum Access {
    Attended(bool),
    #[cfg(target_os = "linux")]
    Managed(managed::Session),
    #[cfg(target_os = "linux")]
    Unattended,
}

impl Access {
    fn control(&self) -> bool {
        match self {
            Self::Attended(control) => *control,
            #[cfg(target_os = "linux")]
            Self::Managed(session) => session.control(),
            #[cfg(target_os = "linux")]
            Self::Unattended => true,
        }
    }

    /// How long the desktop may stay open without a viewer that the Home still authorizes.
    fn unwatched_limit(&self) -> Option<Duration> {
        #[cfg(target_os = "linux")]
        if matches!(self, Self::Unattended) {
            return Some(UNWATCHED_LIMIT);
        }
        None
    }

    fn limit(&self) -> Duration {
        #[cfg(target_os = "linux")]
        if matches!(self, Self::Unattended) {
            return UNATTENDED_LIMIT;
        }
        SESSION_LIMIT
    }

    #[cfg(target_os = "linux")]
    fn check(&mut self) -> io::Result<()> {
        match self {
            Self::Attended(_) | Self::Unattended => Ok(()),
            Self::Managed(session) => session.check(),
        }
    }
}

fn start_capture(
    source: &Arc<Bridge>,
    stopped: &Arc<AtomicBool>,
    frames: std::process::ChildStdout,
    output: impl bridge::Output + Send + 'static,
) -> io::Result<std::thread::JoinHandle<io::Result<()>>> {
    let source = Arc::clone(source);
    let cancel = Arc::clone(stopped);
    std::thread::Builder::new()
        .name("desktop-source".into())
        .spawn(move || source.stream(BufReader::new(frames), &output, &cancel))
}

fn run(access: &mut Access, direct: bool) -> io::Result<()> {
    let input = io::stdin();
    let output = io::stdout();
    if !pipe::is_transport(&input)? || !pipe::is_transport(&output)? {
        return Err(io::Error::other("standard I/O requires pipes or sockets"));
    }
    let stopped = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        signal_hook::flag::register(signal, Arc::clone(&stopped))?;
    }
    // Never open a picker for an abandoned channel or a preloaded command script.
    if !matches!(pipe::status(&input, &output, Duration::ZERO)?, Status::Idle) {
        return Ok(());
    }

    if direct {
        return direct::run(access, &stopped);
    }
    let start = Instant::now();
    let viewer = Writer::new(output, Duration::from_secs(10))?;
    let (mut picker, commands, frames) = adapter::Adapter::start(access, false)?;
    let native = Writer::new(commands, Duration::from_millis(500))?;
    let bridge = Arc::new(Bridge::for_access(access));
    let worker = start_capture(&bridge, &stopped, frames, viewer)?;

    let result = (|| {
        let mut line = Vec::new();
        let mut buf = [0; 4096];
        while !stopped.load(Ordering::Acquire) && start.elapsed() < SESSION_LIMIT {
            #[cfg(target_os = "linux")]
            access.check()?;
            if worker.is_finished() || picker.exited()? {
                return Err(io::Error::other("desktop sharing ended"));
            }
            if start.elapsed() >= CONSENT_LIMIT && !bridge.ready()? {
                return Err(io::Error::other("desktop consent timed out"));
            }
            bridge.release_idle(&native, &stopped)?;
            match pipe::status(&input, &io::stdout(), pipe::TICK)? {
                Status::Closed => break,
                Status::Idle => {}
                Status::Data => {
                    let count = rustix::io::read(&input, &mut buf[..])?;
                    if count == 0 || !bridge.input(&buf[..count], &mut line, &native, &stopped)? {
                        break;
                    }
                }
            }
        }
        Ok(())
    })();
    stopped.store(true, Ordering::Release);
    drop(native);
    drop(picker);
    let _ = worker.join();
    result
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match parse(&args) {
        Some(Mode::Personal) => direct::personal::run(false),
        Some(Mode::PersonalServe) => direct::personal::run(true),
        Some(Mode::Stdio { control }) => run(&mut Access::Attended(control), false),
        Some(Mode::Direct { control }) => run(&mut Access::Attended(control), true),
        #[cfg(target_os = "linux")]
        Some(mode @ (Mode::ManagedSession | Mode::ManagedDirect)) => {
            // Even the generic error path writes to stderr. Fail silently if it reaches the peer.
            if !managed::separate_audit_channel() {
                return ExitCode::FAILURE;
            }
            managed::serve(mode == Mode::ManagedDirect)
        }
        #[cfg(target_os = "linux")]
        Some(Mode::ManagedRelay) => managed::relay::relay(),
        #[cfg(target_os = "linux")]
        Some(Mode::Unattended) => run(&mut Access::Unattended, true),
        #[cfg(target_os = "linux")]
        Some(Mode::Preference(preference)) => preference.apply(),
        Some(Mode::Help) => {
            print_usage();
            return ExitCode::SUCCESS;
        }
        None => {
            print_usage();
            return ExitCode::FAILURE;
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;

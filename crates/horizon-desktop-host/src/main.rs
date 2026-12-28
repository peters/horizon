//! A single attended desktop stream over the invoking process's standard I/O.
#![forbid(unsafe_code)]

mod adapter;
mod bridge;
mod pipe;
mod protocol;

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
const CONSENT_LIMIT: Duration = Duration::from_mins(2);
const USAGE: &str = "Usage: horizon-desktop-host --stdio [--control]\n\
    Share one locally selected display over standard I/O for at most one hour.\n\
    --control also requests local permission for pointer and keyboard input.";

fn parse(args: &[String]) -> io::Result<Option<bool>> {
    match args {
        [help] if help == "-h" || help == "--help" => Ok(None),
        [mode] if mode == "--stdio" => Ok(Some(false)),
        [mode, grant] if mode == "--stdio" && grant == "--control" => Ok(Some(true)),
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE)),
    }
}

fn run(control: bool) -> io::Result<()> {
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

    let start = Instant::now();
    let viewer = Writer::new(output, Duration::from_secs(10))?;
    let (mut picker, commands, frames) = adapter::Adapter::start(control)?;
    let native = Writer::new(commands, Duration::from_millis(500))?;
    let bridge = Arc::new(Bridge::new(control));
    let worker = {
        let source = Arc::clone(&bridge);
        let cancel = Arc::clone(&stopped);
        std::thread::Builder::new()
            .name("desktop-jpeg".into())
            .spawn(move || source.stream(BufReader::new(frames), &viewer, &cancel))?
    };

    let result = (|| {
        let mut line = Vec::new();
        let mut buf = [0; 4096];
        while !stopped.load(Ordering::Acquire) && start.elapsed() < SESSION_LIMIT {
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
    let args: Vec<_> = std::env::args().skip(1).collect();
    match parse(&args).map(|control| control.map(run)).and_then(Option::transpose) {
        Ok(Some(())) => ExitCode::SUCCESS,
        Ok(None) => {
            eprintln!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;

//! Per-machine SSH reader loop with bounded line/report/stderr parsing and
//! exponential reconnect backoff.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::place::RECONNECT_RESET_AFTER;

use super::report::parse_report;
use super::snapshot::{MachineWatchLink, Shared, WatchRefusal};
use super::{MAX_LINE_BYTES, MAX_REFUSAL_BYTES, MAX_REPORT_BYTES, MAX_REPORT_LINES, WatchTarget};

const HEARTBEAT: &[u8] = b"B";
const TERMINATOR: &[u8] = b"Z";
const STDERR_CHUNK: usize = 512;

/// Run the watcher loop for one machine until stopped by [`super::supervisor`].
pub(super) fn run(
    target: &WatchTarget,
    program: &str,
    shared: &Shared,
    stop: &Receiver<()>,
    slot: &Arc<Mutex<Option<Child>>>,
    delay: fn(u32) -> Duration,
) {
    let machine = target.machine.as_str();
    let mut attempts = 0u32;
    loop {
        if is_stopped(stop) {
            return;
        }
        // Only advertise `Connecting` before the first attempt so background
        // retries for an offline or refused machine do not flicker or trigger
        // redundant repaints every backoff interval.
        if attempts == 0 {
            shared.set_link(machine, MachineWatchLink::Connecting);
        }
        let started = Instant::now();
        let mut child = match Command::new(program)
            .args(&target.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                tracing::warn!(machine, %error, "machine watcher could not spawn ssh");
                shared.set_link(machine, MachineWatchLink::Refused(WatchRefusal::Other));
                return;
            }
        };

        if let Some(mut stdin) = child.stdin.take()
            && let Err(error) = stdin.write_all(super::REMOTE_TEXT.as_bytes())
        {
            tracing::debug!(machine, %error, "failed writing watcher probe script to ssh stdin");
        }

        let stdout = child.stdout.take();
        let stderr_reader = child.stderr.take().map(read_stderr_bounded);
        *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(child);

        if is_stopped(stop) {
            if let Some(mut child) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            if let Some(handle) = stderr_reader {
                let _ = handle.join();
            }
            return;
        }

        if let Some(stdout) = stdout
            && let Err(error) = read_reports(&mut BufReader::new(stdout), machine, shared)
        {
            tracing::debug!(machine, %error, "machine watcher stdout ended with I/O error");
        }

        let Some(mut child) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() else {
            return;
        };
        let _ = child.wait();
        let refusal = stderr_reader
            .and_then(|handle| handle.join().ok())
            .map_or(WatchRefusal::Other, |words| WatchRefusal::of_ssh(&words));

        if is_stopped(stop) {
            return;
        }

        if started.elapsed() >= RECONNECT_RESET_AFTER {
            attempts = 0;
        }
        attempts = attempts.saturating_add(1);
        let next_link = link_after_exit(refusal);
        shared.set_link(machine, next_link);
        if matches!(next_link, MachineWatchLink::Refused(_)) {
            tracing::debug!(machine, ?refusal, "stopping machine watcher after SSH refusal");
            return;
        }

        match stop.recv_timeout(delay(attempts)) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

const fn link_after_exit(refusal: WatchRefusal) -> MachineWatchLink {
    match refusal {
        WatchRefusal::HostNotTrusted | WatchRefusal::HostKeyChanged | WatchRefusal::AuthFailed => {
            MachineWatchLink::Refused(refusal)
        }
        WatchRefusal::InvalidTarget | WatchRefusal::Other => MachineWatchLink::Offline,
    }
}

fn is_stopped(stop: &Receiver<()>) -> bool {
    match stop.try_recv() {
        Ok(()) | Err(TryRecvError::Disconnected) => true,
        Err(TryRecvError::Empty) => false,
    }
}

/// Read reports from `reader` until EOF, enforcing line, line-count, and
/// cumulative byte bounds without buffering unbounded untrusted output.
fn read_reports(reader: &mut impl BufRead, machine: &str, shared: &Shared) -> std::io::Result<()> {
    let mut line = Vec::new();
    let mut held: Vec<Vec<u8>> = Vec::new();
    let mut held_bytes = 0usize;
    let mut dropping_report = false;

    loop {
        match read_line_bounded(reader, &mut line, MAX_LINE_BYTES)? {
            None => return Ok(()),
            Some(false) => {
                if !held.is_empty() {
                    dropping_report = true;
                }
                held.clear();
                held_bytes = 0;
                tracing::warn!(machine, "dropped machine watch report: line exceeded byte bound");
            }
            Some(true) => {
                let is_terminator = line.as_slice() == TERMINATOR;
                if dropping_report {
                    if is_terminator {
                        dropping_report = false;
                    }
                    continue;
                }
                if held.is_empty() && line.as_slice() == HEARTBEAT {
                    shared.answered(machine);
                    continue;
                }
                held_bytes = held_bytes.saturating_add(line.len());
                held.push(line.clone());

                if !is_terminator {
                    if held.len() >= MAX_REPORT_LINES || held_bytes > MAX_REPORT_BYTES {
                        held.clear();
                        held_bytes = 0;
                        dropping_report = true;
                        tracing::warn!(machine, "dropped machine watch report: exceeded line or byte bound");
                    }
                    continue;
                }

                match parse_report(&held) {
                    Ok(report) => shared.apply_report(machine, &report),
                    Err(error) => tracing::warn!(machine, %error, "dropped malformed machine watch report"),
                }
                held.clear();
                held_bytes = 0;
            }
        }
    }
}

/// Read one line up to `limit` bytes without its trailing `\n`/`\r\n`.
///
/// Returns `Ok(None)` on EOF, `Ok(Some(true))` for a bounded line, or
/// `Ok(Some(false))` after draining the remainder of an overlong line in fixed
/// chunks without allocating.
fn read_line_bounded(reader: &mut impl BufRead, line: &mut Vec<u8>, limit: usize) -> std::io::Result<Option<bool>> {
    line.clear();
    let read = {
        let mut limited = reader.take(limit as u64 + 1);
        limited.read_until(b'\n', line)?
    };
    if read == 0 {
        return Ok(None);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        return Ok(Some(line.len() <= limit));
    }
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(Some(line.len() <= limit));
        }
        if let Some(pos) = buf.iter().position(|&byte| byte == b'\n') {
            reader.consume(pos + 1);
            return Ok(Some(false));
        }
        let len = buf.len();
        reader.consume(len);
    }
}

/// Drain `ssh` stderr on a helper thread keeping at most the trailing
/// [`MAX_REFUSAL_BYTES`] bytes in memory so `ssh` never blocks on a full pipe
/// and stderr memory stays strictly bounded.
fn read_stderr_bounded(mut pipe: ChildStderr) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut tail: Vec<u8> = Vec::with_capacity(MAX_REFUSAL_BYTES);
        let mut chunk = [0u8; STDERR_CHUNK];
        loop {
            let n = match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if n >= MAX_REFUSAL_BYTES {
                tail.clear();
                tail.extend_from_slice(&chunk[n - MAX_REFUSAL_BYTES..n]);
            } else {
                let overflow = (tail.len() + n).saturating_sub(MAX_REFUSAL_BYTES);
                if overflow > 0 {
                    tail.drain(..overflow);
                }
                tail.extend_from_slice(&chunk[..n]);
            }
        }
        String::from_utf8_lossy(&tail).into_owned()
    })
}

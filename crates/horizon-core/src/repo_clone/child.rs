//! Bounded child-process helpers, PATH resolution, and text sanitization for
//! the repository clone engine.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::session_pickup::find_program;

const POLL_INTERVAL: Duration = Duration::from_millis(10);
const TERM_GRACE_PERIOD: Duration = Duration::from_millis(200);
const READ_CHUNK_BYTES: usize = 8192;

/// Output captured from a bounded child process.
#[derive(Debug)]
pub(crate) struct BoundedOutput {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

/// Failure modes of [`run_bounded_command`].
#[derive(Debug)]
pub(crate) enum BoundedRunError {
    NotFound,
    SpawnFailed(String),
    TimedOut,
    OutputTooLarge,
    Cancelled,
}

/// Resolves an executable in `PATH` with common system binary fallbacks so
/// desktop launches on Linux and macOS find `gh` and `git`.
#[must_use]
pub fn resolve_program(name: &str) -> Option<PathBuf> {
    let path = default_search_path(std::env::var_os("PATH").as_deref());
    find_program(name, Some(&path))
}

fn default_search_path(raw_path: Option<&OsStr>) -> OsString {
    let mut folders: Vec<PathBuf> = raw_path.map(std::env::split_paths).into_iter().flatten().collect();
    for fallback in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        let candidate = PathBuf::from(fallback);
        if !folders.iter().any(|existing| existing == &candidate) && candidate.is_dir() {
            folders.push(candidate);
        }
    }
    std::env::join_paths(folders).unwrap_or_else(|_| raw_path.map(OsString::from).unwrap_or_default())
}

/// Places a child command into its own process group on Unix so cancellation
/// and timeouts kill the child and all of its descendants.
pub(crate) fn configure_process_group(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
}

/// Terminates the process group of `child` and reaps `child`.
pub(crate) fn kill_child_process_group(child: &mut Child) {
    #[cfg(unix)]
    {
        use rustix::process::{Pid, Signal, kill_process_group};

        if let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
            let _ = kill_process_group(pid, Signal::TERM);
            let grace_deadline = Instant::now() + TERM_GRACE_PERIOD;
            loop {
                match child.try_wait() {
                    Ok(Some(_)) | Err(_) => return,
                    Ok(None) if Instant::now() >= grace_deadline => break,
                    Ok(None) => {
                        let remaining = grace_deadline.saturating_duration_since(Instant::now());
                        thread::sleep(POLL_INTERVAL.min(remaining));
                    }
                }
            }
            let _ = kill_process_group(pid, Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(not(unix))]
    {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Runs `command` in its own process group with a time limit, stdout/stderr
/// byte caps, and cooperative cancellation.
pub(crate) fn run_bounded_command(
    command: &mut Command,
    timeout: Duration,
    max_stdout_bytes: usize,
    max_stderr_bytes: usize,
    cancel: &AtomicBool,
) -> Result<BoundedOutput, BoundedRunError> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_process_group(command);

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(BoundedRunError::NotFound),
        Err(error) => return Err(BoundedRunError::SpawnFailed(error.to_string())),
    };

    let stdout_overflow = Arc::new(AtomicBool::new(false));
    let stderr_overflow = Arc::new(AtomicBool::new(false));

    let stdout_handle = child
        .stdout
        .take()
        .map(|pipe| spawn_bounded_reader(pipe, max_stdout_bytes, Arc::clone(&stdout_overflow)));
    let stderr_handle = child
        .stderr
        .take()
        .map(|pipe| spawn_bounded_reader(pipe, max_stderr_bytes, Arc::clone(&stderr_overflow)));

    let deadline = Instant::now() + timeout;
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            kill_child_process_group(&mut child);
            join_reader(stdout_handle);
            join_reader(stderr_handle);
            return Err(BoundedRunError::Cancelled);
        }
        if stdout_overflow.load(Ordering::Relaxed) || stderr_overflow.load(Ordering::Relaxed) {
            kill_child_process_group(&mut child);
            join_reader(stdout_handle);
            join_reader(stderr_handle);
            return Err(BoundedRunError::OutputTooLarge);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                kill_child_process_group(&mut child);
                join_reader(stdout_handle);
                join_reader(stderr_handle);
                return Err(BoundedRunError::TimedOut);
            }
            Ok(None) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                thread::sleep(POLL_INTERVAL.min(remaining));
            }
            Err(error) => {
                kill_child_process_group(&mut child);
                join_reader(stdout_handle);
                join_reader(stderr_handle);
                return Err(BoundedRunError::SpawnFailed(error.to_string()));
            }
        }
    };

    let stdout = join_reader(stdout_handle);
    let stderr = join_reader(stderr_handle);
    if stdout_overflow.load(Ordering::Relaxed) || stderr_overflow.load(Ordering::Relaxed) {
        return Err(BoundedRunError::OutputTooLarge);
    }

    Ok(BoundedOutput { status, stdout, stderr })
}

fn spawn_bounded_reader<R: std::io::Read + Send + 'static>(
    mut reader: R,
    max_bytes: usize,
    overflow: Arc<AtomicBool>,
) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut out = Vec::new();
        let mut buf = [0_u8; READ_CHUNK_BYTES];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if out.len().saturating_add(n) > max_bytes {
                        overflow.store(true, Ordering::Relaxed);
                        break;
                    }
                    out.extend_from_slice(&buf[..n]);
                }
            }
        }
        out
    })
}

fn join_reader(handle: Option<thread::JoinHandle<Vec<u8>>>) -> Vec<u8> {
    handle
        .and_then(|thread_handle| thread_handle.join().ok())
        .unwrap_or_default()
}

/// Strips ANSI escape sequences and control characters, redacts credentials in
/// URLs, collapses whitespace, and caps the result to `max_chars` Unicode
/// scalar values.
#[must_use]
pub(crate) fn sanitize_untrusted_text(raw: &str, max_chars: usize) -> String {
    let stripped = strip_ansi_sequences(raw);
    let redacted = redact_url_credentials(&stripped);

    let mut clean = String::with_capacity(redacted.len().min(max_chars));
    let mut last_was_space = true;
    let mut count = 0;

    for ch in redacted.chars() {
        if count >= max_chars {
            break;
        }
        if matches!(ch, '\n' | '\r' | '\t') || ch.is_whitespace() {
            if !last_was_space {
                clean.push(' ');
                count += 1;
                last_was_space = true;
            }
        } else if !ch.is_control() {
            clean.push(ch);
            count += 1;
            last_was_space = false;
        }
    }

    clean.trim_end().to_owned()
}

fn strip_ansi_sequences(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\x1b' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            // CSI: ESC [ ... final_byte (0x40..=0x7E)
            Some('[') => {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            // OSC: ESC ] ... (BEL or ST)
            Some(']') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '\x07' {
                        break;
                    }
                    if next == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            // Other two-byte ESC sequence.
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

fn redact_url_credentials(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(scheme_end) = rest.find("://") {
        let after_scheme = &rest[scheme_end + 3..];
        // The authority ends at the path or at any whitespace: a line break or a tab starts
        // other text, which can hold the next address.
        let authority_end = after_scheme
            .find(|ch: char| ch == '/' || ch.is_whitespace())
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_end];
        out.push_str(&rest[..scheme_end + 3]);
        match authority.rfind('@') {
            Some(at) => {
                out.push_str("***@");
                out.push_str(&authority[at + 1..]);
            }
            None => out.push_str(authority),
        }
        rest = &after_scheme[authority_end..];
    }
    out.push_str(rest);
    out
}

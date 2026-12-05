//! The presence and the start time of one process of this computer.
//!
//! A process id alone is a weak name: the system gives the same id again after
//! the process ends. Signal 0 answers whether an id still names a process on
//! every Unix: `ESRCH` says that no such process exists, and `EPERM` says that
//! it exists and belongs to another person. The start time of a process tells
//! two processes that had one id apart.
//!
//! The read of a presence uses `rustix`, which the workspace already holds, and
//! no shell of the person. The read of a start time uses `/proc` on Linux and
//! the `ps` of the system on every other Unix, run with a cleared environment
//! and a bounded wait.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Whether a process with `pid` exists on this computer.
///
/// `pid` 0 names the process group of the caller and never one process, so it
/// answers `false`. An id that is not a valid process id answers `false` too.
#[must_use]
pub(crate) fn is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let Ok(raw) = i32::try_from(pid) else {
        return false;
    };
    let Some(pid) = rustix::process::Pid::from_raw(raw) else {
        return false;
    };
    match rustix::process::test_kill_process(pid) {
        // A success and `EPERM` both say that the process exists. `EPERM`
        // means that it belongs to another person, so a signal would need a
        // right that this process does not have; `ESRCH` is the answer that
        // says it is gone.
        Ok(()) | Err(rustix::io::Errno::PERM) => true,
        Err(_) => false,
    }
}

/// The longest time that the read of one start time may run.
pub(crate) const START_TIME_BOUND: Duration = Duration::from_secs(2);

/// How often the bounded `ps` helper polls for child completion.
const PS_POLL: Duration = Duration::from_millis(10);

/// Maximum bytes read from `ps` stdout.
const MAX_PS_OUTPUT_BYTES: u64 = 4096;

/// The start time of `pid`, or `None` when this computer cannot name it.
///
/// Linux answers from `/proc/<pid>/stat` without a program. Every other Unix
/// runs `ps` with a cleared environment and a bounded wait, which a caller
/// must call off the UI thread.
#[must_use]
pub(crate) fn start_time(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    if let Some(value) = linux_start_time(pid) {
        return Some(format!("linux:{value}"));
    }
    unix_start_time(pid, START_TIME_BOUND)
}

/// The start time that the `ps` of the system reports for `pid`.
///
/// This is the reader of every Unix, and a test of Linux calls it directly.
/// The environment is cleared and `LC_ALL=C` is pinned so macOS formats dates
/// consistently regardless of user locale.
#[must_use]
pub(crate) fn unix_start_time(pid: u32, bound: Duration) -> Option<String> {
    let pid_arg = pid.to_string();
    let stdout = run_ps(&["-p", &pid_arg, "-o", "lstart="], bound)?;
    parse_start_time(&stdout)
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_start_time(pid: u32) -> Option<u64> {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()?
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

/// The start time of `pid` as a value that fills itself: `/proc` on Linux, and
/// one thread on the systems that run `ps`, so the caller of a frame only reads
/// the value later.
#[must_use]
pub(crate) fn start_identity(pid: u32) -> Arc<OnceLock<Option<String>>> {
    let identity = Arc::new(OnceLock::new());
    #[cfg(target_os = "linux")]
    if let Some(value) = linux_start_time(pid) {
        let _ = identity.set(Some(format!("linux:{value}")));
        return identity;
    }
    let cell = Arc::clone(&identity);
    let _ = std::thread::Builder::new()
        .name("process-identity".to_owned())
        .spawn(move || {
            let _ = cell.set(start_time(pid));
        });
    identity
}

/// The id and the start time of a process that this Horizon started.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct OwnedProcess {
    pub(crate) pid: u32,
    pub(crate) start_time: String,
}

impl OwnedProcess {
    /// Whether the id still names the process that this value recorded, and not
    /// one that the system gave the same id after it.
    #[must_use]
    pub(crate) fn still_names_this_process(&self) -> bool {
        start_time(self.pid).as_deref() == Some(self.start_time.as_str())
    }
}

/// The process that a terminal started, while it still runs.
///
/// The start time fills itself, so a frame reads this value and a worker reads
/// the identity that tells the process from a later one with the same id.
#[derive(Clone)]
pub(crate) struct HangingChild {
    pub(crate) pid: u32,
    start_time: Arc<OnceLock<Option<String>>>,
}

impl HangingChild {
    #[must_use]
    pub(crate) fn new(pid: u32, start_time: Arc<OnceLock<Option<String>>>) -> Self {
        Self { pid, start_time }
    }

    /// Whether the id still names the process that this value recorded, and not
    /// one that the system gave the same id after it.
    ///
    /// Called off the UI thread. If the background start-time probe has not
    /// finished yet, resolves it synchronously here so an immediate close never
    /// skips signaling a SIGHUP-ignoring child. If start-time lookup fails
    /// altogether, falls back to checking whether the process is still alive.
    #[must_use]
    pub(crate) fn still_names_its_process(&self) -> bool {
        let recorded = self.start_time.get_or_init(|| start_time(self.pid));
        match recorded {
            Some(recorded_start) => OwnedProcess {
                pid: self.pid,
                start_time: recorded_start.clone(),
            }
            .still_names_this_process(),
            None => !self.has_ended(),
        }
    }

    /// Whether the program this value names has ended: no process with that id
    /// exists, or the system shows it as one that ended (a zombie, or the
    /// exiting state of a Mac) even while nobody reaped it yet.
    ///
    /// A program that ended is never waited for: a reaper that waits for its
    /// process table entry to disappear can wait without a bound on a Mac. An
    /// answer that this computer cannot read is `false`, so a caller keeps its
    /// own bound instead of treating an unknown state as an end.
    #[must_use]
    pub(crate) fn has_ended(&self) -> bool {
        if !is_alive(self.pid) {
            return true;
        }
        state_has_ended(self.pid).unwrap_or(false)
    }
}

/// Whether the process with `pid` ended, read from the state that this system
/// reports for it.
///
/// `None` when this computer cannot read the state of that id. Linux answers
/// from `/proc` without a program; every other Unix runs the `ps` of the system
/// with a bounded wait, so a caller answers off the UI thread.
#[cfg(target_os = "linux")]
#[must_use]
pub(crate) fn state_has_ended(pid: u32) -> Option<bool> {
    linux_state(pid).map(|state| state_str_has_ended(&state))
}

#[cfg(not(target_os = "linux"))]
#[must_use]
pub(crate) fn state_has_ended(pid: u32) -> Option<bool> {
    let pid_arg = pid.to_string();
    let stdout = run_ps(&["-p", &pid_arg, "-o", "stat="], START_TIME_BOUND)?;
    parse_state(&stdout).map(|state| state_str_has_ended(&state))
}

/// The state of `pid` as `/proc` reports it, without a program.
#[cfg(target_os = "linux")]
#[must_use]
fn linux_state(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let state = stat.rsplit_once(')')?.1.split_whitespace().next()?;
    (!state.is_empty()).then(|| state.to_string())
}

fn parse_start_time(output: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(output);
    let value = text.trim().trim_start_matches('\u{feff}').trim();
    (!value.is_empty()).then(|| value.to_string())
}

#[cfg(not(target_os = "linux"))]
fn parse_state(output: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(output);
    let value = text.split_whitespace().next()?;
    (!value.is_empty()).then(|| value.to_string())
}

/// Whether a process state letter names a process that has ended (`Z`, `X`,
/// `x`, or macOS exiting `E`).
fn state_str_has_ended(state: &str) -> bool {
    let state = state.trim_start_matches('?');
    matches!(state.chars().next(), Some('Z' | 'X' | 'x' | 'E'))
}

fn run_ps(args: &[&str], bound: Duration) -> Option<Vec<u8>> {
    let mut child = Command::new("ps")
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/bin:/usr/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + bound;
    let status = loop {
        match child.try_wait().ok()? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => std::thread::sleep(PS_POLL.min(deadline.saturating_duration_since(Instant::now()))),
        }
    };
    if !status.success() {
        return None;
    }
    let mut stdout = child.stdout.take()?;
    let mut bytes = Vec::new();
    let _ = stdout.by_ref().take(MAX_PS_OUTPUT_BYTES).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Wait at most `timeout` for `child` to end with success and return its standard output, or `None` when it fails,
/// runs too long or writes more than `max_bytes`. A late or failed child is killed.
pub(crate) fn collect_bounded_child(
    mut child: Child,
    max_bytes: usize,
    timeout: Duration,
    thread_name: &str,
) -> Option<Vec<u8>> {
    let Some(stdout) = child.stdout.take() else {
        let _ = (child.kill(), child.wait());
        return None;
    };
    let cap = u64::try_from(max_bytes).unwrap_or(u64::MAX).saturating_add(1);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    if std::thread::Builder::new()
        .name(thread_name.into())
        .spawn(move || {
            let mut buf = Vec::new();
            let _ = tx.send(stdout.take(cap).read_to_end(&mut buf).map(|_| buf));
        })
        .is_err()
    {
        let _ = (child.kill(), child.wait());
        return None;
    }
    let (mut captured, deadline) = (None, Instant::now() + timeout);
    let status = loop {
        if captured.is_none()
            && let Ok(res) = rx.try_recv()
        {
            if res.as_ref().is_ok_and(|b| b.len() > max_bytes) {
                let _ = (child.kill(), child.wait());
                return None;
            }
            captured = Some(res);
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                let _ = (child.kill(), child.wait());
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let rem = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(25));
    let bytes = captured.or_else(|| rx.recv_timeout(rem).ok())?.ok()?;
    (bytes.len() <= max_bytes).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{
        HangingChild, START_TIME_BOUND, is_alive, start_identity, start_time, state_has_ended, state_str_has_ended,
        unix_start_time,
    };

    fn reaped_child_pid() -> u32 {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn /bin/sh");
        let pid = child.id();
        child.wait().expect("reap child");
        pid
    }

    fn ended_child_not_yet_reaped() -> std::process::Child {
        Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn /bin/sh")
    }

    #[test]
    fn this_process_is_alive() {
        assert!(is_alive(std::process::id()));
    }

    #[test]
    fn a_child_that_ended_and_was_reaped_is_gone() {
        assert!(!is_alive(reaped_child_pid()));
    }

    #[test]
    fn pid_one_is_alive_with_either_answer_of_signal_zero() {
        assert!(is_alive(1));
    }

    #[test]
    fn an_id_that_is_not_a_process_is_gone() {
        for pid in [0, u32::MAX] {
            assert!(!is_alive(pid), "{pid}");
        }
    }

    #[test]
    fn the_unix_reader_names_one_start_time_twice() {
        let pid = std::process::id();
        let first = unix_start_time(pid, START_TIME_BOUND).expect("the start time of this process");
        let second = unix_start_time(pid, START_TIME_BOUND).expect("the start time again");
        assert_eq!(first, second, "a process keeps one start time");
        assert!(start_time(pid).is_some(), "the reader of this system names it");
    }

    #[test]
    fn the_unix_reader_has_no_start_time_of_a_process_that_is_gone() {
        let pid = reaped_child_pid();
        assert_eq!(unix_start_time(pid, START_TIME_BOUND), None);
        assert_eq!(start_time(pid), None);
    }

    #[test]
    fn state_str_recognizes_ended_and_live_states() {
        for state in ["Z", "Z+", "X", "x", "E", "Es", "?Es"] {
            assert!(state_str_has_ended(state), "{state} names a program that ended");
        }
        for state in ["S", "Ss+", "R", "T", "U", "I", "D", "?S"] {
            assert!(!state_str_has_ended(state), "{state} names a program that still runs");
        }
    }

    fn ended_within(pid: u32, bound: Duration) -> bool {
        let deadline = Instant::now() + bound;
        while Instant::now() < deadline {
            if state_has_ended(pid) == Some(true) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        state_has_ended(pid) == Some(true)
    }

    #[test]
    fn a_program_that_ended_but_that_nobody_reaped_has_ended() {
        let mut child = ended_child_not_yet_reaped();
        let pid = child.id();
        let watching = HangingChild::new(pid, start_identity(pid));

        assert!(
            ended_within(pid, START_TIME_BOUND + Duration::from_secs(2)),
            "the state of a program that ended names its end"
        );
        assert!(
            watching.has_ended(),
            "a program that ended is never waited for, also while its entry of the process table stays"
        );
        child.wait().expect("the child ends");
    }

    #[test]
    fn a_program_that_runs_has_not_ended() {
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg("sleep 30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("a shell of this system");
        let pid = child.id();

        assert_eq!(state_has_ended(pid), Some(false), "a program that runs has not ended");
        let watching = HangingChild::new(pid, start_identity(pid));
        assert!(!watching.has_ended());
        assert!(watching.still_names_its_process());

        child.kill().expect("the program of the test ends");
        child.wait().expect("the child ends");
    }

    #[test]
    fn an_id_of_no_process_has_ended() {
        let watching = HangingChild::new(reaped_child_pid(), start_identity(1));
        assert!(watching.has_ended());
    }
}

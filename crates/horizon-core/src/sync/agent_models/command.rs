//! One run of an agent's model-list command in a private pseudo-terminal, with a bounded end.
//!
//! A model-list command that hangs can start helper processes that outlive it. When each failed read left them
//! behind, they accumulated with each retry. So the run ends the whole process group of the command, which the
//! command leads on its pseudo-terminal: at the timeout, when the worker stops, and after a normal end, for a helper
//! that the command left behind.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::process_group::ProcessGroup;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
const COMMAND_POLL: Duration = Duration::from_millis(20);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);
pub(super) const MAX_COMMAND_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

/// The time limits of one run.
#[derive(Clone, Copy, Debug)]
struct RunLimits {
    /// The time that the command has to end on its own.
    timeout: Duration,
    /// The time that the process group has after `SIGTERM`, before `SIGKILL`.
    term_grace: Duration,
}

impl Default for RunLimits {
    fn default() -> Self {
        Self {
            timeout: COMMAND_TIMEOUT,
            term_grace: crate::panel::termination::AFTER_TERM,
        }
    }
}

/// Run an agent command through the person's interactive shell, the same way that an agent panel starts, so that
/// the command finds the agent on the `PATH` of the panels. The shell gets its own pseudo-terminal: an interactive
/// shell takes the controlling terminal that it starts on, and the terminal of `horizon home run` must stay with
/// Horizon. The command writes to a private temporary file, so terminal output never mixes into the catalog.
pub(super) fn run_agent_command(command: &str, stop: &AtomicBool) -> Option<Vec<u8>> {
    run_agent_command_with_input(command, None, stop)
}

pub(super) fn run_agent_command_with_input(command: &str, stdin: Option<&[u8]>, stop: &AtomicBool) -> Option<Vec<u8>> {
    if stop.load(Ordering::Acquire) {
        return None;
    }
    let output = tempfile::NamedTempFile::new().ok()?;
    let mut input_file = None;
    let script = if let Some(input_bytes) = stdin {
        let mut input = tempfile::NamedTempFile::new().ok()?;
        input.write_all(input_bytes).ok()?;
        input.flush().ok()?;
        let in_path = shell_quote(input.path().to_str()?);
        let out_path = shell_quote(output.path().to_str()?);
        input_file = Some(input);
        format!("exec {command} < {in_path} > {out_path}")
    } else {
        format!("exec {command} > {}", shell_quote(output.path().to_str()?))
    };
    let program = crate::panel::default_shell();
    let ok = run_in_terminal(program, vec!["-ic".into(), script], RunLimits::default(), stop);
    drop(input_file);
    if !ok {
        return None;
    }
    let mut bytes = Vec::new();
    output
        .as_file()
        .take(MAX_COMMAND_OUTPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_COMMAND_OUTPUT_BYTES).then_some(bytes)
}

/// Runs `program` in a new pseudo-terminal until it ends, `limits.timeout` passes or `stop` is set, then ends every
/// process left in its process group. Answers whether the program ended on its own with success.
fn run_in_terminal(program: String, args: Vec<String>, limits: RunLimits, stop: &AtomicBool) -> bool {
    let Ok(mut shell) = crate::Terminal::spawn(crate::terminal::TerminalSpawnOptions {
        program,
        args,
        cwd: None,
        rows: 24,
        cols: 80,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 0,
        window_id: 0,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    }) else {
        return false;
    };
    let group = shell.child_pid().and_then(ProcessGroup::led_by);
    let deadline = Instant::now() + limits.timeout;
    while !shell.child_exited() && Instant::now() < deadline && !stop.load(Ordering::Acquire) {
        shell.process_events();
        std::thread::sleep(COMMAND_POLL);
    }
    let success = shell.child_exit_status().is_some_and(|status| status.success());
    // End the group before the terminal closes: the close sends a hangup only to the program and then waits for
    // it, which a program that ignores the hangup would hold without a bound.
    let group_ended = group.is_none_or(|group| group.end(limits.term_grace));
    if !group_ended {
        tracing::warn!("a process of an agent model command outlived SIGKILL");
    }
    shell.shutdown_with_timeout(SHUTDOWN_TIMEOUT) && success
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    use super::{RunLimits, run_in_terminal, shell_quote};
    use crate::process::{HangingChild, start_identity};

    const TEST_LIMITS: RunLimits = RunLimits {
        timeout: Duration::from_secs(2),
        term_grace: Duration::from_millis(300),
    };

    /// A script whose background child and the script itself ignore the hangup and `SIGTERM`, so only `SIGKILL`
    /// to the process group ends them. The script writes the id of the child to `pid_file`.
    fn stubborn_script(pid_file: &Path, then: &str) -> Vec<String> {
        let pid_file = shell_quote(pid_file.to_str().unwrap_or_default());
        vec![
            "-c".into(),
            format!("trap '' HUP TERM; sleep 300 & echo $! > {pid_file}; {then}"),
        ]
    }

    /// The child that the script started, when it wrote its id.
    fn grandchild(pid_file: &Path) -> Option<HangingChild> {
        let pid: u32 = std::fs::read_to_string(pid_file).ok()?.trim().parse().ok()?;
        Some(HangingChild::new(pid, start_identity(pid)))
    }

    /// Whether `child` ended within a short wait. A process that ended but waits for its reaper counts as ended.
    fn ended_soon(child: &HangingChild) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if child.has_ended() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn a_command_past_its_timeout_leaves_no_process_of_its_group() {
        let dir = tempfile::tempdir().expect("temporary folder");
        let pid_file = dir.path().join("child.pid");
        let started = Instant::now();
        let success = run_in_terminal(
            "/bin/sh".into(),
            stubborn_script(&pid_file, "sleep 300"),
            TEST_LIMITS,
            &AtomicBool::new(false),
        );
        assert!(!success);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the run took {:?}",
            started.elapsed()
        );
        let child = grandchild(&pid_file).expect("the script wrote the id of its child");
        assert!(ended_soon(&child));
    }

    #[test]
    fn a_command_that_ends_leaves_no_helper_of_its_group() {
        let dir = tempfile::tempdir().expect("temporary folder");
        let pid_file = dir.path().join("child.pid");
        let success = run_in_terminal(
            "/bin/sh".into(),
            stubborn_script(&pid_file, "exit 0"),
            TEST_LIMITS,
            &AtomicBool::new(false),
        );
        assert!(success);
        let child = grandchild(&pid_file).expect("the script wrote the id of its child");
        assert!(ended_soon(&child));
    }

    #[test]
    fn a_stop_ends_the_command_before_its_timeout() {
        let dir = tempfile::tempdir().expect("temporary folder");
        let pid_file = dir.path().join("child.pid");
        let limits = RunLimits {
            timeout: Duration::from_secs(60),
            ..TEST_LIMITS
        };
        let started = Instant::now();
        let success = run_in_terminal(
            "/bin/sh".into(),
            stubborn_script(&pid_file, "sleep 300"),
            limits,
            &AtomicBool::new(true),
        );
        assert!(!success);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the run took {:?}",
            started.elapsed()
        );
        // A stop can come before the script starts its child; then no child exists.
        if let Some(child) = grandchild(&pid_file) {
            assert!(ended_soon(&child));
        }
    }
}

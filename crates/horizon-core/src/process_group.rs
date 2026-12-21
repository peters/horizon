//! The end of every process in the process group of a terminal program.
//!
//! The pseudo-terminal of a [`crate::Terminal`] starts its program in a new
//! session (`setsid`), so the program leads a process group whose id is its
//! own process id. The processes that the program starts stay in that group
//! unless they make their own group or session. A signal to the group reaches
//! all of them, also when the program itself has already ended.
//!
//! The system does not give the id of a process group to a new process while
//! a member of that group lives, so a signal to a group that still has a
//! member never reaches an unrelated process. When the last member ends, the
//! id is free again; the steps below stop at the first read that finds no
//! member.

use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal};

/// The longest time that the members of a group have after `SIGKILL`, before
/// the end stops waiting for them.
const AFTER_KILL: Duration = Duration::from_millis(500);

/// The time between two reads of the members of a group.
const READ_INTERVAL: Duration = Duration::from_millis(20);

/// The process group that one terminal program leads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProcessGroup(Pid);

impl ProcessGroup {
    /// The group that the program with `pid` leads, or `None` when `pid`
    /// cannot lead a group of a terminal program: 0, 1, an invalid id, or the
    /// group of this process itself.
    #[must_use]
    pub(crate) fn led_by(pid: u32) -> Option<Self> {
        let pid = Pid::from_raw(i32::try_from(pid).ok()?)?;
        (!pid.is_init() && pid != rustix::process::getpgrp()).then_some(Self(pid))
    }

    /// Whether a process of the group still exists. A process that ended but
    /// that nobody reaped yet still counts.
    #[must_use]
    pub(crate) fn has_members(self) -> bool {
        match rustix::process::test_kill_process_group(self.0) {
            // `EPERM` says that a member exists and belongs to another person.
            Ok(()) | Err(rustix::io::Errno::PERM) => true,
            Err(_) => false,
        }
    }

    /// Ends every process of the group: `SIGTERM`, then `SIGKILL` when a
    /// member is still there after `grace`. Answers whether the group has no
    /// member left within the bounded waits.
    ///
    /// Blocks for up to `grace` plus [`AFTER_KILL`], so a caller runs it off
    /// the UI thread.
    pub(crate) fn end(self, grace: Duration) -> bool {
        if !self.has_members() {
            return true;
        }
        if !self.signal(Signal::TERM) {
            return !self.has_members();
        }
        if self.empty_within(grace) {
            return true;
        }
        let _ = self.signal(Signal::KILL);
        self.empty_within(AFTER_KILL)
    }

    fn signal(self, signal: Signal) -> bool {
        match rustix::process::kill_process_group(self.0, signal) {
            Ok(()) => true,
            Err(error) => {
                tracing::debug!(group = self.0.as_raw_nonzero().get(), %error, "cannot signal a process group");
                false
            }
        }
    }

    fn empty_within(self, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        loop {
            if !self.has_members() {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            std::thread::sleep(READ_INTERVAL.min(deadline.saturating_duration_since(now)));
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::ProcessGroup;

    #[test]
    fn the_group_of_this_process_and_init_are_never_a_target() {
        let own_group = rustix::process::getpgrp().as_raw_nonzero().get();
        assert_eq!(ProcessGroup::led_by(u32::try_from(own_group).unwrap_or(0)), None);
        assert_eq!(ProcessGroup::led_by(0), None);
        assert_eq!(ProcessGroup::led_by(1), None);
        assert_eq!(ProcessGroup::led_by(u32::MAX), None);
    }
}

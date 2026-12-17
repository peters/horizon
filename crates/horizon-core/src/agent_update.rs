//! Agent programs that were updated on disk while an agent panel still runs
//! the old program.
//!
//! An update of an agent (`claude update`, `codex update`, `agy update`,
//! `pi update`, or the nightly `horizon-update-agents` timer of the
//! horizon-sync skill) replaces the program file or activates a new release.
//! A running agent keeps its old program until its panel restarts.
//! [`AgentUpdateProbe::of`] names the process of one agent panel and reads only
//! memory, so the UI thread can call it.
//! [`AgentUpdateProbe::outdated_program`] reads `/proc` and must run on a
//! worker thread.
//!
//! A process under the panel whose name is the agent command is on an older
//! program when the kernel shows its executable as `(deleted)` (the file was
//! replaced in place), or when the file that its launch name resolves to now
//! is another native program (a new version folder). A launch name that
//! resolves to a script (`#!`, for example an npm install that runs `node`)
//! counts only as `(deleted)`, so a probe can miss an update but does not
//! report one that did not occur. Linux only: other systems report nothing.
//!
//! Pi runs as `node` and names its process `pi`. A managed Pi install keeps
//! each release in its own folder, so no file shows as `(deleted)`. Its
//! launcher sets `PI_MANAGED_INSTALL_ROOT`, and `pi update` writes the new
//! release name to `current-version` in that folder. A `pi` process of a Pi
//! panel is on an older release when that file changed after the process
//! started.
//!
//! [`AgentUpdateProbe::activity`] samples the agent process for a panel whose
//! agent is idle or reports background work. [`QuietWatch`] decides from
//! those samples whether the agent works now and when background work has
//! stopped.

mod quiet;

pub use quiet::QuietWatch;

use std::path::PathBuf;

use crate::{Panel, PanelId, agent_definition};

/// The variable that the launcher of a managed Pi install sets to its install
/// folder.
#[cfg(target_os = "linux")]
const PI_INSTALL_ROOT_VARIABLE: &str = "PI_MANAGED_INSTALL_ROOT";
/// The file in the install folder that names the active Pi release.
#[cfg(target_os = "linux")]
const PI_CURRENT_VERSION_FILE: &str = "current-version";
/// The kernel counts process times in `USER_HZ` ticks, 100 a second on Linux.
#[cfg(any(target_os = "linux", test))]
const USER_HZ: u64 = 100;

/// A local agent panel whose agent process a worker can inspect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentUpdateProbe {
    pub panel_id: PanelId,
    root_pid: u32,
    root_start_time: Option<u64>,
    program: &'static str,
}

/// A sample of the agent process under a panel, read from `/proc`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentActivity {
    pub pid: u32,
    /// The start time of the process in clock ticks after boot.
    pub start_time: u64,
    /// The user and system CPU time of the process in clock ticks.
    pub cpu_ticks: u64,
    /// Whether a child of the agent process started later than the agent
    /// itself: a background shell, a monitor or another tool. The servers
    /// that an agent starts with it do not count.
    pub child_work: bool,
}

/// An agent process that runs an older program than the file of its command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutdatedProgram {
    pub pid: u32,
    /// The executable of the process as the kernel shows it.
    pub executable: PathBuf,
}

impl AgentUpdateProbe {
    /// The probe of a local agent panel whose program still runs. Reads only
    /// memory.
    #[must_use]
    pub fn of(panel: &Panel) -> Option<Self> {
        let definition = agent_definition(panel.kind)?;
        if panel.child_exited() || panel.remote_workspace().is_some() {
            return None;
        }
        let process = panel.terminal()?.live_process()?;
        #[cfg(target_os = "linux")]
        let root_start_time = process.start_time;
        #[cfg(not(target_os = "linux"))]
        let root_start_time = None;
        Some(Self {
            panel_id: panel.id,
            root_pid: process.pid,
            root_start_time,
            program: definition.default_command,
        })
    }

    /// The process that the panel started: the holder's program or the PTY
    /// child.
    #[must_use]
    pub const fn root_pid(&self) -> u32 {
        self.root_pid
    }

    /// The agent process under the panel that runs an older program. Reads
    /// `/proc`: call it on a worker thread.
    #[must_use]
    pub fn outdated_program(&self) -> Option<OutdatedProgram> {
        #[cfg(target_os = "linux")]
        {
            linux::outdated_program(self)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    /// A sample of the agent process under the panel. Reads `/proc`: call it
    /// on a worker thread.
    #[must_use]
    pub fn activity(&self) -> Option<AgentActivity> {
        #[cfg(target_os = "linux")]
        {
            linux::activity(self)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }
}

/// The CPU time and the start time of a process, from the text of
/// `/proc/<pid>/stat`.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProcessTimes {
    cpu_ticks: u64,
    start_time: u64,
}

#[cfg(any(target_os = "linux", test))]
fn process_times(stat: &str) -> Option<ProcessTimes> {
    // The name in parentheses can hold spaces, so the fields count from the
    // last ')': field 3 (state) is the first after it.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let field = |number: usize| fields.get(number - 3)?.parse::<u64>().ok();
    Some(ProcessTimes {
        cpu_ticks: field(14)?.checked_add(field(15)?)?,
        start_time: field(22)?,
    })
}

/// Whether a process that started `start_ticks` after the boot at `boot_secs`
/// started before a file changed at `changed_secs`. The boot time counts in
/// whole seconds and the change time is cut to whole seconds, so a change less
/// than two seconds after the start does not count: a probe can miss an update
/// but does not report one that did not occur.
#[cfg(any(target_os = "linux", test))]
fn started_before_change(boot_secs: u64, start_ticks: u64, changed_secs: u64) -> bool {
    boot_secs.saturating_add(start_ticks / USER_HZ).saturating_add(1) < changed_secs
}

/// Whether `program` is the command of a Pi panel.
#[cfg(target_os = "linux")]
fn is_pi(program: &str) -> bool {
    agent_definition(crate::PanelKind::Pi).is_some_and(|definition| definition.default_command == program)
}

/// The kernel keeps at most 15 bytes of a process name.
#[cfg(any(target_os = "linux", test))]
fn process_name(program: &str) -> &str {
    let mut end = program.len().min(15);
    while !program.is_char_boundary(end) {
        end -= 1;
    }
    &program[..end]
}

/// The first argument of a NUL-separated command line.
#[cfg(any(target_os = "linux", test))]
fn first_argument(cmdline: &[u8]) -> Option<&str> {
    let first = cmdline.split(|byte| *byte == 0).next()?;
    std::str::from_utf8(first).ok().filter(|argument| !argument.is_empty())
}

/// The value of `name` in a NUL-separated environment block.
#[cfg(any(target_os = "linux", test))]
fn environment_value<'a>(environ: &'a [u8], name: &str) -> Option<&'a str> {
    environ.split(|byte| *byte == 0).find_map(|entry| {
        let entry = std::str::from_utf8(entry).ok()?;
        entry.strip_prefix(name)?.strip_prefix('=')
    })
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::VecDeque;
    use std::fs;
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::UNIX_EPOCH;

    use super::{
        AgentActivity, AgentUpdateProbe, OutdatedProgram, PI_CURRENT_VERSION_FILE, PI_INSTALL_ROOT_VARIABLE,
        ProcessTimes, USER_HZ, environment_value, first_argument, is_pi, process_name, process_times,
        started_before_change,
    };

    /// The most processes that one probe reads under the panel process.
    const MAX_PROCESSES: usize = 64;
    /// The deepest level under the panel process that one probe reads.
    const MAX_DEPTH: usize = 6;
    /// A child that starts this long after the agent is work of the agent,
    /// not a server that started with it.
    const CHILD_WORK_AFTER_TICKS: u64 = 30 * USER_HZ;

    pub(super) fn outdated_program(probe: &AgentUpdateProbe) -> Option<OutdatedProgram> {
        let pi = is_pi(probe.program);
        agent_processes(probe)?.into_iter().find_map(|pid| judge(pid, pi))
    }

    pub(super) fn activity(probe: &AgentUpdateProbe) -> Option<AgentActivity> {
        let pid = agent_processes(probe)?.into_iter().next()?;
        let times = read_times(pid)?;
        let child_work = children(pid)
            .into_iter()
            .filter_map(read_times)
            .any(|child| child.start_time > times.start_time.saturating_add(CHILD_WORK_AFTER_TICKS));
        Some(AgentActivity {
            pid,
            start_time: times.start_time,
            cpu_ticks: times.cpu_ticks,
            child_work,
        })
    }

    /// The processes under the panel whose name is the agent command, nearest
    /// first, or `None` when the panel process is no longer the one probed.
    fn agent_processes(probe: &AgentUpdateProbe) -> Option<Vec<u32>> {
        if let Some(expected) = probe.root_start_time
            && crate::process::linux_start_time(probe.root_pid) != Some(expected)
        {
            return None;
        }
        let name = process_name(probe.program);
        Some(
            descendants(probe.root_pid)
                .into_iter()
                .filter(|pid| process_comm(*pid).as_deref() == Some(name))
                .collect(),
        )
    }

    fn read_times(pid: u32) -> Option<ProcessTimes> {
        process_times(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }

    /// `pi` is true for the agent process of a Pi panel.
    fn judge(pid: u32, pi: bool) -> Option<OutdatedProgram> {
        let executable = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
        if executable.to_string_lossy().ends_with(" (deleted)") || (pi && pi_release_changed(pid)) {
            return Some(OutdatedProgram { pid, executable });
        }
        let current = launch_file(pid)?;
        if current == executable || is_script(&current) {
            return None;
        }
        Some(OutdatedProgram { pid, executable })
    }

    /// Whether the active release of the managed Pi install of `pid` changed
    /// after `pid` started. A process without the install variable, or with a
    /// relative install folder, is not a managed Pi and does not count.
    fn pi_release_changed(pid: u32) -> bool {
        let changed_after_start = || {
            let environ = fs::read(format!("/proc/{pid}/environ")).ok()?;
            let root = Path::new(environment_value(&environ, PI_INSTALL_ROOT_VARIABLE)?);
            if !root.is_absolute() {
                return None;
            }
            let changed = fs::metadata(root.join(PI_CURRENT_VERSION_FILE))
                .ok()?
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_secs();
            let boot = u64::try_from(crate::process::linux_boot_time_secs()?).ok()?;
            Some(started_before_change(boot, read_times(pid)?.start_time, changed))
        };
        changed_after_start().unwrap_or(false)
    }

    /// The file that the launch name of `pid` resolves to now, with the
    /// `PATH` and the folder of that process.
    fn launch_file(pid: u32) -> Option<PathBuf> {
        let cmdline = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let name = Path::new(first_argument(&cmdline)?);
        let path = if name.is_absolute() {
            name.to_path_buf()
        } else if name.components().count() > 1 {
            fs::read_link(format!("/proc/{pid}/cwd")).ok()?.join(name)
        } else {
            let environ = fs::read(format!("/proc/{pid}/environ")).ok()?;
            find_in_path(name, environment_value(&environ, "PATH")?)?
        };
        fs::canonicalize(path).ok()
    }

    fn find_in_path(name: &Path, path: &str) -> Option<PathBuf> {
        path.split(':')
            .filter(|folder| !folder.is_empty())
            .map(|folder| Path::new(folder).join(name))
            .find(|candidate| {
                fs::metadata(candidate)
                    .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
            })
    }

    fn is_script(path: &Path) -> bool {
        let mut start = [0_u8; 2];
        fs::File::open(path)
            .and_then(|mut file| file.read_exact(&mut start))
            .is_ok_and(|()| start == *b"#!")
    }

    fn process_comm(pid: u32) -> Option<String> {
        let comm = fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        Some(comm.trim_end().to_string())
    }

    /// `root` and the processes under it, nearest first, within the bounds.
    fn descendants(root: u32) -> Vec<u32> {
        let mut found = Vec::new();
        let mut queue = VecDeque::from([(root, 0)]);
        while let Some((pid, depth)) = queue.pop_front() {
            if found.len() >= MAX_PROCESSES {
                break;
            }
            found.push(pid);
            if depth < MAX_DEPTH {
                queue.extend(children(pid).into_iter().map(|child| (child, depth + 1)));
            }
        }
        found
    }

    /// The children of each thread of `pid`: a Node program can start its
    /// child from a thread that is not the main thread.
    fn children(pid: u32) -> Vec<u32> {
        let Ok(tasks) = fs::read_dir(format!("/proc/{pid}/task")) else {
            return Vec::new();
        };
        let mut children: Vec<u32> = tasks
            .filter_map(Result::ok)
            .filter_map(|task| fs::read_to_string(task.path().join("children")).ok())
            .flat_map(|list| {
                list.split_whitespace()
                    .filter_map(|token| token.parse().ok())
                    .collect::<Vec<u32>>()
            })
            .collect();
        children.sort_unstable();
        children.dedup();
        children
    }

    #[cfg(test)]
    pub(super) fn probe_for(root_pid: u32, program: &'static str) -> AgentUpdateProbe {
        AgentUpdateProbe {
            panel_id: crate::PanelId(1),
            root_pid,
            root_start_time: crate::process::linux_start_time(root_pid),
            program,
        }
    }
}

#[cfg(test)]
mod tests;

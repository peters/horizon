//! Supervisor managing bounded per-machine watcher threads and `ssh` child
//! processes.
//!
//! Zero threads are started when the target list is empty or watching is
//! disabled. Stopping or dropping [`MachineWatch`] kills running `ssh` children
//! and joins their reader threads within [`STOP_TIMEOUT`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Child;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{JoinHandle, sleep};
use std::time::{Duration, Instant};

use crate::machines_file::RegisteredMachine;
use crate::remote_hosts::RemoteHost;

use super::agents::AgentPrograms;
use super::remote::WatchTarget;
use super::snapshot::{MachineWatchLink, MachineWatchSnapshot, Shared, WatchRefusal, WatchWake};
use super::{MAX_WATCHED_MACHINES, STOP_TIMEOUT};

const SSH_PROGRAM: &str = "ssh";
const STOP_GRACE: Duration = Duration::from_millis(150);
const STOP_POLL: Duration = Duration::from_millis(10);

struct WatchSpec {
    machine: String,
    target: Result<WatchTarget, WatchRefusal>,
}

struct WatchHandle {
    target: WatchTarget,
    stop: mpsc::Sender<()>,
    reader: JoinHandle<()>,
    child: Arc<Mutex<Option<Child>>>,
}

/// Supervisor for remote machine `tmux` session watchers.
pub struct MachineWatch {
    shared: Arc<Shared>,
    program: String,
    delay: fn(u32) -> Duration,
    readers: Mutex<BTreeMap<String, WatchHandle>>,
}

impl std::fmt::Debug for MachineWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MachineWatch")
            .field("program", &self.program)
            .field("active_readers", &self.active_reader_count())
            .finish_non_exhaustive()
    }
}

impl MachineWatch {
    /// Create a watcher using the system `ssh` program and standard backoff.
    #[must_use]
    pub fn new() -> Self {
        Self::with_program(SSH_PROGRAM)
    }

    /// Create a watcher invoking `program` instead of `ssh` (for tests).
    #[must_use]
    pub fn with_program(program: impl Into<String>) -> Self {
        Self::with_program_and_delay(program, crate::place::reconnect_delay)
    }

    /// Create a watcher with custom `program` and reconnect `delay` (for tests).
    #[must_use]
    pub fn with_program_and_delay(program: impl Into<String>, delay: fn(u32) -> Duration) -> Self {
        Self {
            shared: Arc::new(Shared::new()),
            program: program.into(),
            delay,
            readers: Mutex::new(BTreeMap::new()),
        }
    }

    /// Register a callback invoked whenever the published snapshot changes.
    pub fn set_on_change(&self, wake: WatchWake) {
        self.shared.set_on_change(wake);
    }

    /// Return the latest immutable snapshot without blocking on I/O.
    #[must_use]
    pub fn snapshot(&self) -> Arc<MachineWatchSnapshot> {
        self.shared.snapshot()
    }

    /// Update the agent executable lookup table used to classify panes.
    pub fn set_programs(&self, programs: AgentPrograms) {
        self.shared.set_programs(programs);
    }

    /// Mark all agent panes in `(machine, session)` as seen.
    pub fn mark_session_seen(&self, machine: &str, session: &str) -> bool {
        self.shared.mark_session_seen(machine, session)
    }

    /// Retry a watcher whose reader thread exited (or is exiting) after a
    /// permanent SSH refusal (for example after the user trusted a host key in
    /// an interactive SSH panel).
    ///
    /// Does not interrupt an actively running or backoff-retrying reader.
    pub fn retry_machine(&self, machine: &str) -> bool {
        let mut readers = self.lock_readers();
        let is_refused = self
            .shared
            .snapshot()
            .machine(machine)
            .is_some_and(|entry| matches!(entry.link, MachineWatchLink::Refused(_)));
        let should_restart = readers
            .get(machine)
            .is_some_and(|handle| handle.reader.is_finished() || is_refused);
        if !should_restart {
            return false;
        }
        let Some(handle) = readers.remove(machine) else {
            return false;
        };
        let target = handle.target.clone();
        stop_handle(machine, handle);
        self.start_reader(&mut readers, target);
        true
    }

    /// Number of currently active per-machine reader threads.
    #[must_use]
    pub fn active_reader_count(&self) -> usize {
        self.lock_readers().len()
    }

    /// Reconcile active watchers against a slice of [`RegisteredMachine`] entries.
    pub fn reconcile_machines(&self, machines: &[RegisteredMachine], home_dir: Option<&Path>, enabled: bool) {
        let specs: Vec<WatchSpec> = machines
            .iter()
            .map(|machine| {
                let target = WatchTarget::from_registered_machine(machine, home_dir).map_err(|error| {
                    tracing::warn!(machine = %machine.name, %error, "cannot watch registered machine");
                    WatchRefusal::InvalidTarget
                });
                WatchSpec {
                    machine: machine.name.clone(),
                    target,
                }
            })
            .collect();
        self.reconcile_specs(&specs, enabled);
    }

    /// Reconcile active watchers against registered (`machines_file`) hosts in a catalog slice.
    pub fn reconcile_hosts(&self, hosts: &[RemoteHost], enabled: bool) {
        let specs: Vec<WatchSpec> = hosts
            .iter()
            .filter(|host| host.sources.machines_file)
            .map(|host| {
                let target = WatchTarget::from_remote_host(host).map_err(|error| {
                    tracing::warn!(machine = %host.label, %error, "cannot watch remote host");
                    WatchRefusal::InvalidTarget
                });
                WatchSpec {
                    machine: host.label.clone(),
                    target,
                }
            })
            .collect();
        self.reconcile_specs(&specs, enabled);
    }

    /// Reconcile active watchers against pre-built [`WatchTarget`] entries.
    pub fn reconcile_targets(&self, targets: &[WatchTarget], enabled: bool) {
        let specs: Vec<WatchSpec> = targets
            .iter()
            .cloned()
            .map(|target| WatchSpec {
                machine: target.machine.clone(),
                target: Ok(target),
            })
            .collect();
        self.reconcile_specs(&specs, enabled);
    }

    /// Stop every running reader thread and clear the published snapshot.
    pub fn stop_all(&self) {
        let mut readers = self.lock_readers();
        let names: Vec<String> = readers.keys().cloned().collect();
        for name in names {
            if let Some(handle) = readers.remove(&name) {
                stop_handle(&name, handle);
            }
            self.shared.remove(&name);
        }
        // Also clear any non-running entries (such as Refused / LimitReached).
        let remaining: Vec<String> = self
            .shared
            .snapshot()
            .machines
            .iter()
            .map(|entry| entry.machine.clone())
            .collect();
        for name in remaining {
            self.shared.remove(&name);
        }
    }

    fn reconcile_specs(&self, specs: &[WatchSpec], enabled: bool) {
        if !enabled || specs.is_empty() {
            self.stop_all();
            return;
        }

        let mut readers = self.lock_readers();
        let mut wanted: Vec<WatchTarget> = Vec::new();
        let mut status_only: Vec<(String, MachineWatchLink)> = Vec::new();
        let mut seen_names: BTreeSet<String> = BTreeSet::new();

        for spec in specs {
            if !seen_names.insert(spec.machine.clone()) {
                continue;
            }
            if wanted.len() >= MAX_WATCHED_MACHINES {
                status_only.push((spec.machine.clone(), MachineWatchLink::LimitReached));
                continue;
            }
            match &spec.target {
                Ok(target) => wanted.push(target.clone()),
                Err(refusal) => status_only.push((spec.machine.clone(), MachineWatchLink::Refused(*refusal))),
            }
        }

        // Stop readers that transitioned to Refused or LimitReached before writing their link.
        for (name, link) in &status_only {
            if let Some(handle) = readers.remove(name) {
                stop_handle(name, handle);
            }
            self.shared.set_link(name, *link);
        }

        // Stop and remove machines that left the list entirely.
        let active_names: BTreeSet<&str> = wanted
            .iter()
            .map(|t| t.machine.as_str())
            .chain(status_only.iter().map(|(name, _)| name.as_str()))
            .collect();
        let removed_readers: Vec<String> = readers
            .keys()
            .filter(|name| !active_names.contains(name.as_str()))
            .cloned()
            .collect();
        for name in removed_readers {
            if let Some(handle) = readers.remove(&name) {
                stop_handle(&name, handle);
            }
            self.shared.remove(&name);
        }
        let stale_snapshot_entries: Vec<String> = self
            .shared
            .snapshot()
            .machines
            .iter()
            .map(|entry| entry.machine.clone())
            .filter(|name| !active_names.contains(name.as_str()))
            .collect();
        for name in stale_snapshot_entries {
            self.shared.remove(&name);
        }

        // Start new readers or restart readers whose SSH target changed.
        for target in wanted {
            let needs_restart = readers
                .get(&target.machine)
                .is_some_and(|handle| handle.target != target);
            if needs_restart && let Some(handle) = readers.remove(&target.machine) {
                stop_handle(&target.machine, handle);
            }
            if !readers.contains_key(&target.machine) {
                self.start_reader(&mut readers, target);
            }
        }
    }

    fn start_reader(&self, readers: &mut BTreeMap<String, WatchHandle>, target: WatchTarget) {
        self.shared.set_link(&target.machine, MachineWatchLink::Connecting);
        let (stop, stopped) = mpsc::channel();
        let child = Arc::new(Mutex::new(None));
        let shared = Arc::clone(&self.shared);
        let program = self.program.clone();
        let delay = self.delay;
        let name = target.machine.clone();
        let spawned = {
            let target = target.clone();
            let child = Arc::clone(&child);
            std::thread::Builder::new()
                .name(format!("machine-watch-{name}"))
                .spawn(move || super::reader::run(&target, &program, &shared, &stopped, &child, delay))
        };
        match spawned {
            Ok(reader) => {
                readers.insert(
                    name,
                    WatchHandle {
                        target,
                        stop,
                        reader,
                        child,
                    },
                );
            }
            Err(error) => {
                tracing::warn!(machine = %target.machine, %error, "cannot spawn machine watch thread");
                self.shared
                    .set_link(&target.machine, MachineWatchLink::Refused(WatchRefusal::Other));
            }
        }
    }

    fn lock_readers(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, WatchHandle>> {
        self.readers.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for MachineWatch {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MachineWatch {
    fn drop(&mut self) {
        self.stop_all();
    }
}

fn stop_handle(machine: &str, handle: WatchHandle) {
    let _ = handle.stop.send(());
    if !wait_for_reader(&handle.reader, STOP_GRACE) {
        let deadline = Instant::now() + STOP_TIMEOUT;
        while !handle.reader.is_finished() && Instant::now() < deadline {
            if let Some(child) = handle.child.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
                let _ = child.kill();
            }
            sleep(STOP_POLL);
        }
    }
    if !handle.reader.is_finished() {
        tracing::warn!(machine, "machine watch reader thread exceeded stop timeout");
        return;
    }
    let _ = handle.reader.join();
}

fn wait_for_reader(reader: &JoinHandle<()>, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if reader.is_finished() {
            return true;
        }
        sleep(STOP_POLL);
    }
    reader.is_finished()
}

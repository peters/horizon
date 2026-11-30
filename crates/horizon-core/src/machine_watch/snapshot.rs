//! Immutable snapshot published by watcher reader threads for UI consumption.
//!
//! [`Shared::snapshot`] returns an [`Arc<MachineWatchSnapshot>`] under a short
//! mutex lock with no I/O or waiting. The snapshot version increments and the
//! optional [`WatchWake`] callback fires only when the published snapshot
//! actually changes.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use super::agents::AgentPrograms;
use super::report::{MachineNote, Report};
use super::state::{MachineModel, WatchedAgentState, WatchedSession};

/// Callback invoked off the mutex whenever the published [`MachineWatchSnapshot`]
/// changes.
pub type WatchWake = Arc<dyn Fn() + Send + Sync>;

/// Current Unix epoch time in milliseconds.
#[must_use]
pub fn unix_millis() -> u64 {
    u64::try_from(crate::current_unix_millis()).unwrap_or(0)
}

/// Typed reason why `ssh` refused a watched machine connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchRefusal {
    /// Host key is not present in the configured `known_hosts` file.
    HostNotTrusted,
    /// Host key differs from the pinned entry in `known_hosts`.
    HostKeyChanged,
    /// Key authentication was rejected or the identity file could not be loaded.
    AuthFailed,
    /// Machine entry failed strict SSH route validation.
    InvalidTarget,
    /// `ssh` failed for another non-network reason (for example missing `ssh` binary).
    Other,
}

impl WatchRefusal {
    /// Stable `snake_case` identifier for diagnostics and telemetry.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::HostNotTrusted => "host_not_trusted",
            Self::HostKeyChanged => "host_key_changed",
            Self::AuthFailed => "auth_failed",
            Self::InvalidTarget => "invalid_target",
            Self::Other => "other",
        }
    }

    /// Short muted label displayed in the sidebar beneath a refused machine row.
    #[must_use]
    pub const fn sidebar_label(self) -> &'static str {
        match self {
            Self::HostNotTrusted => "Host key not trusted",
            Self::HostKeyChanged => "Host key changed",
            Self::AuthFailed => "Auth failed",
            Self::InvalidTarget => "Invalid machine route",
            Self::Other => "Connection refused",
        }
    }

    /// Explanatory hover text for the sidebar status row.
    #[must_use]
    pub const fn detail(self) -> &'static str {
        match self {
            Self::HostNotTrusted => {
                "The SSH host key is not trusted yet. Open an SSH panel once to verify and trust it."
            }
            Self::HostKeyChanged => {
                "The SSH host key changed from the known_hosts entry. Verify the host before connecting."
            }
            Self::AuthFailed => "SSH key authentication failed for this machine.",
            Self::InvalidTarget => "This machine entry has an invalid SSH route or key path.",
            Self::Other => "Horizon could not start the SSH session watcher for this machine.",
        }
    }

    /// Classify bounded `ssh` stderr text into a typed [`WatchRefusal`].
    ///
    /// Checks `HostKeyChanged` before `HostNotTrusted` because OpenSSH prints
    /// `"Host key verification failed."` after `"REMOTE HOST IDENTIFICATION HAS CHANGED!"`.
    #[must_use]
    pub fn of_ssh(stderr: &str) -> Self {
        let lower = stderr.to_ascii_lowercase();
        if HOST_KEY_CHANGED_WORDS.iter().any(|pattern| lower.contains(pattern)) {
            return Self::HostKeyChanged;
        }
        if HOST_NOT_TRUSTED_WORDS.iter().any(|pattern| lower.contains(pattern)) {
            return Self::HostNotTrusted;
        }
        if AUTH_FAILED_WORDS.iter().any(|pattern| lower.contains(pattern)) {
            return Self::AuthFailed;
        }
        Self::Other
    }
}

const HOST_KEY_CHANGED_WORDS: [&str; 5] = [
    "remote host identification has changed",
    "possible dns spoofing",
    "offending ",
    "has changed and you have requested strict checking",
    "man-in-the-middle",
];
const HOST_NOT_TRUSTED_WORDS: [&str; 4] = [
    "host key verification failed",
    "are you sure you want to continue connecting",
    "host key is known",
    "no hostkey alg",
];
const AUTH_FAILED_WORDS: [&str; 6] = [
    "permission denied",
    "no such identity",
    "load key",
    "too many authentication failures",
    "authentication failed",
    "no more authentication methods to try",
];

/// Current watcher link status for one registered machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineWatchLink {
    /// Initial `ssh` connection is in flight before the first report arrives.
    Connecting,
    /// Connected and receiving live `tmux` session reports.
    Connected,
    /// Connected over SSH, but `tmux` is not installed on the remote host.
    NoTmux,
    /// Connected over SSH, but no `tmux` server is running for the user.
    NoServer,
    /// Connection refused due to host-key trust, key authentication, or invalid target.
    Refused(WatchRefusal),
    /// Host unreachable or connection dropped; retrying with exponential backoff.
    Offline,
    /// Machine exceeds [`super::MAX_WATCHED_MACHINES`] and is not watched.
    LimitReached,
}

impl MachineWatchLink {
    /// Whether the SSH link is currently up and delivering reports.
    #[must_use]
    pub const fn is_connected(self) -> bool {
        matches!(self, Self::Connected | Self::NoTmux | Self::NoServer)
    }

    /// Quiet muted status label for non-connected (or empty-server) sidebar rows.
    #[must_use]
    pub const fn status_label(self) -> Option<&'static str> {
        match self {
            Self::Connecting => Some("Checking tmux\u{2026}"),
            Self::Connected => None,
            Self::NoTmux => Some("tmux not installed"),
            Self::NoServer => Some("No tmux sessions"),
            Self::Refused(reason) => Some(reason.sidebar_label()),
            Self::Offline => Some("Offline"),
            Self::LimitReached => Some("Watch limit reached"),
        }
    }

    /// Explanatory hover detail for non-connected status rows.
    #[must_use]
    pub const fn status_detail(self) -> Option<&'static str> {
        match self {
            Self::Connecting => Some("Connecting over SSH to check remote tmux sessions."),
            Self::Connected => None,
            Self::NoTmux => Some("Install tmux on this machine to list and attach remote sessions."),
            Self::NoServer => Some("No tmux sessions are running on this machine."),
            Self::Refused(reason) => Some(reason.detail()),
            Self::Offline => Some("Machine is unreachable over SSH. Horizon retries in the background."),
            Self::LimitReached => Some("Horizon watches at most 8 machines concurrently."),
        }
    }
}

/// Snapshot entry for one registered machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineWatchState {
    /// Registered machine name.
    pub machine: String,
    /// Current link status.
    pub link: MachineWatchLink,
    /// All validated `tmux` sessions observed on this machine, sorted by name.
    pub sessions: Vec<WatchedSession>,
}

/// Snapshot of every watched machine at one instant.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MachineWatchSnapshot {
    /// Monotonic version incremented only when any machine link or session changes.
    pub version: u64,
    /// Watched machines in deterministic name order.
    pub machines: Vec<MachineWatchState>,
    /// Total sessions across all machines whose agent state is `NeedsYou`.
    pub needs_you: usize,
    /// Total sessions across all machines whose agent state is `Done`.
    pub done: usize,
}

impl MachineWatchSnapshot {
    /// Lookup the watch state of a specific machine.
    #[must_use]
    pub fn machine(&self, name: &str) -> Option<&MachineWatchState> {
        self.machines.iter().find(|held| held.machine == name)
    }

    /// Watched `tmux` sessions of `name`, or an empty slice if unknown.
    #[must_use]
    pub fn sessions(&self, name: &str) -> &[WatchedSession] {
        self.machine(name).map_or(&[], |held| held.sessions.as_slice())
    }

    fn totals(machines: &[MachineWatchState]) -> (usize, usize) {
        machines
            .iter()
            .flat_map(|machine| &machine.sessions)
            .filter_map(|session| session.agent.as_ref())
            .fold((0, 0), |(needs_you, done), agent| match agent.state {
                WatchedAgentState::NeedsYou => (needs_you + 1, done),
                WatchedAgentState::Done => (needs_you, done + 1),
                WatchedAgentState::Idle | WatchedAgentState::Working => (needs_you, done),
            })
    }
}

/// Thread-safe shared state written by watcher readers and read by the UI.
pub struct Shared {
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.lock();
        f.debug_struct("Shared")
            .field("version", &inner.version)
            .field("machines", &inner.links.len())
            .finish_non_exhaustive()
    }
}

impl Shared {
    /// Create empty shared watcher state.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                version: 0,
                snapshot: Arc::new(MachineWatchSnapshot::default()),
                models: BTreeMap::new(),
                links: BTreeMap::new(),
                programs: AgentPrograms::builtin(),
                on_change: None,
            }),
        }
    }

    /// Register or replace the callback invoked whenever the snapshot changes.
    pub fn set_on_change(&self, wake: WatchWake) {
        self.lock().on_change = Some(wake);
    }

    /// Return the current immutable snapshot without blocking on any I/O.
    #[must_use]
    pub fn snapshot(&self) -> Arc<MachineWatchSnapshot> {
        Arc::clone(&self.lock().snapshot)
    }

    /// Update the agent executable lookup table (e.g. after presets change).
    pub fn set_programs(&self, programs: AgentPrograms) {
        let wake = {
            let mut inner = self.lock();
            if inner.programs == programs {
                None
            } else {
                inner.programs = programs;
                inner.publish()
            }
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    /// Update the link status of `machine`. Publishes an empty session list
    /// while disconnected while preserving per-pane agent history for reconnect.
    pub fn set_link(&self, machine: &str, link: MachineWatchLink) {
        let wake = {
            let mut inner = self.lock();
            if inner.links.get(machine) == Some(&link) {
                None
            } else {
                inner.set_link_inner(machine, link);
                inner.publish()
            }
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    /// Apply a parsed report for `machine`.
    pub fn apply_report(&self, machine: &str, report: &Report) {
        let wake = {
            let mut inner = self.lock();
            let programs = inner.programs.clone();
            let link = match report.note {
                Some(MachineNote::NoTmux) => MachineWatchLink::NoTmux,
                Some(MachineNote::NoServer) => MachineWatchLink::NoServer,
                None => MachineWatchLink::Connected,
            };
            inner.set_link_inner(machine, link);
            let model = inner
                .models
                .entry(machine.to_owned())
                .or_insert_with(|| MachineModel::new(machine));
            if report.note.is_some() {
                model.clear();
            } else {
                model.observe_report(report, &programs);
            }
            inner.publish()
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    /// Handle a heartbeat line (`B`): promotes `Connecting` to `Connected`
    /// without firing unnecessary wakes when already connected.
    pub fn answered(&self, machine: &str) {
        let wake = {
            let mut inner = self.lock();
            if inner.links.get(machine) == Some(&MachineWatchLink::Connecting) {
                inner.set_link_inner(machine, MachineWatchLink::Connected);
                inner.publish()
            } else {
                None
            }
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    /// Mark all agent panes in `(machine, session)` as seen.
    pub fn mark_session_seen(&self, machine: &str, session: &str) -> bool {
        let (changed, wake) = {
            let mut inner = self.lock();
            let changed = inner
                .models
                .get_mut(machine)
                .is_some_and(|model| model.mark_session_seen(session));
            let wake = if changed { inner.publish() } else { None };
            (changed, wake)
        };
        if let Some(wake) = wake {
            wake();
        }
        changed
    }

    /// Remove `machine` completely from the published snapshot.
    pub fn remove(&self, machine: &str) {
        let wake = {
            let mut inner = self.lock();
            let removed_link = inner.links.remove(machine).is_some();
            let removed_model = inner.models.remove(machine).is_some();
            if removed_link || removed_model {
                inner.publish()
            } else {
                None
            }
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for Shared {
    fn default() -> Self {
        Self::new()
    }
}

struct Inner {
    version: u64,
    snapshot: Arc<MachineWatchSnapshot>,
    models: BTreeMap<String, MachineModel>,
    links: BTreeMap<String, MachineWatchLink>,
    programs: AgentPrograms,
    on_change: Option<WatchWake>,
}

impl Inner {
    fn set_link_inner(&mut self, machine: &str, link: MachineWatchLink) {
        self.links.insert(machine.to_owned(), link);
    }

    fn publish(&mut self) -> Option<WatchWake> {
        let mut machines = Vec::with_capacity(self.links.len());
        for (machine, link) in &self.links {
            let sessions = if *link == MachineWatchLink::Connected {
                self.models.get(machine).map(MachineModel::sessions).unwrap_or_default()
            } else {
                Vec::new()
            };
            machines.push(MachineWatchState {
                machine: machine.clone(),
                link: *link,
                sessions,
            });
        }
        let (needs_you, done) = MachineWatchSnapshot::totals(&machines);
        let candidate = MachineWatchSnapshot {
            version: self.version,
            machines,
            needs_you,
            done,
        };
        if *self.snapshot == candidate {
            return None;
        }
        self.version = self.version.saturating_add(1);
        self.snapshot = Arc::new(MachineWatchSnapshot {
            version: self.version,
            ..candidate
        });
        self.on_change.clone()
    }
}

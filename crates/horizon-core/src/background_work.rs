//! Shared registry for background worker threads and time-gated work starters.
//!
//! Three clauses govern off-UI-thread work owned by the window:
//!
//! - **R1 (census):** every unit of background work holds a [`WorkTicket`] from
//!   one [`BackgroundWork`] registry.
//! - **R2 (order):** a waking job ends through [`WorkTicket::finish`], which
//!   delivers the result, records and triggers the wake, and decrements the
//!   in-flight count on drop.
//! - **R3 (fixed point):** time-gated starters check [`PeriodicGate::due`] so
//!   tests can force all gates due through [`BackgroundWork::force_gates_due`]
//!   without wall-clock sleeps.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Identifies the subsystem that owns a background job or worker thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum WorkSource {
    SettingsIo = 0,
    RemoteHosts = 1,
    SessionPickup = 2,
    Attention = 3,
    RemoteBrowserCredentials = 4,
    NamedSecrets = 5,
    Coordination = 6,
    CoordinationScan = 7,
    Conversation = 8,
    ConversationImages = 9,
    Casting = 10,
    WindowWake = 11,
    SessionBootstrap = 12,
    SessionCatalog = 13,
    SessionWriter = 14,
    Sync = 15,
    MachineWatch = 16,
    FolderSearch = 17,
    ComposerAttachments = 18,
    Paste = 19,
    SessionDeletion = 20,
    Stories = 21,
}

impl WorkSource {
    /// Every registered [`WorkSource`] in discriminant order.
    pub const ALL: &'static [Self] = &[
        Self::SettingsIo,
        Self::RemoteHosts,
        Self::SessionPickup,
        Self::Attention,
        Self::RemoteBrowserCredentials,
        Self::NamedSecrets,
        Self::Coordination,
        Self::CoordinationScan,
        Self::Conversation,
        Self::ConversationImages,
        Self::Casting,
        Self::WindowWake,
        Self::SessionBootstrap,
        Self::SessionCatalog,
        Self::SessionWriter,
        Self::Sync,
        Self::MachineWatch,
        Self::FolderSearch,
        Self::ComposerAttachments,
        Self::Paste,
        Self::SessionDeletion,
        Self::Stories,
    ];

    /// Total number of [`WorkSource`] variants.
    pub const COUNT: usize = Self::ALL.len();

    /// Stable diagnostic name for this source.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::SettingsIo => "SettingsIo",
            Self::RemoteHosts => "RemoteHosts",
            Self::SessionPickup => "SessionPickup",
            Self::Attention => "Attention",
            Self::RemoteBrowserCredentials => "RemoteBrowserCredentials",
            Self::NamedSecrets => "NamedSecrets",
            Self::Coordination => "Coordination",
            Self::CoordinationScan => "CoordinationScan",
            Self::Conversation => "Conversation",
            Self::ConversationImages => "ConversationImages",
            Self::Casting => "Casting",
            Self::WindowWake => "WindowWake",
            Self::SessionBootstrap => "SessionBootstrap",
            Self::SessionCatalog => "SessionCatalog",
            Self::SessionWriter => "SessionWriter",
            Self::Sync => "Sync",
            Self::MachineWatch => "MachineWatch",
            Self::FolderSearch => "FolderSearch",
            Self::ComposerAttachments => "ComposerAttachments",
            Self::Paste => "Paste",
            Self::SessionDeletion => "SessionDeletion",
            Self::Stories => "Stories",
        }
    }

    /// Whether this source represents a routine, non-waking periodic scan
    /// (for example empty coordination claim scans or periodic session catalog
    /// refreshes). Quiet scans are excluded from the settle in-flight/started
    /// gate so slow frames under load cannot livelock settling, while any
    /// actual wake they emit is still counted in `woke` and caught by idle
    /// window assertions.
    #[must_use]
    pub const fn is_quiet_scan(self) -> bool {
        matches!(self, Self::CoordinationScan | Self::SessionCatalog)
    }

    const fn index(self) -> usize {
        self as usize
    }
}

const _: () = {
    let mut i = 0;
    while i < WorkSource::COUNT {
        assert!(WorkSource::ALL[i] as usize == i);
        i += 1;
    }
};

struct Shared {
    in_flight: [AtomicU32; WorkSource::COUNT],
    started: [AtomicU64; WorkSource::COUNT],
    woke: [AtomicU64; WorkSource::COUNT],
    gate_epoch: AtomicU32,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            in_flight: [const { AtomicU32::new(0) }; WorkSource::COUNT],
            started: [const { AtomicU64::new(0) }; WorkSource::COUNT],
            woke: [const { AtomicU64::new(0) }; WorkSource::COUNT],
            gate_epoch: AtomicU32::new(0),
        }
    }
}

/// Point-in-time snapshot of cumulative `started` and `woke` totals per source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkSnapshot {
    started: [u64; WorkSource::COUNT],
    woke: [u64; WorkSource::COUNT],
}

impl WorkSnapshot {
    /// Total jobs started for `source` up to this snapshot.
    #[must_use]
    pub const fn started(&self, source: WorkSource) -> u64 {
        self.started[source.index()]
    }

    /// Total UI wakes triggered by `source` up to this snapshot.
    #[must_use]
    pub const fn woke(&self, source: WorkSource) -> u64 {
        self.woke[source.index()]
    }

    /// Sources whose `started` count increased since `earlier`, excluding quiet
    /// scans.
    pub fn waking_started_since(&self, earlier: &Self) -> impl Iterator<Item = (WorkSource, u64)> + '_ {
        let earlier = *earlier;
        WorkSource::ALL.iter().copied().filter_map(move |source| {
            if source.is_quiet_scan() {
                return None;
            }
            let delta = self.started[source.index()].saturating_sub(earlier.started[source.index()]);
            (delta > 0).then_some((source, delta))
        })
    }

    /// All sources (including quiet scans) whose `woke` count increased since
    /// `earlier`, yielding `(source, woke_delta, started_delta)`.
    pub fn woke_since(&self, earlier: &Self) -> impl Iterator<Item = (WorkSource, u64, u64)> + '_ {
        let earlier = *earlier;
        WorkSource::ALL.iter().copied().filter_map(move |source| {
            let woke_delta = self.woke[source.index()].saturating_sub(earlier.woke[source.index()]);
            let started_delta = self.started[source.index()].saturating_sub(earlier.started[source.index()]);
            (woke_delta > 0).then_some((source, woke_delta, started_delta))
        })
    }
}

/// Lock-free, fixed-array registry of background work owned by the window.
///
/// Cloning is a single atomic reference-count increment (`Arc::clone`).
/// Beginning and finishing a [`WorkTicket`] performs no heap allocation and
/// takes no lock.
#[derive(Clone, Default)]
pub struct BackgroundWork(Arc<Shared>);

impl std::fmt::Debug for BackgroundWork {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BackgroundWork")
            .field("in_flight", &self.in_flight())
            .finish_non_exhaustive()
    }
}

impl BackgroundWork {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers one unit of background work on the calling thread and returns
    /// its [`WorkTicket`].
    ///
    /// Cost on hot paths: one `Arc::clone` plus two atomic additions. Zero
    /// heap allocation and zero locks.
    pub fn begin(&self, source: WorkSource) -> WorkTicket {
        let idx = source.index();
        self.0.in_flight[idx].fetch_add(1, Ordering::AcqRel);
        self.0.started[idx].fetch_add(1, Ordering::Relaxed);
        WorkTicket {
            shared: Arc::clone(&self.0),
            source,
        }
    }

    /// Starts a one-shot named worker thread holding a [`WorkTicket`] for the
    /// lifetime of `body`.
    ///
    /// # Errors
    /// Returns the OS thread-creation error if the thread cannot be spawned;
    /// the ticket is dropped immediately so `in_flight` returns to its prior
    /// value.
    pub fn spawn(
        &self,
        source: WorkSource,
        name: &str,
        body: impl FnOnce(WorkTicket) + Send + 'static,
    ) -> io::Result<()> {
        self.spawn_joinable(source, name, body).map(|_| ())
    }

    /// Like [`Self::spawn`], returning the [`JoinHandle`] for callers that join
    /// the worker on teardown.
    ///
    /// # Errors
    /// Returns the OS thread-creation error if the thread cannot be spawned.
    pub fn spawn_joinable(
        &self,
        source: WorkSource,
        name: &str,
        body: impl FnOnce(WorkTicket) + Send + 'static,
    ) -> io::Result<JoinHandle<()>> {
        let ticket = self.begin(source);
        spawn_named(name, move || body(ticket))
    }

    /// Starts a long-lived named service thread whose loop receives per-job
    /// [`WorkTicket`]s created with [`Self::begin`].
    ///
    /// # Errors
    /// Returns the OS thread-creation error if the thread cannot be spawned.
    pub fn spawn_service(
        &self,
        _source: WorkSource,
        name: &str,
        body: impl FnOnce() + Send + 'static,
    ) -> io::Result<JoinHandle<()>> {
        spawn_named(name, body)
    }

    /// Total number of in-flight tickets across all sources.
    #[must_use]
    pub fn in_flight(&self) -> u32 {
        self.0
            .in_flight
            .iter()
            .fold(0_u32, |acc, count| acc.saturating_add(count.load(Ordering::Acquire)))
    }

    /// Total number of in-flight tickets across all non-quiet-scan sources.
    #[must_use]
    pub fn waking_in_flight(&self) -> u32 {
        WorkSource::ALL
            .iter()
            .copied()
            .filter(|source| !source.is_quiet_scan())
            .fold(0_u32, |acc, source| {
                acc.saturating_add(self.0.in_flight[source.index()].load(Ordering::Acquire))
            })
    }

    /// Current in-flight count for one source.
    #[must_use]
    pub fn in_flight_for(&self, source: WorkSource) -> u32 {
        self.0.in_flight[source.index()].load(Ordering::Acquire)
    }

    /// Iterates over every source with at least one ticket currently in flight.
    pub fn busy_sources(&self) -> impl Iterator<Item = (WorkSource, u32)> + '_ {
        WorkSource::ALL.iter().copied().filter_map(|source| {
            let count = self.0.in_flight[source.index()].load(Ordering::Acquire);
            (count > 0).then_some((source, count))
        })
    }

    /// Iterates over every non-quiet-scan source with at least one ticket in
    /// flight.
    pub fn busy_waking_sources(&self) -> impl Iterator<Item = (WorkSource, u32)> + '_ {
        self.busy_sources().filter(|(source, _)| !source.is_quiet_scan())
    }

    /// Reads the current cumulative `started` and `woke` counters for all
    /// sources.
    #[must_use]
    pub fn snapshot(&self) -> WorkSnapshot {
        let mut started = [0_u64; WorkSource::COUNT];
        let mut woke = [0_u64; WorkSource::COUNT];
        for source in WorkSource::ALL {
            let idx = source.index();
            started[idx] = self.0.started[idx].load(Ordering::Acquire);
            woke[idx] = self.0.woke[idx].load(Ordering::Acquire);
        }
        WorkSnapshot { started, woke }
    }

    /// Advances the gate epoch so every [`PeriodicGate`] opens on its next
    /// check without wall-clock sleeps. Intended for test settle helpers.
    #[doc(hidden)]
    pub fn force_gates_due(&self) {
        self.0.gate_epoch.fetch_add(1, Ordering::AcqRel);
    }

    fn gate_epoch(&self) -> u32 {
        self.0.gate_epoch.load(Ordering::Acquire)
    }
}

fn spawn_named(name: &str, body: impl FnOnce() + Send + 'static) -> io::Result<JoinHandle<()>> {
    std::thread::Builder::new().name(name.to_owned()).spawn(body)
}

/// Linear token for one in-flight unit of background work.
///
/// End waking work with [`Self::finish`] so delivery, wake counting/invocation,
/// and decrement always occur in R2 order. Dropping a ticket (on cancellation
/// or unwind) decrements `in_flight` without waking.
#[must_use]
pub struct WorkTicket {
    shared: Arc<Shared>,
    source: WorkSource,
}

impl std::fmt::Debug for WorkTicket {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkTicket")
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl WorkTicket {
    /// Returns the source registered for this ticket.
    #[must_use]
    pub const fn source(&self) -> WorkSource {
        self.source
    }

    /// Delivers an intermediate progress update while keeping this ticket in
    /// flight. If `deliver` returns `true`, records a wake and invokes `wake`.
    pub fn notify(&self, deliver: impl FnOnce() -> bool, wake: impl FnOnce()) {
        if deliver() {
            self.shared.woke[self.source.index()].fetch_add(1, Ordering::Release);
            wake();
        }
    }

    /// Delivers the final result, wakes the UI if `deliver` returns `true`, and
    /// then decrements `in_flight` on drop (clause R2).
    pub fn finish(self, deliver: impl FnOnce() -> bool, wake: impl FnOnce()) {
        self.notify(deliver, wake);
        // `self` drops here, decrementing `in_flight` strictly after `deliver`
        // and `wake` have completed.
    }

    /// Completes work that does not wake the UI, decrementing `in_flight`.
    pub fn finish_quiet(self) {
        // `self` drops here.
    }
}

impl Drop for WorkTicket {
    fn drop(&mut self) {
        self.shared.in_flight[self.source.index()].fetch_sub(1, Ordering::Release);
    }
}

/// Time gate for periodic background work starters (clause R3).
///
/// Tracks the last opening timestamp and the [`BackgroundWork`] gate epoch.
/// Calling [`BackgroundWork::force_gates_due`] makes [`Self::due`] open on the
/// next check without sleeping.
#[derive(Clone, Copy, Debug, Default)]
pub struct PeriodicGate {
    last: Option<Instant>,
    epoch: u32,
}

impl PeriodicGate {
    /// Creates a gate that opens on its first check.
    #[must_use]
    pub const fn new() -> Self {
        Self { last: None, epoch: 0 }
    }

    /// Creates a gate marked as already opened at `at` for the current epoch of
    /// `work`.
    #[must_use]
    pub fn seeded(work: &BackgroundWork, at: Instant) -> Self {
        Self {
            last: Some(at),
            epoch: work.gate_epoch(),
        }
    }

    /// Returns the last time this gate opened, if any.
    #[must_use]
    pub const fn last(&self) -> Option<Instant> {
        self.last
    }

    /// Returns `true` and records `now` when `every` has elapsed since the last
    /// opening, when the gate has never opened, or when
    /// [`BackgroundWork::force_gates_due`] bumped the epoch since the last
    /// check.
    pub fn due(&mut self, work: &BackgroundWork, now: Instant, every: Duration) -> bool {
        let current_epoch = work.gate_epoch();
        if self.is_due_at(current_epoch, now, every) {
            self.last = Some(now);
            self.epoch = current_epoch;
            true
        } else {
            false
        }
    }

    /// Returns `true` and updates this gate's epoch when `every` has elapsed
    /// since caller-managed `last` (or `last` is `None`), or when
    /// [`BackgroundWork::force_gates_due`] bumped the epoch since the last
    /// check.
    pub fn due_since(&mut self, work: &BackgroundWork, last: Option<Instant>, now: Instant, every: Duration) -> bool {
        let current_epoch = work.gate_epoch();
        if self.epoch != current_epoch || last.is_none_or(|t| now.saturating_duration_since(t) >= every) {
            self.last = Some(now);
            self.epoch = current_epoch;
            true
        } else {
            false
        }
    }

    /// Returns whether this gate would open at `now` without mutating it.
    #[must_use]
    pub fn is_due(&self, work: &BackgroundWork, now: Instant, every: Duration) -> bool {
        self.is_due_at(work.gate_epoch(), now, every)
    }

    /// Marks this gate as opened at `now` for the current epoch of `work`.
    pub fn record(&mut self, work: &BackgroundWork, now: Instant) {
        self.last = Some(now);
        self.epoch = work.gate_epoch();
    }

    /// Clears the recorded timestamp so the next check opens immediately.
    pub fn reset(&mut self) {
        self.last = None;
    }

    /// Remaining time until this gate opens naturally at `now`, or
    /// `Duration::ZERO` when it is already due (including after
    /// [`BackgroundWork::force_gates_due`]).
    #[must_use]
    pub fn remaining(&self, work: &BackgroundWork, now: Instant, every: Duration) -> Duration {
        if self.is_due(work, now, every) {
            Duration::ZERO
        } else {
            self.last.map_or(Duration::ZERO, |last| {
                every.saturating_sub(now.saturating_duration_since(last))
            })
        }
    }

    fn is_due_at(&self, current_epoch: u32, now: Instant, every: Duration) -> bool {
        self.epoch != current_epoch
            || self
                .last
                .is_none_or(|last| now.saturating_duration_since(last) >= every)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};

    use super::{BackgroundWork, PeriodicGate, WorkSource, WorkTicket};

    #[test]
    fn ticket_is_fixed_size_with_no_heap_allocations() {
        assert_eq!(
            std::mem::size_of::<WorkTicket>(),
            std::mem::size_of::<Arc<super::Shared>>() + std::mem::align_of::<Arc<super::Shared>>()
        );
    }

    #[test]
    fn finish_runs_deliver_then_wake_before_decrementing_in_flight() {
        let work = BackgroundWork::new();
        let ticket = work.begin(WorkSource::SettingsIo);
        assert_eq!(work.in_flight(), 1);
        assert_eq!(work.in_flight_for(WorkSource::SettingsIo), 1);

        let (tx, rx) = mpsc::channel::<&'static str>();
        let work_check = work.clone();
        let mut wake_observed = false;
        ticket.finish(
            || tx.send("delivered").is_ok(),
            || {
                assert_eq!(
                    rx.try_recv().ok(),
                    Some("delivered"),
                    "result must already be delivered in the channel when wake runs (clause R2)"
                );
                assert_eq!(
                    work_check.in_flight(),
                    1,
                    "in_flight must still be 1 while wake runs so settle cannot observe idle before wake (clause R2)"
                );
                assert_eq!(work_check.in_flight_for(WorkSource::SettingsIo), 1);
                assert_eq!(work_check.snapshot().woke(WorkSource::SettingsIo), 1);
                wake_observed = true;
            },
        );

        assert!(wake_observed);
        assert_eq!(work.in_flight(), 0);
        let snap = work.snapshot();
        assert_eq!(snap.started(WorkSource::SettingsIo), 1);
        assert_eq!(snap.woke(WorkSource::SettingsIo), 1);
    }

    #[test]
    fn finish_skips_wake_and_woke_counter_when_deliver_returns_false() {
        let work = BackgroundWork::new();
        let ticket = work.begin(WorkSource::CoordinationScan);
        let mut woke = false;
        ticket.finish(
            || false,
            || {
                woke = true;
            },
        );
        assert!(!woke);
        assert_eq!(work.in_flight(), 0);
        let snap = work.snapshot();
        assert_eq!(snap.started(WorkSource::CoordinationScan), 1);
        assert_eq!(snap.woke(WorkSource::CoordinationScan), 0);
    }

    #[test]
    fn wake_after_decrement_via_late_ticket_is_detected_by_snapshot_diff() {
        let work = BackgroundWork::new();
        let before = work.snapshot();
        assert_eq!(work.in_flight(), 0);

        let (done_tx, done_rx) = mpsc::channel();
        work.spawn(WorkSource::RemoteHosts, "test-late-wake", move |ticket| {
            ticket.finish(|| true, || {});
            let _ = done_tx.send(());
        })
        .expect("spawn late wake");
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("late worker finished");

        let after = work.snapshot();
        let wakes: Vec<_> = after.woke_since(&before).collect();
        assert_eq!(wakes, vec![(WorkSource::RemoteHosts, 1, 1)]);
    }

    #[test]
    fn drop_decrements_in_flight_on_unwind_without_waking() {
        let work = BackgroundWork::new();
        let work_clone = work.clone();
        let result = std::panic::catch_unwind(move || {
            let _ticket = work_clone.begin(WorkSource::Attention);
            assert_eq!(work_clone.in_flight(), 1);
            panic!("simulated worker panic");
        });
        assert!(result.is_err());
        assert_eq!(work.in_flight(), 0);
        assert_eq!(work.snapshot().woke(WorkSource::Attention), 0);
    }

    #[test]
    fn periodic_gate_waits_for_interval_and_opens_when_forced_due() {
        let work = BackgroundWork::new();
        let mut gate = PeriodicGate::new();
        let t0 = Instant::now();
        let every = Duration::from_secs(10);

        assert!(gate.due(&work, t0, every), "fresh gate opens immediately");
        assert!(
            !gate.due(&work, t0 + Duration::from_secs(5), every),
            "gate stays closed before interval elapses"
        );

        work.force_gates_due();
        assert!(
            gate.due(&work, t0 + Duration::from_secs(5), every),
            "force_gates_due opens the gate without waiting for wall time (clause R3)"
        );
        assert!(
            !gate.due(&work, t0 + Duration::from_secs(6), every),
            "gate closes again after opening for the forced epoch"
        );
        assert!(
            gate.due(&work, t0 + Duration::from_secs(16), every),
            "gate opens normally once the interval elapses"
        );
    }

    #[test]
    fn periodic_gate_remaining_reports_wait_and_zero_when_forced_due() {
        let work = BackgroundWork::new();
        let mut gate = PeriodicGate::new();
        let t0 = Instant::now();
        let every = Duration::from_secs(10);

        assert_eq!(gate.remaining(&work, t0, every), Duration::ZERO);
        assert!(gate.due(&work, t0, every));
        assert_eq!(
            gate.remaining(&work, t0 + Duration::from_secs(3), every),
            Duration::from_secs(7)
        );
        assert_eq!(
            gate.remaining(&work, t0 + Duration::from_secs(10), every),
            Duration::ZERO
        );

        work.force_gates_due();
        assert_eq!(
            gate.remaining(&work, t0 + Duration::from_secs(3), every),
            Duration::ZERO
        );
    }

    #[test]
    fn periodic_gate_due_since_tracks_caller_timestamp_and_force_epoch() {
        let work = BackgroundWork::new();
        let mut gate = PeriodicGate::new();
        let t0 = Instant::now();
        let every = Duration::from_secs(10);

        assert!(
            gate.due_since(&work, None, t0, every),
            "None timestamp opens immediately"
        );
        assert!(
            !gate.due_since(&work, Some(t0), t0 + Duration::from_secs(5), every),
            "gate stays closed before interval elapses since caller timestamp"
        );

        work.force_gates_due();
        assert!(
            gate.due_since(&work, Some(t0), t0 + Duration::from_secs(5), every),
            "force_gates_due opens due_since without waiting for wall time"
        );
        assert!(
            !gate.due_since(&work, Some(t0), t0 + Duration::from_secs(6), every),
            "gate closes again after opening for the forced epoch"
        );
        assert!(
            gate.due_since(&work, Some(t0), t0 + Duration::from_secs(10), every),
            "gate opens once caller timestamp reaches interval"
        );
    }

    #[test]
    fn quiet_scans_are_excluded_from_waking_in_flight_and_started_but_counted_in_woke() {
        let work = BackgroundWork::new();
        let before = work.snapshot();

        let scan_ticket = work.begin(WorkSource::CoordinationScan);
        assert_eq!(work.in_flight(), 1);
        assert_eq!(work.waking_in_flight(), 0);
        assert!(work.busy_waking_sources().next().is_none());

        scan_ticket.finish(|| true, || {});
        let after = work.snapshot();
        assert!(after.waking_started_since(&before).next().is_none());
        assert_eq!(
            after.woke_since(&before).collect::<Vec<_>>(),
            vec![(WorkSource::CoordinationScan, 1, 1)]
        );
    }
}

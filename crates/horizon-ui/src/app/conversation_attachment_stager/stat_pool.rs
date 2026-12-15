//! Stat threads for composer attachments.
//!
//! One rule: a `stat` that hangs costs only itself. `std::fs::metadata`
//! cannot be cancelled, so the thread of a hung call stays until the call
//! returns. The pool therefore never lets such a thread hold anything that
//! another file needs:
//!
//! - At most [`MAX_CONCURRENT_ATTACHMENT_STATS`] stats hold a worker slot.
//! - A stat that holds its slot longer than [`ATTACHMENT_STAT_SLOT_GRACE`]
//!   loses the slot. Its thread is then counted as stuck, not as active, and
//!   a replacement worker serves the queue.
//! - A stat with no answer after [`ATTACHMENT_STAT_DEADLINE`] is reported as
//!   not readable. A result that arrives after that report is dropped; a
//!   result that arrives before it is delivered as usual.
//! - While [`MAX_STUCK_ATTACHMENT_STATS`] threads are stuck, the pool starts
//!   no stat: queued and new files fail at once with an error.
//!
//! Hung stats thus delay a queued file by less than
//! `ATTACHMENT_STAT_SLOT_GRACE * ceil((MAX_STUCK_ATTACHMENT_STATS +
//! MAX_CONCURRENT_ATTACHMENT_STATS - 1) / MAX_CONCURRENT_ATTACHMENT_STATS)`,
//! which is 800 ms: the file waits only while every slot holds a hung stat,
//! each hung stat holds a slot for one grace period, and fewer than
//! `MAX_STUCK_ATTACHMENT_STATS + MAX_CONCURRENT_ATTACHMENT_STATS` hung stats
//! can start before the pool refuses new work.
//!
//! One watchdog thread applies the two time limits. It exists only while a
//! stat is queued, in a slot, or stuck without a report, so an idle pool has
//! no thread and asks for no repaint.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::PanelId;

use super::StagedAttachmentResult;

/// Maximum number of attachment stats that hold a worker slot at one time.
pub(in crate::app) const MAX_CONCURRENT_ATTACHMENT_STATS: usize = 8;

/// Time after which a running stat loses its worker slot to the queue.
pub(in crate::app) const ATTACHMENT_STAT_SLOT_GRACE: Duration = Duration::from_millis(100);

/// Time after which a stat with no answer is reported as not readable.
pub(in crate::app) const ATTACHMENT_STAT_DEADLINE: Duration = Duration::from_secs(10);

/// Number of stuck stat threads at which the pool refuses new stats.
pub(in crate::app) const MAX_STUCK_ATTACHMENT_STATS: usize = 56;

const WORKER_THREAD_NAME: &str = "horizon-composer-attach";
const WATCHDOG_THREAD_NAME: &str = "horizon-composer-attach-watch";
const TOO_MANY_STUCK_MESSAGE: &str = "cannot read attachment: too many earlier files still wait for the file system";

pub(super) type AttachmentStatFn = Arc<dyn Fn(&Path) -> Result<usize, String> + Send + Sync>;

#[derive(Clone, Copy)]
pub(super) struct StatLimits {
    pub(super) max_concurrent: usize,
    pub(super) slot_grace: Duration,
    pub(super) deadline: Duration,
    pub(super) max_stuck: usize,
}

impl Default for StatLimits {
    fn default() -> Self {
        Self {
            max_concurrent: MAX_CONCURRENT_ATTACHMENT_STATS,
            slot_grace: ATTACHMENT_STAT_SLOT_GRACE,
            deadline: ATTACHMENT_STAT_DEADLINE,
            max_stuck: MAX_STUCK_ATTACHMENT_STATS,
        }
    }
}

pub(super) struct StatRequest {
    pub(super) panel_id: PanelId,
    pub(super) seq: super::AttachmentSequence,
    pub(super) path: PathBuf,
    pub(super) repaint_ctx: Context,
}

/// A started stat that has no result and no deadline report yet.
struct WatchedStat {
    id: u64,
    started: Instant,
    holds_slot: bool,
    request: StatRequest,
}

#[derive(Default)]
struct PoolState {
    pending: VecDeque<StatRequest>,
    watched: Vec<WatchedStat>,
    next_id: u64,
    /// Worker threads that hold a slot.
    active: usize,
    /// Threads still inside a stat call after they lost their slot.
    stuck: usize,
    /// Invariant: while this is `false`, `pending` and `watched` are empty
    /// and `active` is zero.
    watchdog_running: bool,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PoolCounts {
    pub(super) active: usize,
    pub(super) stuck: usize,
    pub(super) pending: usize,
    pub(super) watchdog_running: bool,
}

#[derive(Default)]
struct Sweep {
    released: usize,
    expired: Vec<StatRequest>,
    refused: Vec<StatRequest>,
    workers_to_start: usize,
    next_wake: Option<Instant>,
}

impl Sweep {
    fn has_work(&self) -> bool {
        self.released > 0 || !self.expired.is_empty() || !self.refused.is_empty() || self.workers_to_start > 0
    }
}

pub(super) struct StatPool {
    state: Mutex<PoolState>,
    changed: Condvar,
    stat_fn: AttachmentStatFn,
    limits: StatLimits,
    results: Sender<StagedAttachmentResult>,
}

impl StatPool {
    pub(super) fn new(
        stat_fn: AttachmentStatFn,
        limits: StatLimits,
        results: Sender<StagedAttachmentResult>,
    ) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(PoolState::default()),
            changed: Condvar::new(),
            stat_fn,
            limits: StatLimits {
                max_concurrent: limits.max_concurrent.max(1),
                max_stuck: limits.max_stuck.max(1),
                // A stat loses its slot before its deadline report.
                deadline: limits.deadline.max(limits.slot_grace),
                ..limits
            },
            results,
        })
    }

    fn lock(&self) -> MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn deliver(&self, request: StatRequest, outcome: Result<usize, String>) {
        let _ = self.results.send(StagedAttachmentResult {
            panel_id: request.panel_id,
            seq: request.seq,
            path: request.path,
            outcome,
        });
        request.repaint_ctx.request_repaint();
    }

    fn fail_all(&self, requests: Vec<StatRequest>, message: &str) {
        for request in requests {
            self.deliver(request, Err(message.to_owned()));
        }
    }

    fn deadline_message(&self) -> String {
        format!(
            "cannot read attachment: the file system gave no answer in {} seconds",
            self.limits.deadline.as_secs()
        )
    }

    /// Applies the two time limits to every watched stat and decides what the
    /// watchdog does next.
    fn sweep(&self, state: &mut PoolState, now: Instant) -> Sweep {
        let mut sweep = Sweep::default();
        let mut index = 0;
        while index < state.watched.len() {
            let watched = &mut state.watched[index];
            let age = now.saturating_duration_since(watched.started);
            if watched.holds_slot && age >= self.limits.slot_grace {
                watched.holds_slot = false;
                sweep.released += 1;
            }
            if age >= self.limits.deadline {
                sweep.expired.push(state.watched.swap_remove(index).request);
                continue;
            }
            let limit = if watched.holds_slot {
                self.limits.slot_grace
            } else {
                self.limits.deadline
            };
            if let Some(due) = watched.started.checked_add(limit) {
                sweep.next_wake = Some(sweep.next_wake.map_or(due, |current| current.min(due)));
            }
            index += 1;
        }
        state.active = state.active.saturating_sub(sweep.released);
        state.stuck += sweep.released;
        if state.stuck >= self.limits.max_stuck {
            sweep.refused = state.pending.drain(..).collect();
        } else {
            // Each released slot goes to one replacement worker while files wait.
            sweep.workers_to_start = sweep.released.min(state.pending.len());
            state.active += sweep.workers_to_start;
        }
        sweep
    }

    #[cfg(test)]
    pub(super) fn wait_for_counts(&self, timeout: Duration, accept: impl Fn(PoolCounts) -> bool) -> PoolCounts {
        let give_up = Instant::now() + timeout;
        let mut state = self.lock();
        loop {
            let counts = PoolCounts {
                active: state.active,
                stuck: state.stuck,
                pending: state.pending.len(),
                watchdog_running: state.watchdog_running,
            };
            let remaining = give_up.saturating_duration_since(Instant::now());
            assert!(
                accept(counts) || !remaining.is_zero(),
                "stat pool did not reach the expected counts: {counts:?}"
            );
            if accept(counts) {
                return counts;
            }
            state = self
                .changed
                .wait_timeout(state, remaining)
                .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard);
        }
    }
}

/// Queues one stat. Never waits: the caller is the UI thread.
pub(super) fn submit(pool: &Arc<StatPool>, request: StatRequest) {
    let (start_watchdog, start_worker) = {
        let mut state = pool.lock();
        if state.stuck >= pool.limits.max_stuck {
            drop(state);
            pool.deliver(request, Err(TOO_MANY_STUCK_MESSAGE.to_owned()));
            return;
        }
        state.pending.push_back(request);
        let start_watchdog = !state.watchdog_running;
        state.watchdog_running = true;
        let start_worker = state.active < pool.limits.max_concurrent;
        if start_worker {
            state.active += 1;
        }
        (start_watchdog, start_worker)
    };
    if start_watchdog && !spawn_watchdog(pool) {
        return;
    }
    if start_worker {
        spawn_stat_worker(pool);
    }
    pool.changed.notify_all();
}

/// Starts a worker thread for a slot that the caller already counted in
/// `active`.
fn spawn_stat_worker(pool: &Arc<StatPool>) {
    let worker_pool = Arc::clone(pool);
    let spawned = std::thread::Builder::new()
        .name(WORKER_THREAD_NAME.to_owned())
        .spawn(move || run_stat_worker(&worker_pool));
    let Err(err) = spawned else {
        return;
    };
    tracing::warn!(%err, "failed to spawn composer attachment worker");
    let orphaned: Vec<StatRequest> = {
        let mut state = pool.lock();
        state.active = state.active.saturating_sub(1);
        if state.active == 0 {
            state.pending.drain(..).collect()
        } else {
            Vec::new()
        }
    };
    pool.fail_all(orphaned, &format!("cannot validate attachment: {err}"));
    pool.changed.notify_all();
}

/// Starts the watchdog. Without it no time limit applies, so a failed start
/// fails every queued stat and returns `false`.
fn spawn_watchdog(pool: &Arc<StatPool>) -> bool {
    let watchdog_pool = Arc::clone(pool);
    let spawned = std::thread::Builder::new()
        .name(WATCHDOG_THREAD_NAME.to_owned())
        .spawn(move || run_watchdog(&watchdog_pool));
    let Err(err) = spawned else {
        return true;
    };
    tracing::warn!(%err, "failed to spawn composer attachment watchdog");
    let orphaned: Vec<StatRequest> = {
        let mut state = pool.lock();
        // No worker exists yet: the watchdog starts before the first worker.
        state.watchdog_running = false;
        state.active = 0;
        state.pending.drain(..).collect()
    };
    pool.fail_all(orphaned, &format!("cannot validate attachment: {err}"));
    false
}

fn run_stat_worker(pool: &StatPool) {
    loop {
        let (id, path) = {
            let mut state = pool.lock();
            let Some(request) = state.pending.pop_front() else {
                state.active = state.active.saturating_sub(1);
                drop(state);
                pool.changed.notify_all();
                return;
            };
            let id = state.next_id;
            state.next_id = state.next_id.wrapping_add(1);
            let path = request.path.clone();
            state.watched.push(WatchedStat {
                id,
                started: Instant::now(),
                holds_slot: true,
                request,
            });
            (id, path)
        };
        pool.changed.notify_all();

        let outcome = (pool.stat_fn)(&path);

        let finished = {
            let mut state = pool.lock();
            let finished = state
                .watched
                .iter()
                .position(|watched| watched.id == id)
                .map(|index| state.watched.swap_remove(index));
            if finished.as_ref().is_none_or(|watched| !watched.holds_slot) {
                state.stuck = state.stuck.saturating_sub(1);
            }
            finished
        };
        pool.changed.notify_all();
        // `None`: the deadline report already went to the person, so the late
        // result is dropped.
        let Some(watched) = finished else {
            return;
        };
        pool.deliver(watched.request, outcome);
        if !watched.holds_slot {
            // A replacement worker has the slot of this thread.
            return;
        }
    }
}

fn run_watchdog(pool: &Arc<StatPool>) {
    let mut state = pool.lock();
    loop {
        let sweep = pool.sweep(&mut state, Instant::now());
        if sweep.has_work() {
            drop(state);
            pool.fail_all(sweep.expired, &pool.deadline_message());
            pool.fail_all(sweep.refused, TOO_MANY_STUCK_MESSAGE);
            for _ in 0..sweep.workers_to_start {
                spawn_stat_worker(pool);
            }
            pool.changed.notify_all();
            state = pool.lock();
            continue;
        }
        if state.watched.is_empty() && state.pending.is_empty() && state.active == 0 {
            state.watchdog_running = false;
            drop(state);
            pool.changed.notify_all();
            return;
        }
        state = match sweep.next_wake {
            Some(due) => pool
                .changed
                .wait_timeout(state, due.saturating_duration_since(Instant::now()))
                .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard),
            None => pool.changed.wait(state).unwrap_or_else(PoisonError::into_inner),
        };
    }
}

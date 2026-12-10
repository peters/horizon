//! The coordination file work of the browser request pumps. Claims, audits,
//! manifest stamps and results take coordination locks and sync their files to
//! disk, so one worker thread does that work, in the order it was asked for. A
//! slow disk, or a lock that an MCP server or a driver holds, then never stalls
//! a frame. What the UI does with an outcome runs on a later frame, in the same
//! order.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::HorizonApp;

/// How long an exiting Horizon waits for the coordination work it already
/// asked for, such as the results of closes it settled: long enough for a
/// healthy disk, bounded so a stalled one cannot hold the exit.
const EXIT_FLUSH: Duration = Duration::from_secs(2);

/// What the UI does with an outcome.
type Then = Box<dyn FnOnce(&mut HorizonApp) + Send>;

struct JobOutcome {
    then: Option<Then>,
    wake: bool,
}

type Job = Box<dyn FnOnce() -> JobOutcome + Send>;

struct QueuedJob {
    run: Job,
    quiet: bool,
}

struct FinishedOutcome {
    then: Then,
    wake: bool,
}

pub(super) struct HostIo {
    jobs: Option<Sender<QueuedJob>>,
    /// Says that the worker ran every job and ended.
    drained: Option<Receiver<()>>,
    finish: Sender<FinishedOutcome>,
    finished: Receiver<FinishedOutcome>,
    /// Jobs asked for whose outcome is not yet queued for the UI.
    outstanding: Arc<AtomicUsize>,
    /// Non-quiet jobs asked for whose outcome is not yet queued for the UI.
    active_jobs: Arc<AtomicUsize>,
    /// Whether an applied outcome asked for a wake since the last check.
    applied_news: bool,
    wake: Arc<OnceLock<egui::Context>>,
    /// Until when an exit waits for the jobs asked for.
    exit_deadline: Option<Instant>,
    /// Counts the boards replaced, so a job knows whether the board it was
    /// asked for still stands.
    replaced: Arc<AtomicU64>,
    /// Counts the boards replaced or retired for an exit or a session switch.
    retired: Arc<AtomicU64>,
    /// The outcome applying now was asked for on a board that was replaced.
    stale: bool,
}

impl Default for HostIo {
    fn default() -> Self {
        let (finish, finished) = channel();
        Self {
            jobs: None,
            drained: None,
            finish,
            finished,
            outstanding: Arc::default(),
            active_jobs: Arc::default(),
            applied_news: false,
            wake: Arc::default(),
            exit_deadline: None,
            replaced: Arc::default(),
            retired: Arc::default(),
            stale: false,
        }
    }
}

impl Drop for HostIo {
    fn drop(&mut self) {
        self.jobs = None;
        // An exit that already waited waits only for what is left of its bound.
        let wait = self.exit_deadline.map_or(EXIT_FLUSH, |deadline| {
            deadline.saturating_duration_since(Instant::now())
        });
        if let Some(drained) = self.drained.take() {
            let _ = drained.recv_timeout(wait);
        }
    }
}

impl HostIo {
    /// The context a finished job wakes, so its outcome applies without input.
    pub(super) fn wake_with(&self, ctx: &egui::Context) {
        let _ = self.wake.get_or_init(|| ctx.clone());
    }

    /// Does `work` after every job asked for before it; nothing waits for it.
    pub(super) fn write(&mut self, work: impl FnOnce() + Send + 'static) {
        self.submit(
            Box::new(move || {
                let _ = settle(work);
                JobOutcome {
                    then: None,
                    wake: false,
                }
            }),
            false,
        );
    }

    /// Like [`Self::write`], for work that writes the board's placement: a
    /// board replaced before the work runs leaves the files to the board that
    /// stands now, so nothing is written.
    pub(super) fn write_for_board(&mut self, work: impl FnOnce() + Send + 'static) {
        let board = self.board_fence();
        self.write(move || {
            if board.holds() {
                work();
            }
        });
    }

    /// Does `work` after every job asked for before it, then `apply` on the UI
    /// thread with its outcome, or with `None` when `work` panicked, so the UI
    /// always learns that the work ended. An outcome asked for on a board that
    /// was replaced, by a session switch or a cloud prototype restore, applies
    /// as Horizon retiring that board: it refuses its request and changes no
    /// panel of the board that stands now.
    pub(super) fn then<T: Send + 'static>(
        &mut self,
        work: impl FnOnce() -> T + Send + 'static,
        apply: impl FnOnce(&mut HorizonApp, Option<T>) + Send + 'static,
    ) {
        self.submit_then(work, |_| true, apply, false);
    }

    /// Like [`Self::then`], but skips the immediate `ctx.request_repaint()`
    /// wake when `should_wake` returns `false` (for example periodic poll jobs
    /// that found no requests or unchanged manifests). The `apply` closure is
    /// still queued and runs on the next frame, avoiding spurious repaint
    /// bursts that keep an idle window out of backoff.
    pub(super) fn then_if_wake<T: Send + 'static>(
        &mut self,
        work: impl FnOnce() -> T + Send + 'static,
        should_wake: impl FnOnce(&T) -> bool + Send + 'static,
        apply: impl FnOnce(&mut HorizonApp, Option<T>) + Send + 'static,
    ) {
        self.submit_then(work, should_wake, apply, true);
    }

    fn submit_then<T: Send + 'static>(
        &mut self,
        work: impl FnOnce() -> T + Send + 'static,
        should_wake: impl FnOnce(&T) -> bool + Send + 'static,
        apply: impl FnOnce(&mut HorizonApp, Option<T>) + Send + 'static,
        quiet: bool,
    ) {
        let board = self.board_fence();
        self.submit(
            Box::new(move || {
                let outcome = settle(work);
                let wake = outcome.as_ref().is_none_or(should_wake);
                JobOutcome {
                    then: Some(Box::new(move |app: &mut HorizonApp| {
                        app.browser_create_host.io.stale = !board.holds();
                        apply(app, outcome);
                        app.browser_create_host.io.stale = false;
                    }) as Then),
                    wake,
                }
            }),
            quiet,
        );
    }

    /// Every place that replaces the board says so here.
    pub(super) fn replace_board(&mut self) {
        self.replaced.fetch_add(1, Ordering::AcqRel);
        self.retired.fetch_add(1, Ordering::AcqRel);
    }

    /// An exit or a session switch starts to tear the board down: a change
    /// asked for before then is no longer published for it.
    pub(super) fn retire_board(&mut self) {
        self.retired.fetch_add(1, Ordering::AcqRel);
    }

    /// Holds while the board stands, for a job that writes its placement.
    pub(super) fn board_fence(&self) -> BoardFence {
        BoardFence::new(&self.replaced)
    }

    /// Holds while the board stands and is not retiring, for a job that
    /// publishes a change an agent asked for.
    pub(super) fn live_fence(&self) -> BoardFence {
        BoardFence::new(&self.retired)
    }

    /// Whether the outcome applying now was asked for on a replaced board.
    pub(super) fn applying_stale(&self) -> bool {
        self.stale
    }

    /// Whether a job asked for has not reached the UI yet.
    pub(super) fn busy(&self) -> bool {
        self.outstanding.load(Ordering::Acquire) > 0
    }

    /// Whether a job that always wakes the UI with its outcome has not reached the UI yet.
    /// A job of [`Self::then_if_wake`] does not count: its outcome wakes the UI only when it has news.
    pub(super) fn work_in_flight(&self) -> bool {
        self.active_jobs.load(Ordering::Acquire) > 0
    }

    /// Whether an applied outcome asked for a wake since the last check.
    pub(super) fn take_applied_news(&mut self) -> bool {
        std::mem::take(&mut self.applied_news)
    }

    fn submit(&mut self, job: Job, quiet: bool) {
        if !quiet {
            self.active_jobs.fetch_add(1, Ordering::AcqRel);
        }
        self.outstanding.fetch_add(1, Ordering::AcqRel);
        let queued = QueuedJob { run: job, quiet };
        let queued = match &self.jobs {
            Some(jobs) => match jobs.send(queued) {
                Ok(()) => return,
                Err(returned) => returned.0,
            },
            None => queued,
        };
        match self.start() {
            Ok((jobs, drained)) => {
                if let Err(returned) = jobs.send(queued) {
                    self.run_here(returned.0);
                }
                self.jobs = Some(jobs);
                self.drained = Some(drained);
            }
            // Without a worker the job still runs here, on the calling thread,
            // as it did before there was one. A process that cannot start a
            // thread is already failing; running the job keeps its request
            // answered, which a queue behind a worker that may never start
            // would not.
            Err(error) => {
                tracing::warn!(%error, "could not start the browser coordination worker");
                self.run_here(queued);
            }
        }
    }

    fn start(&self) -> std::io::Result<(Sender<QueuedJob>, Receiver<()>)> {
        let (jobs, received) = channel::<QueuedJob>();
        let (done, drained) = channel();
        let finish = self.finish.clone();
        let outstanding = Arc::clone(&self.outstanding);
        let active_jobs = Arc::clone(&self.active_jobs);
        let wake = Arc::clone(&self.wake);
        std::thread::Builder::new()
            .name("browser-coordination".into())
            .spawn(move || {
                for job in received {
                    let outcome = (job.run)();
                    if let Some(then) = outcome.then {
                        let _ = finish.send(FinishedOutcome {
                            then,
                            wake: outcome.wake,
                        });
                    }
                    if outcome.wake
                        && let Some(ctx) = wake.get()
                    {
                        ctx.request_repaint();
                    }
                    // Queued and woken before it counts as done, so an idle worker has
                    // neither an unapplied outcome nor a trailing repaint hook in flight.
                    if !job.quiet {
                        active_jobs.fetch_sub(1, Ordering::AcqRel);
                    }
                    outstanding.fetch_sub(1, Ordering::AcqRel);
                }
                let _ = done.send(());
            })?;
        Ok((jobs, drained))
    }

    fn run_here(&self, job: QueuedJob) {
        let outcome = (job.run)();
        if let Some(then) = outcome.then {
            let _ = self.finish.send(FinishedOutcome {
                then,
                wake: outcome.wake,
            });
        }
        if !job.quiet {
            self.active_jobs.fetch_sub(1, Ordering::AcqRel);
        }
        self.outstanding.fetch_sub(1, Ordering::AcqRel);
    }

    fn take_finished(&self) -> Vec<FinishedOutcome> {
        self.finished.try_iter().collect()
    }
}

/// Whether the board a job was asked for is still as it was. The job checks
/// it on the worker just before it writes, so work asked for on a board that
/// was replaced, or retired, never writes over the one that stands now.
pub(super) struct BoardFence {
    count: Arc<AtomicU64>,
    asked: u64,
}

impl BoardFence {
    fn new(count: &Arc<AtomicU64>) -> Self {
        Self {
            count: Arc::clone(count),
            asked: count.load(Ordering::Acquire),
        }
    }

    pub(super) fn holds(&self) -> bool {
        self.count.load(Ordering::Acquire) == self.asked
    }
}

/// Runs `work`, keeping a panic inside it, so one failed job never ends the
/// worker or the jobs queued after it.
fn settle<T>(work: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .inspect_err(|_| tracing::error!("a browser coordination job panicked"))
        .ok()
}

impl HorizonApp {
    /// Applies, in order, the outcomes of the coordination jobs that finished.
    pub(super) fn apply_browser_host_io(&mut self) -> bool {
        let finished = self.browser_create_host.io.take_finished();
        let applied = !finished.is_empty();
        for item in finished {
            if item.wake {
                self.browser_create_host.io.applied_news = true;
            }
            (item.then)(self);
        }
        applied
    }

    /// Whether an exit still waits for coordination work, which it does for
    /// at most [`EXIT_FLUSH`] from the first call. Each outcome that landed
    /// is applied first, so a claimed request is answered, and a refusal or
    /// result it queues is written, before Horizon exits.
    pub(super) fn browser_host_io_holds_exit(&mut self) -> bool {
        // Read before applying: a job that ends in between has queued its
        // outcome, which the next call applies.
        let busy = self.browser_create_host.io.busy();
        self.apply_browser_host_io();
        let io = &mut self.browser_create_host.io;
        if !busy && !io.busy() {
            io.exit_deadline = None;
            return false;
        }
        let deadline = *io.exit_deadline.get_or_insert_with(|| Instant::now() + EXIT_FLUSH);
        Instant::now() < deadline
    }

    /// Waits on this thread, for at most [`EXIT_FLUSH`], until every
    /// coordination job ran and its outcome applied. The exit that runs
    /// without further frames uses it.
    pub(super) fn flush_browser_host_io(&mut self) {
        while self.browser_host_io_holds_exit() {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// A session switch, and the restore of a cloud prototype board, wait like
    /// an exit, on this thread and for at most [`EXIT_FLUSH`], so the old
    /// board's outcomes apply before it is saved and replaced; claims of the
    /// old board then take no request of the new one. A later exit waits for
    /// its own bound.
    pub(super) fn finish_browser_host_io_before_replacement(&mut self) {
        self.flush_browser_host_io();
        self.browser_create_host.io.exit_deadline = None;
    }

    /// Applies outcomes until no coordination job is left. Tests use it where
    /// the UI would apply them on later frames.
    #[cfg(test)]
    pub(super) fn settle_browser_host_io(&mut self) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            let busy = self.browser_create_host.io.busy();
            self.apply_browser_host_io();
            if !busy && !self.browser_create_host.io.busy() {
                self.apply_browser_host_io();
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "a coordination job did not finish"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_idle(io: &HostIo) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while io.busy() {
            assert!(std::time::Instant::now() < deadline, "the worker did not finish");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn jobs_run_in_order_and_their_outcomes_apply_in_that_order() {
        let mut io = HostIo::default();
        let (seen, order) = channel();
        for index in 0..20 {
            let seen = seen.clone();
            io.then(
                move || {
                    seen.send(index).unwrap();
                    index
                },
                |_, _| {},
            );
        }
        wait_idle(&io);
        assert_eq!(order.try_iter().collect::<Vec<_>>(), (0..20).collect::<Vec<_>>());
        assert_eq!(io.take_finished().len(), 20);
    }

    #[test]
    fn a_job_that_does_not_return_never_holds_the_caller() {
        let mut io = HostIo::default();
        let (release, released) = channel::<()>();
        let started = std::time::Instant::now();
        io.write(move || {
            let _ = released.recv();
        });
        io.write(|| {});
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(io.busy());
        release.send(()).unwrap();
        wait_idle(&io);
    }

    #[test]
    fn a_job_that_panics_still_reports_and_the_worker_goes_on() {
        let mut io = HostIo::default();
        io.then(|| -> u8 { panic!("a fixture job fails") }, |_, _| {});
        io.then(|| 7_u8, |_, _| {});
        wait_idle(&io);
        assert_eq!(io.take_finished().len(), 2, "both outcomes reach the UI");
    }

    #[test]
    fn an_exit_waits_for_queued_work_and_what_its_outcomes_queue_within_a_bound() {
        let (_temp, mut app) = crate::app::test_support::test_app();
        let (release, released) = channel::<()>();
        let (seen, refused) = channel();
        app.browser_create_host.io.then(
            move || {
                let _ = released.recv();
            },
            move |app: &mut HorizonApp, _| {
                // An outcome that answers a claimed request queues a write.
                app.browser_create_host.io.write(move || seen.send(()).unwrap());
            },
        );
        assert!(app.browser_host_io_holds_exit(), "the claim still runs");
        release.send(()).unwrap();
        app.flush_browser_host_io();
        assert!(refused.try_recv().is_ok(), "the refusal was written before the exit");

        let (_hold, held) = channel::<()>();
        app.browser_create_host.io.write(move || {
            let _ = held.recv();
        });
        app.browser_create_host.io.exit_deadline = Some(Instant::now());
        assert!(
            !app.browser_host_io_holds_exit(),
            "a job that never ends holds the exit only until the bound"
        );
    }

    #[test]
    fn an_outcome_asked_for_on_a_replaced_board_applies_as_retiring_it() {
        let (_temp, mut app) = crate::app::test_support::test_app();
        let (seen, retiring) = channel();
        let before = seen.clone();
        app.browser_create_host.io.then(
            || (),
            move |app: &mut HorizonApp, _| before.send(app.browser_host_retiring()).unwrap(),
        );
        // A session switch replaces the board before the outcome applies.
        app.activate_ephemeral_session(&horizon_core::RuntimeState::default());
        app.browser_create_host.io.then(
            || (),
            move |app: &mut HorizonApp, _| seen.send(app.browser_host_retiring()).unwrap(),
        );
        app.settle_browser_host_io();
        assert_eq!(
            retiring.try_iter().collect::<Vec<_>>(),
            [true, false],
            "only the outcome of the replaced board refuses its request"
        );
        assert!(!app.browser_host_retiring());
    }

    #[test]
    fn a_board_fence_fails_once_the_board_is_replaced() {
        let mut io = HostIo::default();
        let board = io.board_fence();
        assert!(board.holds());
        io.replace_board();
        assert!(!board.holds());
        assert!(io.board_fence().holds(), "a fence taken after it holds");
    }

    #[test]
    fn a_fence_fails_once_its_board_retires_or_is_replaced() {
        let mut io = HostIo::default();
        let (board, live) = (io.board_fence(), io.live_fence());
        io.retire_board();
        assert!(board.holds(), "a retiring board still stands");
        assert!(!live.holds(), "a retiring board publishes no change asked for before");
        let (board, live) = (io.board_fence(), io.live_fence());
        io.replace_board();
        assert!(!board.holds() && !live.holds());
    }

    #[test]
    fn dropping_after_an_exit_waited_waits_only_for_what_is_left_of_its_bound() {
        let mut io = HostIo::default();
        let (release, released) = channel::<()>();
        io.write(move || {
            let _ = released.recv();
        });
        io.exit_deadline = Some(Instant::now());
        let started = Instant::now();
        drop(io);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "the bound was already used"
        );
        release.send(()).unwrap();
    }

    #[test]
    fn a_session_switch_applies_the_outcomes_of_the_old_board_before_it_replaces_it() {
        let (_temp, mut app) = crate::app::test_support::test_app();
        let target = app
            .session_store
            .create_session_from_runtime(horizon_core::RuntimeState::default())
            .expect("target session");
        let (release, released) = channel::<()>();
        let (seen, applied) = channel();
        app.browser_create_host.io.then(
            move || {
                let _ = released.recv();
            },
            move |app: &mut HorizonApp, _| {
                let replaced = app.browser_create_host.io.applying_stale();
                seen.send((app.browser_host_retiring(), replaced)).unwrap();
            },
        );
        let releasing = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            release.send(()).unwrap();
        });
        app.activate_runtime_session(&egui::Context::default(), &target);
        releasing.join().unwrap();
        assert!(app.pending_session_switch.is_none(), "the switch completed");
        assert_eq!(
            applied.try_iter().collect::<Vec<_>>(),
            [(true, false)],
            "the outcome applied to the retiring old board, before the new one replaced it"
        );
    }

    #[test]
    fn dropping_waits_for_the_work_already_asked_for() {
        let mut io = HostIo::default();
        let (seen, written) = channel();
        io.write(move || {
            std::thread::sleep(Duration::from_millis(50));
            seen.send(()).unwrap();
        });
        drop(io);
        assert!(written.try_recv().is_ok(), "the write ran before the drop returned");
    }

    #[test]
    fn then_if_wake_suppresses_repaint_for_quiet_outcomes_and_wakes_for_changes() {
        let (_home, mut app) = super::super::test_support::test_app();
        let ctx = egui::Context::default();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        ctx.set_request_repaint_callback(move |_| {
            wakes_cb.fetch_add(1, Ordering::Relaxed);
        });
        app.browser_create_host.io.wake_with(&ctx);

        let (seen, applied) = channel();
        let seen_quiet = seen.clone();
        app.browser_create_host.io.then_if_wake(
            || false,
            |changed| *changed,
            move |_app, outcome| {
                seen_quiet.send(outcome).unwrap();
            },
        );
        app.settle_browser_host_io();
        assert_eq!(applied.try_recv().unwrap(), Some(false));
        assert_eq!(
            wakes.load(Ordering::Relaxed),
            0,
            "quiet periodic coordination polls must not trigger an immediate repaint"
        );

        app.browser_create_host.io.then_if_wake(
            || true,
            |changed| *changed,
            move |_app, outcome| {
                seen.send(outcome).unwrap();
            },
        );
        app.settle_browser_host_io();
        assert_eq!(applied.try_recv().unwrap(), Some(true));
        assert_eq!(
            wakes.load(Ordering::Relaxed),
            1,
            "coordination work with changes must still wake the UI immediately"
        );
    }

    #[test]
    fn quiet_then_if_wake_does_not_count_as_work_in_flight_or_applied_news() {
        let (_home, mut app) = super::super::test_support::test_app();
        let (entered_tx, entered_rx) = channel::<()>();
        let (release_tx, release_rx) = channel::<()>();
        let (seen, applied) = channel();

        app.browser_create_host.io.then_if_wake(
            move || {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                false
            },
            |changed| *changed,
            move |_app, outcome| {
                seen.send(outcome).unwrap();
            },
        );

        entered_rx.recv_timeout(Duration::from_secs(5)).expect("worker started");
        assert!(app.browser_create_host.io.busy());
        assert!(!app.browser_create_host.io.work_in_flight());

        release_tx.send(()).unwrap();
        wait_idle(&app.browser_create_host.io);
        assert!(app.apply_browser_host_io());
        assert_eq!(applied.try_recv().unwrap(), Some(false));
        assert!(!app.browser_create_host.io.take_applied_news());
    }

    #[test]
    fn then_job_counts_as_work_in_flight_and_records_applied_news_once() {
        let (_home, mut app) = super::super::test_support::test_app();
        let (entered_tx, entered_rx) = channel::<()>();
        let (release_tx, release_rx) = channel::<()>();
        let (seen, applied) = channel();

        app.browser_create_host.io.then(
            move || {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                42_u8
            },
            move |_app, outcome| {
                seen.send(outcome).unwrap();
            },
        );

        entered_rx.recv_timeout(Duration::from_secs(5)).expect("worker started");
        assert!(app.browser_create_host.io.busy());
        assert!(app.browser_create_host.io.work_in_flight());

        release_tx.send(()).unwrap();
        wait_idle(&app.browser_create_host.io);
        assert!(!app.browser_create_host.io.work_in_flight());
        assert!(app.apply_browser_host_io());
        assert_eq!(applied.try_recv().unwrap(), Some(42_u8));
        assert!(app.browser_create_host.io.take_applied_news());
        assert!(!app.browser_create_host.io.take_applied_news());
    }
}

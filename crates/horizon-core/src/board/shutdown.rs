use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::agent_work::ReconciledPanelSession;
use crate::browser::BrowserShutdownSignal;

pub(crate) type ShutdownReconciledSlot = Arc<Mutex<Option<(Vec<ReconciledPanelSession>, HashSet<String>)>>>;

pub(super) const FORCED_BROWSER_SHUTDOWN_WAIT: Duration = Duration::from_secs(3);

const FORCE_NOT_STARTED: usize = 0;
const FORCE_RUNNING: usize = 1;
const FORCE_SUCCEEDED: usize = 2;
const FORCE_FAILED: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForcedBrowserShutdownStatus {
    NotStarted,
    Running,
    Succeeded,
    Failed,
}

/// A remote hold a finished shutdown leaves behind: the configured provider
/// name (for its `max_sessions`) and the cross-instance quota identity (for
/// its slot lease), both kept by the host until the process ends.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OrphanedRemoteHold {
    pub provider: String,
    pub quota_key: Option<String>,
    pub recovery: Option<browserctl_core::RemoteAllocation>,
}

/// A browser teardown signal paired with an optional persistent-profile
/// shutdown reservation that drops automatically once teardown finishes.
pub(super) struct RetiredBrowserShutdown {
    pub(super) signal: BrowserShutdownSignal,
    pub(super) _profile_guard: Option<crate::browser::PersistentProfileShutdownGuard>,
}

impl From<BrowserShutdownSignal> for RetiredBrowserShutdown {
    fn from(signal: BrowserShutdownSignal) -> Self {
        Self {
            signal,
            _profile_guard: None,
        }
    }
}

/// Tracks the progress of an asynchronous panel shutdown.
///
/// Created by [`crate::Board::begin_async_shutdown`] and polled each frame to
/// decide when the application can safely exit.
pub struct ShutdownProgress {
    started_at: Instant,
    panel_count: usize,
    terminal_joins_completed: Arc<AtomicUsize>,
    browser_count: usize,
    browser_shutdown_signals: Arc<Mutex<Vec<RetiredBrowserShutdown>>>,
    /// Remote teardowns that finished without an established release, from
    /// the board that started this shutdown and from signals that finish
    /// unestablished while it runs; they keep counting against the
    /// provider's quota until the host takes them over.
    unreleased_remote_holds: Arc<Mutex<Vec<super::UnreleasedRemoteHold>>>,
    browsers_completed: Arc<AtomicUsize>,
    forced_browser_shutdown_status: Arc<AtomicUsize>,
    reconciled_sessions: ShutdownReconciledSlot,
}

impl ShutdownProgress {
    pub(super) fn new(
        panel_count: usize,
        terminal_joins_completed: Arc<AtomicUsize>,
        browser_shutdown_signals: Vec<RetiredBrowserShutdown>,
        unreleased_remote_holds: Vec<super::UnreleasedRemoteHold>,
    ) -> Self {
        let browser_count = browser_shutdown_signals.len();
        Self {
            started_at: Instant::now(),
            panel_count,
            terminal_joins_completed,
            browser_count,
            browser_shutdown_signals: Arc::new(Mutex::new(browser_shutdown_signals)),
            unreleased_remote_holds: Arc::new(Mutex::new(unreleased_remote_holds)),
            browsers_completed: Arc::new(AtomicUsize::new(0)),
            forced_browser_shutdown_status: Arc::new(AtomicUsize::new(FORCE_NOT_STARTED)),
            reconciled_sessions: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn with_reconciled_sessions(mut self, reconciled_sessions: ShutdownReconciledSlot) -> Self {
        self.reconciled_sessions = reconciled_sessions;
        self
    }

    pub(crate) fn take_reconciled_sessions(&self) -> Option<(Vec<ReconciledPanelSession>, HashSet<String>)> {
        self.reconciled_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    #[must_use]
    pub fn started_at(&self) -> Instant {
        self.started_at
    }

    /// Start a fresh outer timeout window while retaining the same in-flight
    /// teardown counters (for example, when an interrupted session switch is
    /// followed by application exit).
    pub fn restart_timeout_window(&mut self) {
        self.started_at = Instant::now();
    }

    #[must_use]
    pub fn panel_count(&self) -> usize {
        self.panel_count
    }

    #[must_use]
    pub fn panels_completed(&self) -> usize {
        self.poll_browser_shutdown_signals();
        self.terminal_joins_completed.load(Ordering::Relaxed) + self.browsers_completed.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.panels_completed() >= self.panel_count
    }

    /// Whether every browser driver has released its Chrome process and
    /// profile lock. Terminal joins may safely remain detached after this.
    #[must_use]
    pub fn browser_shutdown_is_complete(&self) -> bool {
        self.poll_browser_shutdown_signals();
        self.browsers_completed.load(Ordering::Relaxed) >= self.browser_count
    }

    fn poll_browser_shutdown_signals(&self) {
        let mut signals = self
            .browser_shutdown_signals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut unreleased = self
            .unreleased_remote_holds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        unreleased.retain(|hold| {
            !hold
                .recovery
                .as_ref()
                .is_some_and(browserctl_core::RemoteAllocation::is_released)
        });
        let mut completed_any = false;
        signals.retain(|retired| {
            let signal = &retired.signal;
            if signal.is_complete() {
                completed_any = true;
                self.browsers_completed.fetch_add(1, Ordering::Relaxed);
                if signal.holds_remote_allocation()
                    && let Some(provider) = signal.remote_provider()
                {
                    unreleased.push(super::UnreleasedRemoteHold {
                        provider: provider.to_string(),
                        quota_key: signal.remote_quota_key().map(str::to_string),
                        recovery: signal.remote_recovery(),
                    });
                }
                false
            } else {
                true
            }
        });
        drop(unreleased);
        drop(signals);
        if completed_any {
            crate::browser::prune_idle_closing_profiles();
        }
    }

    /// Allocations still counted against the cross-instance provider
    /// identity `key` by this shutdown: teardowns in flight that hold one,
    /// plus those that finished without an established release.
    #[must_use]
    pub fn remote_holds_for_key(&self, key: &str) -> usize {
        self.poll_browser_shutdown_signals();
        let in_flight = self
            .browser_shutdown_signals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|retired| {
                retired.signal.remote_quota_key() == Some(key) && retired.signal.holds_remote_allocation()
            })
            .count();
        let finished = self
            .unreleased_remote_holds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|held| {
                held.quota_key.as_deref() == Some(key)
                    && !held
                        .recovery
                        .as_ref()
                        .is_some_and(browserctl_core::RemoteAllocation::is_released)
            })
            .count();
        in_flight + finished
    }

    /// Hand every unreleased hold (provider name and quota identity) to the
    /// host, which keeps counting both for the rest of the process. Teardowns
    /// still in flight are polled first so nothing that finished
    /// unestablished is lost; a teardown that is still running keeps its own
    /// hold.
    #[must_use]
    pub fn take_unreleased_remote_holds(&self) -> Vec<OrphanedRemoteHold> {
        self.poll_browser_shutdown_signals();
        let mut unreleased = self
            .unreleased_remote_holds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        unreleased
            .drain(..)
            .map(|held| OrphanedRemoteHold {
                provider: held.provider,
                quota_key: held.quota_key,
                recovery: held.recovery,
            })
            .collect()
    }

    /// Block until every asynchronous panel teardown finishes or the timeout
    /// expires. This is the synchronous fallback for platform exit callbacks
    /// that can bypass the normal frame-by-frame shutdown poll.
    #[must_use]
    pub fn wait_for_completion(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while !self.is_complete() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.is_complete()
    }

    /// Wait for normal browser teardown up to `timeout`, then force-terminate
    /// and reap every exact owned Chrome child within one final bounded
    /// window. Returns whether all browser ownership was released.
    #[must_use]
    pub fn wait_for_browser_shutdown(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while !self.browser_shutdown_is_complete() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if self.browser_shutdown_is_complete() {
            return true;
        }
        match self.forced_browser_shutdown_status() {
            ForcedBrowserShutdownStatus::NotStarted => self.force_browser_shutdown(FORCED_BROWSER_SHUTDOWN_WAIT),
            ForcedBrowserShutdownStatus::Running => {
                let deadline = Instant::now() + FORCED_BROWSER_SHUTDOWN_WAIT;
                while self.forced_browser_shutdown_status() == ForcedBrowserShutdownStatus::Running
                    && Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                self.forced_browser_shutdown_status() == ForcedBrowserShutdownStatus::Succeeded
            }
            ForcedBrowserShutdownStatus::Succeeded => true,
            ForcedBrowserShutdownStatus::Failed => false,
        }
    }

    /// Start the one allowed forced browser cleanup attempt on a background
    /// thread and report its current state. The frame thread only starts and
    /// polls this work; it never waits on process termination or profile I/O.
    #[must_use]
    pub fn force_browser_shutdown_in_background(&self, timeout: Duration) -> ForcedBrowserShutdownStatus {
        if self
            .forced_browser_shutdown_status
            .compare_exchange(FORCE_NOT_STARTED, FORCE_RUNNING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let signals = Arc::clone(&self.browser_shutdown_signals);
            let completed = Arc::clone(&self.browsers_completed);
            let status = Arc::clone(&self.forced_browser_shutdown_status);
            let browser_count = self.browser_count;
            let spawn_result = std::thread::Builder::new()
                .name("browser-force-shutdown".to_string())
                .spawn(move || {
                    let succeeded = if let Ok(succeeded) =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            force_browser_shutdown_signals(&signals, &completed, browser_count, timeout)
                        })) {
                        succeeded
                    } else {
                        tracing::error!("forced browser cleanup thread panicked");
                        false
                    };
                    status.store(
                        if succeeded { FORCE_SUCCEEDED } else { FORCE_FAILED },
                        Ordering::Release,
                    );
                });
            if let Err(error) = spawn_result {
                tracing::error!("failed to start forced browser cleanup: {error}");
                self.forced_browser_shutdown_status
                    .store(FORCE_FAILED, Ordering::Release);
            }
        }
        self.forced_browser_shutdown_status()
    }

    #[must_use]
    pub fn forced_browser_shutdown_status(&self) -> ForcedBrowserShutdownStatus {
        match self.forced_browser_shutdown_status.load(Ordering::Acquire) {
            FORCE_NOT_STARTED => ForcedBrowserShutdownStatus::NotStarted,
            FORCE_RUNNING => ForcedBrowserShutdownStatus::Running,
            FORCE_SUCCEEDED => ForcedBrowserShutdownStatus::Succeeded,
            _ => ForcedBrowserShutdownStatus::Failed,
        }
    }

    /// Emergency process cleanup for frame-polled shutdown after its normal
    /// deadline. The timeout is shared across all pending browser processes.
    #[must_use]
    pub fn force_browser_shutdown(&self, timeout: Duration) -> bool {
        force_browser_shutdown_signals(
            &self.browser_shutdown_signals,
            &self.browsers_completed,
            self.browser_count,
            timeout,
        )
    }
}

fn force_browser_shutdown_signals(
    signals: &Mutex<Vec<RetiredBrowserShutdown>>,
    browsers_completed: &AtomicUsize,
    browser_count: usize,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    let mut pending = {
        let mut signals = signals.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut *signals)
    };
    let mut completed_any = false;
    pending.retain(|retired| {
        let signal = &retired.signal;
        let complete = signal.is_complete() || signal.force_cleanup(deadline.saturating_duration_since(Instant::now()));
        if complete {
            completed_any = true;
            browsers_completed.fetch_add(1, Ordering::Relaxed);
        }
        !complete
    });
    if !pending.is_empty() {
        signals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .append(&mut pending);
    }
    if completed_any {
        crate::browser::prune_idle_closing_profiles();
    }
    browsers_completed.load(Ordering::Relaxed) >= browser_count
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn completion_wait_observes_async_teardown() {
        let completed = Arc::new(AtomicUsize::new(0));
        let progress = ShutdownProgress::new(1, Arc::clone(&completed), Vec::new(), Vec::new());
        let worker = std::thread::spawn(move || {
            completed.fetch_add(1, Ordering::Relaxed);
        });

        assert!(progress.wait_for_completion(Duration::from_secs(1)));
        assert!(worker.join().is_ok());
    }

    #[test]
    fn completion_wait_honors_timeout() {
        let progress = ShutdownProgress::new(1, Arc::new(AtomicUsize::new(0)), Vec::new(), Vec::new());

        assert!(!progress.wait_for_completion(Duration::ZERO));
    }

    #[test]
    fn browser_completion_is_tracked_separately_from_terminal_joins() {
        let (completed_tx, completed_rx) = mpsc::channel();
        let progress = ShutdownProgress::new(
            2,
            Arc::new(AtomicUsize::new(0)),
            vec![BrowserShutdownSignal::for_test(completed_rx).into()],
            Vec::new(),
        );

        assert!(!progress.browser_shutdown_is_complete());
        assert!(completed_tx.send(()).is_ok());
        assert!(progress.browser_shutdown_is_complete());
        assert!(!progress.is_complete());
    }

    #[test]
    fn browser_wait_forces_bounded_cleanup_after_timeout() {
        let (completed_tx, completed_rx) = mpsc::channel();
        // The driver is already gone: force cleanup must not wait on it.
        drop(completed_tx);
        let progress = ShutdownProgress::new(
            1,
            Arc::new(AtomicUsize::new(0)),
            vec![BrowserShutdownSignal::for_test(completed_rx).into()],
            Vec::new(),
        );

        assert!(progress.wait_for_browser_shutdown(Duration::ZERO));
        assert!(progress.is_complete());
    }

    #[test]
    fn background_browser_force_is_one_shot_and_completes_without_blocking_the_caller() {
        let (completed_tx, completed_rx) = mpsc::channel();
        // The driver is already gone: force cleanup must not wait on it.
        drop(completed_tx);
        let progress = ShutdownProgress::new(
            1,
            Arc::new(AtomicUsize::new(0)),
            vec![BrowserShutdownSignal::for_test(completed_rx).into()],
            Vec::new(),
        );
        let started = Instant::now();

        let initial = progress.force_browser_shutdown_in_background(Duration::from_secs(3));

        assert!(matches!(
            initial,
            ForcedBrowserShutdownStatus::Running | ForcedBrowserShutdownStatus::Succeeded
        ));
        assert!(started.elapsed() < Duration::from_millis(500));
        let deadline = Instant::now() + Duration::from_secs(1);
        while progress.forced_browser_shutdown_status() == ForcedBrowserShutdownStatus::Running
            && Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        assert_eq!(
            progress.forced_browser_shutdown_status(),
            ForcedBrowserShutdownStatus::Succeeded
        );
        assert_eq!(
            progress.force_browser_shutdown_in_background(Duration::from_secs(3)),
            ForcedBrowserShutdownStatus::Succeeded
        );
        assert!(progress.browser_shutdown_is_complete());
    }

    #[test]
    fn recovered_holds_are_pruned_and_shutdown_handoff_preserves_identity() {
        let mut board = crate::Board::new();
        for _ in 0..140 {
            let allocation = browserctl_core::RemoteAllocation::default();
            allocation.cancel_before_launch();
            board.unreleased_remote_holds.push(super::super::UnreleasedRemoteHold {
                provider: "grid".into(),
                quota_key: Some("quota".into()),
                recovery: Some(allocation),
            });
        }
        let unresolved = browserctl_core::RemoteAllocation::default();
        board.unreleased_remote_holds.push(super::super::UnreleasedRemoteHold {
            provider: "grid".into(),
            quota_key: Some("quota".into()),
            recovery: Some(unresolved.clone()),
        });
        board.process_output();
        assert_eq!(board.unreleased_remote_holds.len(), 1);
        let progress = board.begin_async_shutdown();
        assert_eq!(progress.remote_holds_for_key("quota"), 1);
        let holds = progress.take_unreleased_remote_holds();
        assert_eq!(holds.len(), 1);
        assert_eq!(holds[0].recovery.as_ref(), Some(&unresolved));
        unresolved.cancel_before_launch();
        assert!(holds[0].recovery.as_ref().expect("shared recovery").is_released());
    }

    #[test]
    fn unreleased_holds_survive_the_teardowns_and_reach_the_host() {
        use browserctl_core::RemoteReleaseOutcome;

        let progress = ShutdownProgress::new(
            2,
            Arc::new(AtomicUsize::new(0)),
            vec![
                BrowserShutdownSignal::completed_remote_for_test("grid", None).into(),
                BrowserShutdownSignal::completed_remote_for_test("grid", Some(RemoteReleaseOutcome::Released)).into(),
            ],
            vec![super::super::UnreleasedRemoteHold {
                recovery: None,
                provider: "grid".into(),
                quota_key: Some("grid".into()),
            }],
        );
        assert_eq!(
            progress.remote_holds_for_key("grid"),
            2,
            "the board's ledger entry plus the teardown that finished unestablished"
        );
        assert_eq!(progress.remote_holds_for_key("other"), 0);
        assert!(progress.browser_shutdown_is_complete());
        let handed_over = progress.take_unreleased_remote_holds();
        assert_eq!(handed_over.len(), 2);
        assert!(
            handed_over
                .iter()
                .all(|held| held.provider == "grid" && held.quota_key.as_deref() == Some("grid"))
        );
        assert_eq!(progress.remote_holds_for_key("grid"), 0, "handed over once");
    }
}

//! Coordination-worker claim, execution, and answer delivery for
//! `browser_profile` MCP requests without running file I/O on the UI thread.
//!
//! Claims take the `<runtime-root>/runtime/browser-profile-requests/` lock and
//! remove `.request.json` files; profile listing/clearing/deletion and
//! `.result.json` writes run on `HostIo` using the active browser profile set
//! collected from the live board.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_core::browser::manifest::{
    self,
    profile::{self, BrowserProfileOutcome},
};

use super::HorizonApp;
use super::answer_retries::{RefusedAnswer, RefusedAnswers};
use super::browser_request_claims::HOST_RETIRING;
use super::device_requests::HostCallerError;

/// How often Horizon asks the coordination worker for waiting profile requests.
const PROFILE_REQUEST_POLL: Duration = Duration::from_millis(200);

/// A claimed `browser_profile` request whose `.request.json` file was removed.
pub(in crate::app) struct ClaimedBrowserProfileRequest {
    pub(in crate::app) root: Option<PathBuf>,
    pub(in crate::app) request: profile::Request,
}

/// One answer to a claimed `browser_profile` request and its queue root.
pub(in crate::app) struct BrowserProfileAnswer {
    root: Option<PathBuf>,
    request: profile::Request,
    outcome: BrowserProfileOutcome,
}

impl BrowserProfileAnswer {
    fn new(root: Option<PathBuf>, request: profile::Request, outcome: BrowserProfileOutcome) -> Self {
        Self { root, request, outcome }
    }
}

/// Outstanding `browser_profile` MCP coordination work owed by this host.
#[derive(Default)]
pub(in crate::app) struct BrowserProfileClaimState {
    last_poll: Option<Instant>,
    pub(in crate::app) claiming: bool,
    pub(in crate::app) claimed: Vec<ClaimedBrowserProfileRequest>,
    /// In-flight off-thread profile list/clear/delete jobs.
    async_ops: usize,
    /// In-flight `profile::complete*` answer writes on the coordination worker.
    writing: usize,
    /// Answers the worker could not write yet, retried until each request's deadline.
    refused: RefusedAnswers<BrowserProfileAnswer>,
}

impl BrowserProfileClaimState {
    /// Whether this host still owes a claim, background op, or result write for
    /// a `browser_profile` request.
    pub(in crate::app) fn outstanding(&self) -> bool {
        self.claiming || !self.claimed.is_empty() || self.async_ops > 0 || self.writing > 0 || !self.refused.is_empty()
    }
}

impl HorizonApp {
    /// Frame poll for `browser_profile` MCP requests.
    pub(in crate::app) fn poll_browser_profile_requests(&mut self) -> bool {
        self.drain_browser_profile_requests(None)
    }

    /// Applies claimed `browser_profile` requests, retries failed answer writes,
    /// and asks the coordination worker for newly queued requests.
    pub(in crate::app) fn drain_browser_profile_requests(&mut self, root: Option<&Path>) -> bool {
        self.apply_browser_host_io();
        let claimed = std::mem::take(&mut self.browser_profile_claim.claimed);
        let changed = !claimed.is_empty();
        for item in claimed {
            self.apply_claimed_browser_profile_request(item);
        }
        let retried = self.retry_browser_profile_answers();
        self.claim_browser_profile_requests(root);
        changed || retried
    }

    /// Claims waiting `browser_profile` requests for this host on `HostIo`, at
    /// most one claim in flight and at most once per [`PROFILE_REQUEST_POLL`].
    /// A claim that takes nothing does not wake the UI; a later frame or tick
    /// applies it.
    fn claim_browser_profile_requests(&mut self, root: Option<&Path>) {
        let now = Instant::now();
        if self.browser_profile_claim.claiming
            || self
                .browser_profile_claim
                .last_poll
                .is_some_and(|last| now.duration_since(last) < PROFILE_REQUEST_POLL)
        {
            return;
        }
        self.browser_profile_claim.last_poll = Some(now);
        self.browser_profile_claim.claiming = true;
        let claiming = root.map(Path::to_path_buf);
        let board = self.browser_create_host.io.board_fence();
        self.browser_create_host.io.then_if_wake(
            move || board.holds().then(|| claim_requests(claiming.as_deref())),
            |claimed| claimed.as_ref().is_some_and(|claimed| !claimed.is_empty()),
            |app, claimed| app.apply_browser_profile_claim(claimed.flatten()),
        );
    }

    fn apply_browser_profile_claim(&mut self, claimed: Option<Vec<ClaimedBrowserProfileRequest>>) {
        self.browser_profile_claim.claiming = false;
        let Some(claimed) = claimed else { return };
        let retiring = self.browser_host_retiring();
        for item in claimed {
            if retiring {
                let op = item.request.operation.operation_name();
                let outcome = BrowserProfileOutcome::failed(op, HOST_RETIRING.0, HOST_RETIRING.1, true);
                self.write_browser_profile_answer(BrowserProfileAnswer::new(item.root, item.request, outcome));
            } else {
                self.browser_profile_claim.claimed.push(item);
            }
        }
    }

    fn apply_claimed_browser_profile_request(&mut self, item: ClaimedBrowserProfileRequest) {
        let op = item.request.operation.operation_name();
        if item.request.host_instance != manifest::host_instance() {
            let outcome =
                BrowserProfileOutcome::failed(op, "wrong_host", "Request belongs to another Horizon host", true);
            self.write_browser_profile_answer(BrowserProfileAnswer::new(item.root, item.request, outcome));
            return;
        }
        if item.request.deadline_at_millis <= manifest::now_millis() {
            let outcome = BrowserProfileOutcome::failed(
                op,
                "request_expired",
                "browser_profile request expired before dispatch",
                true,
            );
            self.write_browser_profile_answer(BrowserProfileAnswer::new(item.root, item.request, outcome));
            return;
        }
        if let Err(reason) = item.request.operation.validate() {
            let outcome = BrowserProfileOutcome::failed(op, "invalid_input", reason, true);
            self.write_browser_profile_answer(BrowserProfileAnswer::new(item.root, item.request, outcome));
            return;
        }
        if matches!(
            self.resolve_host_caller(&item.request.actor),
            Err(HostCallerError::CallerUnavailable)
        ) {
            let outcome = BrowserProfileOutcome::failed(
                op,
                "caller_unavailable",
                "The calling agent panel is no longer in this host",
                true,
            );
            self.write_browser_profile_answer(BrowserProfileAnswer::new(item.root, item.request, outcome));
            return;
        }

        let home = self.session_store.home().clone();
        let default_root = profile::default_profile_root(&home);
        let profile_root = self.template_config.browser.effective_profile_root(&default_root);
        let active_dirs = profile::active_profile_dirs_for_board(&self.board, &home, &self.template_config.browser);
        let pending_cleanup = self.board.has_pending_browser_cleanup();
        let operation = item.request.operation.clone();
        let mutation_guard = profile::reserve_profile_mutation(&profile_root, &operation);

        self.browser_profile_claim.async_ops += 1;
        self.browser_create_host.io.then(
            move || {
                let _guard = mutation_guard;
                profile::execute_profile_operation(&profile_root, &operation, &active_dirs, pending_cleanup, true)
            },
            move |app, result| {
                app.browser_profile_claim.async_ops -= 1;
                let op = item.request.operation.operation_name();
                let outcome = result.unwrap_or_else(|| {
                    BrowserProfileOutcome::failed(op, "host_error", "browser_profile worker failed", true)
                });
                app.write_browser_profile_answer(BrowserProfileAnswer::new(item.root, item.request, outcome));
            },
        );
    }

    fn write_browser_profile_answer(&mut self, answer: BrowserProfileAnswer) {
        let request_id = answer.request.request_id.clone();
        let deadline_at_millis = answer.request.deadline_at_millis;
        let root = answer.root.clone();
        let request = answer.request.clone();
        let outcome = answer.outcome.clone();
        self.browser_profile_claim.writing += 1;
        self.browser_create_host.io.then(
            move || complete_profile_request(root.as_deref(), &request, outcome),
            move |app, written| {
                app.browser_profile_claim.writing -= 1;
                if matches!(written, Some(Ok(()))) {
                    return;
                }
                tracing::debug!(%request_id, "the coordination worker could not answer a browser_profile request yet");
                app.browser_profile_claim
                    .refused
                    .keep(RefusedAnswer::new(answer, request_id, deadline_at_millis));
            },
        );
    }

    fn retry_browser_profile_answers(&mut self) -> bool {
        let due = self.browser_profile_claim.refused.due(manifest::now_millis());
        let retried = !due.is_empty();
        for answer in due {
            self.write_browser_profile_answer(answer.result);
        }
        retried
    }

    /// Refuses claimed `browser_profile` requests that no frame will apply
    /// because the board is exiting or switching sessions.
    pub(in crate::app) fn refuse_claimed_browser_profile_requests(&mut self) {
        for item in std::mem::take(&mut self.browser_profile_claim.claimed) {
            let op = item.request.operation.operation_name();
            let outcome = if item.request.deadline_at_millis <= manifest::now_millis() {
                BrowserProfileOutcome::failed(
                    op,
                    "request_expired",
                    "browser_profile request expired before dispatch",
                    true,
                )
            } else {
                BrowserProfileOutcome::failed(op, HOST_RETIRING.0, HOST_RETIRING.1, true)
            };
            self.write_browser_profile_answer(BrowserProfileAnswer::new(item.root, item.request, outcome));
        }
    }
}

fn claim_requests(root: Option<&Path>) -> Vec<ClaimedBrowserProfileRequest> {
    let host = manifest::host_instance();
    let claimed = match root {
        Some(root) => profile::claim_at(root, host),
        None => profile::claim(host),
    };
    match claimed {
        Ok(requests) => requests
            .into_iter()
            .map(|request| ClaimedBrowserProfileRequest {
                root: root.map(Path::to_path_buf),
                request,
            })
            .collect(),
        Err(error) => {
            tracing::debug!(%error, "could not claim browser_profile requests");
            Vec::new()
        }
    }
}

fn complete_profile_request(
    root: Option<&Path>,
    request: &profile::Request,
    outcome: BrowserProfileOutcome,
) -> std::io::Result<()> {
    match root {
        Some(root) => profile::complete_at(root, request, outcome),
        None => profile::complete(request, outcome),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use horizon_core::browser::manifest::profile::BrowserProfileOperation;

    use super::*;
    use crate::app::test_support::{test_app, wake_counter};

    #[test]
    fn an_empty_browser_profile_claim_does_not_wake_and_a_claim_that_took_a_request_wakes() {
        let (_home, mut app) = test_app();
        app.settle_browser_host_io();
        let (ctx, wakes) = wake_counter();
        app.browser_create_host.io.wake_with(&ctx);
        let root = tempfile::tempdir().expect("queue root");

        app.drain_browser_profile_requests(Some(root.path()));
        app.settle_browser_host_io();
        assert_eq!(wakes.load(Ordering::Relaxed), 0);
        assert!(!app.browser_profile_claim.claiming);

        let identity = manifest::AgentIdentity::new("horizon:agent", Some(manifest::host_instance()));
        profile::enqueue_at(
            root.path(),
            identity,
            BrowserProfileOperation::List,
            Duration::from_secs(10),
        )
        .expect("enqueue");
        app.browser_profile_claim.last_poll = None;

        app.drain_browser_profile_requests(Some(root.path()));
        app.settle_browser_host_io();
        assert!(wakes.load(Ordering::Relaxed) >= 1);
    }
}

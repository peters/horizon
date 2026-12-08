//! Host-side handling of `browser_route` MCP requests. The coordination worker
//! claims and answers them, so no queue lock or disk write runs on the UI
//! thread; a frame checks each request against the live board and switches the
//! panel's route with the same policy that the UI and the create queue use.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_core::PanelKind;
use horizon_core::browser::manifest::{
    self,
    route::{self, RouteOperation, RouteOutcome},
};
use horizon_core::browser::route::{DIRECT, PanelRoute, RouteError};

use super::HorizonApp;
use super::answer_retries::{RefusedAnswer, RefusedAnswers};
use super::browser_request_claims::HOST_RETIRING;
use super::device_requests::{HostCaller, HostCallerError};

mod restart;

/// How often Horizon asks the coordination worker for waiting route requests.
const ROUTE_REQUEST_POLL: Duration = Duration::from_millis(200);

/// One answer to a claimed request, with the queue root it came from.
pub(in crate::app) struct RouteAnswer {
    root: PathBuf,
    request: route::Request,
    outcome: RouteOutcome,
}

/// Outstanding `browser_route` coordination work owed by this host.
#[derive(Default)]
pub(in crate::app) struct BrowserRouteClaimState {
    last_poll: Option<Instant>,
    claiming: bool,
    claimed: Vec<(PathBuf, route::Request)>,
    /// In-flight answer writes on the coordination worker.
    writing: usize,
    /// Answers the worker could not write yet, retried until each deadline.
    refused: RefusedAnswers<RouteAnswer>,
    /// Route changes whose answer waits until the restarted browser is up and
    /// the calling agent owns it again.
    restarting: Vec<restart::PendingRestart>,
    publish_owner: restart::OwnerPublisher,
}

impl BrowserRouteClaimState {
    /// Whether this host still owes a claim or an answer.
    pub(in crate::app) fn outstanding(&self) -> bool {
        self.claiming
            || !self.claimed.is_empty()
            || !self.restarting.is_empty()
            || self.writing > 0
            || !self.refused.is_empty()
    }
}

impl HorizonApp {
    /// Frame poll for `browser_route` requests in the default runtime root.
    pub(in crate::app) fn poll_browser_route_requests(&mut self) -> bool {
        self.drain_browser_route_requests(&route::default_root())
    }

    /// Applies claimed requests, retries answers the worker could not write,
    /// and asks the worker for newly queued requests.
    pub(in crate::app) fn drain_browser_route_requests(&mut self, root: &Path) -> bool {
        self.apply_browser_host_io();
        let claimed = std::mem::take(&mut self.browser_route_claim.claimed);
        let changed = !claimed.is_empty();
        for (root, request) in claimed {
            let outcome = self.browser_route_outcome(&request);
            let answer = RouteAnswer { root, request, outcome };
            if answer.outcome.restarted {
                self.await_route_restart(answer);
            } else {
                self.write_browser_route_answer(answer);
            }
        }
        let restarted = self.advance_route_restarts();
        let due = self.browser_route_claim.refused.due(manifest::now_millis());
        let retried = !due.is_empty();
        for answer in due {
            self.write_browser_route_answer(answer.result);
        }
        self.claim_browser_route_requests(root);
        changed || retried || restarted
    }

    /// Claims waiting `browser_route` requests for this host on `HostIo`, at
    /// most one claim in flight and at most once per [`ROUTE_REQUEST_POLL`]. A
    /// claim that takes nothing does not wake the UI; a later frame or tick
    /// applies it.
    fn claim_browser_route_requests(&mut self, root: &Path) {
        let now = Instant::now();
        let state = &mut self.browser_route_claim;
        if state.claiming
            || state
                .last_poll
                .is_some_and(|last| now.duration_since(last) < ROUTE_REQUEST_POLL)
        {
            return;
        }
        state.last_poll = Some(now);
        state.claiming = true;
        let root = root.to_path_buf();
        let board = self.browser_create_host.io.board_fence();
        self.browser_create_host.io.then_if_wake(
            move || {
                board.holds().then(|| {
                    route::claim_at(&root, manifest::host_instance())
                        .inspect_err(|error| tracing::debug!(%error, "could not claim browser_route requests"))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|request| (root.clone(), request))
                        .collect::<Vec<_>>()
                })
            },
            |claimed| claimed.as_ref().is_some_and(|claimed| !claimed.is_empty()),
            |app, claimed| {
                app.browser_route_claim.claiming = false;
                let retiring = app.browser_host_retiring();
                for (root, request) in claimed.flatten().unwrap_or_default() {
                    if retiring {
                        let outcome =
                            RouteOutcome::failed(request.operation.operation_name(), HOST_RETIRING.0, HOST_RETIRING.1);
                        app.write_browser_route_answer(RouteAnswer { root, request, outcome });
                    } else {
                        app.browser_route_claim.claimed.push((root, request));
                    }
                }
            },
        );
    }

    /// The answer to one request, after any change it asks for.
    fn browser_route_outcome(&mut self, request: &route::Request) -> RouteOutcome {
        let op = request.operation.operation_name();
        if request.host_instance != manifest::host_instance() {
            return RouteOutcome::failed(op, "wrong_host", "the request belongs to another Horizon host");
        }
        if request.deadline_at_millis <= manifest::now_millis() {
            return RouteOutcome::failed(op, "request_expired", "browser_route request expired before dispatch");
        }
        if let Err(reason) = request.operation.validate() {
            return RouteOutcome::failed(op, "invalid_input", reason);
        }
        let workspace_id = match self.resolve_host_caller(&request.actor) {
            Ok(HostCaller::Panel { workspace_id, .. }) => workspace_id,
            Ok(HostCaller::External { .. }) | Err(HostCallerError::SessionNotOpen) => {
                return RouteOutcome::failed(
                    op,
                    "caller_not_in_workspace",
                    "browser_route requires an agent panel inside Horizon",
                );
            }
            Err(HostCallerError::CallerUnavailable) => {
                return RouteOutcome::failed(
                    op,
                    "caller_unavailable",
                    "the calling agent panel is no longer in this host",
                );
            }
        };
        match &request.operation {
            RouteOperation::List => RouteOutcome::listed(self.template_config.browser_routes.summaries()),
            RouteOperation::Set { panel_id, route } => self
                .set_requested_route(&request.actor, workspace_id, panel_id, route)
                .unwrap_or_else(|(code, message)| RouteOutcome::failed(op, code, message)),
        }
    }

    fn set_requested_route(
        &mut self,
        actor: &str,
        workspace_id: horizon_core::WorkspaceId,
        panel_local_id: &str,
        name: &str,
    ) -> Result<RouteOutcome, (&'static str, String)> {
        let route = self.resolve_route_name(name).map_err(|error| refusal(&error))?;
        let panel_id = self.board.panel_id_by_local_id(panel_local_id).ok_or((
            "panel_not_in_host",
            "the browser panel is not hosted by this Horizon".to_string(),
        ))?;
        let panel = self
            .board
            .panel_mut(panel_id)
            .ok_or(("panel_closed", "the browser panel is not live".to_string()))?;
        if panel.kind != PanelKind::Browser {
            return Err(("not_browser_panel", "the target panel is not a browser panel".into()));
        }
        if panel.workspace_id != workspace_id {
            return Err((
                "panel_outside_workspace",
                "the browser panel is outside the calling agent's workspace".into(),
            ));
        }
        let browser = panel.browser_mut().ok_or((
            "not_browser_panel",
            "the target panel is not a browser panel".to_string(),
        ))?;
        if browser.owner.as_deref().is_some_and(|current| current != actor) {
            return Err((
                "owned_by_other_agent",
                "another agent drives this panel; it keeps its route".into(),
            ));
        }
        if browser.handoff_reason.is_some() {
            return Err((
                "user_active",
                "the person steers this panel; wait until they hand it back".into(),
            ));
        }
        // The whole route, not only its name: a route whose address changed in
        // the settings restarts the panel behind the new address.
        if browser.route() == route {
            return Ok(RouteOutcome::set(panel_local_id, browser.route_name(), false));
        }
        browser.switch_route(route.as_ref()).map_err(|error| refusal(&error))?;
        let applied = browser.route_name().map(str::to_string);
        self.mark_runtime_dirty();
        Ok(RouteOutcome::set(panel_local_id, applied.as_deref(), true))
    }

    /// The route of a name: a configured route, or `None` for `direct`.
    pub(in crate::app) fn resolve_route_name(&self, name: &str) -> Result<Option<PanelRoute>, RouteError> {
        if name == DIRECT {
            return Ok(None);
        }
        self.template_config.browser_routes.resolve(name).map(Some)
    }

    fn write_browser_route_answer(&mut self, answer: RouteAnswer) {
        let (root, request, outcome) = (answer.root.clone(), answer.request.clone(), answer.outcome.clone());
        let (request_id, deadline_at_millis) = (request.request_id.clone(), request.deadline_at_millis);
        self.browser_route_claim.writing += 1;
        self.browser_create_host.io.then(
            move || route::complete_at(&root, &request, outcome),
            move |app, written| {
                app.browser_route_claim.writing -= 1;
                if matches!(written, Some(Ok(()))) {
                    return;
                }
                tracing::debug!(%request_id, "the coordination worker could not answer a browser_route request yet");
                app.browser_route_claim
                    .refused
                    .keep(RefusedAnswer::new(answer, request_id, deadline_at_millis));
            },
        );
    }

    /// Refuses claimed requests that no frame will apply because the board is
    /// exiting or switching sessions.
    pub(in crate::app) fn refuse_claimed_browser_route_requests(&mut self) {
        let restarting = std::mem::take(&mut self.browser_route_claim.restarting)
            .into_iter()
            .map(restart::PendingRestart::into_request);
        let claimed = std::mem::take(&mut self.browser_route_claim.claimed);
        for (root, request) in claimed.into_iter().chain(restarting) {
            let outcome = RouteOutcome::failed(request.operation.operation_name(), HOST_RETIRING.0, HOST_RETIRING.1);
            self.write_browser_route_answer(RouteAnswer { root, request, outcome });
        }
    }
}

fn refusal(error: &RouteError) -> (&'static str, String) {
    (error.code(), error.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::app::test_support::{test_app, wake_counter};

    #[test]
    fn an_empty_browser_route_claim_does_not_wake_and_a_claim_that_took_a_request_wakes() {
        let (_home, mut app) = test_app();
        app.settle_browser_host_io();
        let (ctx, wakes) = wake_counter();
        app.browser_create_host.io.wake_with(&ctx);
        let root = tempfile::tempdir().expect("queue root");

        app.drain_browser_route_requests(root.path());
        app.settle_browser_host_io();
        assert_eq!(wakes.load(Ordering::Relaxed), 0);
        assert!(!app.browser_route_claim.claiming);

        let identity = manifest::AgentIdentity::new("horizon:agent", Some(manifest::host_instance()));
        route::enqueue_at(root.path(), identity, RouteOperation::List, Duration::from_secs(10)).expect("enqueue");
        app.browser_route_claim.last_poll = None;

        app.drain_browser_route_requests(root.path());
        app.settle_browser_host_io();
        assert!(wakes.load(Ordering::Relaxed) >= 1);
    }
}

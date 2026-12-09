//! Host-side handling of `sync_simulated_link` MCP requests.
//!
//! Queue I/O runs on the coordination worker so the UI thread never blocks on
//! filesystem locks; each frame applies claimed requests to the live away
//! `SyncSubscriber` in memory and writes the outcome back on the worker.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_core::browser::manifest::{
    self,
    sync_sim::{self, SimulatedLinkOperation, SimulatedLinkOutcome},
};

use super::HorizonApp;
use super::answer_retries::{RefusedAnswer, RefusedAnswers};
use super::browser_request_claims::HOST_RETIRING;

const SYNC_SIM_REQUEST_POLL: Duration = Duration::from_millis(200);

pub(in crate::app) struct SyncSimAnswer {
    root: PathBuf,
    request: sync_sim::Request,
    outcome: SimulatedLinkOutcome,
}

#[derive(Default)]
pub(in crate::app) struct SyncSimClaimState {
    last_poll: Option<Instant>,
    claiming: bool,
    claimed: Vec<(PathBuf, sync_sim::Request)>,
    writing: usize,
    refused: RefusedAnswers<SyncSimAnswer>,
}

impl SyncSimClaimState {
    pub(in crate::app) fn outstanding(&self) -> bool {
        self.claiming || !self.claimed.is_empty() || self.writing > 0 || !self.refused.is_empty()
    }
}

impl HorizonApp {
    /// Frame poll for `sync_simulated_link` requests in the default runtime root.
    pub(in crate::app) fn poll_sync_simulated_link_requests(&mut self) -> bool {
        self.drain_sync_simulated_link_requests(&sync_sim::default_root())
    }

    /// Applies claimed requests, retries answers that failed to write, and asks
    /// the coordination worker for newly queued requests.
    pub(in crate::app) fn drain_sync_simulated_link_requests(&mut self, root: &Path) -> bool {
        self.apply_browser_host_io();
        let claimed = std::mem::take(&mut self.sync_sim_claim.claimed);
        let changed = !claimed.is_empty();
        for (root, request) in claimed {
            let outcome = self.apply_sync_simulated_link_request(&request);
            self.write_sync_sim_answer(SyncSimAnswer { root, request, outcome });
        }
        let due = self.sync_sim_claim.refused.due(manifest::now_millis());
        let retried = !due.is_empty();
        for answer in due {
            self.write_sync_sim_answer(answer.result);
        }
        self.claim_sync_sim_requests(root);
        changed || retried
    }

    /// Claims waiting `sync_simulated_link` requests for this host on `HostIo`,
    /// at most one claim in flight and at most once per
    /// [`SYNC_SIM_REQUEST_POLL`]. A claim that takes nothing does not wake the
    /// UI; a later frame or tick applies it.
    fn claim_sync_sim_requests(&mut self, root: &Path) {
        let now = Instant::now();
        let state = &mut self.sync_sim_claim;
        if state.claiming
            || state
                .last_poll
                .is_some_and(|last| now.duration_since(last) < SYNC_SIM_REQUEST_POLL)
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
                    sync_sim::claim_at(&root, manifest::host_instance())
                        .inspect_err(|error| tracing::debug!(%error, "could not claim sync_simulated_link requests"))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|request| (root.clone(), request))
                        .collect::<Vec<_>>()
                })
            },
            |claimed| claimed.as_ref().is_some_and(|claimed| !claimed.is_empty()),
            |app, claimed| {
                app.sync_sim_claim.claiming = false;
                let retiring = app.browser_host_retiring();
                for (root, request) in claimed.flatten().unwrap_or_default() {
                    if retiring {
                        let outcome = SimulatedLinkOutcome::failed(
                            request.operation.operation_name(),
                            app.has_away_sync_connection(),
                            HOST_RETIRING.0,
                            HOST_RETIRING.1,
                        );
                        app.write_sync_sim_answer(SyncSimAnswer { root, request, outcome });
                    } else {
                        app.sync_sim_claim.claimed.push((root, request));
                    }
                }
            },
        );
    }

    pub(in crate::app) fn apply_sync_simulated_link_request(
        &self,
        request: &sync_sim::Request,
    ) -> SimulatedLinkOutcome {
        let op = request.operation.operation_name();
        let away_connected = self.has_away_sync_connection();
        if request.host_instance != manifest::host_instance() {
            return SimulatedLinkOutcome::failed(
                op,
                away_connected,
                "wrong_host",
                "the request belongs to another Horizon host",
            );
        }
        if request.deadline_at_millis <= manifest::now_millis() {
            return SimulatedLinkOutcome::failed(
                op,
                away_connected,
                "request_expired",
                "sync_simulated_link request expired before dispatch",
            );
        }
        let validated = match request.operation.validate() {
            Ok(validated) => validated,
            Err(err) => return SimulatedLinkOutcome::failed(op, away_connected, err.code, err.message),
        };
        match request.operation {
            SimulatedLinkOperation::Status => {
                let (status, measurements) = self
                    .away_simulated_link_report()
                    .map_or((None, None), |(s, m)| (Some(s), Some(m)));
                SimulatedLinkOutcome::succeeded(op, away_connected, status, measurements)
            }
            SimulatedLinkOperation::Start { .. } => {
                if !away_connected {
                    return SimulatedLinkOutcome::failed(
                        op,
                        false,
                        "no_away_connection",
                        "this Horizon window has no active away Device Sync connection",
                    );
                }
                let Some(sim_request) = validated else {
                    return SimulatedLinkOutcome::failed(
                        op,
                        true,
                        "invalid_input",
                        "missing validated simulated link parameters",
                    );
                };
                let (status, measurements) = self
                    .start_simulated_link_request(sim_request)
                    .map_or((None, None), |(s, m)| (Some(s), Some(m)));
                SimulatedLinkOutcome::succeeded(op, true, status, measurements)
            }
            SimulatedLinkOperation::Reset => {
                if !away_connected {
                    return SimulatedLinkOutcome::failed(
                        op,
                        false,
                        "no_away_connection",
                        "this Horizon window has no active away Device Sync connection",
                    );
                }
                let (status, measurements) = self
                    .reset_simulated_link_measurements()
                    .map_or((None, None), |(s, m)| (Some(s), Some(m)));
                SimulatedLinkOutcome::succeeded(op, true, status, measurements)
            }
            SimulatedLinkOperation::Stop => {
                if !away_connected {
                    return SimulatedLinkOutcome::failed(
                        op,
                        false,
                        "no_away_connection",
                        "this Horizon window has no active away Device Sync connection",
                    );
                }
                let measurements = self.stop_simulated_link_with_measurements();
                SimulatedLinkOutcome::succeeded(op, true, None, measurements)
            }
        }
    }

    fn write_sync_sim_answer(&mut self, answer: SyncSimAnswer) {
        let (root, request, outcome) = (answer.root.clone(), answer.request.clone(), answer.outcome.clone());
        let (request_id, deadline_at_millis) = (request.request_id.clone(), request.deadline_at_millis);
        self.sync_sim_claim.writing += 1;
        self.browser_create_host.io.then(
            move || sync_sim::complete_at(&root, &request, outcome),
            move |app, written| {
                app.sync_sim_claim.writing -= 1;
                if matches!(written, Some(Ok(()))) {
                    return;
                }
                tracing::debug!(%request_id, "could not answer a sync_simulated_link request yet");
                app.sync_sim_claim
                    .refused
                    .keep(RefusedAnswer::new(answer, request_id, deadline_at_millis));
            },
        );
    }

    pub(in crate::app) fn refuse_claimed_sync_sim_requests(&mut self) {
        let claimed = std::mem::take(&mut self.sync_sim_claim.claimed);
        let away_connected = self.has_away_sync_connection();
        for (root, request) in claimed {
            let outcome = SimulatedLinkOutcome::failed(
                request.operation.operation_name(),
                away_connected,
                HOST_RETIRING.0,
                HOST_RETIRING.1,
            );
            self.write_sync_sim_answer(SyncSimAnswer { root, request, outcome });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::app::test_support::{test_app, wake_counter};

    fn make_request(operation: SimulatedLinkOperation) -> sync_sim::Request {
        sync_sim::Request {
            request_id: "req-1".into(),
            actor: "horizon:external:test".into(),
            host_instance: manifest::host_instance().to_owned(),
            deadline_at_millis: manifest::now_millis() + 60_000,
            operation,
        }
    }

    #[test]
    fn host_reports_no_away_connection_for_start_and_stop_and_allows_status() {
        let (_dir, app) = test_app();
        assert!(!app.has_away_sync_connection());

        let status = app.apply_sync_simulated_link_request(&make_request(SimulatedLinkOperation::Status));
        assert!(status.ok);
        assert!(!status.away_connected);
        assert!(!status.active);
        assert!(status.profile.is_none());
        assert!(status.remaining_secs.is_none());

        let start = app.apply_sync_simulated_link_request(&make_request(SimulatedLinkOperation::Start {
            profile: Some("satellite".into()),
            custom: None,
            schedule: None,
            duration_secs: None,
        }));
        assert!(!start.ok);
        assert!(!start.away_connected);
        assert_eq!(start.code.as_deref(), Some("no_away_connection"));

        let reset = app.apply_sync_simulated_link_request(&make_request(SimulatedLinkOperation::Reset));
        assert!(!reset.ok);
        assert!(!reset.away_connected);
        assert_eq!(reset.code.as_deref(), Some("no_away_connection"));

        let stop = app.apply_sync_simulated_link_request(&make_request(SimulatedLinkOperation::Stop));
        assert!(!stop.ok);
        assert!(!stop.away_connected);
        assert_eq!(stop.code.as_deref(), Some("no_away_connection"));
    }

    #[test]
    fn host_rejects_wrong_host_expired_unknown_profile_and_out_of_bounds_duration() {
        let (_dir, app) = test_app();

        let mut wrong_host = make_request(SimulatedLinkOperation::Status);
        wrong_host.host_instance = "other-host".into();
        assert_eq!(
            app.apply_sync_simulated_link_request(&wrong_host).code.as_deref(),
            Some("wrong_host")
        );

        let mut expired = make_request(SimulatedLinkOperation::Status);
        expired.deadline_at_millis = manifest::now_millis() - 1;
        assert_eq!(
            app.apply_sync_simulated_link_request(&expired).code.as_deref(),
            Some("request_expired")
        );

        let unknown = app.apply_sync_simulated_link_request(&make_request(SimulatedLinkOperation::Start {
            profile: Some("unknown".into()),
            custom: None,
            schedule: None,
            duration_secs: None,
        }));
        assert_eq!(unknown.code.as_deref(), Some("unknown_profile"));

        let out_of_bounds = app.apply_sync_simulated_link_request(&make_request(SimulatedLinkOperation::Start {
            profile: Some("mid-haul".into()),
            custom: None,
            schedule: None,
            duration_secs: Some(15),
        }));
        assert_eq!(out_of_bounds.code.as_deref(), Some("duration_out_of_bounds"));
    }

    #[test]
    fn an_empty_sync_sim_claim_does_not_wake_and_a_claim_that_took_a_request_wakes() {
        let (_home, mut app) = test_app();
        app.settle_browser_host_io();
        let (ctx, wakes) = wake_counter();
        app.browser_create_host.io.wake_with(&ctx);
        let root = tempfile::tempdir().expect("queue root");

        app.drain_sync_simulated_link_requests(root.path());
        app.settle_browser_host_io();
        assert_eq!(wakes.load(Ordering::Relaxed), 0);
        assert!(!app.sync_sim_claim.claiming);

        let identity = manifest::AgentIdentity::new("horizon:agent", Some(manifest::host_instance()));
        sync_sim::enqueue_at(
            root.path(),
            identity,
            SimulatedLinkOperation::Status,
            Duration::from_secs(10),
        )
        .expect("enqueue");
        app.sync_sim_claim.last_poll = None;

        app.drain_sync_simulated_link_requests(root.path());
        app.settle_browser_host_io();
        assert!(wakes.load(Ordering::Relaxed) >= 1);
    }
}

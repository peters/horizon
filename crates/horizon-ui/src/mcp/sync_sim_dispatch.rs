//! MCP dispatch of the `sync_simulated_link` tool: routes requests to the live
//! Horizon host so it can start, stop, or inspect its in-process away simulated link.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_core::browser::manifest::AgentIdentity;
use horizon_core::browser::manifest::sync_sim::{self, SimulatedLinkOperation, SimulatedLinkOutcome};

use super::{CallerResolutionError, HOST_POLL_INTERVAL, McpCallerIdentity};

pub(super) async fn dispatch_sync_simulated_link_for_at(
    root: Option<&Path>,
    caller: &McpCallerIdentity,
    operation: SimulatedLinkOperation,
    request_timeout: Duration,
    response_headroom: Duration,
) -> Result<SimulatedLinkOutcome, String> {
    let op_name = operation.operation_name();
    if let Err(err) = operation.validate() {
        return Ok(SimulatedLinkOutcome::failed(op_name, false, err.code, err.message));
    }
    let (actor, host) = match caller.resolve_at(root) {
        Ok(resolved) => resolved,
        Err(CallerResolutionError::MissingInjectedHost) => {
            return Ok(SimulatedLinkOutcome::failed(
                op_name,
                false,
                "host_identity_missing",
                "sync_simulated_link requires a valid HORIZON_BROWSER_HOST_INSTANCE when called from an injected panel",
            ));
        }
        Err(CallerResolutionError::NoRunningHost) => {
            return Ok(SimulatedLinkOutcome::failed(
                op_name,
                false,
                "host_unavailable",
                "sync_simulated_link requires a running Horizon window in this Horizon home",
            ));
        }
        Err(CallerResolutionError::MultipleRunningHosts) => {
            return Ok(SimulatedLinkOutcome::failed(
                op_name,
                false,
                "ambiguous_host",
                "Multiple Horizon windows are running in this Horizon home; launch the agent inside the target Horizon window",
            ));
        }
    };
    let root = root.map_or_else(sync_sim::default_root, Path::to_path_buf);
    let identity = AgentIdentity::new(&actor, Some(&host));
    let request = sync_sim::enqueue_at(&root, identity, operation, request_timeout).map_err(|err| err.to_string())?;
    let pending = PendingSyncSimRequest { root, request };
    let deadline = Instant::now() + request_timeout + response_headroom;
    loop {
        if let Some(outcome) =
            sync_sim::take_result_at(&pending.root, &pending.request).map_err(|err| err.to_string())?
        {
            return Ok(outcome);
        }
        if Instant::now() >= deadline {
            return Ok(SimulatedLinkOutcome::failed(
                op_name,
                false,
                "host_timeout",
                "Horizon did not answer before the timeout; call sync_simulated_link status to check current state",
            ));
        }
        tokio::time::sleep(HOST_POLL_INTERVAL).await;
    }
}

struct PendingSyncSimRequest {
    root: PathBuf,
    request: sync_sim::Request,
}

impl Drop for PendingSyncSimRequest {
    fn drop(&mut self) {
        if let Err(error) = sync_sim::cancel_at(&self.root, &self.request) {
            tracing::warn!(%error, "could not remove a pending sync_simulated_link request");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::browser::manifest::live_host;
    use horizon_core::sync::{ProfileName, SimulatedLinkStatus};

    #[tokio::test]
    async fn dispatch_validates_errors_and_roundtrips_with_single_live_host() {
        let root = tempfile::tempdir().expect("isolated root");
        let caller = McpCallerIdentity::from_env_values(None, None, None, "nonce-sim-1");
        let quick = Duration::from_secs(1);

        let bad_profile = dispatch_sync_simulated_link_for_at(
            Some(root.path()),
            &caller,
            SimulatedLinkOperation::Start {
                profile: "bogus".into(),
                duration_secs: None,
            },
            quick,
            quick,
        )
        .await
        .expect("outcome");
        assert!(!bad_profile.ok);
        assert_eq!(bad_profile.code.as_deref(), Some("unknown_profile"));

        let bad_duration = dispatch_sync_simulated_link_for_at(
            Some(root.path()),
            &caller,
            SimulatedLinkOperation::Start {
                profile: "satellite".into(),
                duration_secs: Some(10),
            },
            quick,
            quick,
        )
        .await
        .expect("outcome");
        assert!(!bad_duration.ok);
        assert_eq!(bad_duration.code.as_deref(), Some("duration_out_of_bounds"));

        let no_host = dispatch_sync_simulated_link_for_at(
            Some(root.path()),
            &caller,
            SimulatedLinkOperation::Status,
            quick,
            quick,
        )
        .await
        .expect("outcome");
        assert!(!no_host.ok);
        assert_eq!(no_host.code.as_deref(), Some("host_unavailable"));

        let _lease = live_host::LiveHostLease::acquire_at(root.path(), "host-sim-1").expect("lease");
        let root_path = root.path().to_path_buf();
        let start_op = SimulatedLinkOperation::Start {
            profile: "satellite".into(),
            duration_secs: Some(1_800),
        };
        let expected_op = start_op.clone();
        let responder = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let requests = sync_sim::claim_at(&root_path, "host-sim-1").expect("claim");
                if let Some(request) = requests.first() {
                    assert_eq!(request.operation, expected_op);
                    sync_sim::complete_at(
                        &root_path,
                        request,
                        SimulatedLinkOutcome::succeeded(
                            "start",
                            true,
                            Some(SimulatedLinkStatus {
                                spec: horizon_core::sync::LinkSpec::Profile(ProfileName::Satellite),
                                remaining: Duration::from_mins(30),
                                schedule: None,
                            }),
                        ),
                    )
                    .expect("complete");
                    return;
                }
                assert!(Instant::now() < deadline, "no request reached the host");
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let answered =
            dispatch_sync_simulated_link_for_at(Some(root.path()), &caller, start_op, Duration::from_secs(2), quick)
                .await
                .expect("outcome");
        responder.join().expect("responder");
        assert!(answered.ok, "{answered:?}");
        assert!(answered.away_connected);
        assert!(answered.active);
        assert_eq!(answered.profile.as_deref(), Some("satellite"));
        assert_eq!(answered.remaining_secs, Some(1_800));
    }
}

//! MCP dispatch of the `sync_simulated_link` tool: routes requests to the live
//! Horizon host so it can start, stop, reset, or inspect its in-process away simulated link.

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
    use horizon_core::sync::{
        DirectionMeasurement, LinkMeasurements, LinkSpec, ProfileName, ScheduleStepStatus, SimulatedLinkStatus,
    };

    fn spawn_mock_sim_host(root_path: PathBuf) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut handled = 0usize;
            let active_status = SimulatedLinkStatus {
                spec: LinkSpec::Profile(ProfileName::Satellite),
                remaining: Duration::from_mins(30),
                schedule: Some(ScheduleStepStatus {
                    step: 1,
                    total_steps: 2,
                    step_remaining: Duration::from_mins(15),
                }),
            };
            let sample_meas = LinkMeasurements {
                elapsed_ms: 4_200,
                up: DirectionMeasurement {
                    bytes_forwarded: 512,
                    frames_forwarded: 4,
                    frames_dropped_by_loss: 0,
                    frames_delayed: 4,
                    delay_p50_ms: 25,
                    delay_p95_ms: 35,
                    delay_max_ms: 38,
                },
                down: DirectionMeasurement {
                    bytes_forwarded: 2_048,
                    frames_forwarded: 8,
                    frames_dropped_by_loss: 1,
                    frames_delayed: 8,
                    delay_p50_ms: 28,
                    delay_p95_ms: 225,
                    delay_max_ms: 225,
                },
                blackout_count: 1,
                blackout_total_ms: 1_000,
                blackout_in_progress: false,
                reconnects_seen: 1,
                first_frame_after_reconnect_ms: Some(120),
            };
            while handled < 4 {
                let requests = sync_sim::claim_at(&root_path, "host-sim-1").expect("claim");
                for request in requests {
                    let outcome = match request.operation {
                        SimulatedLinkOperation::Start { .. } => SimulatedLinkOutcome::succeeded(
                            "start",
                            true,
                            Some(active_status),
                            Some(LinkMeasurements::default()),
                        ),
                        SimulatedLinkOperation::Status => {
                            SimulatedLinkOutcome::succeeded("status", true, Some(active_status), Some(sample_meas))
                        }
                        SimulatedLinkOperation::Reset => SimulatedLinkOutcome::succeeded(
                            "reset",
                            true,
                            Some(active_status),
                            Some(LinkMeasurements::default()),
                        ),
                        SimulatedLinkOperation::Stop => {
                            SimulatedLinkOutcome::succeeded("stop", true, None, Some(sample_meas))
                        }
                    };
                    sync_sim::complete_at(&root_path, &request, outcome).expect("complete");
                    handled += 1;
                }
                assert!(Instant::now() < deadline, "responder timed out at {handled}/4");
                std::thread::sleep(Duration::from_millis(10));
            }
        })
    }

    async fn assert_dispatch_validation_errors(root: &Path, caller: &McpCallerIdentity, quick: Duration) {
        for (op, expected) in [
            (
                SimulatedLinkOperation::Start {
                    profile: Some("bogus".into()),
                    custom: None,
                    schedule: None,
                    duration_secs: None,
                },
                "unknown_profile",
            ),
            (
                SimulatedLinkOperation::Start {
                    profile: Some("satellite".into()),
                    custom: None,
                    schedule: None,
                    duration_secs: Some(10),
                },
                "duration_out_of_bounds",
            ),
            (SimulatedLinkOperation::Status, "host_unavailable"),
        ] {
            let res = dispatch_sync_simulated_link_for_at(Some(root), caller, op, quick, quick)
                .await
                .expect("outcome");
            assert!(!res.ok);
            assert_eq!(res.code.as_deref(), Some(expected));
        }
    }

    #[tokio::test]
    async fn dispatch_validates_errors_and_roundtrips_start_status_reset_stop() {
        let root = tempfile::tempdir().expect("isolated root");
        let caller = McpCallerIdentity::from_env_values(None, None, None, "nonce-sim-1");
        let quick = Duration::from_secs(1);

        assert_dispatch_validation_errors(root.path(), &caller, quick).await;

        let _lease = live_host::LiveHostLease::acquire_at(root.path(), "host-sim-1").expect("lease");
        let responder = spawn_mock_sim_host(root.path().to_path_buf());

        let start_res = dispatch_sync_simulated_link_for_at(
            Some(root.path()),
            &caller,
            SimulatedLinkOperation::Start {
                profile: Some("satellite".into()),
                custom: None,
                schedule: None,
                duration_secs: Some(1_800),
            },
            Duration::from_secs(2),
            quick,
        )
        .await
        .expect("start");
        assert!(start_res.ok && start_res.active);
        assert_eq!(start_res.profile.as_deref(), Some("satellite"));
        assert_eq!(start_res.remaining_secs, Some(1_800));
        assert_eq!(
            start_res.schedule.as_ref().map(|s| (s.step, s.total_steps)),
            Some((1, 2))
        );

        let status_res = dispatch_sync_simulated_link_for_at(
            Some(root.path()),
            &caller,
            SimulatedLinkOperation::Status,
            Duration::from_secs(2),
            quick,
        )
        .await
        .expect("status");
        assert!(status_res.ok && status_res.active);
        let meas = status_res.measurements.expect("status measurements");
        assert_eq!(meas.down.bytes_forwarded, 2_048);
        assert_eq!(meas.down.frames_dropped_by_loss, 1);
        assert_eq!(meas.blackout_count, 1);
        assert_eq!(meas.reconnects_seen, 1);
        assert_eq!(meas.first_frame_after_reconnect_ms, Some(120));

        let reset_res = dispatch_sync_simulated_link_for_at(
            Some(root.path()),
            &caller,
            SimulatedLinkOperation::Reset,
            Duration::from_secs(2),
            quick,
        )
        .await
        .expect("reset");
        assert!(reset_res.ok && reset_res.active);
        assert_eq!(
            reset_res.measurements.expect("reset measurements").down.bytes_forwarded,
            0
        );

        let stop_res = dispatch_sync_simulated_link_for_at(
            Some(root.path()),
            &caller,
            SimulatedLinkOperation::Stop,
            Duration::from_secs(2),
            quick,
        )
        .await
        .expect("stop");
        assert!(stop_res.ok && !stop_res.active);
        assert_eq!(
            stop_res.measurements.expect("stop measurements").down.bytes_forwarded,
            2_048
        );

        responder.join().expect("responder");
    }
}

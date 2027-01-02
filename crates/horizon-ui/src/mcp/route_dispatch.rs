//! MCP dispatch of the `browser_route` tool: the request goes to the Horizon
//! host that launched the agent, which knows the configured routes and the
//! live panels of the agent's workspace.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_core::browser::manifest::AgentIdentity;
use horizon_core::browser::manifest::route::{self, RouteOperation, RouteOutcome};

use super::{CallerResolutionError, HOST_POLL_INTERVAL, McpCallerIdentity};

/// The shared browser server has no settings. Describe the policy of this
/// host on both discovery paths without changing the input contract.
pub(super) fn describe_create_default(tool: &mut super::Tool) {
    const POLICY: &str = "Omit route to use default_route from browser_route list for a new local panel. Set route=direct to use the direct network for this panel only. Routed panels use an isolated profile.";
    if tool.name != "browser_create" {
        return;
    }
    if let Some(description) = &mut tool.description {
        *description = description
            .replace("Omit route for the direct network", POLICY.trim_end_matches('.'))
            .into();
    }
    let schema = std::sync::Arc::make_mut(&mut tool.input_schema);
    if let Some(description) = schema
        .get_mut("properties")
        .and_then(|props| props.pointer_mut("/route/description"))
    {
        *description = serde_json::Value::String(format!(
            "A configured route name for a local Chromium or Firefox panel. {POLICY} A target or Safari refuses an explicit route."
        ));
    }
}

pub(super) async fn dispatch_browser_route_for_at(
    root: Option<&Path>,
    caller: &McpCallerIdentity,
    operation: RouteOperation,
    request_timeout: Duration,
    response_headroom: Duration,
) -> Result<RouteOutcome, String> {
    let op_name = operation.operation_name();
    if let Err(reason) = operation.validate() {
        return Ok(RouteOutcome::failed(op_name, "invalid_input", reason));
    }
    let (actor, host) = match caller.resolve_at(root) {
        Ok(resolved) => resolved,
        Err(CallerResolutionError::MissingInjectedHost) => {
            return Ok(RouteOutcome::failed(
                op_name,
                "host_identity_missing",
                "browser_route requires an agent launched inside Horizon with HORIZON_BROWSER_HOST_INSTANCE",
            ));
        }
        Err(CallerResolutionError::NoRunningHost) => {
            return Ok(RouteOutcome::failed(
                op_name,
                "host_unavailable",
                "browser_route requires a running Horizon window in this Horizon home",
            ));
        }
        Err(CallerResolutionError::MultipleRunningHosts) => {
            return Ok(RouteOutcome::failed(
                op_name,
                "ambiguous_host",
                "Multiple Horizon windows are running in this Horizon home; launch the agent inside the target Horizon window",
            ));
        }
    };
    let root = root.map_or_else(route::default_root, Path::to_path_buf);
    let identity = AgentIdentity::new(&actor, Some(&host));
    let request = match route::enqueue_at(&root, identity, operation, request_timeout) {
        Ok(request) => request,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            return Ok(RouteOutcome::failed(
                op_name,
                "caller_not_in_workspace",
                error.to_string(),
            ));
        }
        Err(error) => return Err(error.to_string()),
    };
    let pending = PendingRouteRequest { root, request };
    let deadline = Instant::now() + request_timeout + response_headroom;
    loop {
        if let Some(outcome) =
            route::take_result_at(&pending.root, &pending.request).map_err(|error| error.to_string())?
        {
            return Ok(outcome);
        }
        if Instant::now() >= deadline {
            return Ok(RouteOutcome::failed(
                op_name,
                "host_timeout",
                "Horizon did not answer; call browser_panel before retrying, because the change may have applied",
            ));
        }
        tokio::time::sleep(HOST_POLL_INTERVAL).await;
    }
}

struct PendingRouteRequest {
    root: PathBuf,
    request: route::Request,
}

impl Drop for PendingRouteRequest {
    fn drop(&mut self) {
        // A request that the host never claimed must not apply later.
        if let Err(error) = route::cancel_at(&self.root, &self.request) {
            tracing::warn!(%error, "could not remove a pending browser_route request");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::browser::manifest::live_host;

    #[tokio::test]
    async fn a_route_request_reaches_the_single_live_host_and_returns_its_answer() {
        let root = tempfile::tempdir().expect("isolated root");
        let caller = McpCallerIdentity::from_env_values(None, None, None, "nonce7");
        let set = || RouteOperation::Set {
            panel_id: "panel-1".into(),
            route: "fintermac".into(),
        };
        let quick = Duration::from_secs(1);

        let malformed = RouteOperation::Set {
            panel_id: "panel-1".into(),
            route: "socks5://127.0.0.1:1080".into(),
        };
        let refused = dispatch_browser_route_for_at(Some(root.path()), &caller, malformed, quick, quick)
            .await
            .expect("outcome");
        assert_eq!(refused.code.as_deref(), Some("invalid_input"));

        let none = dispatch_browser_route_for_at(Some(root.path()), &caller, set(), quick, quick)
            .await
            .expect("outcome");
        assert_eq!(none.code.as_deref(), Some("host_unavailable"));

        let _lease = live_host::LiveHostLease::acquire_at(root.path(), "host-one").expect("lease");
        let root_path = root.path().to_path_buf();
        let responder = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let requests = route::claim_at(&root_path, "host-one").expect("claim");
                if let Some(request) = requests.first() {
                    assert_eq!(request.operation, set());
                    route::complete_at(
                        &root_path,
                        request,
                        RouteOutcome::set("panel-1", Some("fintermac"), true),
                    )
                    .expect("complete");
                    return;
                }
                assert!(Instant::now() < deadline, "no request reached the host");
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let answered = dispatch_browser_route_for_at(Some(root.path()), &caller, set(), Duration::from_secs(2), quick)
            .await
            .expect("outcome");
        responder.join().expect("responder");
        assert!(answered.ok, "{answered:?}");
        assert_eq!(answered.route.as_deref(), Some("fintermac"));
        assert!(answered.restarted);
    }
}

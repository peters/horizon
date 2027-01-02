//! Workspace-scoped private coordination for the public `browser_route` tool.
//!
//! The MCP server queues a request under `<runtime-root>/runtime/browser-route-requests/`,
//! the Horizon host that launched the agent claims it, checks the panel against
//! the live board, and writes the answer next to it. The request names routes
//! only; the proxy addresses stay in the host's settings.

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use browserctl_control::manifest::{AgentIdentity, now_millis, valid_host_instance};
use browserctl_control::paths::{BrowserRuntimePaths, safe_local_id};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::queue::{
    MAX_PENDING_REQUESTS, ManifestLock, prune_at, queue_lock_path, read_json, request_count, validate_actor,
    write_private_json,
};
use crate::browser::route::{DIRECT, RouteSummary, valid_name};

/// Network route controls for local browser panels in the calling agent's workspace.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(extend("type" = "object"))]
pub enum RouteOperation {
    /// The configured routes, by name and proxy kind.
    List,
    /// Restart a local Chromium or Firefox panel behind `route`, or direct.
    Set {
        /// Panel ID from `browser_list`, in the calling agent's workspace.
        panel_id: String,
        /// A configured route name from `list`, or `direct`.
        route: String,
    },
}

impl RouteOperation {
    #[must_use]
    pub const fn operation_name(&self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Set { .. } => "set",
        }
    }

    /// Check the shape of the request before it is queued.
    ///
    /// # Errors
    /// The panel ID is empty or too long, or the route name is malformed.
    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::List => Ok(()),
            Self::Set { panel_id, route } => {
                if panel_id.trim().is_empty() || panel_id.len() > 256 || panel_id.chars().any(char::is_control) {
                    return Err("panel_id must be a panel ID from browser_list");
                }
                if route != DIRECT && !valid_name(route) {
                    return Err(
                        "route must be `direct` or a configured route name: lowercase letters, digits, '.', '_' and '-' (at most 64 characters)",
                    );
                }
                Ok(())
            }
        }
    }
}

/// The answer to one `browser_route` request.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct RouteOutcome {
    pub operation: String,
    pub ok: bool,
    /// The configured routes (`list`); never a proxy address.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<RouteSummary>,
    /// Effective route for a new local panel without an explicit route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_route: Option<String>,
    /// The panel that `set` changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_id: Option<String>,
    /// The panel's route after `set`: a route name, or `direct`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// Whether `set` restarted the browser. A request for the route that the
    /// panel already has changes nothing.
    #[serde(default)]
    pub restarted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl RouteOutcome {
    #[must_use]
    pub fn listed(routes: &crate::browser::route::BrowserRoutes) -> Self {
        Self {
            operation: "list".into(),
            ok: true,
            routes: routes.summaries(),
            default_route: Some(routes.default_name().into()),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn set(panel_id: &str, route: Option<&str>, restarted: bool) -> Self {
        Self {
            operation: "set".into(),
            ok: true,
            panel_id: Some(panel_id.to_string()),
            route: Some(route.unwrap_or(DIRECT).to_string()),
            restarted,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn failed(operation: &str, code: &str, message: impl Into<String>) -> Self {
        Self {
            operation: operation.into(),
            ok: false,
            code: Some(code.into()),
            message: Some(message.into()),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Request {
    pub request_id: String,
    pub actor: String,
    pub host_instance: String,
    pub deadline_at_millis: i64,
    pub operation: RouteOperation,
}

#[derive(Deserialize, Serialize)]
struct ResultEnvelope {
    actor: String,
    host_instance: String,
    outcome: RouteOutcome,
}

fn directory(root: &Path) -> PathBuf {
    root.join("runtime/browser-route-requests")
}

fn path(root: &Path, id: &str, kind: &str) -> PathBuf {
    directory(root).join(format!("{}.{kind}.json", safe_local_id(id)))
}

fn mismatch() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "browser_route request identity mismatch",
    )
}

/// Queue a bounded request. Only Horizon-injected identities may use this API.
///
/// # Errors
/// Rejects missing host identity, invalid actors, full queues and storage failures.
pub fn enqueue(identity: AgentIdentity<'_>, operation: RouteOperation, timeout: Duration) -> io::Result<Request> {
    enqueue_at(BrowserRuntimePaths::resolve().root(), identity, operation, timeout)
}

/// Same as [`enqueue`], against an explicit runtime root.
///
/// # Errors
/// Rejects missing host identity, invalid actors, full queues and storage failures.
pub fn enqueue_at(
    root: &Path,
    identity: AgentIdentity<'_>,
    operation: RouteOperation,
    timeout: Duration,
) -> io::Result<Request> {
    validate_actor(identity.actor)?;
    let host = identity.host_instance.filter(|host| valid_host_instance(host));
    let (true, Some(host)) = (identity.workspace_scoped(), host) else {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "browser_route requires an agent launched inside Horizon with its host identity",
        ));
    };
    let dir = directory(root);
    std::fs::create_dir_all(&dir)?;
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    prune_at(&dir)?;
    if request_count(&dir)? >= MAX_PENDING_REQUESTS {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "browser_route request queue is full",
        ));
    }
    let request = Request {
        request_id: browserctl_core::new_action_id(),
        actor: identity.actor.into(),
        host_instance: host.into(),
        deadline_at_millis: now_millis().saturating_add(i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX)),
        operation,
    };
    write_private_json(&path(root, &request.request_id, "request"), &request)?;
    Ok(request)
}

/// Remove an unclaimed request of the exact caller. A claimed request may
/// already have run; cancellation does not undo it.
///
/// # Errors
/// Returns coordination I/O errors or a mismatched request identity.
pub fn cancel_at(root: &Path, request: &Request) -> io::Result<()> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(());
    }
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    let file = path(root, &request.request_id, "request");
    let Some(pending) = read_json::<Request>(&file)? else {
        return Ok(());
    };
    if pending.actor != request.actor || pending.host_instance != request.host_instance {
        return Err(mismatch());
    }
    std::fs::remove_file(file)
}

/// Atomically claim only the requests addressed to this host. The host checks
/// the live workspace of each panel.
///
/// # Errors
/// Returns coordination I/O errors. Malformed requests cannot block the queue.
pub fn claim_at(root: &Path, host: &str) -> io::Result<Vec<Request>> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    prune_at(&dir)?;
    let mut requests = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().ends_with(".request.json") {
            continue;
        }
        let Ok(Some(request)) = read_json::<Request>(&entry.path()) else {
            continue;
        };
        if request.host_instance != host || entry.path() != path(root, &request.request_id, "request") {
            continue;
        }
        std::fs::remove_file(entry.path())?;
        requests.push(request);
    }
    Ok(requests)
}

/// Publish the host's answer.
///
/// # Errors
/// Returns storage failures.
pub fn complete_at(root: &Path, request: &Request, outcome: RouteOutcome) -> io::Result<()> {
    write_private_json(
        &path(root, &request.request_id, "result"),
        &ResultEnvelope {
            actor: request.actor.clone(),
            host_instance: request.host_instance.clone(),
            outcome,
        },
    )
}

/// Consume only an answer for the exact requesting actor and host.
///
/// # Errors
/// Returns storage failures or a mismatched result identity.
pub fn take_result_at(root: &Path, request: &Request) -> io::Result<Option<RouteOutcome>> {
    let path = path(root, &request.request_id, "result");
    let Some(result) = read_json::<ResultEnvelope>(&path)? else {
        return Ok(None);
    };
    if result.actor != request.actor || result.host_instance != request.host_instance {
        return Err(mismatch());
    }
    std::fs::remove_file(path)?;
    Ok(Some(result.outcome))
}

/// The runtime root that the queue functions use by default.
#[must_use]
pub fn default_root() -> PathBuf {
    BrowserRuntimePaths::resolve().root().to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "0123456789abcdef0123456789abcdef";

    fn set(route: &str) -> RouteOperation {
        RouteOperation::Set {
            panel_id: "browser-1".into(),
            route: route.into(),
        }
    }

    #[test]
    fn a_request_reaches_only_its_host_and_its_answer_only_its_caller() {
        let root = tempfile::tempdir().expect("root");
        let identity = AgentIdentity::new("horizon:agent", Some(HOST));
        let request = enqueue_at(root.path(), identity, set("fintermac"), Duration::from_secs(10)).expect("queued");
        assert!(
            claim_at(root.path(), "fedcba9876543210fedcba9876543210")
                .expect("other host")
                .is_empty()
        );
        let claimed = claim_at(root.path(), HOST).expect("claim");
        assert_eq!(claimed, vec![request.clone()]);
        assert!(claim_at(root.path(), HOST).expect("claimed once").is_empty());

        complete_at(
            root.path(),
            &request,
            RouteOutcome::set("browser-1", Some("fintermac"), true),
        )
        .expect("answer");
        let mut stranger = request.clone();
        stranger.actor = "horizon:other".into();
        assert!(take_result_at(root.path(), &stranger).is_err());
        let outcome = take_result_at(root.path(), &request).expect("read").expect("answer");
        assert_eq!(outcome.route.as_deref(), Some("fintermac"));
        assert!(take_result_at(root.path(), &request).expect("taken once").is_none());
    }

    #[test]
    fn an_identity_from_outside_horizon_cannot_queue() {
        let root = tempfile::tempdir().expect("root");
        for identity in [
            AgentIdentity::new("horizon-mcp:42", Some(HOST)),
            AgentIdentity::new("horizon:agent", None),
        ] {
            let error =
                enqueue_at(root.path(), identity, RouteOperation::List, Duration::from_secs(10)).expect_err("refused");
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn a_cancelled_request_is_never_claimed() {
        let root = tempfile::tempdir().expect("root");
        let identity = AgentIdentity::new("horizon:agent", Some(HOST));
        let request = enqueue_at(root.path(), identity, RouteOperation::List, Duration::from_secs(10)).expect("queued");
        cancel_at(root.path(), &request).expect("cancel");
        assert!(claim_at(root.path(), HOST).expect("claim").is_empty());
    }

    #[test]
    fn set_takes_direct_or_a_route_name_and_never_an_address() {
        assert!(set("direct").validate().is_ok());
        assert!(set("fintermac").validate().is_ok());
        for route in ["socks5://127.0.0.1:1080", "", "Fintermac", "a b"] {
            assert!(set(route).validate().is_err(), "{route}");
        }
        let parsed: Result<RouteOperation, _> = serde_json::from_value(
            serde_json::json!({ "operation": "set", "panel_id": "p", "route": "x", "proxy": "y" }),
        );
        assert!(parsed.is_err(), "unknown fields are refused");
    }
}

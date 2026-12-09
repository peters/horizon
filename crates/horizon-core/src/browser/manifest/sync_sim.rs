//! Private host coordination queue for the public `sync_simulated_link` MCP tool.
//!
//! The MCP server queues a request under `<runtime-root>/runtime/sync-sim-requests/`,
//! the live Horizon host claims it, applies the operation to its active away
//! `SyncSubscriber` in memory, and writes the answer next to it.

use std::{
    io,
    path::{Path, PathBuf},
    str::FromStr as _,
    time::Duration,
};

use browserctl_control::manifest::{AgentIdentity, now_millis, valid_host_instance};
use browserctl_control::paths::{BrowserRuntimePaths, safe_local_id};
use horizon_netsim::ProfileName;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::queue::{
    MAX_PENDING_REQUESTS, ManifestLock, prune_at, queue_lock_path, read_json, request_count, validate_actor,
    write_private_json,
};
use crate::sync::{SimulatedLinkRequest, SimulatedLinkStatus};

/// Operations for the in-process away Device Sync simulated link.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(extend("type" = "object"))]
pub enum SimulatedLinkOperation {
    /// Start or replace the simulated network link on the active away connection.
    Start {
        /// Canonical profile name: `clean`, `mid-haul`, `long-haul`, `satellite`, `lossy-mobile`, `blackout`, `train`, `weak-cell`, or `geo-satellite`.
        profile: String,
        /// Optional active duration in seconds (default 3600; allowed range 60 to 28800).
        #[serde(default)]
        duration_secs: Option<u64>,
    },
    /// Stop the active simulated network link and reconnect directly.
    Stop,
    /// Report whether an away sync connection exists and any active simulated link status.
    Status,
}

/// Validated `start` parameters ready to pass to `SyncSubscriber::set_simulated_link`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValidatedSimulatedLinkStart {
    pub profile: ProfileName,
    pub duration: Duration,
}

/// Typed validation error for [`SimulatedLinkOperation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError {
    pub code: &'static str,
    pub message: String,
}

impl SimulatedLinkOperation {
    #[must_use]
    pub const fn operation_name(&self) -> &'static str {
        match self {
            Self::Start { .. } => "start",
            Self::Stop => "stop",
            Self::Status => "status",
        }
    }

    /// Validates the operation before enqueueing or applying it.
    ///
    /// # Errors
    /// Returns a typed [`ValidationError`] with code `unknown_profile` or `duration_out_of_bounds`.
    pub fn validate(&self) -> Result<Option<ValidatedSimulatedLinkStart>, ValidationError> {
        let Self::Start { profile, duration_secs } = self else {
            return Ok(None);
        };
        let parsed = ProfileName::from_str(profile.trim()).map_err(|_| {
            let names = ProfileName::ALL
                .iter()
                .map(|p| p.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            ValidationError {
                code: "unknown_profile",
                message: format!("unknown simulated link profile `{profile}`; expected one of: {names}"),
            }
        })?;
        let min_secs = SimulatedLinkRequest::MIN_DURATION.as_secs();
        let max_secs = SimulatedLinkRequest::MAX_DURATION.as_secs();
        let duration = match duration_secs {
            Some(secs) if *secs < min_secs || *secs > max_secs => {
                return Err(ValidationError {
                    code: "duration_out_of_bounds",
                    message: format!("duration_secs {secs} is out of bounds; allowed range is {min_secs}..={max_secs}"),
                });
            }
            Some(secs) => Duration::from_secs(*secs),
            None => SimulatedLinkRequest::DEFAULT_DURATION,
        };
        Ok(Some(ValidatedSimulatedLinkStart {
            profile: parsed,
            duration,
        }))
    }
}

/// Answer returned by `sync_simulated_link`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct SimulatedLinkOutcome {
    pub operation: String,
    pub ok: bool,
    /// Whether this Horizon host currently has an active away sync subscriber.
    pub away_connected: bool,
    /// Whether a simulated link is currently active on the away subscriber.
    pub active: bool,
    /// Active canonical profile name, when `active` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Remaining active duration in seconds, when `active` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl SimulatedLinkOutcome {
    #[must_use]
    pub fn succeeded(operation: &str, away_connected: bool, status: Option<SimulatedLinkStatus>) -> Self {
        Self {
            operation: operation.into(),
            ok: true,
            away_connected,
            active: status.is_some(),
            profile: status.map(|s| s.label().to_owned()),
            remaining_secs: status.map(|s| s.remaining.as_secs()),
            code: None,
            message: None,
        }
    }

    #[must_use]
    pub fn failed(operation: &str, away_connected: bool, code: &str, message: impl Into<String>) -> Self {
        Self {
            operation: operation.into(),
            ok: false,
            away_connected,
            active: false,
            profile: None,
            remaining_secs: None,
            code: Some(code.into()),
            message: Some(message.into()),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Request {
    pub request_id: String,
    pub actor: String,
    pub host_instance: String,
    pub deadline_at_millis: i64,
    pub operation: SimulatedLinkOperation,
}

#[derive(Deserialize, Serialize)]
struct ResultEnvelope {
    actor: String,
    host_instance: String,
    outcome: SimulatedLinkOutcome,
}

fn directory(root: &Path) -> PathBuf {
    root.join("runtime/sync-sim-requests")
}

fn path(root: &Path, id: &str, kind: &str) -> PathBuf {
    directory(root).join(format!("{}.{kind}.json", safe_local_id(id)))
}

fn mismatch() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "sync_simulated_link request identity mismatch",
    )
}

/// Queue a bounded `sync_simulated_link` request against an explicit runtime root.
///
/// # Errors
/// Rejects missing host identity, invalid actors, full queues, and storage failures.
pub fn enqueue_at(
    root: &Path,
    identity: AgentIdentity<'_>,
    operation: SimulatedLinkOperation,
    timeout: Duration,
) -> io::Result<Request> {
    validate_actor(identity.actor)?;
    let Some(host) = identity.host_instance.filter(|host| valid_host_instance(host)) else {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "sync_simulated_link requires a valid live Horizon host identity",
        ));
    };
    let dir = directory(root);
    std::fs::create_dir_all(&dir)?;
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    prune_at(&dir)?;
    if request_count(&dir)? >= MAX_PENDING_REQUESTS {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "sync_simulated_link request queue is full",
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

/// Remove an unclaimed request of the exact caller.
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

/// Atomically claim only the requests addressed to this host.
///
/// # Errors
/// Returns coordination I/O errors.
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
pub fn complete_at(root: &Path, request: &Request, outcome: SimulatedLinkOutcome) -> io::Result<()> {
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
pub fn take_result_at(root: &Path, request: &Request) -> io::Result<Option<SimulatedLinkOutcome>> {
    let file = path(root, &request.request_id, "result");
    let Some(result) = read_json::<ResultEnvelope>(&file)? else {
        return Ok(None);
    };
    if result.actor != request.actor || result.host_instance != request.host_instance {
        return Err(mismatch());
    }
    std::fs::remove_file(file)?;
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

    #[test]
    fn validation_accepts_canonical_profiles_and_rejects_unknown_or_out_of_bounds() {
        for name in ProfileName::ALL {
            let op = SimulatedLinkOperation::Start {
                profile: name.as_str().to_owned(),
                duration_secs: None,
            };
            let validated = op.validate().expect("valid").expect("start params");
            assert_eq!(validated.profile, name);
            assert_eq!(validated.duration, SimulatedLinkRequest::DEFAULT_DURATION);
        }

        let bad_profile = SimulatedLinkOperation::Start {
            profile: "mars".into(),
            duration_secs: None,
        };
        let err = bad_profile.validate().expect_err("unknown profile");
        assert_eq!(err.code, "unknown_profile");
        assert!(err.message.contains("satellite"));

        let too_short = SimulatedLinkOperation::Start {
            profile: "satellite".into(),
            duration_secs: Some(SimulatedLinkRequest::MIN_DURATION.as_secs() - 1),
        };
        let err = too_short.validate().expect_err("below min");
        assert_eq!(err.code, "duration_out_of_bounds");

        let too_long = SimulatedLinkOperation::Start {
            profile: "satellite".into(),
            duration_secs: Some(SimulatedLinkRequest::MAX_DURATION.as_secs() + 1),
        };
        let err = too_long.validate().expect_err("above max");
        assert_eq!(err.code, "duration_out_of_bounds");

        let at_min = SimulatedLinkOperation::Start {
            profile: "mid-haul".into(),
            duration_secs: Some(SimulatedLinkRequest::MIN_DURATION.as_secs()),
        };
        assert_eq!(
            at_min.validate().expect("min valid").expect("start").duration,
            SimulatedLinkRequest::MIN_DURATION
        );

        assert!(SimulatedLinkOperation::Stop.validate().expect("stop").is_none());
        assert!(SimulatedLinkOperation::Status.validate().expect("status").is_none());
    }

    #[test]
    fn enqueue_claim_complete_and_take_result_roundtrip() {
        let root = tempfile::tempdir().expect("tempdir");
        let id = AgentIdentity::new("horizon:external:test-1", Some(HOST));
        let op = SimulatedLinkOperation::Start {
            profile: "satellite".into(),
            duration_secs: Some(900),
        };
        let req = enqueue_at(root.path(), id, op.clone(), Duration::from_secs(5)).expect("enqueue");
        assert!(claim_at(root.path(), "other-host").expect("other host").is_empty());

        let claimed = claim_at(root.path(), HOST).expect("claim");
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].operation, op);

        let expected = SimulatedLinkOutcome::succeeded(
            "start",
            true,
            Some(SimulatedLinkStatus {
                spec: crate::sync::LinkSpec::Profile(ProfileName::Satellite),
                remaining: Duration::from_mins(15),
                schedule: None,
            }),
        );
        complete_at(root.path(), &claimed[0], expected.clone()).expect("complete");
        let got = take_result_at(root.path(), &req).expect("take").expect("outcome");
        assert_eq!(got, expected);
        assert!(take_result_at(root.path(), &req).expect("second take").is_none());
    }
}

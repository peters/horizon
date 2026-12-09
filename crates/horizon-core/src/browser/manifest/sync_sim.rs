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
use horizon_netsim::{CustomLinkParams, DirectionMeasurement, LinkMeasurements, LinkSpec, ProfileName};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::queue::{
    MAX_PENDING_REQUESTS, ManifestLock, prune_at, queue_lock_path, read_json, request_count, validate_actor,
    write_private_json,
};
use crate::sync::{MAX_SCHEDULE_STEPS, ScheduleStep, ScheduleStepStatus, SimulatedLinkRequest, SimulatedLinkStatus};

/// Explicit custom link impairment parameters for `sync_simulated_link`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CustomLinkInput {
    /// Base one-way propagation delay in milliseconds (0 to 5000).
    #[serde(default)]
    pub delay_ms: u64,
    /// Symmetric one-way jitter bound in milliseconds (0 to 2000).
    #[serde(default)]
    pub jitter_ms: u64,
    /// Packet loss percentage (0.0 to 50.0, modeled as TCP RTO stalls).
    #[serde(default)]
    pub loss_percent: f64,
    /// Optional downstream (home to away) rate limit in kbit/s (10 to 1000000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down_kbit: Option<u64>,
    /// Optional upstream (away to home) rate limit in kbit/s (10 to 1000000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_kbit: Option<u64>,
    /// Optional interval between periodic blackouts in seconds (5 to 3600; requires `blackout_for_secs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blackout_every_secs: Option<u64>,
    /// Optional duration of each periodic blackout in seconds (1 to 300; requires `blackout_every_secs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blackout_for_secs: Option<u64>,
}

impl CustomLinkInput {
    /// Validates these custom parameters using `horizon-netsim`'s shared bounds.
    ///
    /// # Errors
    /// Returns a typed [`ValidationError`] if any field is out of range or blackout fields are incomplete.
    pub fn validate(&self) -> Result<CustomLinkParams, ValidationError> {
        CustomLinkParams::validated(
            self.delay_ms,
            self.jitter_ms,
            self.loss_percent,
            self.down_kbit,
            self.up_kbit,
            self.blackout_every_secs,
            self.blackout_for_secs,
        )
        .map_err(|err| ValidationError {
            code: err.code(),
            message: err.to_string(),
        })
    }

    #[must_use]
    pub fn from_params(params: CustomLinkParams) -> Self {
        Self {
            delay_ms: params.delay_ms,
            jitter_ms: params.jitter_ms,
            loss_percent: params.loss_percent(),
            down_kbit: params.rate_down_kbit,
            up_kbit: params.rate_up_kbit,
            blackout_every_secs: params.gap.map(|g| g.interval_ms / 1_000),
            blackout_for_secs: params.gap.map(|g| g.duration_ms / 1_000),
        }
    }
}

/// One step in a `sync_simulated_link` schedule.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScheduleStepInput {
    /// Canonical profile name for this step (mutually exclusive with `custom`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Explicit custom parameters for this step (mutually exclusive with `profile`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<CustomLinkInput>,
    /// Step duration in seconds (at least 1; total schedule duration must be 60 to 28800).
    pub seconds: u64,
}

/// Operations for the in-process away Device Sync simulated link.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(extend("type" = "object"))]
pub enum SimulatedLinkOperation {
    /// Start or replace the simulated network link on the active away connection.
    Start {
        /// Canonical profile name: `clean`, `mid-haul`, `long-haul`, `satellite`, `lossy-mobile`, `blackout`, `train`, `weak-cell`, or `geo-satellite` (mutually exclusive with `custom` and `schedule`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
        /// Explicit custom link parameters (mutually exclusive with `profile` and `schedule`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom: Option<CustomLinkInput>,
        /// Ordered list of 1 to 16 steps `{profile | custom, seconds}` whose total duration is within 60 to 28800 seconds (mutually exclusive with `profile`, `custom`, and `duration_secs`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schedule: Option<Vec<ScheduleStepInput>>,
        /// Optional active duration in seconds for `profile` or `custom` (default 3600; allowed range 60 to 28800).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_secs: Option<u64>,
    },
    /// Stop the active simulated network link, return final measurements, and reconnect directly.
    Stop,
    /// Report whether an away sync connection exists, active simulated link status, schedule step, and measurements.
    Status,
    /// Zero the active simulated link measurement counters and return the reset snapshot.
    Reset,
}

/// Typed validation error for [`SimulatedLinkOperation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError {
    pub code: &'static str,
    pub message: String,
}

fn parse_profile_name(profile: &str) -> Result<ProfileName, ValidationError> {
    ProfileName::from_str(profile.trim()).map_err(|_| {
        let names = ProfileName::ALL
            .iter()
            .map(|p| p.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        ValidationError {
            code: "unknown_profile",
            message: format!("unknown simulated link profile `{profile}`; expected one of: {names}"),
        }
    })
}

fn validate_total_duration_secs(secs: u64) -> Result<Duration, ValidationError> {
    let min_secs = SimulatedLinkRequest::MIN_DURATION.as_secs();
    let max_secs = SimulatedLinkRequest::MAX_DURATION.as_secs();
    if secs < min_secs || secs > max_secs {
        return Err(ValidationError {
            code: "duration_out_of_bounds",
            message: format!("duration_secs {secs} is out of bounds; allowed range is {min_secs}..={max_secs}"),
        });
    }
    Ok(Duration::from_secs(secs))
}

impl SimulatedLinkOperation {
    #[must_use]
    pub const fn operation_name(&self) -> &'static str {
        match self {
            Self::Start { .. } => "start",
            Self::Stop => "stop",
            Self::Status => "status",
            Self::Reset => "reset",
        }
    }

    /// Validates the operation before enqueueing or applying it.
    ///
    /// # Errors
    /// Returns a typed [`ValidationError`] when profile, custom parameters, schedule, or duration are invalid.
    pub fn validate(&self) -> Result<Option<SimulatedLinkRequest>, ValidationError> {
        let Self::Start {
            profile,
            custom,
            schedule,
            duration_secs,
        } = self
        else {
            return Ok(None);
        };
        let mode_count =
            usize::from(profile.is_some()) + usize::from(custom.is_some()) + usize::from(schedule.is_some());
        if mode_count != 1 {
            return Err(ValidationError {
                code: "invalid_start_mode",
                message: "start requires exactly one of `profile`, `custom`, or `schedule`".into(),
            });
        }
        if let Some(steps_in) = schedule {
            if duration_secs.is_some() {
                return Err(ValidationError {
                    code: "invalid_start_mode",
                    message: "`duration_secs` cannot be combined with `schedule`; set `seconds` on each step".into(),
                });
            }
            if steps_in.is_empty() {
                return Err(ValidationError {
                    code: "schedule_empty",
                    message: "schedule must contain at least 1 step".into(),
                });
            }
            if steps_in.len() > MAX_SCHEDULE_STEPS {
                return Err(ValidationError {
                    code: "schedule_too_long",
                    message: format!(
                        "schedule has {} steps; maximum allowed is {MAX_SCHEDULE_STEPS}",
                        steps_in.len()
                    ),
                });
            }
            let mut steps = Vec::with_capacity(steps_in.len());
            let mut total_secs = 0u64;
            for (idx, step) in steps_in.iter().enumerate() {
                if step.seconds == 0 {
                    return Err(ValidationError {
                        code: "step_duration_out_of_bounds",
                        message: format!(
                            "schedule step {} has seconds=0; each step must be at least 1 second",
                            idx + 1
                        ),
                    });
                }
                let spec = match (&step.profile, &step.custom) {
                    (Some(p), None) => LinkSpec::Profile(parse_profile_name(p)?),
                    (None, Some(c)) => LinkSpec::Custom(c.validate()?),
                    _ => {
                        return Err(ValidationError {
                            code: "invalid_schedule_step",
                            message: format!(
                                "schedule step {} must set exactly one of `profile` or `custom`",
                                idx + 1
                            ),
                        });
                    }
                };
                total_secs = total_secs.saturating_add(step.seconds);
                steps.push(ScheduleStep {
                    spec,
                    duration: Duration::from_secs(step.seconds),
                });
            }
            let _ = validate_total_duration_secs(total_secs)?;
            return Ok(Some(SimulatedLinkRequest::schedule(steps)));
        }

        let duration = match duration_secs {
            Some(secs) => validate_total_duration_secs(*secs)?,
            None => SimulatedLinkRequest::DEFAULT_DURATION,
        };
        let req = if let Some(name) = profile {
            SimulatedLinkRequest::new(parse_profile_name(name)?).with_duration(duration)
        } else if let Some(custom_in) = custom {
            SimulatedLinkRequest::custom(custom_in.validate()?).with_duration(duration)
        } else {
            return Err(ValidationError {
                code: "invalid_start_mode",
                message: "start requires exactly one of `profile`, `custom`, or `schedule`".into(),
            });
        };
        Ok(Some(req))
    }
}

/// Per-direction proxy measurements returned by `sync_simulated_link`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct DirectionMeasurementDto {
    pub bytes_forwarded: u64,
    pub frames_forwarded: u64,
    pub frames_dropped_by_loss: u64,
    pub frames_delayed: u64,
    pub delay_p50_ms: u64,
    pub delay_p95_ms: u64,
    pub delay_max_ms: u64,
}

impl From<DirectionMeasurement> for DirectionMeasurementDto {
    fn from(m: DirectionMeasurement) -> Self {
        Self {
            bytes_forwarded: m.bytes_forwarded,
            frames_forwarded: m.frames_forwarded,
            frames_dropped_by_loss: m.frames_dropped_by_loss,
            frames_delayed: m.frames_delayed,
            delay_p50_ms: m.delay_p50_ms,
            delay_p95_ms: m.delay_p95_ms,
            delay_max_ms: m.delay_max_ms,
        }
    }
}

/// Cumulative measurements returned by `sync_simulated_link` (`status`, `reset`, `stop`).
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct SimulatedLinkMeasurementsDto {
    /// Elapsed milliseconds since simulation start (or last reset).
    pub elapsed_ms: u64,
    /// Away to home direction counters and applied delay percentiles.
    pub up: DirectionMeasurementDto,
    /// Home to away direction counters and applied delay percentiles.
    pub down: DirectionMeasurementDto,
    /// Number of distinct contiguous blackout/gap windows that have elapsed in the current epoch.
    pub blackout_count: u64,
    /// Total elapsed blackout/gap time in milliseconds in the current epoch.
    pub blackout_total_ms: u64,
    /// Whether a blackout/gap window is currently in progress at the snapshot timestamp.
    #[serde(default)]
    pub blackout_in_progress: bool,
    /// Number of proxy reconnects seen after the initial proxied connection.
    pub reconnects_seen: u64,
    /// Milliseconds from start (or last reset) to the first forwarded frame after a reconnect, if observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_frame_after_reconnect_ms: Option<u64>,
}

impl From<LinkMeasurements> for SimulatedLinkMeasurementsDto {
    fn from(m: LinkMeasurements) -> Self {
        Self {
            elapsed_ms: m.elapsed_ms,
            up: m.up.into(),
            down: m.down.into(),
            blackout_count: m.blackout_count,
            blackout_total_ms: m.blackout_total_ms,
            blackout_in_progress: m.blackout_in_progress,
            reconnects_seen: m.reconnects_seen,
            first_frame_after_reconnect_ms: m.first_frame_after_reconnect_ms,
        }
    }
}

/// Current step progress when running a scheduled simulation.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct ScheduleStatusDto {
    /// One-based index of the active step (`1..=total_steps`).
    pub step: usize,
    /// Total number of steps in the schedule (`1..=16`).
    pub total_steps: usize,
    /// Remaining seconds in the current step.
    pub step_remaining_secs: u64,
}

impl From<ScheduleStepStatus> for ScheduleStatusDto {
    fn from(s: ScheduleStepStatus) -> Self {
        Self {
            step: s.step,
            total_steps: s.total_steps,
            step_remaining_secs: s.step_remaining.as_secs(),
        }
    }
}

/// Answer returned by `sync_simulated_link`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
pub struct SimulatedLinkOutcome {
    pub operation: String,
    pub ok: bool,
    /// Whether this Horizon host currently has an active away sync subscriber.
    pub away_connected: bool,
    /// Whether a simulated link is currently active on the away subscriber.
    pub active: bool,
    /// Active canonical profile name, or `"custom"` when running custom parameters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Active custom parameter values when running custom parameters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<CustomLinkInput>,
    /// Remaining active duration in seconds, when `active` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_secs: Option<u64>,
    /// Current step progress when running a schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ScheduleStatusDto>,
    /// Proxy measurements since start (or last reset), included on active `status`/`reset` and on `stop`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurements: Option<SimulatedLinkMeasurementsDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl SimulatedLinkOutcome {
    #[must_use]
    pub fn succeeded(
        operation: &str,
        away_connected: bool,
        status: Option<SimulatedLinkStatus>,
        measurements: Option<LinkMeasurements>,
    ) -> Self {
        let active = status.is_some();
        let measurements = measurements.map(|mut m| {
            if !active {
                m.blackout_in_progress = false;
            }
            SimulatedLinkMeasurementsDto::from(m)
        });
        Self {
            operation: operation.into(),
            ok: true,
            away_connected,
            active,
            profile: status.map(|s| s.label().to_owned()),
            custom: status.and_then(|s| s.spec.custom_params().map(CustomLinkInput::from_params)),
            remaining_secs: status.map(|s| s.remaining.as_secs()),
            schedule: status.and_then(|s| s.schedule.map(ScheduleStatusDto::from)),
            measurements,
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
            custom: None,
            remaining_secs: None,
            schedule: None,
            measurements: None,
            code: Some(code.into()),
            message: Some(message.into()),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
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
                profile: Some(name.as_str().to_owned()),
                custom: None,
                schedule: None,
                duration_secs: None,
            };
            let validated = op.validate().expect("valid").expect("start params");
            assert_eq!(validated.steps.len(), 1);
            assert_eq!(validated.steps[0].spec, LinkSpec::Profile(name));
            assert_eq!(validated.total_duration(), SimulatedLinkRequest::DEFAULT_DURATION);
        }

        let bad_profile = SimulatedLinkOperation::Start {
            profile: Some("mars".into()),
            custom: None,
            schedule: None,
            duration_secs: None,
        };
        let err = bad_profile.validate().expect_err("unknown profile");
        assert_eq!(err.code, "unknown_profile");
        assert!(err.message.contains("satellite"));

        let too_short = SimulatedLinkOperation::Start {
            profile: Some("satellite".into()),
            custom: None,
            schedule: None,
            duration_secs: Some(SimulatedLinkRequest::MIN_DURATION.as_secs() - 1),
        };
        let err = too_short.validate().expect_err("below min");
        assert_eq!(err.code, "duration_out_of_bounds");

        let too_long = SimulatedLinkOperation::Start {
            profile: Some("satellite".into()),
            custom: None,
            schedule: None,
            duration_secs: Some(SimulatedLinkRequest::MAX_DURATION.as_secs() + 1),
        };
        let err = too_long.validate().expect_err("above max");
        assert_eq!(err.code, "duration_out_of_bounds");

        let at_min = SimulatedLinkOperation::Start {
            profile: Some("mid-haul".into()),
            custom: None,
            schedule: None,
            duration_secs: Some(SimulatedLinkRequest::MIN_DURATION.as_secs()),
        };
        assert_eq!(
            at_min.validate().expect("min valid").expect("start").total_duration(),
            SimulatedLinkRequest::MIN_DURATION
        );

        assert!(SimulatedLinkOperation::Stop.validate().expect("stop").is_none());
        assert!(SimulatedLinkOperation::Status.validate().expect("status").is_none());
        assert!(SimulatedLinkOperation::Reset.validate().expect("reset").is_none());
    }

    #[test]
    fn validation_enforces_custom_and_schedule_rules() {
        // Valid custom start.
        let custom_op = SimulatedLinkOperation::Start {
            profile: None,
            custom: Some(CustomLinkInput {
                delay_ms: 250,
                jitter_ms: 40,
                loss_percent: 2.5,
                down_kbit: Some(500),
                up_kbit: Some(250),
                blackout_every_secs: Some(30),
                blackout_for_secs: Some(4),
            }),
            schedule: None,
            duration_secs: Some(120),
        };
        let req = custom_op.validate().expect("valid custom").expect("request");
        assert!(!req.scheduled);
        assert_eq!(req.steps[0].spec.label(), "custom");
        assert_eq!(req.total_duration(), Duration::from_secs(120));

        // Conflicting modes rejected.
        let both = SimulatedLinkOperation::Start {
            profile: Some("clean".into()),
            custom: Some(CustomLinkInput::default()),
            schedule: None,
            duration_secs: None,
        };
        assert_eq!(both.validate().expect_err("both").code, "invalid_start_mode");

        assert_eq!(
            sched_start(Vec::new()).validate().expect_err("empty").code,
            "schedule_empty"
        );
        assert_eq!(
            sched_start(vec![profile_step("clean", 10); MAX_SCHEDULE_STEPS + 1])
                .validate()
                .expect_err("too many")
                .code,
            "schedule_too_long"
        );
        assert_eq!(
            sched_start(vec![profile_step("clean", 0)])
                .validate()
                .expect_err("zero step")
                .code,
            "step_duration_out_of_bounds"
        );
        assert_eq!(
            sched_start(vec![profile_step("clean", 20), profile_step("weak-cell", 20)])
                .validate()
                .expect_err("short total")
                .code,
            "duration_out_of_bounds"
        );

        let valid_sched = sched_start(vec![
            profile_step("clean", 20),
            profile_step("weak-cell", 20),
            ScheduleStepInput {
                profile: None,
                custom: Some(CustomLinkInput {
                    delay_ms: 180,
                    jitter_ms: 20,
                    loss_percent: 1.5,
                    ..Default::default()
                }),
                seconds: 20,
            },
        ]);
        let req = valid_sched.validate().expect("valid schedule").expect("request");
        assert!(req.scheduled);
        assert_eq!(req.steps.len(), 3);
        assert_eq!(req.total_duration(), Duration::from_secs(60));
    }

    fn sched_start(steps: Vec<ScheduleStepInput>) -> SimulatedLinkOperation {
        SimulatedLinkOperation::Start {
            profile: None,
            custom: None,
            schedule: Some(steps),
            duration_secs: None,
        }
    }

    fn profile_step(profile: &str, seconds: u64) -> ScheduleStepInput {
        ScheduleStepInput {
            profile: Some(profile.into()),
            custom: None,
            seconds,
        }
    }

    #[test]
    fn enqueue_claim_complete_and_take_result_roundtrip() {
        let root = tempfile::tempdir().expect("tempdir");
        let id = AgentIdentity::new("horizon:external:test-1", Some(HOST));
        let op = SimulatedLinkOperation::Start {
            profile: Some("satellite".into()),
            custom: None,
            schedule: None,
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
                spec: LinkSpec::Profile(ProfileName::Satellite),
                remaining: Duration::from_mins(15),
                schedule: None,
            }),
            Some(LinkMeasurements::default()),
        );
        complete_at(root.path(), &claimed[0], expected.clone()).expect("complete");
        let got = take_result_at(root.path(), &req).expect("take").expect("outcome");
        assert_eq!(got, expected);
        assert!(take_result_at(root.path(), &req).expect("second take").is_none());
    }

    #[test]
    fn inactive_outcome_clears_blackout_in_progress() {
        let stopped = SimulatedLinkOutcome::succeeded(
            "stop",
            true,
            None,
            Some(LinkMeasurements {
                blackout_count: 1,
                blackout_total_ms: 2_500,
                blackout_in_progress: true,
                ..LinkMeasurements::default()
            }),
        );
        assert!(!stopped.active);
        let meas = stopped.measurements.expect("stop measurements");
        assert_eq!(meas.blackout_count, 1);
        assert_eq!(meas.blackout_total_ms, 2_500);
        assert!(!meas.blackout_in_progress);
    }
}

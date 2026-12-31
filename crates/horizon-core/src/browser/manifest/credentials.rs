//! Private host-coordination IPC queue and shared outcome contract for the
//! public `browser_credentials` MCP tool and `horizon browser-credentials` CLI.
//!
//! Never carries secret values, endpoints, or raw D-Bus objects.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use browserctl_control::manifest::{AgentIdentity, now_millis, valid_host_instance};
use browserctl_control::paths::{BrowserRuntimePaths, safe_local_id};
use browserctl_core::remote::{CredentialStoreKind, RemoteBrowserConfig, RemoteProviderProfile};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::queue::{
    MAX_PENDING_REQUESTS, ManifestLock, prune_at, queue_lock_path, read_json, request_count, validate_actor,
    write_private_json,
};
use crate::remote_browser_credential::{
    CredentialReadiness, CredentialState, CredentialStores, CredentialWorkbench, EnvironmentCredentialStore,
    KeychainState, KeyringCredentialStore, RemoteCredentialStore, SessionCredentialStore, UnlockOutcome,
    bounded_unlock_timeout, locked_unlock_hint, readiness,
};

const MAX_PROVIDER_NAME_LEN: usize = 128;

/// Operations on remote browser provider credential readiness and OS-store unlock.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(extend("type" = "object"))]
pub enum CredentialsOperation {
    /// Inspect live OS credential store lock state and per-provider readiness without allocating or prompting.
    Status {
        /// Optional configured provider name; omit to list all configured providers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
    },
    /// Prompt the person to unlock a locked OS credential store collection (Linux Secret Service) and refresh readiness.
    Unlock {
        /// Bounded human wait in milliseconds (5000 to 300000; default 120000).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_millis: Option<u64>,
    },
}

impl CredentialsOperation {
    #[must_use]
    pub const fn operation_name(&self) -> &'static str {
        match self {
            Self::Status { .. } => "status",
            Self::Unlock { .. } => "unlock",
        }
    }

    /// Validate caller inputs before queueing.
    ///
    /// # Errors
    /// Rejects empty, oversized, or control-character provider names.
    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Status { provider: Some(name) } => {
                if name.trim().is_empty() || name.len() > MAX_PROVIDER_NAME_LEN || name.chars().any(char::is_control) {
                    return Err("provider must be a configured remote provider name");
                }
                Ok(())
            }
            Self::Status { provider: None } | Self::Unlock { .. } => Ok(()),
        }
    }
}

/// Value-free readiness of one configured credential reference.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct ReferenceCredentialStatus {
    pub reference: String,
    pub store: String,
    pub state: String,
}

/// Value-free readiness of one configured remote provider.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct ProviderCredentialStatus {
    pub provider: String,
    pub ready: bool,
    pub references: Vec<ReferenceCredentialStatus>,
}

/// Answer to one `browser_credentials` operation. Never contains secret bytes.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct CredentialsOutcome {
    pub operation: String,
    pub ok: bool,
    pub live_host_notified: bool,
    /// `"opening"`, `"available"`, `"locked"`, or `"unavailable"`.
    pub store_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_collection: Option<String>,
    pub can_unlock: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlock_in_progress: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlocked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub already_unlocked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ProviderCredentialStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl CredentialsOutcome {
    #[must_use]
    pub fn failed(operation: &str, code: &str, message: impl Into<String>, live_host_notified: bool) -> Self {
        Self {
            operation: operation.into(),
            ok: false,
            live_host_notified,
            store_state: "unavailable".into(),
            code: Some(code.into()),
            message: Some(message.into()),
            ..Self::default()
        }
    }
}

/// Build a live `status` outcome from the host's [`CredentialWorkbench`].
#[must_use]
pub fn status_from_workbench(
    remote: &RemoteBrowserConfig,
    workbench: &mut CredentialWorkbench,
    provider_filter: Option<&str>,
    live_host_notified: bool,
) -> CredentialsOutcome {
    if let Some(name) = provider_filter
        && !remote.providers.contains_key(name)
    {
        return CredentialsOutcome::failed(
            "status",
            "provider_unknown",
            format!("remote provider `{name}` is not configured"),
            live_host_notified,
        );
    }
    let providers = collect_provider_statuses(remote, provider_filter, |profile| workbench.readiness(profile));
    let store_state = workbench_store_state(workbench, &providers).to_string();
    let locked_collection = workbench.locked_collection().map(str::to_string);
    let message = (store_state == "locked").then(|| locked_unlock_hint(locked_collection.as_deref()));
    CredentialsOutcome {
        operation: "status".into(),
        ok: true,
        live_host_notified,
        store_state,
        locked_collection,
        can_unlock: workbench.can_unlock(),
        unlock_in_progress: workbench.is_unlocking().then_some(true),
        unlocked: None,
        already_unlocked: None,
        collection: None,
        providers,
        code: None,
        message,
    }
}

/// Build an `unlock` outcome from a completed [`UnlockOutcome`] and refreshed
/// workbench readiness.
#[must_use]
pub fn outcome_from_unlock(
    remote: &RemoteBrowserConfig,
    workbench: &mut CredentialWorkbench,
    outcome: &UnlockOutcome,
    live_host_notified: bool,
) -> CredentialsOutcome {
    let base = status_from_workbench(remote, workbench, None, live_host_notified);
    apply_unlock_outcome(base, outcome)
}

/// Execute `operation` directly against the platform credential store when no
/// live Horizon window is running (CLI fallback).
#[must_use]
pub fn execute_direct(remote: &RemoteBrowserConfig, operation: &CredentialsOperation) -> CredentialsOutcome {
    let mut env_store = EnvironmentCredentialStore::new();
    env_store.capture_from_process(&remote.environment_variable_names());
    let session = SessionCredentialStore::new();
    match operation {
        CredentialsOperation::Status { provider } => {
            if let Some(name) = provider.as_deref()
                && !remote.providers.contains_key(name)
            {
                return CredentialsOutcome::failed(
                    "status",
                    "provider_unknown",
                    format!("remote provider `{name}` is not configured"),
                    false,
                );
            }
            direct_status(remote, &session, &env_store, provider.as_deref())
        }
        CredentialsOperation::Unlock { timeout_millis } => {
            if !KeyringCredentialStore::supports_platform_unlock() {
                let base = direct_status(remote, &session, &env_store, None);
                return apply_unlock_outcome(base, &UnlockOutcome::Unsupported);
            }
            let outcome = KeyringCredentialStore::unlock_platform(bounded_unlock_timeout(*timeout_millis));
            let base = direct_status(remote, &session, &env_store, None);
            apply_unlock_outcome(base, &outcome)
        }
    }
}

fn apply_unlock_outcome(base: CredentialsOutcome, outcome: &UnlockOutcome) -> CredentialsOutcome {
    match outcome {
        UnlockOutcome::Unlocked {
            collection,
            already_unlocked,
        } => CredentialsOutcome {
            operation: "unlock".into(),
            ok: true,
            unlocked: Some(true),
            already_unlocked: Some(*already_unlocked),
            collection: collection.clone(),
            code: None,
            message: Some(if *already_unlocked {
                "OS credential store is already unlocked.".into()
            } else {
                collection.as_deref().map_or_else(
                    || "OS credential store unlocked.".into(),
                    |name| format!("Unlocked OS credential store collection `{name}`."),
                )
            }),
            ..base
        },
        UnlockOutcome::Dismissed { collection } => CredentialsOutcome {
            operation: "unlock".into(),
            ok: false,
            locked_collection: collection.clone().or(base.locked_collection),
            unlocked: Some(false),
            already_unlocked: Some(false),
            collection: collection.clone(),
            code: Some("unlock_dismissed".into()),
            message: Some(format!(
                "Unlock prompt was dismissed; {}.",
                locked_unlock_hint(collection.as_deref())
            )),
            ..base
        },
        UnlockOutcome::TimedOut { collection } => CredentialsOutcome {
            operation: "unlock".into(),
            ok: false,
            locked_collection: collection.clone().or(base.locked_collection),
            unlocked: Some(false),
            already_unlocked: Some(false),
            collection: collection.clone(),
            code: Some("unlock_timeout".into()),
            message: Some(format!(
                "Unlock prompt timed out before completion; {}.",
                locked_unlock_hint(collection.as_deref())
            )),
            ..base
        },
        UnlockOutcome::Unsupported => CredentialsOutcome {
            operation: "unlock".into(),
            ok: false,
            can_unlock: false,
            unlock_in_progress: None,
            unlocked: Some(false),
            already_unlocked: None,
            collection: None,
            code: Some("unlock_unsupported".into()),
            message: Some(
                "Programmatic credential store unlock is only supported on Linux Secret Service; unlock the OS keychain directly on this computer."
                    .into(),
            ),
            ..base
        },
        UnlockOutcome::Unavailable(error) => CredentialsOutcome {
            operation: "unlock".into(),
            ok: false,
            unlock_in_progress: None,
            unlocked: Some(false),
            already_unlocked: None,
            collection: None,
            code: Some("store_unavailable".into()),
            message: Some(format!("OS credential store could not be unlocked: {error}")),
            ..base
        },
    }
}

fn direct_status(
    remote: &RemoteBrowserConfig,
    session: &SessionCredentialStore,
    env_store: &EnvironmentCredentialStore,
    provider_filter: Option<&str>,
) -> CredentialsOutcome {
    let opened = KeyringCredentialStore::open();
    let locked_collection = opened
        .as_ref()
        .ok()
        .and_then(RemoteCredentialStore::locked_collection)
        .or_else(KeyringCredentialStore::platform_locked_collection);
    let stores = CredentialStores {
        session,
        os_keychain: opened
            .as_ref()
            .ok()
            .map(|store| -> &dyn RemoteCredentialStore { store }),
        environment: Some(env_store),
    };
    let providers = collect_provider_statuses(remote, provider_filter, |profile| readiness(profile, &stores));
    let any_locked = locked_collection.is_some()
        || providers
            .iter()
            .any(|p| p.references.iter().any(|r| r.state == "locked"));
    let store_state = if any_locked {
        "locked"
    } else if opened.is_ok() {
        "available"
    } else {
        "unavailable"
    };
    let message = (store_state == "locked").then(|| locked_unlock_hint(locked_collection.as_deref()));
    CredentialsOutcome {
        operation: "status".into(),
        ok: true,
        live_host_notified: false,
        store_state: store_state.into(),
        locked_collection,
        can_unlock: KeyringCredentialStore::supports_platform_unlock(),
        unlock_in_progress: None,
        unlocked: None,
        already_unlocked: None,
        collection: None,
        providers,
        code: None,
        message,
    }
}

fn workbench_store_state(workbench: &CredentialWorkbench, providers: &[ProviderCredentialStatus]) -> &'static str {
    let any_provider_locked = providers
        .iter()
        .any(|p| p.references.iter().any(|r| r.state == "locked"));
    if workbench.is_store_locked() || any_provider_locked {
        return "locked";
    }
    match workbench.keychain_state() {
        KeychainState::Opening => "opening",
        KeychainState::Available => "available",
        KeychainState::Unavailable(_) => "unavailable",
    }
}

fn collect_provider_statuses(
    remote: &RemoteBrowserConfig,
    provider_filter: Option<&str>,
    mut probe: impl FnMut(&RemoteProviderProfile) -> Vec<CredentialReadiness>,
) -> Vec<ProviderCredentialStatus> {
    remote
        .providers
        .iter()
        .filter(|(name, _)| provider_filter.is_none_or(|wanted| wanted == name.as_str()))
        .map(|(name, profile)| {
            let entries = probe(profile);
            let ready = entries.iter().all(|entry| entry.state == CredentialState::Present);
            let references = entries
                .into_iter()
                .map(|entry| ReferenceCredentialStatus {
                    reference: entry.reference.as_str().to_string(),
                    store: store_kind_str(entry.store).to_string(),
                    state: credential_state_str(entry.state).to_string(),
                })
                .collect();
            ProviderCredentialStatus {
                provider: name.clone(),
                ready,
                references,
            }
        })
        .collect()
}

const fn store_kind_str(kind: CredentialStoreKind) -> &'static str {
    match kind {
        CredentialStoreKind::Session => "session",
        CredentialStoreKind::OsKeychain => "os_keychain",
        CredentialStoreKind::Environment => "environment",
    }
}

const fn credential_state_str(state: CredentialState) -> &'static str {
    match state {
        CredentialState::Present => "present",
        CredentialState::Missing => "missing",
        CredentialState::Locked => "locked",
        CredentialState::StoreUnavailable => "store_unavailable",
        CredentialState::Checking => "checking",
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Request {
    pub request_id: String,
    pub actor: String,
    pub host_instance: String,
    pub deadline_at_millis: i64,
    pub operation: CredentialsOperation,
}

impl Request {
    /// Whether this request's deadline has passed at `now_millis`.
    #[must_use]
    pub const fn is_expired(&self, now_millis: i64) -> bool {
        self.deadline_at_millis < now_millis
    }

    /// Bounded unlock wait constrained by both caller bounds and this request's remaining deadline.
    #[must_use]
    pub fn bounded_unlock_wait(&self, now_millis: i64, timeout_millis: Option<u64>) -> Duration {
        let remaining_millis =
            u64::try_from(self.deadline_at_millis.saturating_sub(now_millis).max(1_000)).unwrap_or(1_000);
        bounded_unlock_timeout(timeout_millis).min(Duration::from_millis(remaining_millis))
    }
}

#[derive(Deserialize, Serialize)]
struct ResultEnvelope {
    actor: String,
    host_instance: String,
    outcome: CredentialsOutcome,
}

fn directory(root: &Path) -> PathBuf {
    root.join("runtime/browser-credentials-requests")
}

fn path(root: &Path, id: &str, kind: &str) -> PathBuf {
    directory(root).join(format!("{}.{kind}.json", safe_local_id(id)))
}

fn mismatch() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "browser_credentials request identity mismatch",
    )
}

/// Queue a bounded request against the default runtime root.
///
/// # Errors
/// Rejects invalid identities, malformed operations, full queues, and I/O errors.
pub fn enqueue(identity: AgentIdentity<'_>, operation: CredentialsOperation, timeout: Duration) -> io::Result<Request> {
    enqueue_at(&default_root(), identity, operation, timeout)
}

/// Same as [`enqueue`], against an explicit runtime root.
///
/// # Errors
/// Rejects invalid identities, malformed operations, full queues, and I/O errors.
pub fn enqueue_at(
    root: &Path,
    identity: AgentIdentity<'_>,
    operation: CredentialsOperation,
    timeout: Duration,
) -> io::Result<Request> {
    validate_actor(identity.actor)?;
    operation
        .validate()
        .map_err(|reason| io::Error::new(io::ErrorKind::InvalidInput, reason))?;
    let host = identity
        .host_instance
        .filter(|host| valid_host_instance(host))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "browser_credentials requires a valid Horizon host instance",
            )
        })?;
    let dir = directory(root);
    std::fs::create_dir_all(&dir)?;
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    prune_at(&dir)?;
    if request_count(&dir)? >= MAX_PENDING_REQUESTS {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "browser_credentials request queue is full",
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
/// Returns coordination I/O errors or an identity mismatch.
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

fn waiting(root: &Path, host: &str) -> io::Result<Vec<(PathBuf, Request)>> {
    let mut requests = Vec::new();
    for entry in std::fs::read_dir(directory(root))? {
        let file = entry?.path();
        if !file.to_string_lossy().ends_with(".request.json") {
            continue;
        }
        let Ok(Some(request)) = read_json::<Request>(&file) else {
            continue;
        };
        if request.host_instance == host && file == path(root, &request.request_id, "request") {
            requests.push((file, request));
        }
    }
    Ok(requests)
}

/// Whether a request waits for `host` in `root` without claiming it.
///
/// # Errors
/// Returns coordination I/O errors.
pub fn has_pending_at(root: &Path, host: &str) -> io::Result<bool> {
    let dir = directory(root);
    if !dir.exists() {
        return Ok(false);
    }
    let _lock = ManifestLock::acquire(&queue_lock_path(&dir))?;
    Ok(!waiting(root, host)?.is_empty())
}

/// Atomically claim requests addressed to `host`, oldest deadline first.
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
    for (file, request) in waiting(root, host)? {
        std::fs::remove_file(file)?;
        requests.push(request);
    }
    requests.sort_by_key(|request| request.deadline_at_millis);
    Ok(requests)
}

/// Publish the host's answer for `request`.
///
/// # Errors
/// Returns storage failures.
pub fn complete_at(root: &Path, request: &Request, outcome: CredentialsOutcome) -> io::Result<()> {
    write_private_json(
        &path(root, &request.request_id, "result"),
        &ResultEnvelope {
            actor: request.actor.clone(),
            host_instance: request.host_instance.clone(),
            outcome,
        },
    )
}

/// Consume an answer addressed to the exact requesting actor and host.
///
/// # Errors
/// Returns storage failures or an identity mismatch.
pub fn take_result_at(root: &Path, request: &Request) -> io::Result<Option<CredentialsOutcome>> {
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

/// Default runtime root used by the credentials queue.
#[must_use]
pub fn default_root() -> PathBuf {
    BrowserRuntimePaths::resolve().root().to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn request_reaches_only_its_host_and_answer_only_its_caller() {
        let root = tempfile::tempdir().expect("root");
        assert!(!has_pending_at(root.path(), HOST).expect("empty"));
        let identity = AgentIdentity::new("horizon:agent", Some(HOST));
        let request = enqueue_at(
            root.path(),
            identity,
            CredentialsOperation::Status { provider: None },
            Duration::from_secs(10),
        )
        .expect("queued");
        assert!(has_pending_at(root.path(), HOST).expect("pending"));
        assert!(!has_pending_at(root.path(), "fedcba9876543210fedcba9876543210").expect("other host"));
        assert_eq!(
            claim_at(root.path(), "fedcba9876543210fedcba9876543210").expect("other host"),
            Vec::new()
        );
        let claimed = claim_at(root.path(), HOST).expect("claim");
        assert_eq!(claimed, vec![request.clone()]);
        assert!(!has_pending_at(root.path(), HOST).expect("claimed"));
        assert_eq!(claim_at(root.path(), HOST).expect("claimed once"), Vec::new());

        let outcome = CredentialsOutcome {
            operation: "status".into(),
            ok: true,
            live_host_notified: true,
            store_state: "locked".into(),
            locked_collection: Some("login".into()),
            can_unlock: true,
            ..CredentialsOutcome::default()
        };
        complete_at(root.path(), &request, outcome.clone()).expect("complete");
        let mut stranger = request.clone();
        stranger.actor = "horizon:other".into();
        assert!(take_result_at(root.path(), &stranger).is_err());
        let read = take_result_at(root.path(), &request).expect("read").expect("answer");
        assert_eq!(read, outcome);
        assert!(take_result_at(root.path(), &request).expect("taken once").is_none());
    }

    #[test]
    fn rejects_unknown_fields_and_invalid_provider_names() {
        let bad_json: Result<CredentialsOperation, _> = serde_json::from_value(serde_json::json!({
            "operation": "unlock",
            "password": "secret"
        }));
        assert!(bad_json.is_err(), "unknown fields must be rejected");
        assert!(
            CredentialsOperation::Status {
                provider: Some("   ".into())
            }
            .validate()
            .is_err()
        );
        assert!(
            CredentialsOperation::Status {
                provider: Some("bad\nname".into())
            }
            .validate()
            .is_err()
        );
    }
}

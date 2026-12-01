//! Named secrets: user-configured secret values stored locally and injected as
//! environment variables into local agent panels only.
//!
//! Secret names live in [`SecretsConfig`] inside `settings.sqlite` (and in YAML
//! exports when non-empty), never secret values. Secret values live in
//! `<horizon_home>/secrets/secrets.sqlite` (`0700` directory, `0600` regular
//! file, symlinks and open permissions refused on Unix) under the row id
//! `named/<NAME>`.
//!
//! Where a secret value goes, and where it never goes:
//!
//! - It becomes one environment variable of a local agent panel started by this
//!   process (`kind.is_agent() && ssh_connection.is_none() && machine.is_none()`).
//! - Plain `Shell`, `Command`, `Ssh`, `Browser`, `Device`, and remote machine
//!   `tmux` panels receive none.
//! - No `tracing` event, `Debug` implementation, `NamedSecretError`, panel
//!   title, saved session (`runtime.yaml` / `runtime.sqlite`), settings store,
//!   or `--export-config` output ever contains a secret value.
//!
//! [`docs/review/trust-boundaries/named-secrets.md`](../../../docs/review/trust-boundaries/named-secrets.md)
//! documents the trust boundary, guarantees, and non-goals of this module.

mod fs_guard;
mod store;
#[cfg(test)]
mod tests;
mod vault;
mod workbench;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, PoisonError, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub use store::{
    NAMED_PREFIX, SECRETS_DIR_NAME, SECRETS_FILE_NAME, SECRETS_SCHEMA_VERSION, SecretStore, secrets_dir, secrets_path,
};
pub use vault::NamedSecretVault;
pub use workbench::NamedSecretWorkbench;

/// Maximum number of named secrets kept on one computer.
pub const MAX_NAMED_SECRETS: usize = 64;

/// Maximum length of a secret name, in ASCII characters.
pub const MAX_NAME_CHARS: usize = 64;

/// Maximum size of one secret value, in bytes (16 KiB).
pub const MAX_VALUE_BYTES: usize = 16 * 1024;

/// Maximum wait on a startup worker thread for the initial secret store read
/// before restoring local agent panels without secrets.
pub const PUBLISH_BOUND: Duration = Duration::from_secs(2);

/// Environment variable names owned by Horizon, the shell, toolchains, or the
/// operating system. Named secrets with these exact names are refused.
pub const RESERVED_NAMES: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "LANG",
    "IFS",
    "ENV",
    "BASH_ENV",
    "ZDOTDIR",
    "CDPATH",
    "PROMPT_COMMAND",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "TMPDIR",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "RUSTFLAGS",
    "NODE_OPTIONS",
    "PYTHONSTARTUP",
    "PYTHONPATH",
    "PERL5OPT",
    "RUBYOPT",
    "GIT_SSH_COMMAND",
    "GIT_ASKPASS",
    "SUDO_ASKPASS",
];

/// Environment variable prefixes owned by Horizon, dynamic linkers, SSH,
/// agents, or desktop session buses. Named secrets starting with any of these
/// prefixes are refused.
pub const RESERVED_PREFIXES: &[&str] = &[
    "LD_",
    "DYLD_",
    "SSH_",
    "HORIZON",
    "CLAUDE",
    "CODEX",
    "ANTHROPIC",
    "OPENAI",
    "XDG_",
    "DBUS_",
    "CARGO_BUILD_RUSTC",
    "BASH_FUNC_",
];

/// Validated environment variable name for one named secret.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SecretName(String);

impl SecretName {
    /// Parse `text` as a named-secret environment variable identifier.
    ///
    /// # Errors
    ///
    /// Refuses empty strings, names longer than [`MAX_NAME_CHARS`], names not
    /// matching `[A-Z][A-Z0-9_]*`, and names matching [`is_reserved`].
    pub fn parse(text: &str) -> Result<Self, NamedSecretError> {
        if text.is_empty()
            || text.len() > MAX_NAME_CHARS
            || !text.as_bytes()[0].is_ascii_uppercase()
            || !text
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        {
            return Err(NamedSecretError::InvalidName);
        }
        if is_reserved(text) {
            return Err(NamedSecretError::ReservedName { name: text.to_owned() });
        }
        Ok(Self(text.to_owned()))
    }

    /// Validated environment variable name slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SecretName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl fmt::Debug for SecretName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("SecretName").field(&self.0).finish()
    }
}

/// Whether `name` is reserved by Horizon, an agent runtime, or the operating system.
#[must_use]
pub fn is_reserved(name: &str) -> bool {
    RESERVED_NAMES.contains(&name) || RESERVED_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// Validate one secret value before storing or publishing it.
///
/// # Errors
///
/// Refuses empty values, values above [`MAX_VALUE_BYTES`], values containing
/// NUL or CR/LF bytes, and non-UTF-8 byte sequences.
pub fn check_value(name: &SecretName, bytes: &[u8]) -> Result<(), NamedSecretError> {
    if bytes.is_empty() || bytes.len() > MAX_VALUE_BYTES {
        return Err(NamedSecretError::InvalidValue { name: name.to_string() });
    }
    if bytes.iter().any(|byte| matches!(byte, b'\0' | b'\n' | b'\r')) || std::str::from_utf8(bytes).is_err() {
        return Err(NamedSecretError::ValueNotText { name: name.to_string() });
    }
    Ok(())
}

/// Typed refusal from secret-name validation, value validation, or the local secret store.
///
/// Error messages name the secret identifier or rule and never include secret values.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum NamedSecretError {
    #[error("Secret names must be 1 to {MAX_NAME_CHARS} characters of A-Z, 0-9, and _, starting with A-Z")]
    InvalidName,
    #[error("The name {name} is reserved by Horizon or the system and cannot be used for a named secret")]
    ReservedName { name: String },
    #[error("The value of {name} is empty or larger than {MAX_VALUE_BYTES} bytes")]
    InvalidValue { name: String },
    #[error("The value of {name} contains a NUL byte or line break, or is not valid UTF-8 text")]
    ValueNotText { name: String },
    #[error("{reason}")]
    Unavailable { reason: String },
}

impl NamedSecretError {
    /// Stable machine-readable error code for structured logs.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidName => "invalid_secret_name",
            Self::ReservedName { .. } => "reserved_secret_name",
            Self::InvalidValue { .. } => "invalid_secret_value",
            Self::ValueNotText { .. } => "secret_value_not_text",
            Self::Unavailable { .. } => "secret_store_unavailable",
        }
    }
}

/// Presence state of one named secret on this computer for the Settings UI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NamedSecretState {
    /// A value is stored locally and injected into newly started local agent panels.
    Present,
    /// The name is configured, but no value is stored on this computer.
    NoValue,
    /// The local secrets file could not be verified or read.
    Unavailable,
    /// A worker operation is reading or updating this secret.
    Checking,
}

impl NamedSecretState {
    /// Human-readable status text shown beside a secret name in Settings.
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Self::Present => "Stored on this computer",
            Self::NoValue => "No value on this computer",
            Self::Unavailable => "The secrets file of this computer cannot be read",
            Self::Checking => "Checking this computer",
        }
    }
}

/// The `secrets` section of [`crate::Config`]: configured secret names only, never values.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SecretsConfig {
    /// Configured secret names in user-chosen order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
}

impl SecretsConfig {
    /// Whether no named secrets are configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// Validate that every configured name is legal, unique, and within [`MAX_NAMED_SECRETS`].
    ///
    /// # Errors
    ///
    /// Returns a human-readable configuration error naming the offending entry.
    pub fn validate(&self) -> Result<(), String> {
        if self.names.len() > MAX_NAMED_SECRETS {
            return Err(format!(
                "secrets.names holds {} names, and Horizon keeps at most {MAX_NAMED_SECRETS}",
                self.names.len()
            ));
        }
        let mut seen = BTreeSet::new();
        for name in &self.names {
            let parsed = SecretName::parse(name).map_err(|error| format!("secrets.names: {error}"))?;
            if !seen.insert(parsed.clone()) {
                return Err(format!("secrets.names lists {parsed} more than once"));
            }
        }
        Ok(())
    }

    /// Validated, deduplicated secret names in sorted order, capped at [`MAX_NAMED_SECRETS`].
    #[must_use]
    pub fn secret_names(&self) -> Vec<SecretName> {
        let mut names: Vec<SecretName> = self
            .names
            .iter()
            .filter_map(|name| SecretName::parse(name).ok())
            .collect();
        names.sort();
        names.dedup();
        names.truncate(MAX_NAMED_SECRETS);
        names
    }
}

// -- Process-published environment snapshot for local agent panel launches --

static PUBLISHED: RwLock<BTreeMap<SecretName, Zeroizing<String>>> = RwLock::new(BTreeMap::new());
static LATE_NOTICE_PENDING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Default)]
struct SnapshotState {
    due: bool,
    published: bool,
}

static SNAPSHOT: Mutex<SnapshotState> = Mutex::new(SnapshotState {
    due: false,
    published: false,
});
static SNAPSHOT_CV: Condvar = Condvar::new();

fn snapshot_guard() -> std::sync::MutexGuard<'static, SnapshotState> {
    SNAPSHOT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Announce that a startup worker is reading the secret store so startup
/// session bootstrap waits up to [`PUBLISH_BOUND`] before spawning restored
/// local agent panels.
pub fn expect_a_publish() {
    LATE_NOTICE_PENDING.store(false, Ordering::Release);
    let mut state = snapshot_guard();
    state.due = true;
    state.published = false;
}

/// Whether an announced initial secret read is still waiting to publish.
#[must_use]
pub fn publish_is_due() -> bool {
    let state = snapshot_guard();
    state.due && !state.published
}

/// Replace all published secret values in memory from a worker thread.
pub fn publish(values: BTreeMap<SecretName, Zeroizing<String>>) {
    *PUBLISHED.write().unwrap_or_else(PoisonError::into_inner) = values;
    LATE_NOTICE_PENDING.store(false, Ordering::Release);
    let mut state = snapshot_guard();
    if state.due {
        state.published = true;
    }
    drop(state);
    SNAPSHOT_CV.notify_all();
}

/// Wait on a worker thread until [`publish`] answers the startup read or
/// `bound` elapses. Returns `false` if the wait timed out.
#[must_use]
pub fn wait_until_published(bound: Duration) -> bool {
    let state = snapshot_guard();
    if !state.due || state.published {
        return true;
    }
    let (state, _) = SNAPSHOT_CV
        .wait_timeout_while(state, bound, |state| state.due && !state.published)
        .unwrap_or_else(PoisonError::into_inner);
    let ready = !state.due || state.published;
    if !ready {
        LATE_NOTICE_PENDING.store(true, Ordering::Release);
    }
    ready
}

/// Whether the most recent startup wait timed out before secrets were published.
#[must_use]
pub fn publish_timed_out() -> bool {
    LATE_NOTICE_PENDING.load(Ordering::Acquire)
}

pub(crate) fn set_published(name: SecretName, value: Zeroizing<String>) {
    PUBLISHED
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(name, value);
}

pub(crate) fn remove_published(name: &SecretName) {
    PUBLISHED.write().unwrap_or_else(PoisonError::into_inner).remove(name);
}

/// Names currently holding a published secret value in memory.
#[must_use]
pub fn published_names() -> Vec<SecretName> {
    PUBLISHED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .keys()
        .cloned()
        .collect()
}

/// Copy published named secrets into `environment` for a local agent panel.
pub fn apply<S: std::hash::BuildHasher>(environment: &mut HashMap<String, String, S>) {
    for (name, value) in PUBLISHED.read().unwrap_or_else(PoisonError::into_inner).iter() {
        environment.insert(name.as_str().to_owned(), value.as_str().to_owned());
    }
}

#[cfg(test)]
pub(crate) fn clear_published() {
    publish(BTreeMap::new());
    LATE_NOTICE_PENDING.store(false, Ordering::Release);
    let mut state = snapshot_guard();
    state.due = false;
    state.published = false;
}

#[cfg(test)]
pub(crate) struct ExclusivePublished {
    _guard: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl Drop for ExclusivePublished {
    fn drop(&mut self) {
        clear_published();
    }
}

#[cfg(test)]
pub(crate) fn exclusive_published() -> ExclusivePublished {
    static LOCK: Mutex<()> = Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    clear_published();
    ExclusivePublished { _guard: guard }
}

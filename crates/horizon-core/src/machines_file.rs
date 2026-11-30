//! Validated reader and atomic writer for `<horizon_home>/machines.json` and
//! shared SSH/tmux token validators for remote machine panels.
//!
//! `machines.json` is an optional user-owned (`0600`) JSON file under the
//! Horizon home listing rented or registered Linux machines. Every field is
//! untrusted local file or MCP input and is checked before it can reach disk,
//! an `ssh` argument vector, or a remote `tmux` command string.

mod io;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::ssh::SshConnection;

use self::io::{MachinesFileLock, read_private_machines_bytes, write_private_machines_bytes};

/// Maximum size in bytes accepted for `machines.json`.
pub const MAX_MACHINES_FILE_BYTES: u64 = 64 * 1024;
/// Maximum number of machines accepted from `machines.json`.
pub const MAX_REGISTERED_MACHINES: usize = 64;
/// Maximum character length of a machine name or `tmux` session name.
pub const MAX_MACHINE_NAME_CHARS: usize = 64;
/// Maximum character length of an SSH host token.
pub const MAX_HOST_CHARS: usize = 253;
/// Maximum character length of an SSH user token.
pub const MAX_USER_CHARS: usize = 64;
/// Maximum character length of a local key/known-hosts path or remote folder.
pub const MAX_PATH_CHARS: usize = 512;
/// Maximum character length of a display fact (`provider`, `size`, `place`, `price_per_hour`).
pub const MAX_FACT_CHARS: usize = 64;

/// A validated machine entry stored in `<horizon_home>/machines.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegisteredMachine {
    pub name: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_hosts_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_per_hour: Option<String>,
}

/// Display metadata carried by a registered machine from `machines.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MachineFacts {
    pub provider: Option<String>,
    pub size: Option<String>,
    pub place: Option<String>,
    pub price_per_hour: Option<String>,
}

impl MachineFacts {
    /// Secondary display line for a sidebar machine row: `size · place` when
    /// present, otherwise `provider`, otherwise `fallback_host`.
    #[must_use]
    pub fn second_line(&self, fallback_host: &str) -> String {
        match (self.size.as_deref(), self.place.as_deref()) {
            (Some(size), Some(place)) => format!("{size} \u{00b7} {place}"),
            (Some(size), None) => size.to_owned(),
            (None, Some(place)) => place.to_owned(),
            (None, None) => self.provider.clone().unwrap_or_else(|| fallback_host.to_owned()),
        }
    }

    /// Hourly price label formatted with a `/h` suffix when absent.
    #[must_use]
    pub fn price_label(&self) -> Option<String> {
        self.price_per_hour.as_deref().map(format_price_per_hour)
    }
}

/// Format an hourly price fact without duplicating an existing `/h` or `/hr` suffix.
#[must_use]
pub fn format_price_per_hour(price: &str) -> String {
    if price.ends_with("/h") || price.ends_with("/hr") {
        price.to_owned()
    } else {
        format!("{price}/h")
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum MachinesFileEnvelope {
    List(Vec<RegisteredMachine>),
    Object(MachinesObjectEnvelope),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MachinesObjectEnvelope {
    machines: Vec<RegisteredMachine>,
}

impl RegisteredMachine {
    /// Build the base `SshConnection` for this registered machine, pinning
    /// `IdentitiesOnly=yes`, `IdentityAgent=none`, and `UserKnownHostsFile`
    /// when per-machine key paths are configured.
    #[must_use]
    pub fn to_ssh_connection(&self, home_dir: Option<&Path>) -> SshConnection {
        let mut extra_args = Vec::new();
        if self.identity_file.is_some() {
            extra_args.extend([
                "-o".to_string(),
                "IdentitiesOnly=yes".to_string(),
                "-o".to_string(),
                "IdentityAgent=none".to_string(),
            ]);
        }
        if let Some(known_hosts) = self.known_hosts_file.as_deref() {
            let expanded = expand_path_with_home(known_hosts, home_dir);
            extra_args.extend(["-o".to_string(), format!("UserKnownHostsFile={expanded}")]);
        }
        SshConnection {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            identity_file: self
                .identity_file
                .as_deref()
                .map(|path| expand_path_with_home(path, home_dir)),
            proxy_jump: None,
            remote_command: None,
            extra_args,
        }
    }

    /// Structured display facts for the sidebar `Machines` section.
    #[must_use]
    pub fn facts(&self) -> MachineFacts {
        MachineFacts {
            provider: self.provider.clone(),
            size: self.size.clone(),
            place: self.place.clone(),
            price_per_hour: self.price_per_hour.clone(),
        }
    }

    /// Readable metadata tags displayed and searched in the Remote Hosts overlay.
    #[must_use]
    pub fn display_tags(&self) -> Vec<String> {
        let mut tags = Vec::new();
        for value in [&self.provider, &self.size, &self.place] {
            if let Some(text) = value.as_deref() {
                tags.push(text.to_string());
            }
        }
        if let Some(price) = self.price_per_hour.as_deref() {
            tags.push(format_price_per_hour(price));
        }
        tags
    }
}

/// Load and strictly validate `<horizon_home>/machines.json`.
///
/// A missing file returns `Ok(Vec::new())`. On Unix, the file is opened with
/// `O_NOFOLLOW`, verified via `fstat` as a regular file owned by the current
/// effective UID with no group/other permission bits (`0600`), and bounded to
/// [`MAX_MACHINES_FILE_BYTES`].
///
/// # Errors
///
/// Returns an error if the parent or file is a symlink, not private, too large,
/// invalid JSON, exceeds [`MAX_REGISTERED_MACHINES`], or has any invalid field.
pub fn load_registered_machines(path: &Path) -> Result<Vec<RegisteredMachine>> {
    let Some(bytes) = read_private_machines_bytes(path)? else {
        return Ok(Vec::new());
    };
    parse_registered_machines(&bytes)
}

/// Parse and validate `machines.json` bytes directly.
///
/// # Errors
///
/// Returns an error if the JSON is malformed, contains unknown fields, exceeds
/// [`MAX_REGISTERED_MACHINES`], has duplicate machine names, or fails field
/// validation.
pub fn parse_registered_machines(bytes: &[u8]) -> Result<Vec<RegisteredMachine>> {
    if bytes.len() as u64 > MAX_MACHINES_FILE_BYTES {
        return Err(Error::State(format!(
            "machines.json exceeds maximum size of {MAX_MACHINES_FILE_BYTES} bytes"
        )));
    }
    let envelope: MachinesFileEnvelope =
        serde_json::from_slice(bytes).map_err(|error| Error::State(format!("invalid machines.json: {error}")))?;
    let raw_list = match envelope {
        MachinesFileEnvelope::List(items) => items,
        MachinesFileEnvelope::Object(wrapper) => wrapper.machines,
    };
    validate_registered_machines(&raw_list)
}

/// Validate a single [`RegisteredMachine`] against every field validator.
///
/// # Errors
///
/// Returns `Error::State` when any field fails validation.
pub fn validate_registered_machine(machine: &RegisteredMachine) -> Result<RegisteredMachine> {
    let name = validate_machine_name(&machine.name)?;
    let host = validate_ssh_host(&machine.host)?;
    let user = machine.user.as_deref().map(validate_ssh_user).transpose()?;
    if machine.port == Some(0) {
        return Err(Error::State(format!("machine '{name}' has invalid port 0")));
    }
    let identity_file = machine
        .identity_file
        .as_deref()
        .map(|value| validate_local_ssh_path(value, "identity_file"))
        .transpose()?;
    let known_hosts_file = machine
        .known_hosts_file
        .as_deref()
        .map(|value| validate_local_ssh_path(value, "known_hosts_file"))
        .transpose()?;
    let folder = machine.folder.as_deref().map(validate_remote_folder).transpose()?;
    let provider = machine
        .provider
        .as_deref()
        .map(|value| validate_fact(value, "provider"))
        .transpose()?;
    let size = machine
        .size
        .as_deref()
        .map(|value| validate_fact(value, "size"))
        .transpose()?;
    let place = machine
        .place
        .as_deref()
        .map(|value| validate_fact(value, "place"))
        .transpose()?;
    let price_per_hour = machine
        .price_per_hour
        .as_deref()
        .map(|value| validate_fact(value, "price_per_hour"))
        .transpose()?;

    Ok(RegisteredMachine {
        name,
        host,
        user,
        port: machine.port,
        identity_file,
        known_hosts_file,
        folder,
        provider,
        size,
        place,
        price_per_hour,
    })
}

/// Validate a list of registered machines, enforcing [`MAX_REGISTERED_MACHINES`]
/// and case-insensitive unique machine names.
///
/// # Errors
///
/// Returns `Error::State` if the list exceeds [`MAX_REGISTERED_MACHINES`],
/// contains duplicate names, or has any invalid machine field.
pub fn validate_registered_machines(machines: &[RegisteredMachine]) -> Result<Vec<RegisteredMachine>> {
    if machines.len() > MAX_REGISTERED_MACHINES {
        return Err(Error::State(format!(
            "machines.json lists {} machines (maximum {MAX_REGISTERED_MACHINES})",
            machines.len()
        )));
    }
    let mut seen_names = HashSet::with_capacity(machines.len());
    let mut validated = Vec::with_capacity(machines.len());
    for raw in machines {
        let machine = validate_registered_machine(raw)?;
        let key = machine.name.to_ascii_lowercase();
        if !seen_names.insert(key) {
            return Err(Error::State(format!(
                "duplicate machine name '{}' in machines.json",
                machine.name
            )));
        }
        validated.push(machine);
    }
    Ok(validated)
}

/// Atomically save a validated list of registered machines to `path`.
///
/// Enforces every field validator, [`MAX_REGISTERED_MACHINES`],
/// [`MAX_MACHINES_FILE_BYTES`], symlink refusal, private `0600` temp-file
/// creation, `sync_all`, file locking, and atomic rename.
///
/// # Errors
///
/// Returns an error if validation fails, the serialized JSON exceeds
/// [`MAX_MACHINES_FILE_BYTES`], a symlink or non-private file is encountered,
/// or disk I/O fails.
pub fn save_registered_machines(path: &Path, machines: &[RegisteredMachine]) -> Result<()> {
    let encoded = encode_registered_machines(machines)?;
    let _lock = MachinesFileLock::acquire(path, true)?;
    write_private_machines_bytes(path, &encoded)
}

/// Atomically insert or update `machine` in `path`, returning the full
/// validated list after saving.
///
/// Matching is case-insensitive on `machine.name`; an existing match is
/// replaced in place.
///
/// # Errors
///
/// Returns an error if `machine` or an existing file fails validation, the list
/// would exceed [`MAX_REGISTERED_MACHINES`] or [`MAX_MACHINES_FILE_BYTES`], or
/// private file invariants or I/O fail.
pub fn upsert_registered_machine(path: &Path, machine: RegisteredMachine) -> Result<Vec<RegisteredMachine>> {
    let machine = validate_owned_registered_machine(machine)?;
    let _lock = MachinesFileLock::acquire(path, true)?;
    let mut machines = load_registered_machines(path)?;
    if let Some(existing) = machines
        .iter_mut()
        .find(|existing| existing.name.eq_ignore_ascii_case(&machine.name))
    {
        *existing = machine;
    } else {
        if machines.len() >= MAX_REGISTERED_MACHINES {
            return Err(Error::State(format!(
                "machines.json already has {MAX_REGISTERED_MACHINES} machines (maximum {MAX_REGISTERED_MACHINES})"
            )));
        }
        machines.push(machine);
    }
    let encoded = encode_registered_machines(&machines)?;
    write_private_machines_bytes(path, &encoded)?;
    Ok(machines)
}

fn validate_owned_registered_machine(mut machine: RegisteredMachine) -> Result<RegisteredMachine> {
    let _ = validate_machine_name(&machine.name)?;
    let _ = validate_ssh_host(&machine.host)?;
    if let Some(user) = machine.user.as_deref() {
        let _ = validate_ssh_user(user)?;
    }
    if machine.port == Some(0) {
        return Err(Error::State(format!("machine '{}' has invalid port 0", machine.name)));
    }
    if let Some(identity_file) = machine.identity_file.as_deref() {
        let _ = validate_local_ssh_path(identity_file, "identity_file")?;
    }
    if let Some(known_hosts_file) = machine.known_hosts_file.as_deref() {
        let _ = validate_local_ssh_path(known_hosts_file, "known_hosts_file")?;
    }
    if let Some(folder) = machine.folder.as_deref() {
        let _ = validate_remote_folder(folder)?;
    }
    machine.provider = machine
        .provider
        .as_deref()
        .map(|value| validate_fact(value, "provider"))
        .transpose()?;
    machine.size = machine
        .size
        .as_deref()
        .map(|value| validate_fact(value, "size"))
        .transpose()?;
    machine.place = machine
        .place
        .as_deref()
        .map(|value| validate_fact(value, "place"))
        .transpose()?;
    machine.price_per_hour = machine
        .price_per_hour
        .as_deref()
        .map(|value| validate_fact(value, "price_per_hour"))
        .transpose()?;
    Ok(machine)
}

/// Atomically remove the machine named `name` (case-insensitive) from `path`,
/// returning `(removed, remaining_machines)`.
///
/// A missing file returns `Ok((false, Vec::new()))` without creating a file.
///
/// # Errors
///
/// Returns an error if `name` is invalid or if an existing file violates
/// privacy, symlink, or JSON validation rules.
pub fn remove_registered_machine(path: &Path, name: &str) -> Result<(bool, Vec<RegisteredMachine>)> {
    let checked_name = validate_machine_name(name)?;
    let Some(_lock) = MachinesFileLock::acquire(path, false)? else {
        return Ok((false, Vec::new()));
    };
    let Some(bytes) = read_private_machines_bytes(path)? else {
        return Ok((false, Vec::new()));
    };
    let mut machines = parse_registered_machines(&bytes)?;
    let before = machines.len();
    machines.retain(|existing| !existing.name.eq_ignore_ascii_case(&checked_name));
    let removed = machines.len() != before;
    if removed {
        let encoded = encode_registered_machines(&machines)?;
        write_private_machines_bytes(path, &encoded)?;
    }
    Ok((removed, machines))
}

fn encode_registered_machines(machines: &[RegisteredMachine]) -> Result<Vec<u8>> {
    let validated = validate_registered_machines(machines)?;
    let mut encoded = serde_json::to_vec_pretty(&validated)
        .map_err(|error| Error::State(format!("could not encode machines.json: {error}")))?;
    encoded.push(b'\n');
    if encoded.len() as u64 > MAX_MACHINES_FILE_BYTES {
        return Err(Error::State(format!(
            "machines.json exceeds maximum size of {MAX_MACHINES_FILE_BYTES} bytes"
        )));
    }
    Ok(encoded)
}

/// Validate a machine name (`[a-zA-Z0-9._-]+`, no leading `-` or `.`).
///
/// # Errors
///
/// Returns `Error::State` when `value` is empty, too long, starts with `-` or
/// `.`, or contains any character outside `[a-zA-Z0-9._-]`.
pub fn validate_machine_name(value: &str) -> Result<String> {
    let count = value.chars().count();
    if count == 0 || count > MAX_MACHINE_NAME_CHARS {
        return Err(Error::State(format!(
            "machine name must be 1..={MAX_MACHINE_NAME_CHARS} characters"
        )));
    }
    if value.starts_with('-') || value.starts_with('.') {
        return Err(Error::State(format!(
            "machine name '{value}' must not start with '-' or '.'"
        )));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(Error::State(format!(
            "machine name '{value}' may contain only ASCII letters, digits, '.', '-', and '_'"
        )));
    }
    Ok(value.to_string())
}

/// Validate an SSH host token against option, user, token, and shell injection.
///
/// # Errors
///
/// Returns `Error::State` when `value` is empty, exceeds [`MAX_HOST_CHARS`],
/// starts with `-`, or contains whitespace, control characters, `@`, `%`, or
/// characters outside DNS/IPv4/IPv6 host syntax.
pub fn validate_ssh_host(value: &str) -> Result<String> {
    let count = value.chars().count();
    if count == 0 || count > MAX_HOST_CHARS {
        return Err(Error::State(format!(
            "SSH host must be 1..={MAX_HOST_CHARS} characters"
        )));
    }
    if value.starts_with('-') {
        return Err(Error::State("SSH host must not start with '-'".into()));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b':' | b'[' | b']'))
    {
        return Err(Error::State(format!(
            "SSH host '{value}' contains unsupported characters"
        )));
    }
    Ok(value.to_string())
}

/// Validate an SSH username token.
///
/// # Errors
///
/// Returns `Error::State` when `value` is empty, exceeds [`MAX_USER_CHARS`],
/// starts with `-`, or contains whitespace, `@`, `%`, control characters, or
/// shell metacharacters.
pub fn validate_ssh_user(value: &str) -> Result<String> {
    let count = value.chars().count();
    if count == 0 || count > MAX_USER_CHARS {
        return Err(Error::State(format!(
            "SSH user must be 1..={MAX_USER_CHARS} characters"
        )));
    }
    if value.starts_with('-') {
        return Err(Error::State("SSH user must not start with '-'".into()));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(Error::State(format!(
            "SSH user '{value}' contains unsupported characters"
        )));
    }
    Ok(value.to_string())
}

/// Validate a local SSH file path (`identity_file` or `known_hosts_file`).
///
/// Requires an absolute POSIX path (`/…`) or home-relative path (`~/…`) with no
/// whitespace, quotes, `..` segments, NULs, or control characters so it is safe
/// both as `-i <path>` and inside `-o UserKnownHostsFile=<path>`.
///
/// # Errors
///
/// Returns `Error::State` when the path breaks any of these rules.
pub fn validate_local_ssh_path(value: &str, field: &str) -> Result<String> {
    let count = value.chars().count();
    if count == 0 || count > MAX_PATH_CHARS {
        return Err(Error::State(format!("{field} must be 1..={MAX_PATH_CHARS} characters")));
    }
    if !(value.starts_with('/') || value.starts_with("~/")) {
        return Err(Error::State(format!("{field} must start with '/' or '~/'")));
    }
    if value
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';' | '=' | '%'))
    {
        return Err(Error::State(format!(
            "{field} must not contain whitespace, control characters, quotes, or SSH option delimiters"
        )));
    }
    let body = value.strip_prefix("~/").unwrap_or(value);
    if body.split('/').any(|segment| segment == "..") {
        return Err(Error::State(format!("{field} must not contain '..' segments")));
    }
    Ok(value.to_string())
}

/// Validate a remote starting directory for `tmux new-session -c`.
///
/// # Errors
///
/// Returns `Error::State` when `value` is empty, exceeds [`MAX_PATH_CHARS`],
/// does not start with `/`, or contains control characters or NUL bytes.
pub fn validate_remote_folder(value: &str) -> Result<String> {
    let count = value.chars().count();
    if count == 0 || count > MAX_PATH_CHARS {
        return Err(Error::State(format!(
            "remote folder must be 1..={MAX_PATH_CHARS} characters"
        )));
    }
    if !value.starts_with('/') {
        return Err(Error::State(
            "remote folder must be an absolute path starting with '/'".into(),
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(Error::State("remote folder must not contain control characters".into()));
    }
    Ok(value.to_string())
}

/// Validate a `tmux` session name (`[a-z0-9_-]{1,64}`, no leading `-`).
///
/// # Errors
///
/// Returns `Error::State` when `value` is empty, exceeds
/// [`MAX_MACHINE_NAME_CHARS`], starts with `-`, or contains characters outside
/// `[a-z0-9_-]`.
pub fn validate_session_name(value: &str) -> Result<String> {
    let count = value.chars().count();
    if count == 0 || count > MAX_MACHINE_NAME_CHARS {
        return Err(Error::State(format!(
            "tmux session name must be 1..={MAX_MACHINE_NAME_CHARS} characters"
        )));
    }
    if value.starts_with('-') {
        return Err(Error::State("tmux session name must not start with '-'".into()));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_'))
    {
        return Err(Error::State(format!(
            "tmux session name '{value}' must match [a-z0-9_-]+"
        )));
    }
    Ok(value.to_string())
}

/// Validate a short display fact (`provider`, `size`, `place`, `price_per_hour`).
///
/// # Errors
///
/// Returns `Error::State` when the trimmed value is empty, exceeds
/// [`MAX_FACT_CHARS`], or contains control characters.
pub fn validate_fact(value: &str, field: &str) -> Result<String> {
    let trimmed = value.trim();
    let count = trimmed.chars().count();
    if count == 0 || count > MAX_FACT_CHARS {
        return Err(Error::State(format!(
            "{field} must be 1..={MAX_FACT_CHARS} non-whitespace characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(Error::State(format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

/// Quote a single word for a POSIX shell (`'…'`, escaping embedded `'` as `'\''`).
#[must_use]
pub fn posix_quote(word: &str) -> String {
    let mut out = String::with_capacity(word.len() + 2);
    out.push('\'');
    for ch in word.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn expand_path_with_home(path: &str, home_dir: Option<&Path>) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = home_dir {
            return home.join(rest).display().to_string();
        }
        if let Some(home) = std::env::var_os("HOME") {
            return std::path::PathBuf::from(home).join(rest).display().to_string();
        }
    }
    path.to_string()
}

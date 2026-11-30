//! Validated reader for `<horizon_home>/machines.json` and shared SSH/tmux
//! token validators for remote machine panels.
//!
//! `machines.json` is an optional user-owned (`0600`) JSON file under the
//! Horizon home listing rented or registered Linux machines. Every field is
//! untrusted local file input and is checked before it can reach an `ssh`
//! argument vector or a remote `tmux` command string.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::ssh::SshConnection;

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

/// A validated machine entry loaded from `<horizon_home>/machines.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RegisteredMachine {
    pub name: String,
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub known_hosts_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_per_hour: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum MachinesFileEnvelope {
    List(Vec<RawRegisteredMachine>),
    Object(MachinesObjectEnvelope),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MachinesObjectEnvelope {
    machines: Vec<RawRegisteredMachine>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRegisteredMachine {
    name: String,
    host: String,
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    identity_file: Option<String>,
    #[serde(default)]
    known_hosts_file: Option<String>,
    #[serde(default)]
    folder: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    place: Option<String>,
    #[serde(default)]
    price_per_hour: Option<String>,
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
            if price.ends_with("/h") || price.ends_with("/hr") {
                tags.push(price.to_string());
            } else {
                tags.push(format!("{price}/h"));
            }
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
/// Returns an error if the file is a symlink, not private, too large, invalid
/// JSON, exceeds [`MAX_REGISTERED_MACHINES`], or has any invalid field.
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
    if raw_list.len() > MAX_REGISTERED_MACHINES {
        return Err(Error::State(format!(
            "machines.json lists {} machines (maximum {MAX_REGISTERED_MACHINES})",
            raw_list.len()
        )));
    }

    let mut seen_names = HashSet::with_capacity(raw_list.len());
    let mut machines = Vec::with_capacity(raw_list.len());
    for raw in &raw_list {
        let machine = validate_raw_machine(raw)?;
        let key = machine.name.to_ascii_lowercase();
        if !seen_names.insert(key) {
            return Err(Error::State(format!(
                "duplicate machine name '{}' in machines.json",
                machine.name
            )));
        }
        machines.push(machine);
    }
    Ok(machines)
}

fn validate_raw_machine(raw: &RawRegisteredMachine) -> Result<RegisteredMachine> {
    let name = validate_machine_name(&raw.name)?;
    let host = validate_ssh_host(&raw.host)?;
    let user = raw.user.as_deref().map(validate_ssh_user).transpose()?;
    if raw.port == Some(0) {
        return Err(Error::State(format!("machine '{name}' has invalid port 0")));
    }
    let identity_file = raw
        .identity_file
        .as_deref()
        .map(|value| validate_local_ssh_path(value, "identity_file"))
        .transpose()?;
    let known_hosts_file = raw
        .known_hosts_file
        .as_deref()
        .map(|value| validate_local_ssh_path(value, "known_hosts_file"))
        .transpose()?;
    let folder = raw.folder.as_deref().map(validate_remote_folder).transpose()?;
    let provider = raw
        .provider
        .as_deref()
        .map(|value| validate_fact(value, "provider"))
        .transpose()?;
    let size = raw
        .size
        .as_deref()
        .map(|value| validate_fact(value, "size"))
        .transpose()?;
    let place = raw
        .place
        .as_deref()
        .map(|value| validate_fact(value, "place"))
        .transpose()?;
    let price_per_hour = raw
        .price_per_hour
        .as_deref()
        .map(|value| validate_fact(value, "price_per_hour"))
        .transpose()?;

    Ok(RegisteredMachine {
        name,
        host,
        user,
        port: raw.port,
        identity_file,
        known_hosts_file,
        folder,
        provider,
        size,
        place,
        price_per_hour,
    })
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

fn validate_fact(value: &str, field: &str) -> Result<String> {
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

#[cfg(unix)]
fn read_private_machines_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    use std::io::Read as _;
    use std::os::unix::fs::MetadataExt as _;

    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;

    let fd = match rustix::fs::open(path, OFlags::RDONLY | OFlags::NOFOLLOW, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => {
            return Err(Error::State(format!(
                "machines.json at {} must not be a symbolic link",
                path.display()
            )));
        }
        Err(error) => {
            return Err(Error::State(format!(
                "could not open machines.json at {}: {error}",
                path.display()
            )));
        }
    };
    let file = std::fs::File::from(fd);
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(Error::State(format!(
            "machines.json at {} is not a regular file",
            path.display()
        )));
    }
    if metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(Error::State(format!(
            "machines.json at {} belongs to another user",
            path.display()
        )));
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(Error::State(format!(
            "machines.json at {} is readable or writable by group/others; use chmod 600",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_MACHINES_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MACHINES_FILE_BYTES {
        return Err(Error::State(format!(
            "machines.json at {} exceeds {MAX_MACHINES_FILE_BYTES} bytes",
            path.display()
        )));
    }
    Ok(Some(bytes))
}

#[cfg(not(unix))]
fn read_private_machines_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    use std::io::Read as _;

    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(Error::State(format!(
            "machines.json at {} is not a regular file",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_MACHINES_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MACHINES_FILE_BYTES {
        return Err(Error::State(format!(
            "machines.json at {} exceeds {MAX_MACHINES_FILE_BYTES} bytes",
            path.display()
        )));
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        load_registered_machines, parse_registered_machines, posix_quote, validate_local_ssh_path,
        validate_machine_name, validate_remote_folder, validate_session_name, validate_ssh_host, validate_ssh_user,
    };

    #[test]
    fn parses_valid_list_and_builds_isolated_ssh_connection() {
        let machines = parse_registered_machines(
            br#"[
              {
                "name": "gpu-box",
                "host": "203.0.113.42",
                "user": "root",
                "port": 22022,
                "identity_file": "~/.ssh/horizon-machine-gpu-box",
                "known_hosts_file": "~/.ssh/horizon-machine-gpu-box.known_hosts",
                "folder": "/workspace/app",
                "provider": "RunPod",
                "size": "NVIDIA A40",
                "place": "EU-SE-1",
                "price_per_hour": "0.40 USD"
              }
            ]"#,
        )
        .expect("valid machines.json");

        assert_eq!(machines.len(), 1);
        let machine = &machines[0];
        let conn = machine.to_ssh_connection(Some(Path::new("/tmp/home")));
        assert_eq!(conn.host, "203.0.113.42");
        assert_eq!(conn.user.as_deref(), Some("root"));
        assert_eq!(conn.port, Some(22022));
        assert_eq!(
            conn.identity_file.as_deref(),
            Some("/tmp/home/.ssh/horizon-machine-gpu-box")
        );
        assert_eq!(
            conn.extra_args,
            vec![
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "IdentityAgent=none",
                "-o",
                "UserKnownHostsFile=/tmp/home/.ssh/horizon-machine-gpu-box.known_hosts",
            ]
        );
        assert_eq!(
            machine.display_tags(),
            vec!["RunPod", "NVIDIA A40", "EU-SE-1", "0.40 USD/h"]
        );
    }

    #[test]
    fn rejects_option_injection_whitespace_control_chars_and_duplicates() {
        assert!(validate_machine_name("-bad").is_err());
        assert!(validate_machine_name("bad name").is_err());
        assert!(validate_ssh_host("-oProxyCommand=evil").is_err());
        assert!(validate_ssh_host("user@host").is_err());
        assert!(validate_ssh_host("host%n").is_err());
        assert!(validate_ssh_host("host name").is_err());
        assert!(validate_ssh_user("-oEvil").is_err());
        assert!(validate_ssh_user("root@evil").is_err());
        assert!(validate_local_ssh_path("relative/key", "identity_file").is_err());
        assert!(validate_local_ssh_path("/tmp/key with space", "identity_file").is_err());
        assert!(validate_local_ssh_path("/tmp/../etc/passwd", "identity_file").is_err());
        assert!(validate_remote_folder("relative/dir").is_err());
        assert!(validate_remote_folder("-oEvil").is_err());
        assert!(validate_remote_folder("/tmp/line\nbreak").is_err());
        assert!(validate_session_name("-s").is_err());
        assert!(validate_session_name("UpperCase").is_err());

        let dup = br#"[{"name":"a","host":"1.2.3.4"},{"name":"A","host":"1.2.3.5"}]"#;
        assert!(parse_registered_machines(dup).is_err());

        let unknown_field = br#"[{"name":"a","host":"1.2.3.4","proxy_command":"evil"}]"#;
        assert!(parse_registered_machines(unknown_field).is_err());
    }

    #[test]
    fn posix_quote_escapes_embedded_single_quotes() {
        assert_eq!(posix_quote("/workspace/my 'dir'"), "'/workspace/my '\\''dir'\\'''");
    }

    #[cfg(unix)]
    #[test]
    fn load_enforces_private_regular_file_without_symlinks() {
        use std::os::unix::fs::PermissionsExt as _;

        let temp = tempfile::tempdir().expect("tempdir");
        let missing = temp.path().join("machines.json");
        assert!(load_registered_machines(&missing).expect("missing is empty").is_empty());

        let file = temp.path().join("machines.json");
        std::fs::write(&file, br#"[{"name":"box-1","host":"127.0.0.1"}]"#).expect("write");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("chmod 644");
        assert!(load_registered_machines(&file).is_err(), "0644 must be rejected");

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
        assert_eq!(load_registered_machines(&file).expect("0600 accepted").len(), 1);

        let link = temp.path().join("link.json");
        std::os::unix::fs::symlink(&file, &link).expect("symlink");
        assert!(load_registered_machines(&link).is_err(), "symlink must be rejected");
    }
}

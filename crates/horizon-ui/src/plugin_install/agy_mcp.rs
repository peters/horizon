//! Google Antigravity CLI (`agy`) MCP server registration and leased skill
//! synchronization under `~/.gemini/config`.
//!
//! Agy reads MCP servers from a single global `~/.gemini/config/mcp_config.json`
//! without environment-variable expansion in `command` or `args`, and `agy` has
//! no per-launch MCP configuration flag. Horizon therefore coordinates writes to
//! `mcp_config.json` through a process-scoped advisory lock
//! (`~/.gemini/config/.horizon-mcp-owner.lock`): the first live Horizon host owns
//! and updates the `horizon-browser` entry for its lifetime, while later
//! concurrent Horizon hosts under the same user preserve that active entry until
//! the owning host exits.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use horizon_core::{BrowserHostConfig, browser_mcp_args};
use serde_json::{Map, Value};

use super::{
    AgentPluginHostLease, BROWSER_SKILL_FILES, CAST_SKILL_FILES, DEVICE_SKILL_FILES, EmbeddedFile,
    HORIZON_BROWSER_SKILL, HORIZON_CAST_SKILL, HORIZON_DEVICE_SKILL, HORIZON_MACHINES_SKILL, HORIZON_MOBILE_SKILL,
    HORIZON_SYNC_SKILL, MACHINES_SKILL_FILES, MOBILE_SKILL_FILES, SYNC_SKILL_FILES, SkillRootLease,
    bind_guarded_cleanup_skill_root, bind_prepared_skill_root, install_skill_dir, sync_plugin_files,
    validate_cast_skill, validate_device_skill, validate_machines_skill, validate_mobile_skill, validate_sync_skill,
};

type SkillValidator = fn(&Path) -> io::Result<()>;

const AGY_SKILLS: [(&str, &str, &[EmbeddedFile], SkillValidator); 6] = [
    (
        HORIZON_BROWSER_SKILL,
        ".horizon-browser-",
        BROWSER_SKILL_FILES,
        validate_browser_skill,
    ),
    (
        HORIZON_CAST_SKILL,
        ".horizon-cast-",
        CAST_SKILL_FILES,
        validate_cast_skill,
    ),
    (
        HORIZON_DEVICE_SKILL,
        ".horizon-device-",
        DEVICE_SKILL_FILES,
        validate_device_skill,
    ),
    (
        HORIZON_MACHINES_SKILL,
        ".horizon-machines-",
        MACHINES_SKILL_FILES,
        validate_machines_skill,
    ),
    (
        HORIZON_MOBILE_SKILL,
        ".horizon-mobile-",
        MOBILE_SKILL_FILES,
        validate_mobile_skill,
    ),
    (
        HORIZON_SYNC_SKILL,
        ".horizon-sync-",
        SYNC_SKILL_FILES,
        validate_sync_skill,
    ),
];

pub(super) fn config_dir(override_dir: Option<&Path>, user_home: Option<&Path>) -> Option<PathBuf> {
    override_dir
        .map(Path::to_path_buf)
        .or_else(|| user_home.map(|home| home.join(".gemini").join("config")))
}

pub(super) fn can_manage_skills_under(config_dir: &Path) -> bool {
    path_is_missing_or_real_dir(config_dir) && path_is_missing_or_real_dir(&config_dir.join("skills"))
}

pub(super) fn bind_skills(skill_roots: &mut Vec<SkillRootLease>, config_dir: &Path, host_id: &OsStr, mcp_bound: bool) {
    if !can_manage_skills_under(config_dir) {
        tracing::warn!(
            path = %config_dir.display(),
            "Agy skill root is not a real directory; preserving existing content"
        );
        return;
    }
    if mcp_bound && let Err(error) = ensure_real_directory(&config_dir.join("skills"), "Agy skills directory") {
        tracing::warn!(
            path = %config_dir.display(),
            %error,
            "Agy skills directory unavailable; preserving existing content"
        );
        return;
    }
    for (skill_name, staging_prefix, files, validate) in AGY_SKILLS {
        let skill_dir = config_dir.join("skills").join(skill_name);
        let result = if mcp_bound {
            bind_prepared_skill_root(host_id, skill_dir.clone(), validate, || {
                validate(&skill_dir)?;
                install_skill_dir(&skill_dir, staging_prefix, files)
            })
        } else {
            bind_guarded_cleanup_skill_root(host_id, skill_dir.clone(), validate)
        };
        match result {
            Ok(lease) => skill_roots.push(lease),
            Err(error) => {
                tracing::warn!(
                    path = %skill_dir.display(),
                    skill = skill_name,
                    %error,
                    "Agy skill unavailable; preserving existing content"
                );
            }
        }
    }
}

const OWNER_LOCK_FILE: &str = ".horizon-mcp-owner.lock";
const CONFIG_LOCK_FILE: &str = ".mcp-config.lock";

pub(super) enum RegistrationOutcome {
    Owned { owner_lock: File, changed: bool },
    HeldByLiveHost,
}

pub(super) fn sync(
    config_dir: &Path,
    command: &Path,
    browser_host: Option<&BrowserHostConfig>,
    lease: Option<&AgentPluginHostLease>,
) -> io::Result<usize> {
    if let Some(lease) = lease {
        if !lease.owns_agy_mcp() {
            return sync_leased_skills(config_dir, lease);
        }
        return match register(config_dir, command, browser_host) {
            Ok(changed) => Ok(usize::from(changed) + sync_leased_skills(config_dir, lease)?),
            Err(error) => {
                tracing::warn!(%error, "Agy browser integration unavailable; preserving existing settings");
                Ok(0)
            }
        };
    }
    match register_or_defer_to_owner(config_dir, command, browser_host) {
        Ok(RegistrationOutcome::Owned { owner_lock, changed }) => {
            let _owner_lock = owner_lock;
            Ok(usize::from(changed) + sync_unleased_skills(config_dir)?)
        }
        Ok(RegistrationOutcome::HeldByLiveHost) => {
            tracing::info!(
                path = %config_dir.display(),
                "another live Horizon host owns Agy MCP configuration; preserving active host entry"
            );
            Ok(0)
        }
        Err(error) => {
            tracing::warn!(%error, "Agy browser integration unavailable; preserving existing settings");
            Ok(0)
        }
    }
}

fn sync_leased_skills(config_dir: &Path, lease: &AgentPluginHostLease) -> io::Result<usize> {
    let mut updated_files = 0usize;
    for (skill_name, _, files, _) in AGY_SKILLS {
        let skill_dir = config_dir.join("skills").join(skill_name);
        if lease.covers_skill_dir(&skill_dir) {
            updated_files += sync_plugin_files(&skill_dir, files)?;
        }
    }
    Ok(updated_files)
}

pub(super) fn sync_unleased_skills(config_dir: &Path) -> io::Result<usize> {
    ensure_real_directory(config_dir, "Agy configuration directory")?;
    ensure_real_directory(&config_dir.join("skills"), "Agy skills directory")?;
    let mut updated_files = 0usize;
    for (skill_name, staging_prefix, files, validate) in AGY_SKILLS {
        let skill_dir = config_dir.join("skills").join(skill_name);
        match validate(&skill_dir) {
            Ok(()) => {
                if fs::symlink_metadata(&skill_dir).is_err() {
                    install_skill_dir(&skill_dir, staging_prefix, files)?;
                    updated_files += files.len();
                } else {
                    updated_files += sync_plugin_files(&skill_dir, files)?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                tracing::warn!(
                    path = %skill_dir.display(),
                    skill = skill_name,
                    %error,
                    "Agy skill unavailable; preserving existing content"
                );
            }
            Err(error) => return Err(error),
        }
    }
    Ok(updated_files)
}

pub(super) fn register_or_defer_to_owner(
    config_dir: &Path,
    command: &Path,
    browser_host: Option<&BrowserHostConfig>,
) -> io::Result<RegistrationOutcome> {
    let command = validate_command_path(command)?;
    ensure_real_directory(config_dir, "Agy configuration directory")?;
    let config_lock = lock_mcp_config(config_dir)?;
    let owner_lock = open_private_lock_file(&config_dir.join(OWNER_LOCK_FILE), "Agy MCP owner lock")?;
    match owner_lock.try_lock() {
        Ok(()) => {
            let changed = write_registration(config_dir, command, browser_host)?;
            drop(config_lock);
            Ok(RegistrationOutcome::Owned { owner_lock, changed })
        }
        Err(TryLockError::WouldBlock) => Ok(RegistrationOutcome::HeldByLiveHost),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

pub(super) fn register(
    config_dir: &Path,
    command: &Path,
    browser_host: Option<&BrowserHostConfig>,
) -> io::Result<bool> {
    let command = validate_command_path(command)?;
    ensure_real_directory(config_dir, "Agy configuration directory")?;
    let _config_lock = lock_mcp_config(config_dir)?;
    write_registration(config_dir, command, browser_host)
}

fn validate_command_path(command: &Path) -> io::Result<&str> {
    command.to_str().filter(|value| !value.is_empty()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Horizon executable path is not valid UTF-8",
        )
    })
}

fn lock_mcp_config(config_dir: &Path) -> io::Result<File> {
    let lock = open_private_lock_file(&config_dir.join(CONFIG_LOCK_FILE), "Agy MCP configuration lock")?;
    super::mcp_skills::lock_config_file(&lock, "Agy MCP configuration is busy; registration deferred")?;
    Ok(lock)
}

fn write_registration(config_dir: &Path, command: &str, browser_host: Option<&BrowserHostConfig>) -> io::Result<bool> {
    let path = config_dir.join("mcp_config.json");
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(io::Error::other(
                "Agy MCP configuration is a symlink; registration left unchanged",
            ));
        }
        Ok(metadata) if !metadata.is_file() => {
            return Err(io::Error::other(
                "Agy MCP configuration is not a regular file; registration left unchanged",
            ));
        }
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let original = if metadata.is_some() {
        Some(fs::read_to_string(&path)?)
    } else {
        None
    };
    let Some(updated) = update_registration(original.as_deref(), command, browser_host)? else {
        return Ok(false);
    };

    let mut temporary = tempfile::NamedTempFile::new_in(config_dir)?;
    if let Some(metadata) = &metadata {
        temporary.as_file().set_permissions(metadata.permissions())?;
    }
    temporary.write_all(updated.as_bytes())?;
    temporary.as_file().sync_all()?;
    let unchanged = match (fs::symlink_metadata(&path), fs::read_to_string(&path)) {
        (Ok(current_meta), Ok(current_text)) => {
            !current_meta.file_type().is_symlink()
                && metadata.is_some()
                && original.as_deref() == Some(current_text.as_str())
        }
        (Err(meta_err), Err(read_err)) => {
            metadata.is_none()
                && meta_err.kind() == io::ErrorKind::NotFound
                && read_err.kind() == io::ErrorKind::NotFound
        }
        _ => false,
    };
    if !unchanged {
        return Err(io::Error::other(
            "Agy MCP configuration changed during registration; retry on next launch",
        ));
    }
    temporary.persist(&path).map_err(|error| error.error)?;
    Ok(true)
}

fn update_registration(
    original: Option<&str>,
    command: &str,
    browser_host: Option<&BrowserHostConfig>,
) -> io::Result<Option<String>> {
    let mut root = match original {
        None => Map::new(),
        Some(text) => {
            let parsed: Value = serde_json::from_str(text).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid Agy MCP JSON; registration left unchanged",
                )
            })?;
            let Value::Object(map) = parsed else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Agy MCP configuration is not a JSON object; registration left unchanged",
                ));
            };
            map
        }
    };
    let expected = serde_json::json!({
        "command": command,
        "args": browser_mcp_args(browser_host),
    });
    if let Some(servers) = root.get("mcpServers") {
        let Some(servers_map) = servers.as_object() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Agy MCP settings are not a JSON object; registration left unchanged",
            ));
        };
        if let Some(existing) = servers_map.get("horizon-browser") {
            if existing == &expected {
                return Ok(None);
            }
            if !is_horizon_server_entry(existing) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Agy already has a different horizon-browser server; registration left unchanged",
                ));
            }
        }
    }
    if !root.contains_key("mcpServers") {
        root.insert("mcpServers".to_string(), Value::Object(Map::new()));
    }
    let servers_map = root
        .get_mut("mcpServers")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| io::Error::other("Agy MCP settings must be a JSON object"))?;
    servers_map.insert("horizon-browser".to_string(), expected);
    let mut serialized = serde_json::to_string_pretty(&Value::Object(root)).map_err(io::Error::other)?;
    serialized.push('\n');
    Ok(Some(serialized))
}

fn is_horizon_server_entry(existing: &Value) -> bool {
    let Some(table) = existing.as_object() else {
        return false;
    };
    if table.len() != 2 {
        return false;
    }
    let Some(command) = table
        .get("command")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    else {
        return false;
    };
    let Some(args) = table
        .get("args")
        .and_then(Value::as_array)
        .and_then(|items| items.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
    else {
        return false;
    };
    super::mcp_skills::is_browser_mcp_args(&args) || is_legacy_horizon_mcp_entry(command, &args)
}

fn is_legacy_horizon_mcp_entry(command: &str, args: &[&str]) -> bool {
    let is_horizon_binary = Path::new(command)
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| matches!(name, "horizon" | "horizon-browser"));
    is_horizon_binary && args.first() == Some(&"mcp")
}

fn validate_browser_skill(dir: &Path) -> io::Result<()> {
    super::mcp_skills::validate_skill_files(dir, BROWSER_SKILL_FILES)
}

fn path_is_missing_or_real_dir(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(metadata) => !metadata.file_type().is_symlink() && metadata.is_dir(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

pub(super) fn open_private_lock_file(path: &Path, label: &str) -> io::Result<File> {
    reject_symlink_or_non_file(path, label)?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path).map_err(|error| {
        if is_eloop(&error) {
            io::Error::other(format!("{label} is a symlink; registration left unchanged"))
        } else {
            error
        }
    })?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(format!(
            "{label} is not a regular file; registration left unchanged"
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

fn is_eloop(error: &io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(libc::ELOOP)
    }
    #[cfg(not(unix))]
    {
        let _ = error;
        false
    }
}

fn reject_symlink_or_non_file(path: &Path, label: &str) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(io::Error::other(format!(
            "{label} is a symlink; registration left unchanged"
        ))),
        Ok(metadata) if !metadata.is_file() => Err(io::Error::other(format!(
            "{label} is not a regular file; registration left unchanged"
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) fn ensure_real_directory(dir: &Path, label: &str) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(io::Error::other(format!(
                "{label} is a symlink; registration left unchanged"
            )));
        }
        Ok(metadata) if metadata.is_dir() => return Ok(()),
        Ok(_) => {
            return Err(io::Error::other(format!(
                "{label} is not a directory; registration left unchanged"
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::create_dir_all(dir)?;
    let metadata = fs::symlink_metadata(dir)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(io::Error::other(format!(
            "{label} is a symlink; registration left unchanged"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;

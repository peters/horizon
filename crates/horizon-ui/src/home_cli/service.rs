//! User-service file generation and lifecycle management for `horizon home` (`SYNC-51`).
//!
//! Supports Linux `systemd --user` (`~/.config/systemd/user/horizon-home[-<hash>].service`) and
//! macOS `launchd` (`~/Library/LaunchAgents/io.horizon.home[.<hash>].plist`), with automatic
//! fallback to a detached background `horizon home run` process when no user service
//! manager session is available (for example inside headless containers).

mod render;

use std::fmt::Write as _;
use std::io::{ErrorKind, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use horizon_core::HorizonHome;
#[cfg(target_os = "macos")]
use horizon_core::current_effective_uid;
use sha2::{Digest as _, Sha256};

#[cfg(all(not(test), target_os = "macos"))]
use self::render::render_launch_agent_plist;
#[cfg(all(not(test), target_os = "linux"))]
use self::render::render_systemd_unit;
use self::render::{checked_abs_utf8, has_line_or_nul_controls};
#[cfg(test)]
pub(crate) use self::render::{render_launch_agent_plist, render_systemd_unit};
use crate::branding;

const SERVICE_CMD_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(target_os = "linux")]
const LINGER_CMD_TIMEOUT: Duration = Duration::from_secs(2);
const SERVICE_DIR_ENV: &str = "HORIZON_HOME_SERVICE_DIR";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServiceSpec {
    pub executable: PathBuf,
    pub home_root: PathBuf,
    pub default_home_root: Option<PathBuf>,
    pub config_path: PathBuf,
    pub horizon_home_override: Option<PathBuf>,
    pub path_env: Option<String>,
    pub log_file: PathBuf,
    pub port: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ServiceActivation {
    Managed { note: Option<String> },
    DetachedFallback { note: String },
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[must_use]
pub(crate) fn systemd_unit_path(spec: &ServiceSpec, xdg_config_home: Option<&Path>, user_home: &Path) -> PathBuf {
    let config_root = xdg_config_home
        .filter(|path| path.is_absolute())
        .map_or_else(|| user_home.join(".config"), Path::to_path_buf);
    config_root.join("systemd/user").join(spec.systemd_unit_name())
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[must_use]
pub(crate) fn launch_agent_plist_path(spec: &ServiceSpec, user_home: &Path) -> PathBuf {
    user_home.join("Library/LaunchAgents").join(spec.launchd_plist_name())
}

impl ServiceSpec {
    pub(crate) fn from_environment(
        horizon_home: &HorizonHome,
        config_path: &Path,
        port: Option<u16>,
    ) -> Result<Self, String> {
        let mut spec = Self::for_stop(horizon_home, config_path)?;
        let abs_home = HorizonHome::from_root(spec.home_root.clone());
        let log_dir = abs_home
            .prepare_private_subdir("logs")
            .map_err(|error| error.to_string())?;
        spec.log_file = log_dir.join("home.log");
        spec.port = port;
        Ok(spec)
    }

    /// Builds a [`ServiceSpec`] identifying the target home instance without creating directories,
    /// used by `horizon home stop` to locate and stop only this home's service unit.
    pub(crate) fn for_stop(horizon_home: &HorizonHome, config_path: &Path) -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|error| format!("cannot locate current executable: {error}"))?;
        let exe = std::fs::canonicalize(&exe)
            .ok()
            .or_else(|| absolutize_path(&exe, "executable path").ok())
            .unwrap_or(exe);
        let abs_config_path = normalize_lexical_path(&absolutize_path(config_path, "config path")?);
        let abs_home_root = normalize_lexical_path(&absolutize_path(horizon_home.root(), "Horizon home")?);
        let default_home_root = horizon_core::user_home_dir()
            .and_then(|dir| absolutize_path(&dir.join(".horizon"), "default Horizon home").ok())
            .map(|path| normalize_lexical_path(&path));
        let has_env_override = std::env::var_os("HORIZON_HOME").is_some_and(|val| !val.is_empty());
        let differs_from_default = default_home_root.as_ref() != Some(&abs_home_root);
        let horizon_home_override = (has_env_override || differs_from_default).then(|| abs_home_root.clone());
        let path_env = std::env::var("PATH")
            .ok()
            .filter(|val| !val.trim().is_empty() && !has_line_or_nul_controls(val));
        let log_file = abs_home_root.join("logs/home.log");
        Ok(Self {
            executable: exe,
            home_root: abs_home_root,
            default_home_root,
            config_path: abs_config_path,
            horizon_home_override,
            path_env,
            log_file,
            port: None,
        })
    }

    /// Returns `None` when this spec targets the user's default `~/.horizon` directory and its
    /// default `config.yaml`, or a deterministic 12-hex SHA-256 instance suffix otherwise.
    #[must_use]
    pub(crate) fn instance_suffix(&self) -> Option<String> {
        let norm_home = normalize_lexical_path(&self.home_root);
        let norm_cfg = normalize_lexical_path(&self.config_path);
        if let Some(default_root) = &self.default_home_root {
            let norm_default_home = normalize_lexical_path(default_root);
            let norm_default_cfg =
                normalize_lexical_path(&HorizonHome::from_root(norm_default_home.clone()).config_path());
            if norm_home == norm_default_home && norm_cfg == norm_default_cfg {
                return None;
            }
        }
        Some(short_instance_hash(&norm_home, &norm_cfg))
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    #[must_use]
    pub(crate) fn systemd_unit_name(&self) -> String {
        match self.instance_suffix() {
            None => format!("{}-home.service", branding::APP_ID),
            Some(suffix) => format!("{}-home-{suffix}.service", branding::APP_ID),
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    #[must_use]
    pub(crate) fn launchd_label(&self) -> String {
        match self.instance_suffix() {
            None => format!("io.{}.home", branding::APP_ID),
            Some(suffix) => format!("io.{}.home.{suffix}", branding::APP_ID),
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    #[must_use]
    pub(crate) fn launchd_plist_name(&self) -> String {
        format!("{}.plist", self.launchd_label())
    }

    pub(super) fn program_arguments(&self) -> Result<Vec<String>, String> {
        let exe = checked_abs_utf8(&self.executable, "executable path")?;
        let cfg = checked_abs_utf8(&self.config_path, "config path")?;
        let mut args = vec![
            exe.to_owned(),
            "--config".to_owned(),
            cfg.to_owned(),
            "home".to_owned(),
            "run".to_owned(),
        ];
        if let Some(port) = self.port {
            args.push("--port".to_owned());
            args.push(port.to_string());
        }
        Ok(args)
    }

    pub(super) fn environment_pairs(&self) -> Result<Vec<(&'static str, String)>, String> {
        let mut env = Vec::new();
        if let Some(root) = &self.horizon_home_override {
            let root_str = checked_abs_utf8(root, "HORIZON_HOME")?;
            env.push(("HORIZON_HOME", root_str.to_owned()));
        }
        if let Some(path_val) = &self.path_env {
            if has_line_or_nul_controls(path_val) {
                return Err("PATH contains invalid control characters".into());
            }
            env.push(("PATH", path_val.clone()));
        }
        Ok(env)
    }
}

pub(crate) fn activate_user_service(spec: &ServiceSpec) -> Result<ServiceActivation, String> {
    #[cfg(target_os = "linux")]
    {
        activate_linux_systemd_service(spec)
    }
    #[cfg(target_os = "macos")]
    {
        activate_macos_launchd_service(spec)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = spec;
        Ok(ServiceActivation::DetachedFallback {
            note: "user service manager is unsupported on this OS; started background home process.".into(),
        })
    }
}

pub(crate) fn stop_installed_user_service(spec: &ServiceSpec) -> Result<bool, String> {
    #[cfg(target_os = "linux")]
    {
        stop_linux_systemd_service(spec)
    }
    #[cfg(target_os = "macos")]
    {
        stop_macos_launchd_service(spec)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = spec;
        Ok(false)
    }
}

#[cfg(target_os = "linux")]
fn resolve_linux_unit_path(spec: &ServiceSpec) -> Result<PathBuf, String> {
    if let Some(override_dir) = service_dir_override()? {
        return Ok(override_dir.join(spec.systemd_unit_name()));
    }
    let user_home = horizon_core::user_home_dir().ok_or_else(|| "HOME is not set".to_owned())?;
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    Ok(systemd_unit_path(spec, xdg.as_deref(), &user_home))
}

#[cfg(target_os = "linux")]
fn activate_linux_systemd_service(spec: &ServiceSpec) -> Result<ServiceActivation, String> {
    let unit_path = resolve_linux_unit_path(spec)?;
    let rendered = render_systemd_unit(spec)?;
    write_private_service_file(&unit_path, rendered.as_bytes())?;

    let unit_name = spec.systemd_unit_name();
    let reload_ok = run_command_bounded("systemctl", &["--user", "daemon-reload"], SERVICE_CMD_TIMEOUT)
        .is_some_and(|out| out.success);
    let enable_ok = reload_ok
        && run_command_bounded(
            "systemctl",
            &["--user", "enable", "--now", &unit_name],
            SERVICE_CMD_TIMEOUT,
        )
        .is_some_and(|out| out.success);
    if !enable_ok {
        return Ok(ServiceActivation::DetachedFallback {
            note: "systemd user manager is unavailable; started background process.".into(),
        });
    }
    let _ = run_command_bounded("systemctl", &["--user", "start", &unit_name], SERVICE_CMD_TIMEOUT);
    let linger_note = check_or_enable_linux_linger();
    Ok(ServiceActivation::Managed { note: linger_note })
}

#[cfg(target_os = "linux")]
fn check_or_enable_linux_linger() -> Option<String> {
    let uid_str = horizon_core::current_effective_uid().to_string();
    let status = run_command_bounded(
        "loginctl",
        &["show-user", &uid_str, "-p", "Linger", "--value"],
        LINGER_CMD_TIMEOUT,
    )?;
    if !status.success {
        return None;
    }
    if status.stdout.trim().eq_ignore_ascii_case("yes") {
        return None;
    }
    let enabled = run_command_bounded("loginctl", &["enable-linger"], LINGER_CMD_TIMEOUT).is_some_and(|r| r.success);
    if enabled {
        None
    } else {
        Some("Run 'loginctl enable-linger' so Horizon home stays on after logout.".into())
    }
}

#[cfg(target_os = "linux")]
fn stop_linux_systemd_service(spec: &ServiceSpec) -> Result<bool, String> {
    let unit_path = resolve_linux_unit_path(spec)?;
    if !service_file_exists_non_symlink(&unit_path)? {
        return Ok(false);
    }
    let unit_name = spec.systemd_unit_name();
    let stopped = run_command_bounded(
        "systemctl",
        &["--user", "disable", "--now", &unit_name],
        SERVICE_CMD_TIMEOUT,
    )
    .is_some_and(|out| out.success);
    let _ = remove_service_unit_file(&unit_path);
    let _ = run_command_bounded("systemctl", &["--user", "daemon-reload"], SERVICE_CMD_TIMEOUT);
    Ok(stopped)
}

#[cfg(target_os = "macos")]
fn resolve_macos_plist_path(spec: &ServiceSpec) -> Result<PathBuf, String> {
    if let Some(override_dir) = service_dir_override()? {
        return Ok(override_dir.join(spec.launchd_plist_name()));
    }
    let user_home = horizon_core::user_home_dir().ok_or_else(|| "HOME is not set".to_owned())?;
    Ok(launch_agent_plist_path(spec, &user_home))
}

#[cfg(target_os = "macos")]
fn activate_macos_launchd_service(spec: &ServiceSpec) -> Result<ServiceActivation, String> {
    let plist_path = resolve_macos_plist_path(spec)?;
    let plist_str = checked_abs_utf8(&plist_path, "LaunchAgent plist path")?.to_owned();
    let rendered = render_launch_agent_plist(spec)?;
    write_private_service_file(&plist_path, rendered.as_bytes())?;

    let uid = current_effective_uid();
    let label = spec.launchd_label();
    for domain in [format!("gui/{uid}"), format!("user/{uid}")] {
        let target = format!("{domain}/{label}");
        let _ = run_command_bounded("launchctl", &["bootout", &target], SERVICE_CMD_TIMEOUT);
        let bootstrapped = run_command_bounded("launchctl", &["bootstrap", &domain, &plist_str], SERVICE_CMD_TIMEOUT)
            .is_some_and(|out| out.success);
        if bootstrapped {
            let _ = run_command_bounded("launchctl", &["kickstart", "-k", &target], SERVICE_CMD_TIMEOUT);
            return Ok(ServiceActivation::Managed { note: None });
        }
    }
    Ok(ServiceActivation::DetachedFallback {
        note: "launchd user domain is unavailable; started background process.".into(),
    })
}

#[cfg(target_os = "macos")]
fn stop_macos_launchd_service(spec: &ServiceSpec) -> Result<bool, String> {
    let plist_path = resolve_macos_plist_path(spec)?;
    if !service_file_exists_non_symlink(&plist_path)? {
        return Ok(false);
    }
    let uid = current_effective_uid();
    let label = spec.launchd_label();
    let mut stopped = false;
    for domain in [format!("gui/{uid}"), format!("user/{uid}")] {
        let target = format!("{domain}/{label}");
        stopped |=
            run_command_bounded("launchctl", &["bootout", &target], SERVICE_CMD_TIMEOUT).is_some_and(|out| out.success);
    }
    let _ = remove_service_unit_file(&plist_path);
    Ok(stopped)
}

pub(crate) fn remove_service_unit_file(path: &Path) -> Result<bool, String> {
    if !service_file_exists_non_symlink(path)? {
        return Ok(false);
    }
    std::fs::remove_file(path).map_err(|error| error.to_string())?;
    Ok(true)
}

pub(crate) fn service_file_exists_non_symlink(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!("refusing symlinked service file {}", path.display())),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

fn service_dir_override() -> Result<Option<PathBuf>, String> {
    let Some(raw) = std::env::var_os(SERVICE_DIR_ENV).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(format!("{SERVICE_DIR_ENV} must be an absolute path"));
    }
    if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(format!("{SERVICE_DIR_ENV} must not be a symbolic link"));
    }
    Ok(Some(path))
}

pub(crate) fn write_private_service_file(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(format!("refusing to overwrite symbolic link {}", path.display()));
    }
    let parent = path
        .parent()
        .ok_or_else(|| format!("service path {} has no parent directory", path.display()))?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    if std::fs::symlink_metadata(parent).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(format!("refusing symlinked service directory {}", parent.display()));
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o600)).map_err(|error| error.to_string())?;
    temp.write_all(content).map_err(|error| error.to_string())?;
    temp.flush().map_err(|error| error.to_string())?;
    temp.persist(path).map_err(|error| error.error.to_string())?;
    Ok(())
}

struct CmdOutcome {
    success: bool,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    stdout: String,
}

fn run_command_bounded(program: &str, args: &[&str], timeout: Duration) -> Option<CmdOutcome> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(15)),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let mut stdout = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        use std::io::Read as _;
        let _ = (&mut pipe).take(4096).read_to_string(&mut stdout);
    }
    Some(CmdOutcome {
        success: status.success(),
        stdout,
    })
}

pub(crate) fn absolutize_path(path: &Path, label: &str) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    std::path::absolute(path)
        .or_else(|_| std::env::current_dir().map(|cwd| cwd.join(path)))
        .map_err(|error| format!("cannot resolve {label} '{}': {error}", path.display()))
}

pub(crate) fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(out.components().next_back(), Some(Component::RootDir) | None) {
                    let _ = out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn short_instance_hash(home_root: &Path, config_path: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(home_root.as_os_str().as_bytes());
    hasher.update([0]);
    hasher.update(config_path.as_os_str().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(12);
    for byte in &digest[..6] {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

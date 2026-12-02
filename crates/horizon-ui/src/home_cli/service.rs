//! User-service file generation and lifecycle management for `horizon home` (`SYNC-51`).
//!
//! Supports Linux `systemd --user` (`~/.config/systemd/user/horizon-home.service`) and
//! macOS `launchd` (`~/Library/LaunchAgents/io.horizon.home.plist`), with automatic
//! fallback to a detached background `horizon home run` process when no user service
//! manager session is available (for example inside headless containers).

use std::fmt::Write as _;
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use horizon_core::HorizonHome;
#[cfg(target_os = "macos")]
use horizon_core::current_effective_uid;

use crate::branding;

const SERVICE_CMD_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(target_os = "linux")]
const LINGER_CMD_TIMEOUT: Duration = Duration::from_secs(2);
const SERVICE_DIR_ENV: &str = "HORIZON_HOME_SERVICE_DIR";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServiceSpec {
    pub executable: PathBuf,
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
pub(crate) fn systemd_unit_name() -> String {
    format!("{}-home.service", branding::APP_ID)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[must_use]
pub(crate) fn launch_agent_label() -> String {
    format!("io.{}.home", branding::APP_ID)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[must_use]
pub(crate) fn launch_agent_plist_name() -> String {
    format!("{}.plist", launch_agent_label())
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[must_use]
pub(crate) fn systemd_unit_path(xdg_config_home: Option<&Path>, user_home: &Path) -> PathBuf {
    let config_root = xdg_config_home
        .filter(|path| path.is_absolute())
        .map_or_else(|| user_home.join(".config"), Path::to_path_buf);
    config_root.join("systemd/user").join(systemd_unit_name())
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[must_use]
pub(crate) fn launch_agent_plist_path(user_home: &Path) -> PathBuf {
    user_home.join("Library/LaunchAgents").join(launch_agent_plist_name())
}

impl ServiceSpec {
    pub(crate) fn from_environment(
        horizon_home: &HorizonHome,
        config_path: &Path,
        port: Option<u16>,
    ) -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|error| format!("cannot locate current executable: {error}"))?;
        let exe = std::fs::canonicalize(&exe)
            .ok()
            .or_else(|| absolutize_path(&exe, "executable path").ok())
            .unwrap_or(exe);
        let abs_config_path = absolutize_path(config_path, "config path")?;
        let abs_home_root = absolutize_path(horizon_home.root(), "Horizon home")?;
        let abs_home = HorizonHome::from_root(abs_home_root.clone());
        let horizon_home_override = std::env::var_os("HORIZON_HOME")
            .filter(|val| !val.is_empty())
            .map(|_| abs_home_root);
        let path_env = std::env::var("PATH")
            .ok()
            .filter(|val| !val.trim().is_empty() && !has_line_or_nul_controls(val));
        let log_dir = abs_home
            .prepare_private_subdir("logs")
            .map_err(|error| error.to_string())?;
        Ok(Self {
            executable: exe,
            config_path: abs_config_path,
            horizon_home_override,
            path_env,
            log_file: log_dir.join("home.log"),
            port,
        })
    }

    fn program_arguments(&self) -> Result<Vec<String>, String> {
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

    fn environment_pairs(&self) -> Result<Vec<(&'static str, String)>, String> {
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

/// Renders a Linux `systemd --user` unit file with strict quoting and zero secret values.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn render_systemd_unit(spec: &ServiceSpec) -> Result<String, String> {
    let args = spec.program_arguments()?;
    let env_pairs = spec.environment_pairs()?;
    let quoted_args = args
        .iter()
        .map(|arg| quote_systemd_arg(arg))
        .collect::<Result<Vec<_>, _>>()?
        .join(" ");

    let mut unit = String::new();
    let _ = writeln!(unit, "[Unit]");
    let _ = writeln!(unit, "Description=Horizon Home Sync Service");
    let _ = writeln!(unit, "After=network-online.target");
    unit.push('\n');
    let _ = writeln!(unit, "[Service]");
    let _ = writeln!(unit, "Type=simple");
    let _ = writeln!(unit, "ExecStart={quoted_args}");
    for (key, value) in env_pairs {
        let assignment = format!("{key}={value}");
        let _ = writeln!(unit, "Environment={}", quote_systemd_arg(&assignment)?);
    }
    let _ = writeln!(unit, "Restart=on-failure");
    let _ = writeln!(unit, "RestartSec=3");
    let _ = writeln!(unit, "UMask=0077");
    unit.push('\n');
    let _ = writeln!(unit, "[Install]");
    let _ = writeln!(unit, "WantedBy=default.target");
    Ok(unit)
}

/// Renders a macOS `launchd` `LaunchAgent` XML plist with strict XML 1.0 escaping.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn render_launch_agent_plist(spec: &ServiceSpec) -> Result<String, String> {
    let args = spec.program_arguments()?;
    let env_pairs = spec.environment_pairs()?;
    let log_str = checked_abs_utf8(&spec.log_file, "log file path")?;
    let label = xml_escape(&launch_agent_label())?;
    let escaped_log = xml_escape(log_str)?;

    let mut plist = String::new();
    let _ = writeln!(plist, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    let _ = writeln!(
        plist,
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">"
    );
    let _ = writeln!(plist, "<plist version=\"1.0\">");
    let _ = writeln!(plist, "<dict>");
    let _ = writeln!(plist, "  <key>Label</key>");
    let _ = writeln!(plist, "  <string>{label}</string>");
    let _ = writeln!(plist, "  <key>ProgramArguments</key>");
    let _ = writeln!(plist, "  <array>");
    for arg in &args {
        let _ = writeln!(plist, "    <string>{}</string>", xml_escape(arg)?);
    }
    let _ = writeln!(plist, "  </array>");
    if !env_pairs.is_empty() {
        let _ = writeln!(plist, "  <key>EnvironmentVariables</key>");
        let _ = writeln!(plist, "  <dict>");
        for (key, value) in &env_pairs {
            let _ = writeln!(plist, "    <key>{}</key>", xml_escape(key)?);
            let _ = writeln!(plist, "    <string>{}</string>", xml_escape(value)?);
        }
        let _ = writeln!(plist, "  </dict>");
    }
    let _ = writeln!(plist, "  <key>RunAtLoad</key>");
    let _ = writeln!(plist, "  <true/>");
    let _ = writeln!(plist, "  <key>KeepAlive</key>");
    let _ = writeln!(plist, "  <dict>");
    let _ = writeln!(plist, "    <key>SuccessfulExit</key>");
    let _ = writeln!(plist, "    <false/>");
    let _ = writeln!(plist, "  </dict>");
    let _ = writeln!(plist, "  <key>StandardOutPath</key>");
    let _ = writeln!(plist, "  <string>{escaped_log}</string>");
    let _ = writeln!(plist, "  <key>StandardErrorPath</key>");
    let _ = writeln!(plist, "  <string>{escaped_log}</string>");
    let _ = writeln!(plist, "</dict>");
    let _ = writeln!(plist, "</plist>");
    Ok(plist)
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

pub(crate) fn stop_installed_user_service() -> Result<bool, String> {
    #[cfg(target_os = "linux")]
    {
        stop_linux_systemd_service()
    }
    #[cfg(target_os = "macos")]
    {
        stop_macos_launchd_service()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        Ok(false)
    }
}

#[cfg(target_os = "linux")]
fn resolve_linux_unit_path() -> Result<PathBuf, String> {
    if let Some(override_dir) = service_dir_override()? {
        return Ok(override_dir.join(systemd_unit_name()));
    }
    let user_home = horizon_core::user_home_dir().ok_or_else(|| "HOME is not set".to_owned())?;
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    Ok(systemd_unit_path(xdg.as_deref(), &user_home))
}

#[cfg(target_os = "linux")]
fn activate_linux_systemd_service(spec: &ServiceSpec) -> Result<ServiceActivation, String> {
    let unit_path = resolve_linux_unit_path()?;
    let rendered = render_systemd_unit(spec)?;
    write_private_service_file(&unit_path, rendered.as_bytes())?;

    let unit_name = systemd_unit_name();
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
fn stop_linux_systemd_service() -> Result<bool, String> {
    let unit_path = resolve_linux_unit_path()?;
    let exists = match std::fs::symlink_metadata(&unit_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!("refusing symlinked unit file {}", unit_path.display()));
        }
        Ok(_) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return Err(error.to_string()),
    };
    if !exists {
        return Ok(false);
    }
    let unit_name = systemd_unit_name();
    let stopped = run_command_bounded(
        "systemctl",
        &["--user", "disable", "--now", &unit_name],
        SERVICE_CMD_TIMEOUT,
    )
    .is_some_and(|out| out.success);
    let _ = std::fs::remove_file(&unit_path);
    let _ = run_command_bounded("systemctl", &["--user", "daemon-reload"], SERVICE_CMD_TIMEOUT);
    Ok(stopped)
}

#[cfg(target_os = "macos")]
fn resolve_macos_plist_path() -> Result<PathBuf, String> {
    if let Some(override_dir) = service_dir_override()? {
        return Ok(override_dir.join(launch_agent_plist_name()));
    }
    let user_home = horizon_core::user_home_dir().ok_or_else(|| "HOME is not set".to_owned())?;
    Ok(launch_agent_plist_path(&user_home))
}

#[cfg(target_os = "macos")]
fn activate_macos_launchd_service(spec: &ServiceSpec) -> Result<ServiceActivation, String> {
    let plist_path = resolve_macos_plist_path()?;
    let plist_str = checked_abs_utf8(&plist_path, "LaunchAgent plist path")?.to_owned();
    let rendered = render_launch_agent_plist(spec)?;
    write_private_service_file(&plist_path, rendered.as_bytes())?;

    let uid = current_effective_uid();
    let label = launch_agent_label();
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
fn stop_macos_launchd_service() -> Result<bool, String> {
    let plist_path = resolve_macos_plist_path()?;
    let exists = match std::fs::symlink_metadata(&plist_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!("refusing symlinked LaunchAgent plist {}", plist_path.display()));
        }
        Ok(_) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return Err(error.to_string()),
    };
    if !exists {
        return Ok(false);
    }
    let uid = current_effective_uid();
    let label = launch_agent_label();
    let mut stopped = false;
    for domain in [format!("gui/{uid}"), format!("user/{uid}")] {
        let target = format!("{domain}/{label}");
        stopped |=
            run_command_bounded("launchctl", &["bootout", &target], SERVICE_CMD_TIMEOUT).is_some_and(|out| out.success);
    }
    let _ = std::fs::remove_file(&plist_path);
    Ok(stopped)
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

fn write_private_service_file(path: &Path, content: &[u8]) -> Result<(), String> {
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

fn checked_abs_utf8<'a>(path: &'a Path, label: &str) -> Result<&'a str, String> {
    if !path.is_absolute() {
        return Err(format!("{label} must be an absolute path"));
    }
    let text = path.to_str().ok_or_else(|| format!("{label} is not valid UTF-8"))?;
    if text.is_empty() || has_line_or_nul_controls(text) {
        return Err(format!("{label} contains invalid control characters"));
    }
    Ok(text)
}

fn has_line_or_nul_controls(value: &str) -> bool {
    value.bytes().any(|b| matches!(b, b'\0' | b'\r' | b'\n'))
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn quote_systemd_arg(raw: &str) -> Result<String, String> {
    if has_line_or_nul_controls(raw) {
        return Err("systemd unit argument must not contain NUL or newline characters".into());
    }
    if raw.chars().any(|ch| ch.is_control() && ch != '\t') {
        return Err("systemd unit argument must not contain control characters".into());
    }
    let mut escaped = String::with_capacity(raw.len() + 4);
    escaped.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '%' => escaped.push_str("%%"),
            '$' => escaped.push_str("$$"),
            other => escaped.push(other),
        }
    }
    escaped.push('"');
    Ok(escaped)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn xml_escape(raw: &str) -> Result<String, String> {
    if raw.chars().any(is_illegal_xml_char) {
        return Err("LaunchAgent plist value contains illegal XML control characters".into());
    }
    let mut escaped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    Ok(escaped)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_illegal_xml_char(ch: char) -> bool {
    matches!(ch, '\u{0000}'..='\u{001F}' | '\u{007F}')
}

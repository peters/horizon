//! Pure `systemd` unit and macOS `LaunchAgent` plist renderers with strict escaping.

use std::fmt::Write as _;
use std::path::Path;

use super::ServiceSpec;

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
    let label = xml_escape(&spec.launchd_label())?;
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

pub(super) fn checked_abs_utf8<'a>(path: &'a Path, label: &str) -> Result<&'a str, String> {
    if !path.is_absolute() {
        return Err(format!("{label} must be an absolute path"));
    }
    let text = path.to_str().ok_or_else(|| format!("{label} is not valid UTF-8"))?;
    if text.is_empty() || has_line_or_nul_controls(text) {
        return Err(format!("{label} contains invalid control characters"));
    }
    Ok(text)
}

pub(super) fn has_line_or_nul_controls(value: &str) -> bool {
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

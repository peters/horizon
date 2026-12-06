#[cfg(target_os = "macos")]
use std::process::{Command, Stdio};
use std::time::Duration;
#[cfg(target_os = "macos")]
use std::time::Instant;

use horizon_sync_protocol::sanitize_label;
use url::Url;

use super::process::{CandidateRun, run_bounded_candidates};
use super::{HomeTailscaleStatus, TAILSCALE_BIN_CANDIDATES, discover_home_tailnet, sanitize_tailscale_auth_url};

const TAILSCALE_RECOVERY_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_TAILSCALE_RECOVERY_BYTES: usize = 16 * 1_024;
const MAX_RECOVERY_REASON_CHARS: usize = 160;
const TAILSCALE_DOWNLOAD_URL: &str = "https://tailscale.com/download";
const MANUAL_TAILSCALE_UP_CMD: &str = "sudo tailscale up";
const TAILSCALE_UP_ARGS: &[&str] = &["up", "--timeout=2s"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TailscaleRecoveryAction {
    Start,
    SignIn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TailscaleRecoveryOutcome {
    Launched,
    OpenUrl(String),
    ManualCommand { command: String, reason: String },
}

#[must_use]
pub fn run_tailscale_recovery(action: TailscaleRecoveryAction) -> TailscaleRecoveryOutcome {
    let discovery = discover_home_tailnet();
    run_tailscale_recovery_with(
        action,
        &discovery.tailscale_status,
        TAILSCALE_BIN_CANDIDATES,
        TAILSCALE_UP_ARGS,
        TAILSCALE_RECOVERY_TIMEOUT,
        try_launch_macos_tailscale_app,
    )
}

#[must_use]
pub fn extract_tailscale_auth_url(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        let Some(idx) = token.find("https://") else {
            continue;
        };
        let candidate = token[idx..].trim_end_matches(['.', ',', ';', ':', ')', ']', '>', '\'', '"']);
        let Some(url) = sanitize_tailscale_auth_url(candidate) else {
            continue;
        };
        if is_tailscale_login_url(&url) {
            return Some(url);
        }
    }
    None
}

fn is_tailscale_login_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|parsed| {
        parsed
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("login.tailscale.com"))
            && parsed.path().len() > 1
    })
}

fn run_tailscale_recovery_with(
    action: TailscaleRecoveryAction,
    status: &HomeTailscaleStatus,
    candidates: &[&str],
    up_args: &[&str],
    timeout: Duration,
    launch_gui_app: fn() -> bool,
) -> TailscaleRecoveryOutcome {
    match status {
        HomeTailscaleStatus::SignedOut { auth_url: Some(url) } if action == TailscaleRecoveryAction::SignIn => {
            if let Some(clean_url) = sanitize_tailscale_auth_url(url) {
                return TailscaleRecoveryOutcome::OpenUrl(clean_url);
            }
        }
        HomeTailscaleStatus::Missing => return missing_tailscale_outcome(),
        HomeTailscaleStatus::Ready => return TailscaleRecoveryOutcome::Launched,
        _ => {}
    }

    if launch_gui_app() {
        return TailscaleRecoveryOutcome::Launched;
    }

    match run_bounded_candidates(candidates, up_args, MAX_TAILSCALE_RECOVERY_BYTES, timeout, true) {
        CandidateRun::NotFound => missing_tailscale_outcome(),
        CandidateRun::Failed => TailscaleRecoveryOutcome::ManualCommand {
            command: MANUAL_TAILSCALE_UP_CMD.into(),
            reason: "Could not start Tailscale automatically.".into(),
        },
        CandidateRun::Output {
            success,
            stdout,
            stderr,
            timed_out,
        } => {
            let stdout_text = String::from_utf8_lossy(&stdout);
            let stderr_text = String::from_utf8_lossy(&stderr);
            if let Some(url) =
                extract_tailscale_auth_url(&stdout_text).or_else(|| extract_tailscale_auth_url(&stderr_text))
            {
                return TailscaleRecoveryOutcome::OpenUrl(url);
            }
            if success {
                return TailscaleRecoveryOutcome::Launched;
            }
            TailscaleRecoveryOutcome::ManualCommand {
                command: MANUAL_TAILSCALE_UP_CMD.into(),
                reason: sanitize_recovery_reason(&stderr_text, &stdout_text, timed_out),
            }
        }
    }
}

fn missing_tailscale_outcome() -> TailscaleRecoveryOutcome {
    TailscaleRecoveryOutcome::ManualCommand {
        command: TAILSCALE_DOWNLOAD_URL.into(),
        reason: "Tailscale is not installed on this computer.".into(),
    }
}

fn sanitize_recovery_reason(stderr: &str, stdout: &str, timed_out: bool) -> String {
    let first_line = stderr
        .lines()
        .chain(stdout.lines())
        .map(|line| sanitize_label(line, MAX_RECOVERY_REASON_CHARS))
        .find(|line| !line.is_empty());
    match first_line {
        Some(line) => line,
        None if timed_out => "Tailscale did not finish starting in time.".into(),
        None => "Could not start Tailscale automatically.".into(),
    }
}

#[cfg(target_os = "macos")]
fn try_launch_macos_tailscale_app() -> bool {
    if !std::path::Path::new("/Applications/Tailscale.app").exists() {
        return false;
    }
    let Ok(mut child) = Command::new("/usr/bin/open")
        .args(["-a", "Tailscale"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => return true,
            Err(_) => return false,
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn try_launch_macos_tailscale_app() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        HomeTailscaleStatus, MANUAL_TAILSCALE_UP_CMD, TAILSCALE_DOWNLOAD_URL, TailscaleRecoveryAction,
        TailscaleRecoveryOutcome, extract_tailscale_auth_url, run_tailscale_recovery_with,
    };

    fn no_gui_app() -> bool {
        false
    }

    fn gui_app_launched() -> bool {
        true
    }

    #[test]
    fn extract_tailscale_auth_url_matches_valid_login_urls_and_rejects_others() {
        let prompt = "To authenticate, visit:\n\n\thttps://login.tailscale.com/a/deadbeef01\n";
        assert_eq!(
            extract_tailscale_auth_url(prompt).as_deref(),
            Some("https://login.tailscale.com/a/deadbeef01")
        );

        let punctuated = "Open (https://login.tailscale.com/a/12345).";
        assert_eq!(
            extract_tailscale_auth_url(punctuated).as_deref(),
            Some("https://login.tailscale.com/a/12345")
        );

        assert!(extract_tailscale_auth_url("See https://tailscale.com/kb/1088/enabling-https").is_none());
        assert!(extract_tailscale_auth_url("http://login.tailscale.com/a/deadbeef01").is_none());
        assert!(extract_tailscale_auth_url("https://evil.example/a/deadbeef01").is_none());
        assert!(extract_tailscale_auth_url("https://login.tailscale.com").is_none());
        assert!(extract_tailscale_auth_url("https://login.tailscale.com/").is_none());
        assert!(extract_tailscale_auth_url("https://user@login.tailscale.com/a/deadbeef01").is_none());
    }

    #[test]
    fn recovery_handles_sign_in_auth_url_missing_ready_and_gui_app() {
        let url = "https://login.tailscale.com/a/abc123";
        assert_eq!(
            run_tailscale_recovery_with(
                TailscaleRecoveryAction::SignIn,
                &HomeTailscaleStatus::SignedOut {
                    auth_url: Some(url.into()),
                },
                &[],
                &[],
                Duration::from_secs(1),
                no_gui_app,
            ),
            TailscaleRecoveryOutcome::OpenUrl(url.into())
        );

        assert_eq!(
            run_tailscale_recovery_with(
                TailscaleRecoveryAction::Start,
                &HomeTailscaleStatus::Missing,
                &[],
                &[],
                Duration::from_secs(1),
                gui_app_launched,
            ),
            TailscaleRecoveryOutcome::ManualCommand {
                command: TAILSCALE_DOWNLOAD_URL.into(),
                reason: "Tailscale is not installed on this computer.".into(),
            }
        );

        assert_eq!(
            run_tailscale_recovery_with(
                TailscaleRecoveryAction::Start,
                &HomeTailscaleStatus::Ready,
                &[],
                &[],
                Duration::from_secs(1),
                no_gui_app,
            ),
            TailscaleRecoveryOutcome::Launched
        );

        assert_eq!(
            run_tailscale_recovery_with(
                TailscaleRecoveryAction::Start,
                &HomeTailscaleStatus::Stopped,
                &[],
                &[],
                Duration::from_secs(1),
                gui_app_launched,
            ),
            TailscaleRecoveryOutcome::Launched
        );
    }

    #[cfg(unix)]
    #[test]
    fn recovery_cli_paths_cover_open_url_success_permission_denied_and_timeout() {
        let login = run_tailscale_recovery_with(
            TailscaleRecoveryAction::SignIn,
            &HomeTailscaleStatus::SignedOut { auth_url: None },
            &["/bin/sh"],
            &[
                "-c",
                "printf 'To authenticate, visit:\\n\\thttps://login.tailscale.com/a/f00ba7\\n' >&2; exit 1",
            ],
            Duration::from_secs(2),
            no_gui_app,
        );
        assert_eq!(
            login,
            TailscaleRecoveryOutcome::OpenUrl("https://login.tailscale.com/a/f00ba7".into())
        );

        let launched = run_tailscale_recovery_with(
            TailscaleRecoveryAction::Start,
            &HomeTailscaleStatus::Stopped,
            &["/bin/sh"],
            &["-c", "exit 0"],
            Duration::from_secs(2),
            no_gui_app,
        );
        assert_eq!(launched, TailscaleRecoveryOutcome::Launched);

        let denied = run_tailscale_recovery_with(
            TailscaleRecoveryAction::Start,
            &HomeTailscaleStatus::Stopped,
            &["/bin/sh"],
            &[
                "-c",
                "printf 'Access denied: check that you have permission\\007\\nSee https://tailscale.com/kb/1088\\n' >&2; exit 1",
            ],
            Duration::from_secs(2),
            no_gui_app,
        );
        assert_eq!(
            denied,
            TailscaleRecoveryOutcome::ManualCommand {
                command: MANUAL_TAILSCALE_UP_CMD.into(),
                reason: "Access denied: check that you have permission".into(),
            }
        );

        let timed_out_with_url = run_tailscale_recovery_with(
            TailscaleRecoveryAction::SignIn,
            &HomeTailscaleStatus::SignedOut { auth_url: None },
            &["/bin/sh"],
            &[
                "-c",
                "printf 'https://login.tailscale.com/a/timeout1\\n' >&2; exec sleep 5",
            ],
            Duration::from_millis(80),
            no_gui_app,
        );
        assert_eq!(
            timed_out_with_url,
            TailscaleRecoveryOutcome::OpenUrl("https://login.tailscale.com/a/timeout1".into())
        );

        let timed_out_silent = run_tailscale_recovery_with(
            TailscaleRecoveryAction::Start,
            &HomeTailscaleStatus::Stopped,
            &["/bin/sh"],
            &["-c", "exec sleep 5"],
            Duration::from_millis(60),
            no_gui_app,
        );
        assert_eq!(
            timed_out_silent,
            TailscaleRecoveryOutcome::ManualCommand {
                command: MANUAL_TAILSCALE_UP_CMD.into(),
                reason: "Tailscale did not finish starting in time.".into(),
            }
        );
    }
}

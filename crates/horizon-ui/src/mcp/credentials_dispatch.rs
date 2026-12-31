//! MCP and CLI dispatch for the `browser_credentials` tool.
//!
//! Routes to the live Horizon host when one is running (so the live window's
//! credential workbench updates immediately and coalesces with Settings UI
//! unlock requests), and falls back to direct read-only settings + platform
//! store inspection/unlock when no Horizon window is running for an external
//! caller.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_core::browser::manifest::AgentIdentity;
use horizon_core::browser::manifest::credentials::{self, CredentialsOperation, CredentialsOutcome};
use horizon_core::remote_browser_credential::bounded_unlock_timeout;
use horizon_core::{BackgroundWork, Config, HorizonHome, WorkSource};

use super::{
    CallerResolutionError, HOST_POLL_INTERVAL, HOST_REQUEST_TIMEOUT, HOST_RESPONSE_HEADROOM, McpCallerIdentity,
};

/// Host-tool CLI command dispatched through the shared MCP bridge.
pub(crate) enum HostToolCommand {
    AppTest(horizon_core::browser::manifest::testing::AppInput),
    TestCapabilities,
    BrowserCredentials(CredentialsOperation),
}

/// Parse `horizon app-test|test-capabilities|browser-credentials` arguments.
/// Exits with code 2 on malformed arguments for a recognized command.
pub(crate) fn parse_host_tool_command(mut args: impl Iterator<Item = std::ffi::OsString>) -> Option<HostToolCommand> {
    match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
        Some("app-test") => {
            let args = args.map(|arg| arg.into_string().ok()).collect::<Option<Vec<_>>>();
            let Some(request) = args.as_deref().and_then(super::parse_app) else {
                eprintln!(
                    "usage: horizon app-test inspect|devices android|ios, propose android|ios PHONE VERSION ACCESSIBILITY_ID, or status"
                );
                std::process::exit(2);
            };
            Some(HostToolCommand::AppTest(request))
        }
        Some("test-capabilities") if args.next().is_none() => Some(HostToolCommand::TestCapabilities),
        Some("test-capabilities") => {
            eprintln!("usage: horizon test-capabilities");
            std::process::exit(2);
        }
        Some("browser-credentials") => {
            let args = args.map(|arg| arg.into_string().ok()).collect::<Option<Vec<_>>>();
            let Some(operation) = args.as_deref().and_then(parse_cli) else {
                eprintln!("usage: horizon browser-credentials status [--provider NAME] | unlock [--timeout-millis MS]");
                std::process::exit(2);
            };
            Some(HostToolCommand::BrowserCredentials(operation))
        }
        _ => None,
    }
}

/// Parse `horizon browser-credentials ...` CLI arguments into a [`CredentialsOperation`].
#[must_use]
pub(crate) fn parse_cli(args: &[String]) -> Option<CredentialsOperation> {
    match args {
        [cmd] if cmd == "status" => Some(CredentialsOperation::Status { provider: None }),
        [cmd, flag, provider] if cmd == "status" && flag == "--provider" => {
            let op = CredentialsOperation::Status {
                provider: Some(provider.clone()),
            };
            op.validate().ok().map(|()| op)
        }
        [cmd] if cmd == "unlock" => Some(CredentialsOperation::Unlock { timeout_millis: None }),
        [cmd, flag, value] if cmd == "unlock" && flag == "--timeout-millis" => {
            let timeout_millis = value.parse::<u64>().ok()?;
            Some(CredentialsOperation::Unlock {
                timeout_millis: Some(timeout_millis),
            })
        }
        _ => None,
    }
}

pub(super) async fn dispatch_browser_credentials_for(
    caller: &McpCallerIdentity,
    operation: CredentialsOperation,
) -> Result<CredentialsOutcome, String> {
    let request_timeout = match &operation {
        CredentialsOperation::Status { .. } => HOST_REQUEST_TIMEOUT,
        CredentialsOperation::Unlock { timeout_millis } => {
            bounded_unlock_timeout(*timeout_millis) + Duration::from_secs(5)
        }
    };
    dispatch_browser_credentials_for_at(None, caller, operation, request_timeout, HOST_RESPONSE_HEADROOM).await
}

pub(super) async fn dispatch_browser_credentials_for_at(
    root: Option<&Path>,
    caller: &McpCallerIdentity,
    operation: CredentialsOperation,
    request_timeout: Duration,
    response_headroom: Duration,
) -> Result<CredentialsOutcome, String> {
    let op_name = operation.operation_name();
    if let Err(reason) = operation.validate() {
        return Ok(CredentialsOutcome::failed(op_name, "invalid_input", reason, false));
    }
    let (actor, host) = match caller.resolve_at(root) {
        Ok(resolved) => resolved,
        Err(CallerResolutionError::MissingInjectedHost) => {
            return Ok(CredentialsOutcome::failed(
                op_name,
                "host_identity_missing",
                "browser_credentials requires an agent launched inside Horizon with HORIZON_BROWSER_HOST_INSTANCE",
                false,
            ));
        }
        Err(CallerResolutionError::MultipleRunningHosts) => {
            return Ok(CredentialsOutcome::failed(
                op_name,
                "ambiguous_host",
                "Multiple Horizon windows are running in this Horizon home; launch the agent inside the target Horizon window",
                false,
            ));
        }
        Err(CallerResolutionError::NoRunningHost) => {
            let home = root.map_or_else(HorizonHome::resolve, |dir| HorizonHome::from_root(dir.to_path_buf()));
            let (tx, rx) = std::sync::mpsc::channel();
            BackgroundWork::new()
                .spawn(
                    WorkSource::RemoteBrowserCredentials,
                    "browser-credentials-direct",
                    move |ticket| {
                        let outcome = match read_remote_config(&home) {
                            Ok(remote) => credentials::execute_direct(&remote, &operation),
                            Err(problem) => {
                                CredentialsOutcome::failed(operation.operation_name(), "config_invalid", problem, false)
                            }
                        };
                        let _ = tx.send(outcome);
                        ticket.finish_quiet();
                    },
                )
                .map_err(|error| error.to_string())?;
            loop {
                match rx.try_recv() {
                    Ok(outcome) => return Ok(outcome),
                    Err(std::sync::mpsc::TryRecvError::Empty) => tokio::time::sleep(HOST_POLL_INTERVAL).await,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        return Ok(CredentialsOutcome::failed(
                            op_name,
                            "store_unavailable",
                            "direct OS credential store worker ended without answering",
                            false,
                        ));
                    }
                }
            }
        }
    };

    let root_path = root.map_or_else(credentials::default_root, Path::to_path_buf);
    let identity = AgentIdentity::new(&actor, Some(&host));
    let request =
        credentials::enqueue_at(&root_path, identity, operation, request_timeout).map_err(|error| error.to_string())?;
    let pending = PendingCredentialsRequest {
        root: root_path,
        request,
    };
    let deadline = Instant::now() + request_timeout + response_headroom;
    loop {
        if let Some(outcome) =
            credentials::take_result_at(&pending.root, &pending.request).map_err(|error| error.to_string())?
        {
            return Ok(outcome);
        }
        if Instant::now() >= deadline {
            return Ok(CredentialsOutcome::failed(
                op_name,
                "host_timeout",
                "Horizon did not answer before the deadline; call browser_credentials status before retrying",
                true,
            ));
        }
        tokio::time::sleep(HOST_POLL_INTERVAL).await;
    }
}

fn read_remote_config(home: &HorizonHome) -> Result<horizon_core::browser::remote::RemoteBrowserConfig, String> {
    Config::read(&home.config_path())
        .map(|loaded| loaded.map(|config| config.browser.remote).unwrap_or_default())
        .map_err(|error| format!("cannot read Horizon settings: {error}"))
}

struct PendingCredentialsRequest {
    root: PathBuf,
    request: credentials::Request,
}

impl Drop for PendingCredentialsRequest {
    fn drop(&mut self) {
        if let Err(error) = credentials::cancel_at(&self.root, &self.request) {
            tracing::warn!(%error, "could not remove a pending browser_credentials request");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::browser::manifest::live_host;

    #[test]
    fn parses_cli_status_and_unlock_arguments() {
        assert_eq!(
            parse_cli(&["status".into()]),
            Some(CredentialsOperation::Status { provider: None })
        );
        assert_eq!(
            parse_cli(&["status".into(), "--provider".into(), "browserstack".into()]),
            Some(CredentialsOperation::Status {
                provider: Some("browserstack".into())
            })
        );
        assert_eq!(
            parse_cli(&["unlock".into()]),
            Some(CredentialsOperation::Unlock { timeout_millis: None })
        );
        assert_eq!(
            parse_cli(&["unlock".into(), "--timeout-millis".into(), "30000".into()]),
            Some(CredentialsOperation::Unlock {
                timeout_millis: Some(30_000)
            })
        );
        assert_eq!(parse_cli(&["unknown".into()]), None);
        assert_eq!(
            parse_cli(&["unlock".into(), "--timeout-millis".into(), "abc".into()]),
            None
        );
    }

    #[tokio::test]
    async fn routes_to_single_live_host_and_returns_its_answer() {
        let root = tempfile::tempdir().expect("isolated root");
        let caller = McpCallerIdentity::from_env_values(None, None, None, "cred9");
        let quick = Duration::from_secs(1);

        let _lease = live_host::LiveHostLease::acquire_at(root.path(), "host-cred").expect("lease");
        let root_path = root.path().to_path_buf();
        let responder = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let requests = credentials::claim_at(&root_path, "host-cred").expect("claim");
                if let Some(request) = requests.first() {
                    assert_eq!(request.operation, CredentialsOperation::Status { provider: None });
                    credentials::complete_at(
                        &root_path,
                        request,
                        CredentialsOutcome {
                            operation: "status".into(),
                            ok: true,
                            live_host_notified: true,
                            store_state: "locked".into(),
                            locked_collection: Some("login".into()),
                            can_unlock: true,
                            ..CredentialsOutcome::default()
                        },
                    )
                    .expect("complete");
                    return;
                }
                assert!(Instant::now() < deadline, "no request reached the host");
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let answered = dispatch_browser_credentials_for_at(
            Some(root.path()),
            &caller,
            CredentialsOperation::Status { provider: None },
            Duration::from_secs(2),
            quick,
        )
        .await
        .expect("outcome");
        responder.join().expect("responder");
        assert!(answered.ok);
        assert!(answered.live_host_notified);
        assert_eq!(answered.store_state, "locked");
        assert_eq!(answered.locked_collection.as_deref(), Some("login"));
    }

    #[tokio::test]
    async fn offline_dispatch_does_not_write_settings_store_and_reports_corrupt_settings() {
        let root = tempfile::tempdir().expect("isolated root");
        let home = HorizonHome::from_root(root.path().to_path_buf());
        let caller = McpCallerIdentity::from_env_values(None, None, None, "credoff");
        let quick = Duration::from_secs(1);

        // Empty home: reads defaults without creating settings.sqlite.
        let empty = dispatch_browser_credentials_for_at(
            Some(root.path()),
            &caller,
            CredentialsOperation::Status { provider: None },
            quick,
            quick,
        )
        .await
        .expect("empty status");
        assert!(empty.ok);
        assert!(!empty.live_host_notified);
        assert!(
            !horizon_core::config_store::ConfigStore::resolve(&home.config_path())
                .path()
                .exists(),
            "read-only offline status must never create settings.sqlite"
        );

        // Corrupt settings.sqlite: reports config_invalid instead of empty ok:true.
        std::fs::write(root.path().join("settings.sqlite"), b"not-sqlite").expect("corrupt store");
        let corrupt = dispatch_browser_credentials_for_at(
            Some(root.path()),
            &caller,
            CredentialsOperation::Status { provider: None },
            quick,
            quick,
        )
        .await
        .expect("corrupt status");
        assert!(!corrupt.ok);
        assert_eq!(corrupt.code.as_deref(), Some("config_invalid"));
    }
}

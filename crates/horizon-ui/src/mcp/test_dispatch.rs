//! Capacity and project queries from the native tools and command line.
use std::{
    path::Path,
    time::{Duration, Instant},
};

use horizon_core::browser::manifest::{
    AgentIdentity,
    testing::{AppInput, AppReport, Capabilities, HostState, Report, Request, default_root},
};
use horizon_core::mobile_build::{
    Platform,
    testing::{Check, Phone, desk::Command},
};

use super::{CallerResolutionError, HOST_POLL_INTERVAL, McpCallerIdentity};

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) fn parse_app(args: &[String]) -> Option<AppInput> {
    let platform = |s: &String| match s.as_str() {
        "android" => Some(Platform::Android),
        "ios" => Some(Platform::Ios),
        _ => None,
    };
    let request = match args {
        [op] if op == "status" => Command::Status {},
        [op, p] if op == "inspect" => Command::Inspect { platform: platform(p)? },
        [op, p] if op == "devices" => Command::Devices { platform: platform(p)? },
        [op, p, name, version, marker] if op == "propose" => {
            let check = Check {
                platform: platform(p)?,
                phone: Phone {
                    name: name.clone(),
                    version: version.clone(),
                },
                accessibility_id: marker.clone(),
            };
            if !check.valid() {
                return None;
            }
            Command::Propose { check }
        }
        _ => return None,
    };
    Some(AppInput { request })
}

pub(super) async fn app(caller: &McpCallerIdentity, input: AppInput) -> AppReport {
    dispatch(caller, &default_root(), CHECK_TIMEOUT, Some(input.request))
        .await
        .into()
}

pub(super) async fn check(caller: &McpCallerIdentity) -> Capabilities {
    query(caller, &default_root(), CHECK_TIMEOUT).await.into()
}

async fn query(caller: &McpCallerIdentity, root: &Path, timeout: Duration) -> Report {
    dispatch(caller, root, timeout, None).await
}

async fn dispatch(caller: &McpCallerIdentity, root: &Path, timeout: Duration, command: Option<Command>) -> Report {
    let (actor, host) = match caller.resolve_at(Some(root)) {
        Ok(pair) => pair,
        Err(CallerResolutionError::NoRunningHost) => return Report::unavailable(HostState::Offline),
        Err(CallerResolutionError::MultipleRunningHosts) => return Report::unavailable(HostState::MultipleHosts),
        Err(CallerResolutionError::MissingInjectedHost) => return Report::unavailable(HostState::Unavailable),
    };
    let deadline = Instant::now() + timeout;
    let identity = AgentIdentity::new(&actor, Some(&host));
    let Ok(request) = Request::with_app(root, identity, timeout, command) else {
        return Report::unavailable(HostState::Unavailable);
    };
    let pending = Pending { root, request };
    loop {
        if Instant::now() >= deadline {
            return Report::unavailable(HostState::TimedOut);
        }
        match pending.request.take(root) {
            Ok(Some(report)) => return report,
            Ok(None) => tokio::time::sleep(HOST_POLL_INTERVAL).await,
            Err(_) => return Report::unavailable(HostState::Unavailable),
        }
    }
}

struct Pending<'a> {
    root: &'a Path,
    request: Request,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        let _ = self.request.cancel(self.root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::browser::manifest::testing::CheckInput;
    const HOST: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn app_test_has_no_approval_command_or_path_overrides() {
        let parse = |args: &[&str]| parse_app(&args.iter().map(|s| (*s).into()).collect::<Vec<_>>());
        assert!(parse(&["allow"]).is_none());
        assert!(parse(&["inspect", "ios", "other"]).is_none());
        let proposed = parse(&["propose", "android", "Demo", "16", "account.title"]).expect("valid command");
        let tool: AppInput = serde_json::from_value(serde_json::json!({
            "request": {
                "action": "propose",
                "check": {
                    "platform": "android",
                    "phone": {"name": "Demo", "version": "16"},
                    "accessibility_id": "account.title"
                }
            }
        }))
        .expect("valid proposal");
        assert_eq!(proposed.request, tool.request);
        assert!(parse(&["propose", "android", "Demo", "16", "../../path"]).is_none());
        for request in [
            r#"{"request":{"action":"propose","check":{"platform":"android","phone":{"name":"Demo","version":"16"},"accessibility_id":"../path"}}}"#,
            r#"{"request":{"action":"allow"}}"#,
            r#"{"request":{"action":"status","approve":true}}"#,
            r#"{"request":{"action":"inspect","platform":"ios","path":"other"}}"#,
        ] {
            assert!(serde_json::from_str::<AppInput>(request).is_err());
        }
    }

    #[tokio::test]
    async fn test_capabilities_no_host_and_stale_identity_never_fall_back_to_another_computer() {
        let temp = tempfile::tempdir().expect("private home");
        let external = McpCallerIdentity::from_env_values(None, None, None, "testcaps");
        assert_eq!(
            query(&external, temp.path(), CHECK_TIMEOUT).await.state,
            HostState::Offline
        );
        let panel = McpCallerIdentity::Injected {
            actor: "horizon:panel:test".into(),
            host_instance: None,
        };
        assert_eq!(
            query(&panel, temp.path(), CHECK_TIMEOUT).await.state,
            HostState::Unavailable
        );
        assert!(serde_json::from_str::<CheckInput>(r#"{"service":"other"}"#).is_err());
    }

    #[tokio::test]
    async fn test_capabilities_dispatch_and_cancel_use_the_callers_host_only() {
        let temp = tempfile::tempdir().expect("private home");
        let root = temp.path();
        let caller = McpCallerIdentity::from_env_values(
            None,
            Some(horizon_core::browser::manifest::live_host::panel_actor("shell-9")),
            Some(HOST.into()),
            "nonce999",
        );
        let host = async {
            for _ in 0..50 {
                if let Some(request) = Request::claim(root, HOST).expect("claim").pop() {
                    request
                        .complete(root, Report::unavailable(HostState::AccountChanged))
                        .expect("answer");
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("request did not arrive");
        };
        let (reply, ()) = tokio::join!(query(&caller, root, Duration::from_secs(2)), host);
        assert_eq!(reply.state, HostState::AccountChanged);
        assert_eq!(query(&caller, root, Duration::ZERO).await.state, HostState::TimedOut);
        assert!(Request::claim(root, HOST).expect("cancelled").is_empty());
    }
}

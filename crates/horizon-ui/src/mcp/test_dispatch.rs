//! Same no-argument request from the native tool or the command line.
use std::{
    path::Path,
    time::{Duration, Instant},
};

use horizon_core::browser::manifest::{
    AgentIdentity,
    testing::{Capabilities, HostState, Report, Request, default_root},
};

use super::{CallerResolutionError, HOST_POLL_INTERVAL, McpCallerIdentity};

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) async fn check(caller: &McpCallerIdentity) -> Capabilities {
    query(caller, &default_root(), CHECK_TIMEOUT).await.into()
}

async fn query(caller: &McpCallerIdentity, root: &Path, timeout: Duration) -> Report {
    let (actor, host) = match caller.resolve_at(Some(root)) {
        Ok(pair) => pair,
        Err(CallerResolutionError::NoRunningHost) => return Report::unavailable(HostState::Offline),
        Err(CallerResolutionError::MultipleRunningHosts) => return Report::unavailable(HostState::MultipleHosts),
        Err(CallerResolutionError::MissingInjectedHost) => return Report::unavailable(HostState::Unavailable),
    };
    let deadline = Instant::now() + timeout;
    let identity = AgentIdentity::new(&actor, Some(&host));
    let Ok(request) = Request::enqueue(root, identity, timeout) else {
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

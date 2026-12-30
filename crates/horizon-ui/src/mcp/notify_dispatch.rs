//! MCP dispatch of the `notify_person` tool: routes a message to the live
//! Horizon host, which gives it to the push alerts of its Device Sync home.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_core::browser::manifest::AgentIdentity;
use horizon_core::browser::manifest::notify::{self, NotifyInput, NotifyOutcome};

use super::{HOST_POLL_INTERVAL, McpCallerIdentity};

pub(super) async fn dispatch_notify_person_for_at(
    root: Option<&Path>,
    caller: &McpCallerIdentity,
    input: NotifyInput,
    request_timeout: Duration,
    response_headroom: Duration,
) -> Result<NotifyOutcome, String> {
    if let Err(refused) = input.validate() {
        return Ok(refused);
    }
    // The person must see which agent wrote, so only a panel of Horizon can send.
    let McpCallerIdentity::Injected { .. } = caller else {
        return Ok(NotifyOutcome::refused(
            "caller_not_agent_panel",
            "notify_person works only for an agent panel inside Horizon",
        ));
    };
    let Ok((actor, host)) = caller.resolve_at(root) else {
        return Ok(NotifyOutcome::refused(
            "host_unavailable",
            "the Horizon window of this agent panel is not known",
        ));
    };
    let root = root.map_or_else(notify::default_root, Path::to_path_buf);
    let identity = AgentIdentity::new(&actor, Some(&host));
    let request = notify::enqueue_at(&root, identity, input, request_timeout).map_err(|err| err.to_string())?;
    let pending = PendingNotifyRequest { root, request };
    let deadline = Instant::now() + request_timeout + response_headroom;
    loop {
        if let Some(outcome) = notify::take_result_at(&pending.root, &pending.request).map_err(|err| err.to_string())? {
            return Ok(outcome);
        }
        if Instant::now() >= deadline {
            return Ok(NotifyOutcome::refused(
                "host_timeout",
                "Horizon did not answer before the timeout; write the message in the conversation",
            ));
        }
        tokio::time::sleep(HOST_POLL_INTERVAL).await;
    }
}

struct PendingNotifyRequest {
    root: PathBuf,
    request: notify::Request,
}

impl Drop for PendingNotifyRequest {
    fn drop(&mut self) {
        if let Err(error) = notify::cancel_at(&self.root, &self.request) {
            tracing::warn!(%error, "could not remove a pending notify_person request");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "host-notify-1";

    fn agent(host: Option<&str>) -> McpCallerIdentity {
        McpCallerIdentity::from_env_values(Some("horizon:agent".into()), None, host.map(Into::into), "nonce")
    }

    fn input(message: &str) -> NotifyInput {
        NotifyInput {
            message: message.into(),
        }
    }

    #[tokio::test]
    async fn notify_person_refuses_bad_text_and_callers_without_an_agent_panel_before_it_queues() {
        let root = tempfile::tempdir().expect("root");
        let external = McpCallerIdentity::from_env_values(None, None, None, "nonce");
        let quick = Duration::from_millis(1);
        for (caller, message, code) in [
            (agent(Some(HOST)), " \n", "empty_message"),
            (external, "Look", "caller_not_agent_panel"),
            (agent(None), "Look", "host_unavailable"),
        ] {
            let outcome = dispatch_notify_person_for_at(Some(root.path()), &caller, input(message), quick, quick)
                .await
                .expect("outcome");
            assert!(!outcome.accepted);
            assert_eq!(outcome.code.as_deref(), Some(code));
        }
        assert!(!root.path().join("runtime/notify-requests").exists());
    }

    #[tokio::test]
    async fn notify_person_returns_the_answer_of_the_host_and_a_silent_host_leaves_no_request() {
        let root = tempfile::tempdir().expect("root");
        let caller = agent(Some(HOST));
        let quick = Duration::from_millis(1);
        let silent = dispatch_notify_person_for_at(Some(root.path()), &caller, input("Look"), quick, quick)
            .await
            .expect("outcome");
        assert_eq!(silent.code.as_deref(), Some("host_timeout"));
        assert!(!notify::has_pending_at(root.path(), HOST).expect("queue"));

        let host_root = root.path().to_path_buf();
        let host = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(request) = notify::claim_at(&host_root, HOST).expect("claim").pop() {
                    notify::complete_at(&host_root, &request, NotifyOutcome::accepted()).expect("complete");
                    return request;
                }
                assert!(Instant::now() < deadline, "no request came");
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let wait = Duration::from_secs(10);
        let outcome = dispatch_notify_person_for_at(Some(root.path()), &caller, input("Look"), wait, wait)
            .await
            .expect("outcome");
        assert!(outcome.accepted);
        let request = host.join().expect("host");
        assert_eq!(
            (request.actor.as_str(), request.input.message.as_str()),
            ("horizon:agent", "Look")
        );
    }
}

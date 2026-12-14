//! Capacity requests share one bounded batch per host. A caller never
//! supplies a provider endpoint or receives the contents of a binding.
use crate::app::{HorizonApp, browser_host_io::BoardFence, device_requests::HostCaller};
use horizon_core::browser::{
    manifest::{
        self,
        testing::{HostState, Report, Request},
    },
    remote_usage::testing::TestCheck,
};

pub(super) struct PendingTests {
    board: BoardFence,
    requests: Vec<Request>,
    check: TestCheck,
}

impl HorizonApp {
    fn check_caller(&self, request: &Request) -> Result<(), HostState> {
        if self.browser_host_retiring() || request.host_instance != manifest::host_instance() {
            return Err(HostState::Unavailable);
        }
        if request.deadline_at_millis <= manifest::now_millis() {
            return Err(HostState::TimedOut);
        }
        match self.resolve_host_caller(&request.actor) {
            Ok(HostCaller::External { .. }) if self.sync.shown_home_board().is_some() => Err(HostState::UseHome),
            Ok(_) => Ok(()),
            Err(_) => Err(HostState::Unavailable),
        }
    }

    fn send_check(&mut self, request: Request, result: Report) {
        let root = self.host_manifest_root().to_path_buf();
        self.browser_create_host.io.write(move || {
            if request.complete(&root, result).is_err() {
                tracing::debug!("could not write a test capability result");
            }
        });
    }

    pub(super) fn check_tests(&mut self, requests: Vec<Request>) -> bool {
        let mut pending = self.browser_create_host.provider_usage.tests.take();
        if let Some(batch) = pending.as_mut() {
            let stale = !batch.board.holds()
                || !batch
                    .check
                    .matches(&self.template_config.browser.remote, &self.remote_browser_credentials);
            batch.requests.retain(|request| {
                let error = self
                    .check_caller(request)
                    .err()
                    .or_else(|| stale.then_some(HostState::AccountChanged));
                if let Some(error) = error {
                    self.send_check(request.clone(), Report::unavailable(error));
                    return false;
                }
                true
            });
            if batch.requests.is_empty() {
                pending = None;
            }
        }
        for request in requests {
            if let Err(state) = self.check_caller(&request) {
                self.send_check(request, Report::unavailable(state));
                continue;
            }
            let batch = pending.get_or_insert_with(|| PendingTests {
                board: self.browser_create_host.io.board_fence(),
                requests: Vec::new(),
                check: TestCheck::start(&self.template_config.browser.remote, &self.remote_browser_credentials),
            });
            if batch.requests.len() < Request::MAX_WAITING {
                batch.requests.push(request);
            } else {
                self.send_check(request, Report::unavailable(HostState::Unavailable));
            }
        }
        let Some(mut pending) = pending else { return false };
        if !pending.check.poll() {
            self.browser_create_host.provider_usage.tests = Some(pending);
            return false;
        }
        for request in pending.requests {
            self.send_check(request, Report::checked(pending.check.rows()));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::test_app;
    use horizon_core::browser::manifest::AgentIdentity;
    use std::time::Duration;

    #[test]
    fn test_capabilities_two_clients_share_one_lookup_and_do_not_create_panels() {
        // This fixture represents a fresh host. Never probe a developer's real account.
        if std::env::var_os("BROWSERSTACK_USERNAME").is_some() || std::env::var_os("BROWSERSTACK_ACCESS_KEY").is_some()
        {
            eprintln!("The fresh-host fixture needs an environment without a mobile account.");
            return;
        }
        let (_temp, mut app) = test_app();
        let root = app.host_manifest_root().to_path_buf();
        let host = manifest::host_instance();
        let request = |nonce| {
            let actor = manifest::live_host::external_actor_with_nonce(nonce).expect("actor");
            Request::enqueue(&root, AgentIdentity::new(&actor, Some(host)), Duration::from_secs(30)).expect("enqueue")
        };
        let one = request("nonce001");
        let two = request("nonce002");
        app.check_tests(Request::claim(&root, host).expect("claim"));
        app.settle_browser_host_io();
        let first = one.take(&root).expect("result").expect("answer");
        let second = two.take(&root).expect("result").expect("answer");
        assert_eq!(first.state, HostState::Checked);
        assert_eq!(first.products, second.products);
        assert_eq!(first.products.len(), 2);
        assert!(app.board.panels.is_empty());
    }

    #[test]
    fn test_capabilities_rejects_unknown_actors_before_any_lookup() {
        let (_temp, mut app) = test_app();
        let root = app.host_manifest_root().to_path_buf();
        let host = manifest::host_instance();
        let req = Request::enqueue(
            &root,
            AgentIdentity::new("horizon:missing", Some(host)),
            Duration::from_secs(30),
        )
        .expect("enqueue");
        assert!(!app.check_tests(Request::claim(&root, host).expect("claim")));
        app.settle_browser_host_io();
        let answer = req.take(&root).expect("result").expect("answer");
        assert_eq!(answer.state, HostState::Unavailable);
        assert!(answer.products.is_empty());
        assert!(app.browser_create_host.provider_usage.tests.is_none());
        assert!(app.board.panels.is_empty());
    }
}

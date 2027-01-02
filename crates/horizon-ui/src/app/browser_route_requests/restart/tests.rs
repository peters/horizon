use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use horizon_core::browser::route::{BrowserRoute, BrowserRoutes};
use horizon_core::browser::{BrowserPanelState, BrowserShutdownSignal, BrowserStatus};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, PanelOptions, browser_actor};
use tempfile::TempDir;

use super::*;
use crate::app::test_support::test_app;

/// A host with one agent panel and one browser panel in its workspace. The
/// browser panel has no driver, and its old browser never finishes stopping,
/// so a route change waits for a relaunch that no test starts.
struct RestartHost {
    // Declared first so it drops first: the old browser counts as stopped
    // before the app drops and joins it.
    _teardown: Sender<()>,
    _home: TempDir,
    queue: TempDir,
    app: HorizonApp,
    actor: String,
    browser: String,
    published: Receiver<(String, String, bool)>,
    outcomes: Arc<Mutex<VecDeque<std::io::Result<()>>>>,
}

fn agent_options() -> PanelOptions {
    PanelOptions {
        command: Some("/bin/sh".to_string()),
        args: vec!["-c".to_string(), "exit 0".to_string()],
        kind: PanelKind::Codex,
        ..PanelOptions::default()
    }
}

fn restart_host() -> RestartHost {
    let (home, mut app) = test_app();
    app.template_config.browser_routes = BrowserRoutes(vec![BrowserRoute {
        name: "proxy".into(),
        proxy: "socks5://127.0.0.1:1080".into(),
        is_default: false,
    }]);
    let workspace = app.board.create_workspace("alpha");
    let agent = app.board.create_panel(agent_options(), workspace).expect("agent panel");
    let actor = browser_actor(&app.board.panel(agent).expect("agent").local_id);
    let (teardown, teardown_done) = channel();
    let mut state = BrowserPanelState::inert();
    state.status = BrowserStatus::Ready;
    state.owner = Some(actor.clone());
    state.hold_teardown_for_tests(BrowserShutdownSignal::for_test(teardown_done));
    let panel = Panel::from_content(
        PanelId(9_400),
        workspace,
        PanelKind::Browser,
        PanelContent::Browser(Box::new(state)),
    );
    let browser = panel.local_id.clone();
    app.board.panels.push(panel);
    app.board.assign_panel_to_workspace(PanelId(9_400), workspace);

    let (record, published) = channel();
    let outcomes = Arc::new(Mutex::new(VecDeque::new()));
    let queued = Arc::clone(&outcomes);
    let record = Mutex::new(record);
    app.browser_route_claim.publish_owner = OwnerPublisher(Arc::new(move |panel, visible, workspace, owner| {
        assert!(
            workspace.authorizes(owner),
            "the owner belongs to the stamped workspace"
        );
        let _ = record.lock().unwrap_or_else(std::sync::PoisonError::into_inner).send((
            panel.to_string(),
            owner.actor.to_string(),
            visible,
        ));
        queued
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
            .unwrap_or(Ok(()))
    }));
    RestartHost {
        _home: home,
        queue: tempfile::tempdir().expect("queue root"),
        app,
        actor,
        browser,
        _teardown: teardown,
        published,
        outcomes,
    }
}

impl RestartHost {
    fn request_route(&mut self, timeout: Duration) -> route::Request {
        let request = route::enqueue_at(
            self.queue.path(),
            AgentIdentity::new(&self.actor, Some(manifest::host_instance())),
            route::RouteOperation::Set {
                panel_id: self.browser.clone(),
                route: "proxy".into(),
            },
            timeout,
        )
        .expect("queued");
        // One frame claims the request on the worker; the next applies it.
        self.frame();
        self.frame();
        request
    }

    fn frame(&mut self) {
        let root = self.queue.path().to_path_buf();
        self.app.drain_browser_route_requests(&root);
        self.app.settle_browser_host_io();
    }

    fn browser_mut(&mut self) -> &mut BrowserPanelState {
        let panel_id = self
            .app
            .board
            .panel_id_by_local_id(&self.browser)
            .expect("browser panel");
        self.app
            .board
            .panel_mut(panel_id)
            .and_then(Panel::browser_mut)
            .expect("browser state")
    }

    fn answer(&self, request: &route::Request) -> Option<RouteOutcome> {
        route::take_result_at(self.queue.path(), request).expect("result read")
    }
}

#[test]
fn a_route_set_that_restarts_answers_once_the_caller_owns_the_new_browser() {
    let mut host = restart_host();
    let request = host.request_route(Duration::from_secs(30));

    assert_eq!(host.browser_mut().route_name(), Some("proxy"));
    assert_eq!(
        host.browser_mut().status,
        BrowserStatus::Starting,
        "the old browser stops before the new one starts"
    );
    assert_eq!(
        host.answer(&request),
        None,
        "an answer now lets the agent's next action race the restart and lose its claim"
    );
    assert!(
        host.published.try_recv().is_err(),
        "the old manifest is not the new one's"
    );
    assert!(host.app.browser_route_claim.outstanding());

    // The replacement browser is up; its fresh manifest has no owner.
    host.browser_mut().status = BrowserStatus::Ready;
    host.frame();

    let (panel, owner, visible) = host.published.try_recv().expect("the caller owns the new browser");
    assert_eq!(
        (panel.as_str(), owner.as_str(), visible),
        (host.browser.as_str(), host.actor.as_str(), true)
    );
    let answer = host.answer(&request).expect("answered after the ownership write");
    assert!(answer.ok, "{answer:?}");
    assert!(answer.restarted);
    assert_eq!(answer.route.as_deref(), Some("proxy"));
    assert!(!host.app.browser_route_claim.outstanding());
}

#[test]
fn a_restart_whose_manifest_is_not_written_yet_asks_again_on_a_later_frame() {
    let mut host = restart_host();
    let request = host.request_route(Duration::from_secs(30));
    host.outcomes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push_back(Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no manifest yet",
        )));
    host.browser_mut().status = BrowserStatus::Ready;

    host.frame();
    assert!(host.published.try_recv().is_ok());
    assert_eq!(host.answer(&request), None);

    host.frame();
    assert!(host.published.try_recv().is_ok(), "the host asks again");
    assert!(host.answer(&request).expect("answered").ok);
}

#[test]
fn a_restart_that_fails_answers_with_the_reason_and_the_applied_route() {
    let mut host = restart_host();
    let failed = host.request_route(Duration::from_secs(30));
    host.browser_mut().status = BrowserStatus::Error {
        message: "egress route proxy did not answer".into(),
    };
    host.frame();
    let answer = host.answer(&failed).expect("answered");
    assert_eq!(answer.code.as_deref(), Some("restart_failed"));
    assert_eq!(answer.route.as_deref(), Some("proxy"), "the panel keeps its new route");
    assert!(host.published.try_recv().is_err());
}

#[test]
fn a_restart_that_another_agent_claims_first_tells_the_caller() {
    let mut host = restart_host();
    let claimed = host.request_route(Duration::from_secs(30));
    host.outcomes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push_back(Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "another live owner",
        )));
    host.browser_mut().status = BrowserStatus::Ready;
    host.frame();
    let answer = host.answer(&claimed).expect("answered");
    assert_eq!(answer.code.as_deref(), Some("owned_by_other_agent"));
}

#[test]
fn a_restart_past_the_request_deadline_answers_before_the_agent_stops_waiting() {
    let mut host = restart_host();
    let request = host.request_route(Duration::from_millis(1_500));
    assert_eq!(host.answer(&request), None);
    std::thread::sleep(Duration::from_millis(1_600));
    host.frame();
    let answer = host.answer(&request).expect("answered at the deadline");
    assert_eq!(answer.code.as_deref(), Some("restart_timeout"));
    assert!(!host.app.browser_route_claim.outstanding());
}

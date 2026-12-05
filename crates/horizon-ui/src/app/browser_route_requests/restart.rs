//! The answer of a `browser_route set` that restarts its panel. The restarted
//! driver writes a fresh manifest without an owner, so an answer before the
//! replacement is up lets the agent's next action claim the old browser and
//! lose that claim when the new one starts. The host answers once the new
//! browser is ready and the calling agent owns it again.

use std::path::PathBuf;
use std::sync::Arc;

use horizon_core::browser::BrowserStatus;
use horizon_core::browser::manifest::{self, AgentIdentity, ManifestWorkspace, route};

use super::{RouteAnswer, RouteOutcome};
use crate::app::HorizonApp;
use crate::app::browser_manifest_stamp::{browser_workspace, host_identity};
use crate::app::browser_request_claims::HOST_RETIRING;

type PublishOwner = dyn Fn(&str, bool, &ManifestWorkspace, AgentIdentity<'_>) -> std::io::Result<()> + Send + Sync;

/// Stamps a restarted panel's manifest and gives it to the calling agent in
/// one locked write, as a create does.
#[derive(Clone)]
pub(in crate::app) struct OwnerPublisher(Arc<PublishOwner>);

impl Default for OwnerPublisher {
    fn default() -> Self {
        Self(Arc::new(manifest::publish_requested_panel))
    }
}

/// A route change whose answer waits for its restarted browser.
pub(in crate::app) struct PendingRestart {
    answer: RouteAnswer,
    panel_local_id: String,
    /// The ownership write runs on the coordination worker.
    publishing: bool,
}

impl PendingRestart {
    pub(super) fn into_request(self) -> (PathBuf, route::Request) {
        (self.answer.root, self.answer.request)
    }
}

enum RestartStep {
    Wait,
    Fail(&'static str, String),
    Publish {
        visible: bool,
        workspace: ManifestWorkspace,
    },
}

impl HorizonApp {
    /// Keeps the answer of a route change that restarted its panel until the
    /// replacement browser is up.
    pub(super) fn await_route_restart(&mut self, answer: RouteAnswer) {
        let Some(panel_local_id) = answer.outcome.panel_id.clone() else {
            self.write_browser_route_answer(answer);
            return;
        };
        self.browser_route_claim.restarting.push(PendingRestart {
            answer,
            panel_local_id,
            publishing: false,
        });
    }

    /// Answers each waiting route change whose browser restarted, or that can
    /// no longer restart. Returns whether one ended.
    pub(super) fn advance_route_restarts(&mut self) -> bool {
        let mut ended = false;
        for mut pending in std::mem::take(&mut self.browser_route_claim.restarting) {
            match self.restart_step(&pending) {
                RestartStep::Wait => self.browser_route_claim.restarting.push(pending),
                RestartStep::Fail(code, message) => {
                    ended = true;
                    self.fail_route_restart(pending, code, message);
                }
                RestartStep::Publish { visible, workspace } => {
                    pending.publishing = true;
                    self.publish_restarted_owner(&pending, visible, workspace);
                    self.browser_route_claim.restarting.push(pending);
                }
            }
        }
        ended
    }

    fn restart_step(&self, pending: &PendingRestart) -> RestartStep {
        if pending.publishing {
            return RestartStep::Wait;
        }
        if pending.answer.request.deadline_at_millis <= manifest::now_millis() {
            return RestartStep::Fail(
                "restart_timeout",
                "the route applied, but the browser did not restart in time; call browser_panel before you continue"
                    .into(),
            );
        }
        let Some(panel) = self
            .board
            .panel_id_by_local_id(&pending.panel_local_id)
            .and_then(|panel_id| self.board.panel(panel_id))
        else {
            return RestartStep::Fail(
                "panel_closed",
                "the browser panel closed while it restarted behind its new route".into(),
            );
        };
        let Some(browser) = panel.browser() else {
            return RestartStep::Fail("not_browser_panel", "the target panel is not a browser panel".into());
        };
        match &browser.status {
            BrowserStatus::Ready => {}
            BrowserStatus::Error { message } => {
                return RestartStep::Fail(
                    "restart_failed",
                    format!("the browser did not restart behind its new route: {message}"),
                );
            }
            _ => return RestartStep::Wait,
        }
        let workspace = browser_workspace(&self.board, panel.workspace_id)
            .filter(|workspace| workspace.authorizes(host_identity(&pending.answer.request.actor)));
        let Some(workspace) = workspace else {
            return RestartStep::Fail(
                "panel_outside_workspace",
                "the browser panel left the calling agent's workspace while it restarted".into(),
            );
        };
        RestartStep::Publish {
            visible: panel.visible,
            workspace,
        }
    }

    fn publish_restarted_owner(&mut self, pending: &PendingRestart, visible: bool, workspace: ManifestWorkspace) {
        let publish = self.browser_route_claim.publish_owner.clone();
        let (panel_local_id, actor) = (pending.panel_local_id.clone(), pending.answer.request.actor.clone());
        let request_id = pending.answer.request.request_id.clone();
        self.browser_create_host.io.then(
            move || (publish.0)(&panel_local_id, visible, &workspace, host_identity(&actor)),
            move |app, published| app.finish_route_restart(&request_id, published),
        );
    }

    fn finish_route_restart(&mut self, request_id: &str, published: Option<std::io::Result<()>>) {
        let restarting = &mut self.browser_route_claim.restarting;
        let Some(index) = restarting
            .iter()
            .position(|pending| pending.answer.request.request_id == request_id)
        else {
            return;
        };
        let mut pending = restarting.remove(index);
        if self.browser_host_retiring() {
            self.fail_route_restart(pending, HOST_RETIRING.0, HOST_RETIRING.1.into());
            return;
        }
        match published {
            Some(Ok(())) => self.write_browser_route_answer(pending.answer),
            // The driver had not written its manifest yet: ask again next frame.
            Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                pending.publishing = false;
                self.browser_route_claim.restarting.push(pending);
            }
            Some(Err(error)) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                self.fail_route_restart(
                    pending,
                    "owned_by_other_agent",
                    "another agent claimed the browser panel while it restarted".into(),
                );
            }
            Some(Err(error)) => {
                tracing::warn!(%request_id, %error, "could not give a restarted browser panel back to its agent");
                self.fail_route_restart(pending, "ownership_failed", OWNERSHIP_FAILED.into());
            }
            None => self.fail_route_restart(pending, "ownership_failed", OWNERSHIP_FAILED.into()),
        }
    }

    fn fail_route_restart(&mut self, pending: PendingRestart, code: &'static str, message: String) {
        let RouteAnswer { root, request, outcome } = pending.answer;
        // The panel keeps the route it restarted behind; the failure says so.
        let outcome = RouteOutcome {
            panel_id: outcome.panel_id,
            route: outcome.route,
            ..RouteOutcome::failed(&outcome.operation, code, message)
        };
        self.write_browser_route_answer(RouteAnswer { root, request, outcome });
    }
}

const OWNERSHIP_FAILED: &str = "Horizon could not give the restarted browser panel back to the calling agent";

#[cfg(test)]
mod tests;

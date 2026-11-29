//! Host screenshot request dispatch for `browser_screenshot`.
use std::path::Path;
use std::time::Duration;

use egui::Context;
use horizon_core::browser::manifest::{
    self,
    screenshot::{Operation, Outcome, Request, ScreenshotInput},
};

use super::{
    HorizonApp,
    browser_requests::{ActorPanel, actor_panel},
};

pub(in crate::app) mod claim;

/// How often Horizon asks the coordination worker for this host's waiting
/// requests. A claim on a queue that stays empty costs one reader of that
/// queue per tick, so both the frame and the request pump keep this cadence.
const DEVICE_REQUEST_POLL: Duration = Duration::from_millis(250);

impl HorizonApp {
    /// The frame poll. See [`Self::drain_device_panel_requests`].
    pub(super) fn poll_device_panel_requests(&mut self, ctx: &Context) -> bool {
        self.drain_device_panel_requests(ctx, None)
    }

    /// Applies each request a claim took and answers it, retries the answers
    /// the coordination worker could not write, and asks that worker for this
    /// host's waiting requests. `root` selects an explicit queue directory;
    /// `None` uses the process runtime root.
    ///
    /// The unpresented host's request pump calls it on each wake, where it is
    /// the only path that claims a request and no later frame is guaranteed.
    /// Returns whether a request applied.
    pub(super) fn drain_device_panel_requests(&mut self, ctx: &Context, root: Option<&Path>) -> bool {
        let changed = self.drain_claimed_device_requests(ctx);
        self.claim_device_requests(root);
        changed
    }

    /// Applies each request a claim took, in claim order, and answers it on
    /// the coordination worker.
    fn drain_claimed_device_requests(&mut self, ctx: &Context) -> bool {
        self.apply_browser_host_io();
        let claimed = std::mem::take(&mut self.device_claim.claimed);
        let changed = !claimed.is_empty();
        for request in claimed {
            let root = request.root.as_deref();
            let outcome = self.apply_device_request_at(&request.request, ctx, request.browser_manifest.as_ref());
            self.write_device_answer(claim::DeviceAnswer::new(root, request.request, outcome));
        }
        changed | self.retry_device_answers()
    }

    /// Applies one request. A browser capture judges the manifest that the
    /// claim read on the coordination worker.
    fn apply_device_request_at(
        &mut self,
        request: &Request,
        ctx: &Context,
        browser_manifest: Option<&manifest::BrowserManifest>,
    ) -> Outcome {
        if request.host_instance != manifest::host_instance() {
            return Outcome::failed("wrong_host", "Request belongs to another Horizon host");
        }
        if request.deadline_at_millis <= manifest::now_millis() {
            return claim::request_expired();
        }
        let Some(actor) = actor_panel(&self.board, &request.actor) else {
            return Outcome::failed(
                "caller_unavailable",
                "The calling agent panel is no longer in this host",
            );
        };
        match &request.operation {
            Operation::BrowserScreenshot { input } => {
                self.capture_browser_panel(input, actor, &request.actor, ctx, browser_manifest)
            }
        }
    }

    fn capture_browser_panel(
        &mut self,
        input: &ScreenshotInput,
        actor: ActorPanel,
        owner: &str,
        ctx: &Context,
        live: Option<&manifest::BrowserManifest>,
    ) -> Outcome {
        let Some(panel) = self
            .board
            .panels
            .iter()
            .find(|panel| panel.local_id == input.panel_id && panel.workspace_id == actor.workspace_id)
        else {
            return Outcome::failed("panel_unavailable", "Panel is unavailable in this workspace");
        };
        let id = panel.id;
        let Some(browser) = panel.browser() else {
            return Outcome::failed("not_browser_panel", "Target is not a browser panel");
        };
        let Some(live) = live else {
            return Outcome::failed("browser_unavailable", "Browser manifest is unavailable");
        };
        if live.panel_local_id != input.panel_id
            || !live.authorizes(manifest::AgentIdentity::new(owner, Some(manifest::host_instance())))
        {
            return Outcome::failed("panel_unavailable", "Browser authorization changed before capture");
        }
        if live
            .live_owner(manifest::now_millis())
            .is_none_or(|claim| claim.name != owner)
        {
            return Outcome::failed("not_owner", "The caller does not hold this browser panel's live claim");
        }
        if live.user_is_active(manifest::now_millis())
            || live.handoff_pending().is_some()
            || browser.handoff_reason.is_some()
        {
            return Outcome::failed("handoff_pending", "A person is steering this browser panel");
        }
        let capture = crate::screenshot::browser_image(browser).and_then(|image| {
            self.panel_render_caches
                .browser_ui_state
                .entry(id)
                .or_default()
                .screenshots
                .export(ctx, input.panel_id.clone(), image, input.copy_to_clipboard)
        });
        match capture {
            Ok(capture) => Outcome::Screenshot { capture },
            Err(message) => Outcome::failed("screenshot_unavailable", &message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::{PanelId, PanelKind, RuntimeState, StartupDecision};

    fn app() -> (tempfile::TempDir, Context, HorizonApp) {
        let (temp, ctx, mut app) = super::super::test_support::test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        });
        let workspace = app.board.create_workspace("ws");
        app.board.panels.push(horizon_core::Panel::from_content(
            PanelId(1),
            workspace,
            PanelKind::Codex,
            horizon_core::PanelContent::Usage(horizon_core::UsageDashboard::new()),
        ));
        (temp, ctx, app)
    }

    #[path = "claimed_requests.rs"]
    mod claimed_requests;
}

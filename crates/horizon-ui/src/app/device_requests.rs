//! Native viewer host lifecycle. Standalone device input never enters this path.
use std::path::Path;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::{
    PanelId, PanelKind, PanelOptions, SshConnection, WorkspaceId,
    browser::manifest::{
        self,
        device::{self, Operation, Outcome, PanelState, Request},
    },
};

use super::{HorizonApp, browser_requests::actor_panel};

pub(in crate::app) mod claim;
mod desktop;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum HostCaller {
    Panel {
        panel_id: PanelId,
        workspace_id: WorkspaceId,
    },
    External {
        workspace_id: Option<WorkspaceId>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum HostCallerError {
    CallerUnavailable,
    SessionNotOpen,
}

impl HostCaller {
    fn caller_panel_id(self) -> Option<PanelId> {
        match self {
            Self::Panel { panel_id, .. } => Some(panel_id),
            Self::External { .. } => None,
        }
    }
}

/// Options every MCP-created SSH route carries: the host must already be
/// trusted, whatever the machine's SSH configuration says.
fn mcp_route_ssh_args() -> Vec<String> {
    vec!["-o".to_string(), "StrictHostKeyChecking=yes".to_string()]
}

pub(super) struct PendingDeviceReveal {
    id: PanelId,
    restored_fullscreen: Option<WindowRestore>,
    deadline: Instant,
}

impl PendingDeviceReveal {
    pub(super) fn targets(&self, id: PanelId) -> bool {
        self.id == id
    }
}

pub(super) struct WindowRestore {
    pub fullscreen: bool,
    pub size: egui::Vec2,
}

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

    /// Applies each request a claim took, in claim order, and answers it: now
    /// on the coordination worker, or later once a held reveal settles.
    fn drain_claimed_device_requests(&mut self, ctx: &Context) -> bool {
        // The outcome of the claim arrives on the coordination worker. The
        // browser tick drains the same queue before this call; this one applies
        // what is left, so the device poll also works without that tick.
        self.apply_browser_host_io();
        let claimed = std::mem::take(&mut self.device_claim.claimed);
        let changed = !claimed.is_empty();
        for claimed_request in claimed {
            let root = claimed_request.root.as_deref();
            match claimed_request.payload {
                claim::ClaimedPayload::Device(request) => {
                    let outcome = self.apply_device_request_at(&request, ctx);
                    // A reveal waits for the pass that draws the viewer, and the
                    // request pump answers it, also when the host runs no frame.
                    let Some(outcome) = self.defer_device_reveal(&request, outcome, root) else {
                        continue;
                    };
                    self.write_device_answer(claim::DeviceAnswer::new(root, request, outcome));
                }
                claim::ClaimedPayload::BrowserScreenshot(request) => {
                    let outcome =
                        self.apply_browser_screenshot_request(&request, ctx, claimed_request.browser_manifest.as_ref());
                    self.write_device_answer(claim::DeviceAnswer::for_payload(
                        root,
                        claim::ClaimedPayload::BrowserScreenshot(request),
                        outcome,
                    ));
                }
            }
        }
        changed | self.retry_device_answers()
    }

    /// Applies a request against the process runtime root, as a claim's apply
    /// does. Tests use it to judge one operation without a queue.
    #[cfg(test)]
    fn apply_device_request(&mut self, request: &Request, ctx: &Context) -> Outcome {
        self.apply_device_request_at(request, ctx)
    }

    pub(in crate::app) fn resolve_host_caller(&self, actor: &str) -> Result<HostCaller, HostCallerError> {
        if let Some(panel) = actor_panel(&self.board, actor) {
            return Ok(HostCaller::Panel {
                panel_id: panel.panel_id,
                workspace_id: panel.workspace_id,
            });
        }
        if let Some(panel_key) = manifest::live_host::parse_session_panel_actor(actor) {
            return self
                .board
                .panels
                .iter()
                .find(|panel| {
                    matches!(panel.kind, PanelKind::Shell | PanelKind::Command)
                        && manifest::live_host::panel_actor_key(&panel.local_id) == panel_key
                })
                .map(|panel| HostCaller::Panel {
                    panel_id: panel.id,
                    workspace_id: panel.workspace_id,
                })
                .ok_or(HostCallerError::CallerUnavailable);
        }
        if manifest::live_host::is_external_actor(actor) {
            if self.startup_chooser.is_some() {
                return Err(HostCallerError::SessionNotOpen);
            }
            let workspace_id = self
                .board
                .active_workspace
                .filter(|id| self.board.workspace(*id).is_some())
                .or_else(|| {
                    self.board
                        .focused
                        .and_then(|panel_id| self.board.panel_workspace_id(panel_id))
                })
                .or_else(|| self.board.workspaces.first().map(|workspace| workspace.id));
            return Ok(HostCaller::External { workspace_id });
        }
        Err(HostCallerError::CallerUnavailable)
    }

    fn device_panel_owned_by(&self, id: PanelId, owner: &str) -> bool {
        self.panel_render_caches
            .device_ui_state
            .get(&id)
            .and_then(|state| state.owner.as_deref())
            == Some(owner)
    }

    fn device_panel_in_caller_scope(&self, panel: &horizon_core::Panel, caller: HostCaller, owner: &str) -> bool {
        match caller {
            HostCaller::Panel { workspace_id, .. } => panel.workspace_id == workspace_id,
            HostCaller::External { workspace_id } => {
                Some(panel.workspace_id) == workspace_id || self.device_panel_owned_by(panel.id, owner)
            }
        }
    }

    /// Applies one `device_panel` request.
    fn apply_device_request_at(&mut self, request: &Request, ctx: &Context) -> Outcome {
        if request.host_instance != manifest::host_instance() {
            return Outcome::failed("wrong_host", "Request belongs to another Horizon host");
        }
        if request.deadline_at_millis <= manifest::now_millis() {
            return claim::request_expired();
        }
        let caller = match self.resolve_host_caller(&request.actor) {
            Ok(caller) => caller,
            Err(HostCallerError::SessionNotOpen) => {
                return Outcome::failed(
                    "session_not_open",
                    "Select or create a session in the Horizon window before using device_panel",
                );
            }
            Err(HostCallerError::CallerUnavailable) => {
                return Outcome::failed(
                    "caller_unavailable",
                    "The calling agent panel is no longer in this host",
                );
            }
        };
        match &request.operation {
            Operation::Create {
                endpoint,
                identity,
                ssh,
            } => self.create_device_viewer(endpoint, identity.clone(), ssh.clone(), caller, &request.actor, ctx),
            Operation::Desktop {
                ssh,
                identity,
                request_control,
            } => match desktop::options(caller, ssh.clone(), identity.clone(), *request_control) {
                Ok(options) => self.open_device_viewer(options, caller, &request.actor, ctx),
                Err(outcome) => *outcome,
            },
            Operation::ManagedDesktop {
                target_id,
                request_control,
            } => match desktop::managed_options(caller, target_id, *request_control) {
                Ok(options) => self.open_device_viewer(options, caller, &request.actor, ctx),
                Err(outcome) => *outcome,
            },
            Operation::List => {
                let ids: Vec<_> = self
                    .board
                    .panels
                    .iter()
                    .filter(|panel| {
                        panel.device().is_some() && self.device_panel_in_caller_scope(panel, caller, &request.actor)
                    })
                    .map(|panel| panel.id)
                    .collect();
                Outcome::Panels {
                    panels: ids
                        .into_iter()
                        .filter_map(|id| self.device_observation(id, &request.actor))
                        .collect(),
                }
            }
            Operation::Screenshot { input } => self.capture_panel(input, caller, &request.actor, ctx, false, None),
            operation => self.change_device_viewer(operation, caller, &request.actor, ctx),
        }
    }

    /// Applies one `browser_screenshot` request. Judges the manifest that the
    /// claim read on the coordination worker.
    fn apply_browser_screenshot_request(
        &mut self,
        request: &manifest::screenshot::Request,
        ctx: &Context,
        browser_manifest: Option<&manifest::BrowserManifest>,
    ) -> Outcome {
        if request.host_instance != manifest::host_instance() {
            return Outcome::failed("wrong_host", "Request belongs to another Horizon host");
        }
        if request.deadline_at_millis <= manifest::now_millis() {
            return claim::browser_screenshot_expired();
        }
        let Some(actor) = actor_panel(&self.board, &request.actor) else {
            return Outcome::failed(
                "caller_unavailable",
                "The calling agent panel is no longer in this host",
            );
        };
        let caller = HostCaller::Panel {
            panel_id: actor.panel_id,
            workspace_id: actor.workspace_id,
        };
        let manifest::screenshot::Operation::BrowserScreenshot { input } = &request.operation;
        let input = device::ScreenshotInput {
            panel_id: input.panel_id.clone(),
            copy_to_clipboard: input.copy_to_clipboard,
        };
        self.capture_panel(&input, caller, &request.actor, ctx, true, browser_manifest)
    }

    fn capture_panel(
        &mut self,
        input: &device::ScreenshotInput,
        caller: HostCaller,
        owner: &str,
        ctx: &Context,
        browser: bool,
        live: Option<&manifest::BrowserManifest>,
    ) -> Outcome {
        let Some(panel) = self.board.panels.iter().find(|panel| {
            panel.local_id == input.panel_id
                && if browser {
                    matches!(caller, HostCaller::Panel { workspace_id, .. } if panel.workspace_id == workspace_id)
                } else {
                    self.device_panel_in_caller_scope(panel, caller, owner)
                }
        }) else {
            return Outcome::failed("panel_unavailable", "Panel is unavailable in this workspace");
        };
        let id = panel.id;
        let capture = if browser {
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
            crate::screenshot::browser_image(browser).and_then(|image| {
                self.panel_render_caches
                    .browser_ui_state
                    .entry(id)
                    .or_default()
                    .screenshots
                    .export(ctx, input.panel_id.clone(), image, input.copy_to_clipboard)
            })
        } else {
            let Some(device) = panel.device() else {
                return Outcome::failed("not_device_panel", "Target is not a native Device viewer");
            };
            let state = self.panel_render_caches.device_ui_state.entry(id).or_default();
            if state.owner.as_deref().is_some_and(|claim| claim != owner) {
                return Outcome::failed("not_owner", "Another agent owns this Device viewer");
            }
            if device.is_shared_desktop() || device.is_sync_mirror() {
                return Outcome::failed("unsupported", "Shared desktops and mirrors do not allow agent capture");
            }
            state.screenshot_image().and_then(|image| {
                state
                    .screenshots
                    .export(ctx, input.panel_id.clone(), image, input.copy_to_clipboard)
            })
        };
        match capture {
            Ok(capture) => Outcome::Screenshot { capture },
            Err(message) => Outcome::failed("screenshot_unavailable", &message),
        }
    }

    fn create_device_viewer(
        &mut self,
        endpoint: &str,
        mut identity: Option<device::DeviceIdentity>,
        mut ssh: Option<device::SshRoute>,
        caller: HostCaller,
        owner: &str,
        ctx: &Context,
    ) -> Outcome {
        if let Some(identity) = &mut identity
            && let Err(error) = horizon_core::DevicePanelState::normalize_identity(identity)
        {
            return Outcome::failed("invalid_identity", &error.to_string());
        }
        if let Some(route) = &mut ssh
            && let Err(error) = route.normalize()
        {
            return Outcome::failed("invalid_ssh_route", &error);
        }
        // Only the route's own fields reach ssh; keys and options come from
        // this machine's SSH configuration, never from the caller. Host-key
        // checking is pinned strict on the command line, which ssh applies
        // before any config file, so a permissive `StrictHostKeyChecking` in
        // that configuration cannot let an unknown host use this machine's keys.
        let ssh_connection = ssh.map(|route| SshConnection {
            host: route.host,
            user: route.user,
            port: route.port,
            extra_args: mcp_route_ssh_args(),
            ..SshConnection::default()
        });
        let options = PanelOptions {
            kind: PanelKind::Device,
            device_identity: identity,
            command: Some(endpoint.into()),
            ssh_connection,
            ..PanelOptions::default()
        };
        self.open_device_viewer(options, caller, owner, ctx)
    }

    fn open_device_viewer(
        &mut self,
        mut options: PanelOptions,
        caller: HostCaller,
        owner: &str,
        ctx: &Context,
    ) -> Outcome {
        let desktop = options.command.is_none();
        let focused = self.board.focused;
        let created = match caller {
            HostCaller::Panel { panel_id, workspace_id } => {
                if options.device_managed_target.is_some()
                    && self.board.panel(panel_id).is_none_or(|panel| !panel.kind.is_agent())
                {
                    return Outcome::failed("caller_unavailable", "Managed desktops require an agent conversation");
                }
                if desktop {
                    desktop::place(&self.board, panel_id, &mut options);
                }
                self.create_agent_child_panel(options, workspace_id, panel_id)
            }
            HostCaller::External { workspace_id } => {
                let workspace_id = workspace_id.unwrap_or_else(|| self.ensure_workspace_visible(ctx));
                self.board.create_panel(options, workspace_id)
            }
        };
        let Ok(id) = created else {
            if desktop {
                return Outcome::failed(
                    "desktop_unavailable",
                    "Cannot open the shared desktop in this workspace",
                );
            }
            return Outcome::failed(
                "invalid_endpoint",
                "Device viewer requires a numeric loopback address and nonzero port",
            );
        };
        // Creating a viewer must not steal keyboard input from the caller.
        if let Some(focused) = focused {
            self.board.focus(focused);
        }
        let state = self.panel_render_caches.device_ui_state.entry(id).or_default();
        state.owner = Some(owner.into());
        if desktop {
            state.local_video = Some(horizon_core::LocalDirectVideo::new(
                self.session_store.home(),
                self.template_config.sync.device_mirror,
            ));
        }
        if let Some(device) = self.board.panel(id).and_then(horizon_core::Panel::device) {
            state.reconnect(ctx, device);
        }
        self.mark_runtime_dirty();
        ctx.request_repaint();
        self.single_device_observation(id, owner)
    }

    fn change_device_viewer(
        &mut self,
        operation: &Operation,
        caller: HostCaller,
        owner: &str,
        ctx: &Context,
    ) -> Outcome {
        let (Operation::Inspect { panel_id }
        | Operation::Visibility { panel_id, .. }
        | Operation::Reveal { panel_id }
        | Operation::Reconnect { panel_id }
        | Operation::Close { panel_id }
        | Operation::Video { panel_id, .. }) = operation
        else {
            return Outcome::failed("invalid_operation", "Expected a panel operation");
        };
        let Some(id) = self.board.panel_id_by_local_id(panel_id) else {
            return Outcome::failed("panel_unavailable", "Device panel is unavailable in this workspace");
        };
        let Some(panel) = self
            .board
            .panel(id)
            .filter(|panel| self.device_panel_in_caller_scope(panel, caller, owner))
        else {
            return Outcome::failed("panel_unavailable", "Device panel is unavailable in this workspace");
        };
        let panel_workspace_id = panel.workspace_id;
        let Some(device) = panel.device().cloned() else {
            return Outcome::failed("not_device_panel", "Target is not a native Device viewer");
        };
        let state = self.panel_render_caches.device_ui_state.entry(id).or_default();
        if matches!(operation, Operation::Inspect { .. }) {
            return self.single_device_observation(id, owner);
        }
        if (device.is_shared_desktop() || device.is_sync_mirror())
            && matches!(operation, Operation::Reconnect { .. } | Operation::Video { .. })
        {
            return Outcome::failed(
                "unsupported",
                "Shared desktops and mirrors do not allow a local reconnect or recording",
            );
        }
        let can_acquire = state.owner.is_none() && matches!(operation, Operation::Reconnect { .. });
        if state.owner.as_deref() != Some(owner) && !can_acquire {
            return Outcome::failed(
                "not_owner",
                "Only the owning agent may mutate this Device panel; reconnect explicitly to acquire an unowned viewer",
            );
        }
        match operation {
            Operation::Video { action, .. } => return state.video(*action),
            Operation::Reconnect { .. } => {
                state.owner = Some(owner.into());
                state.reconnect(ctx, &device);
            }
            Operation::Visibility { visible, .. } => {
                self.board.set_panel_visible(id, *visible);
                if !visible && self.fullscreen_panel == Some(id) {
                    self.fullscreen_panel = None;
                }
                if !visible
                    && self.board.focused.is_none()
                    && let Some(panel_id) = caller.caller_panel_id()
                {
                    self.board.focus(panel_id);
                }
                self.mark_runtime_dirty();
                ctx.request_repaint();
            }
            Operation::Reveal { .. } => {
                if self.device_reveal_navigation_preserved(id) {
                    return Outcome::failed(
                        "navigation_preserved",
                        "This viewer is restored or was already presented. Continue background inspection and testing; use the UI to bring it back into view.",
                    );
                }
                self.reveal_device_viewer(ctx, id, panel_workspace_id);
            }
            Operation::Close { panel_id } => {
                if self.fullscreen_panel == Some(id) {
                    self.fullscreen_panel = None;
                }
                let focused = self.board.focused == Some(id);
                let _ = self.close_panel_returning_teardown(id);
                // Dropping DeviceUiState joins the worker and releases its socket.
                self.panel_render_caches.device_ui_state.remove(&id);
                if focused && let Some(panel_id) = caller.caller_panel_id() {
                    self.board.focus(panel_id);
                }
                self.mark_runtime_dirty();
                ctx.request_repaint();
                return Outcome::Closed {
                    panel_id: panel_id.clone(),
                };
            }
            _ => {}
        }
        self.single_device_observation(id, owner)
    }

    fn single_device_observation(&mut self, id: PanelId, owner: &str) -> Outcome {
        self.device_observation(id, owner).map_or_else(
            || Outcome::failed("panel_unavailable", "Device panel closed"),
            |panel| Outcome::Panels { panels: vec![panel] },
        )
    }

    fn device_reveal_navigation_preserved(&self, id: PanelId) -> bool {
        // Restored viewers have unknown presentation history. Reconnecting
        // acquires their transport, never permission to replace the saved view.
        self.board
            .panel(id)
            .and_then(horizon_core::Panel::device)
            .is_some_and(|device| !device.connect_on_start)
            || self
                .panel_render_caches
                .device_ui_state
                .get(&id)
                .is_some_and(crate::device_widget::DeviceUiState::presented_once)
    }

    fn reveal_device_viewer(&mut self, ctx: &Context, id: PanelId, workspace_id: WorkspaceId) {
        self.panel_render_caches
            .device_ui_state
            .entry(id)
            .or_default()
            .host
            .requested();
        let focused = self.board.focused;
        let active_workspace = self.board.active_workspace;
        self.board.set_panel_visible(id, true);
        if let Some(workspace) = self.board.workspace_mut(workspace_id) {
            workspace.collapsed = false;
        }
        let local = self
            .board
            .workspace(workspace_id)
            .map(|workspace| workspace.local_id.clone());
        let focused = if let Some(state) = local.and_then(|local| self.detached_workspaces.get_mut(&local)) {
            // The detached viewport applies this using its own geometry next frame.
            // Never send an OS Focus command from an automated reveal.
            state.pending_device_reveal = Some(id);
            focused
        } else {
            if self.fullscreen_panel.is_some_and(|current| current != id) {
                self.fullscreen_panel = None;
            }
            let pending = match self.panel_render_caches.pending_device_reveal.take() {
                Some(mut pending) => {
                    pending.id = id;
                    pending
                }
                None => PendingDeviceReveal {
                    id,
                    restored_fullscreen: None,
                    deadline: Instant::now() + Duration::from_secs(2),
                },
            };
            self.panel_render_caches.pending_device_reveal = Some(pending);
            focused
        };
        self.board.focused = focused;
        self.board.active_workspace = active_workspace;
        self.mark_runtime_dirty();
        ctx.request_repaint();
    }

    pub(super) fn apply_pending_root_device_reveal(&mut self, ctx: &Context) {
        let Some(pending) = self.panel_render_caches.pending_device_reveal.take() else {
            return;
        };
        if self.device_reveal_navigation_preserved(pending.id) {
            return;
        }
        if !self.board.panel(pending.id).is_some_and(|panel| {
            panel.visible && panel.device().is_some() && !self.workspace_is_detached(panel.workspace_id)
        }) {
            return;
        }
        if pending.restored_fullscreen.as_ref().is_some_and(|expected| {
            ctx.input(|input| input.viewport().fullscreen.unwrap_or(false)) != expected.fullscreen
                || (!expected.fullscreen && (ctx.content_rect().size() - expected.size).abs().max_elem() > 2.0)
        }) {
            if Instant::now() < pending.deadline {
                self.panel_render_caches.pending_device_reveal = Some(pending);
                ctx.request_repaint_after(Duration::from_millis(16));
                return;
            }
            tracing::warn!(
                panel_id = pending.id.0,
                "Device reveal restoration timed out; using current window geometry"
            );
        }
        // Fit after layout and the bounded restoration wait. The window manager
        // may constrain the restored size, so expiry uses the available canvas.
        let canvas = self.canvas_rect(ctx);
        self.reveal_device_in_rect(pending.id, canvas);
        self.record_applied_device_reveal(pending.id, canvas);
    }

    pub(super) fn apply_pending_device_reveal(&mut self, local: &str, canvas: egui::Rect) {
        let pending = self
            .detached_workspaces
            .get_mut(local)
            .and_then(|state| state.pending_device_reveal.take());
        let Some(id) = pending else { return };
        if self.device_reveal_navigation_preserved(id) {
            return;
        }
        let valid = self.board.panel(id).is_some_and(|panel| {
            panel.device().is_some()
                && self
                    .board
                    .workspace(panel.workspace_id)
                    .is_some_and(|workspace| workspace.local_id == local)
        });
        if valid {
            let focused = self.board.focused;
            let active_workspace = self.board.active_workspace;
            self.reveal_device_in_rect(id, canvas);
            self.record_applied_device_reveal(id, canvas);
            self.board.focused = focused;
            self.board.active_workspace = active_workspace;
        }
    }

    pub(super) fn device_observation(&mut self, id: PanelId, owner: &str) -> Option<PanelState> {
        let panel = self.board.panel(id)?;
        let mirror = self.device_mirror_status.device_mirror(&panel.local_id);
        let mut state = self
            .panel_render_caches
            .device_ui_state
            .entry(id)
            .or_default()
            .observation(panel.local_id.clone(), panel.device()?, panel.visible, owner);
        state.mirror = mirror;
        Some(state)
    }
}

#[cfg(test)]
mod tests {
    mod claimed_requests;
    mod desktop_share;
    mod reveal;
    mod reveal_wait;

    use super::*;
    use crate::app::test_support::{editor_workspace_state, test_app_with_startup};
    use horizon_core::{RuntimeState, StartupDecision};

    fn app() -> (tempfile::TempDir, Context, HorizonApp) {
        let runtime = RuntimeState {
            workspaces: vec![
                editor_workspace_state("first", [0.0, 0.0]),
                editor_workspace_state("second", [900.0, 0.0]),
            ],
            ..RuntimeState::default()
        };
        let (temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(runtime),
        });
        // No live agent process is needed to exercise host authorization.
        app.board.panels[0].kind = PanelKind::Claude;
        app.board.panels[1].kind = PanelKind::Claude;
        (temp, ctx, app)
    }

    fn request(app: &HorizonApp, operation: Operation) -> Request {
        Request {
            request_id: "test".into(),
            actor: format!("horizon:{}", app.board.panels[0].local_id),
            host_instance: manifest::host_instance().into(),
            deadline_at_millis: manifest::now_millis() + 10_000,
            operation,
        }
    }

    #[test]
    fn video_requires_same_workspace_and_exact_owner_for_all_actions() {
        let (_temp, ctx, mut app) = app();
        let created = one(app.apply_device_request(
            &request(
                &app,
                Operation::Create {
                    endpoint: "127.0.0.1:1".into(),
                    identity: None,
                    ssh: None,
                },
            ),
            &ctx,
        ));
        let id = app.board.panel_id_by_local_id(&created.panel_id).unwrap();
        for action in [
            device::VideoAction::Start,
            device::VideoAction::Status,
            device::VideoAction::Stop,
        ] {
            let req = request(
                &app,
                Operation::Video {
                    panel_id: created.panel_id.clone(),
                    action,
                },
            );
            for owner in [None, Some("another-agent".to_string())] {
                app.panel_render_caches.device_ui_state.get_mut(&id).unwrap().owner = owner;
                assert!(
                    matches!(app.apply_device_request(&req, &ctx), Outcome::Failed { code, .. } if code == "not_owner")
                );
            }
            app.panel_render_caches.device_ui_state.get_mut(&id).unwrap().owner = Some(req.actor.clone());
            let other = app.board.panels[1].workspace_id;
            let original = app.board.panel(id).unwrap().workspace_id;
            app.board.panel_mut(id).unwrap().workspace_id = other;
            assert!(
                matches!(app.apply_device_request(&req, &ctx), Outcome::Failed { code, .. } if code == "panel_unavailable")
            );
            app.board.panel_mut(id).unwrap().workspace_id = original;
            assert!(
                matches!(app.apply_device_request(&req, &ctx), Outcome::Failed { code, .. } if code == "video_unavailable")
            );
        }
    }

    #[test]
    fn browser_screenshot_checks_scope_ownership_handoff_and_dispatches_source_pixels() {
        use crate::test_egui::DiscardTextures as _;
        use horizon_core::{
            Panel, PanelContent,
            browser::{BrowserPanelState, BrowserStatus},
        };
        let (temp, ctx, mut app) = app();
        let image = egui::ColorImage::filled([3, 2], egui::Color32::BLUE);
        let mut seed = crate::screenshot::Screenshots::default();
        let source = seed.export(&ctx, "seed".into(), image.clone(), false).unwrap();
        let mut browser = BrowserPanelState::inert();
        browser
            .frame_slot
            .store_png(&std::fs::read(&source.path).unwrap())
            .unwrap();
        browser.status = BrowserStatus::Ready;
        let id = PanelId(999);
        let mut panel = Panel::from_content(
            id,
            app.board.panels[0].workspace_id,
            PanelKind::Browser,
            PanelContent::Browser(Box::new(browser)),
        );
        panel.visible = false;
        let local = panel.local_id.clone();
        app.board.panels.push(panel);
        let capture_request = manifest::screenshot::Request {
            request_id: "req".into(),
            actor: format!("horizon:{}", app.board.panels[0].local_id),
            host_instance: manifest::host_instance().into(),
            deadline_at_millis: manifest::now_millis() + 60_000,
            operation: manifest::screenshot::Operation::BrowserScreenshot {
                input: manifest::screenshot::ScreenshotInput {
                    panel_id: local.clone(),
                    copy_to_clipboard: true,
                },
            },
        };
        let path = manifest::manifest_path_for_root(temp.path(), &local);
        let live = manifest::BrowserManifest {
            panel_local_id: local,
            host: Some(manifest::host_instance().into()),
            workspace: Some(manifest::ManifestWorkspace::new(
                manifest::host_instance(),
                "workspace",
                vec![capture_request.actor.clone()],
            )),
            owner: Some(manifest::ManifestOwner {
                name: capture_request.actor.clone(),
                tty: None,
                updated_at: manifest::now_millis(),
            }),
            ..manifest::BrowserManifest::default()
        };
        manifest::write_at(&path, &live).unwrap();
        let view = app.canvas_view;
        let focused = app.board.focused;
        let mut outcome = None;
        let output = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                outcome = Some(capture_after_claim_read(
                    &mut app,
                    ui.ctx(),
                    temp.path(),
                    &capture_request,
                ));
            })
            .discard_textures();
        let Outcome::Screenshot { capture } = outcome.unwrap() else {
            panic!("browser capture failed")
        };
        assert_eq!((capture.width, capture.height), (3, 2));
        assert!(capture.path.exists() && capture.clipboard_requested);
        assert!(
            matches!(&output.platform_output.commands[..], [egui::OutputCommand::CopyImage(copied)] if copied == &image)
        );
        assert_eq!(app.canvas_view, view);
        assert_eq!(app.board.focused, focused);
        assert!(!app.board.panel(id).unwrap().visible);
        assert_browser_capture_refusals(&mut app, &ctx, temp.path(), id, &capture_request, &path, live);
    }

    fn assert_browser_capture_refusals(
        app: &mut HorizonApp,
        ctx: &Context,
        root: &Path,
        id: PanelId,
        capture_request: &manifest::screenshot::Request,
        path: &Path,
        mut live: manifest::BrowserManifest,
    ) {
        let mut foreign = capture_request.clone();
        foreign.actor = format!("horizon:{}", app.board.panels[1].local_id);
        assert!(
            matches!(capture_after_claim_read(app, ctx, root, &foreign), Outcome::Failed { code, .. } if code == "panel_unavailable")
        );
        live.owner = Some(manifest::ManifestOwner {
            name: "another-agent".into(),
            tty: None,
            updated_at: manifest::now_millis(),
        });
        manifest::write_at(path, &live).unwrap();
        assert!(
            matches!(capture_after_claim_read(app, ctx, root, capture_request), Outcome::Failed { code, .. } if code == "not_owner")
        );
        live.owner.as_mut().unwrap().name.clone_from(&capture_request.actor);
        assert_browser_manifest_authorization(app, ctx, root, capture_request, path, &live);
        live.owner = None;
        manifest::write_at(path, &live).unwrap();
        assert!(
            matches!(capture_after_claim_read(app, ctx, root, capture_request), Outcome::Failed { code, .. } if code == "not_owner")
        );
        live.owner = Some(manifest::ManifestOwner {
            name: capture_request.actor.clone(),
            tty: None,
            updated_at: manifest::now_millis() - manifest::OWNER_TTL_MILLIS - 1_000,
        });
        manifest::write_at(path, &live).unwrap();
        assert!(
            matches!(capture_after_claim_read(app, ctx, root, capture_request), Outcome::Failed { code, .. } if code == "not_owner")
        );
        live.owner.as_mut().unwrap().updated_at = manifest::now_millis();
        live.user_active = true;
        live.user_active_at = manifest::now_millis();
        manifest::write_at(path, &live).unwrap();
        assert!(
            matches!(capture_after_claim_read(app, ctx, root, capture_request), Outcome::Failed { code, .. } if code == "handoff_pending")
        );
        live.user_active_at = manifest::now_millis() - 6_000;
        manifest::write_at(path, &live).unwrap();
        assert!(matches!(
            capture_after_claim_read(app, ctx, root, capture_request),
            Outcome::Screenshot { .. }
        ));
        live.user_active = false;
        live.handoff = Some(manifest::ManifestHandoff {
            request_id: "handoff".into(),
            reason: "test".into(),
            requested_at: manifest::now_millis(),
            done: false,
        });
        manifest::write_at(path, &live).unwrap();
        assert!(
            matches!(capture_after_claim_read(app, ctx, root, capture_request), Outcome::Failed { code, .. } if code == "handoff_pending")
        );
        live.handoff = None;
        manifest::write_at(path, &live).unwrap();
        app.board.panel_mut(id).unwrap().browser_mut().unwrap().handoff_reason = Some("local handoff".into());
        assert!(
            matches!(capture_after_claim_read(app, ctx, root, capture_request), Outcome::Failed { code, .. } if code == "handoff_pending")
        );
        app.board.panel_mut(id).unwrap().browser_mut().unwrap().handoff_reason = None;
        app.board
            .panel_mut(id)
            .unwrap()
            .browser_mut()
            .unwrap()
            .frame_slot
            .clear();
        assert!(
            matches!(capture_after_claim_read(app, ctx, root, capture_request), Outcome::Failed { code, .. } if code == "screenshot_unavailable")
        );
    }

    fn assert_browser_manifest_authorization(
        app: &mut HorizonApp,
        ctx: &Context,
        root: &Path,
        request: &manifest::screenshot::Request,
        path: &Path,
        baseline: &manifest::BrowserManifest,
    ) {
        for variant in ["foreign-host", "missing-stamp", "foreign-actor", "wrong-panel"] {
            let mut live = baseline.clone();
            match variant {
                "foreign-host" => {
                    live.host = Some("foreign-host".into());
                    live.workspace.as_mut().unwrap().host_instance = "foreign-host".into();
                }
                "missing-stamp" => live.workspace = None,
                "foreign-actor" => live.workspace.as_mut().unwrap().actors.clear(),
                _ => live.panel_local_id = "another-panel".into(),
            }
            manifest::write_at(path, &live).unwrap();
            assert!(
                matches!(capture_after_claim_read(app, ctx, root, request), Outcome::Failed { code, .. } if code == "panel_unavailable"),
                "{variant}",
            );
        }
    }

    #[test]
    fn screenshot_exports_hidden_connected_viewers_without_navigation_or_input_and_checks_scope() {
        let (_temp, ctx, mut app) = app();
        let create = request(
            &app,
            Operation::Create {
                endpoint: "127.0.0.1:5900".into(),
                identity: None,
                ssh: None,
            },
        );
        let created = one(app.apply_device_request(&create, &ctx));
        let id = app.board.panel_id_by_local_id(&created.panel_id).unwrap();
        let owner = create.actor.clone();
        app.panel_render_caches
            .device_ui_state
            .insert(id, crate::device_widget::DeviceUiState::connected_fixture(&owner));
        app.board.set_panel_visible(id, false);
        let view = app.canvas_view;
        let focused = app.board.focused;
        let capture_request = request(
            &app,
            Operation::Screenshot {
                input: device::ScreenshotInput {
                    panel_id: created.panel_id.clone(),
                    copy_to_clipboard: false,
                },
            },
        );
        let Outcome::Screenshot { capture } = app.apply_device_request(&capture_request, &ctx) else {
            panic!("capture failed")
        };
        assert_eq!((capture.width, capture.height), (4, 4));
        assert!(capture.path.exists());
        assert!(!capture.clipboard_requested);
        assert_eq!(app.canvas_view, view);
        assert_eq!(app.board.focused, focused);
        assert!(!app.board.panel(id).unwrap().visible);
        let mut other = capture_request.clone();
        other.actor = format!("horizon:{}", app.board.panels[1].local_id);
        assert!(
            matches!(app.apply_device_request(&other, &ctx), Outcome::Failed { code, .. } if code == "panel_unavailable")
        );
        app.board.panels[1].workspace_id = app.board.panels[0].workspace_id;
        assert!(matches!(app.apply_device_request(&other, &ctx), Outcome::Failed { code, .. } if code == "not_owner"));
        other = capture_request.clone();
        other.host_instance = "wrong-host".into();
        assert!(matches!(app.apply_device_request(&other, &ctx), Outcome::Failed { code, .. } if code == "wrong_host"));
        other = capture_request.clone();
        other.deadline_at_millis = 0;
        assert!(
            matches!(app.apply_device_request(&other, &ctx), Outcome::Failed { code, .. } if code == "request_expired")
        );
        app.panel_render_caches
            .device_ui_state
            .insert(id, crate::device_widget::DeviceUiState::default());
        assert!(!capture.path.exists());
        assert!(
            matches!(app.apply_device_request(&capture_request, &ctx), Outcome::Failed { code, .. } if code == "screenshot_unavailable")
        );
    }

    /// Polls the request pump until it reports a claimed request applied.
    fn pump_until_applied(bridge: &crate::app::DeviceRequestBridge) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !bridge.poll_on_ui_thread() {
            assert!(Instant::now() < deadline, "the pump never applied the claimed request");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Polls the request pump until `request` has an answer, within a bound.
    fn pump_until_answered(bridge: &crate::app::DeviceRequestBridge, root: &Path, request: &Request) -> Outcome {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            bridge.poll_on_ui_thread();
            if let Some(outcome) = device::take_result_at(root, request).expect("result") {
                return outcome;
            }
            assert!(Instant::now() < deadline, "the pump never answered the request");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Applies a browser capture as a frame does after its claim: the claim job
    /// read the manifest on the coordination worker.
    fn capture_after_claim_read(
        app: &mut HorizonApp,
        ctx: &Context,
        root: &Path,
        request: &manifest::screenshot::Request,
    ) -> Outcome {
        let live = claim::claimed_browser_manifest(Some(root), request);
        app.apply_browser_screenshot_request(request, ctx, live.as_ref())
    }

    fn one(outcome: Outcome) -> PanelState {
        let Outcome::Panels { mut panels } = outcome else {
            panic!("expected panels: {outcome:?}")
        };
        assert_eq!(panels.len(), 1);
        panels.remove(0)
    }

    #[test]
    fn a_queued_list_is_answered_without_running_a_frame() {
        let root = tempfile::tempdir().expect("temp dir");
        let (_temp, ctx, app) = app();
        let actor = format!("horizon:{}", app.board.panels[0].local_id);
        let host = manifest::host_instance();
        let request = device::enqueue_at(
            root.path(),
            manifest::AgentIdentity::new(&actor, Some(host)),
            Operation::List,
            Duration::from_secs(5),
        )
        .expect("enqueue");
        let bridge = crate::app::DeviceRequestBridge::with_root(root.path().to_path_buf());
        bridge.install(app, ctx);
        let outcome = pump_until_answered(&bridge, root.path(), &request);
        assert!(matches!(outcome, Outcome::Panels { .. }));
        assert!(!bridge.poll_on_ui_thread(), "an answered queue applies nothing more");
    }

    #[test]
    fn superseded_reveal_remains_requested_without_claiming_canvas_application() {
        let (_temp, ctx, mut app) = app();
        let mut ids = Vec::new();
        for _ in 0..2 {
            let create = request(
                &app,
                Operation::Create {
                    endpoint: "127.0.0.1:5900".into(),
                    identity: None,
                    ssh: None,
                },
            );
            let panel = one(app.apply_device_request(&create, &ctx));
            let id = app.board.panel_id_by_local_id(&panel.panel_id).unwrap();
            let reveal = request(
                &app,
                Operation::Reveal {
                    panel_id: panel.panel_id,
                },
            );
            one(app.apply_device_request(&reveal, &ctx));
            ids.push(id);
        }
        app.apply_pending_root_device_reveal(&ctx);
        app.capture_root_device_presentation(app.canvas_rect(&ctx));
        app.record_root_device_presentation(&ctx);
        let observations: Vec<_> = ids
            .iter()
            .map(|id| app.panel_render_caches.device_ui_state[id].host.observation().unwrap())
            .collect();
        assert_eq!(observations[0].reveal_requests, 1);
        assert_eq!(observations[0].applied_reveal_request, 0);
        assert_eq!(observations[0].view_changed_since_reveal, None);
        assert_eq!(observations[1].reveal_requests, 1);
        assert_eq!(observations[1].applied_reveal_request, 1);
        assert_eq!(observations[1].view_changed_since_reveal, Some(false));
    }

    #[test]
    fn lifecycle_preserves_other_panels_and_never_calls_creation_live_image_proof() {
        let (_temp, ctx, mut app) = app();
        let original_ids: Vec<_> = app.board.panels.iter().map(|p| p.local_id.clone()).collect();
        let create = request(
            &app,
            Operation::Create {
                identity: None,
                endpoint: "127.0.0.1:5900".into(),
                ssh: None,
            },
        );
        let panel = one(app.apply_device_request(&create, &ctx));
        assert!(panel.visible && panel.owned_by_caller);
        assert!(!panel.image.image_received && !panel.image.image_displayed);
        let id = panel.panel_id;
        for visible in [false, true] {
            let request = request(
                &app,
                Operation::Visibility {
                    panel_id: id.clone(),
                    visible,
                },
            );
            assert_eq!(one(app.apply_device_request(&request, &ctx)).visible, visible);
        }
        let close = request(&app, Operation::Close { panel_id: id.clone() });
        assert!(matches!(app.apply_device_request(&close, &ctx), Outcome::Closed { .. }));
        assert_eq!(
            app.board.panels.iter().map(|p| p.local_id.clone()).collect::<Vec<_>>(),
            original_ids
        );
        assert!(matches!(app.apply_device_request(&close, &ctx), Outcome::Failed { .. }));
    }

    #[test]
    fn host_workspace_owner_expiry_and_endpoint_checks_precede_mutation() {
        let (_temp, ctx, mut app) = app();
        for endpoint in ["localhost:5900", "192.0.2.1:5900", "127.0.0.1:0"] {
            let create = request(
                &app,
                Operation::Create {
                    identity: None,
                    endpoint: endpoint.into(),
                    ssh: None,
                },
            );
            assert!(matches!(
                app.apply_device_request(&create, &ctx),
                Outcome::Failed { .. }
            ));
        }
        let create = request(
            &app,
            Operation::Create {
                identity: None,
                endpoint: "127.0.0.1:5900".into(),
                ssh: None,
            },
        );
        let panel = one(app.apply_device_request(&create, &ctx));
        let mut close = request(
            &app,
            Operation::Close {
                panel_id: panel.panel_id.clone(),
            },
        );
        close.host_instance = "another-host".into();
        assert!(matches!(app.apply_device_request(&close, &ctx), Outcome::Failed { .. }));
        close.host_instance = manifest::host_instance().into();
        close.deadline_at_millis = 0;
        assert!(matches!(app.apply_device_request(&close, &ctx), Outcome::Failed { .. }));
        close.deadline_at_millis = manifest::now_millis() + 10_000;
        close.actor = format!("horizon:{}", app.board.panels[1].local_id);
        assert!(matches!(app.apply_device_request(&close, &ctx), Outcome::Failed { .. }));
        // Move the other agent into the same workspace: discovery succeeds, ownership still refuses close.
        app.board.panels[1].workspace_id = app.board.panels[0].workspace_id;
        assert!(matches!(app.apply_device_request(&close, &ctx), Outcome::Failed { code, .. } if code == "not_owner"));
        close.operation = Operation::Inspect {
            panel_id: panel.panel_id,
        };
        assert!(!one(app.apply_device_request(&close, &ctx)).owned_by_caller);
    }
    #[test]
    fn reveal_preserves_focus_and_connection_while_restoring_visibility() {
        let (_temp, ctx, mut app) = app();
        let create = request(
            &app,
            Operation::Create {
                identity: None,
                endpoint: "127.0.0.1:5900".into(),
                ssh: None,
            },
        );
        let initial = one(app.apply_device_request(&create, &ctx));
        let id = app.board.panel_id_by_local_id(&initial.panel_id).unwrap();
        let caller = app.board.panels[0].id;
        let workspace = app.board.panels[0].workspace_id;
        app.board.set_panel_visible(id, false);
        app.board.panel_mut(id).unwrap().layout.position = [5000.0, 5000.0];
        app.board.workspace_mut(workspace).unwrap().collapsed = true;
        app.board.focus(caller);
        app.fullscreen_panel = Some(caller);
        let before = app.canvas_view;
        let reveal = request(
            &app,
            Operation::Reveal {
                panel_id: initial.panel_id,
            },
        );
        let observed = one(app.apply_device_request(&reveal, &ctx));
        app.apply_pending_root_device_reveal(&ctx);
        assert!(observed.visible);
        assert!(!app.board.workspace(workspace).unwrap().collapsed);
        assert_eq!(app.board.focused, Some(caller));
        assert!(app.fullscreen_panel.is_none());
        assert_ne!(app.canvas_view, before);
        assert_eq!(
            observed.diagnostics.unwrap().connection_generation,
            initial.diagnostics.unwrap().connection_generation
        );
        assert!(
            !observed.image.image_displayed,
            "reveal must not fabricate a painted image"
        );
    }

    #[test]
    fn detached_reveal_queues_its_own_canvas_without_focusing_the_window() {
        let (_temp, ctx, mut app) = app();
        let create = request(
            &app,
            Operation::Create {
                identity: None,
                endpoint: "127.0.0.1:5900".into(),
                ssh: None,
            },
        );
        let initial = one(app.apply_device_request(&create, &ctx));
        let id = app.board.panel_id_by_local_id(&initial.panel_id).unwrap();
        let workspace = app.board.panels[0].workspace_id;
        let local = app.board.workspace(workspace).unwrap().local_id.clone();
        app.detach_workspace(workspace);
        app.board.panel_mut(id).unwrap().layout.position = [5000.0, 5000.0];
        let caller = app.board.panels[1].id;
        app.board.focus(caller);
        let root_view = app.canvas_view;
        let active_workspace = app.board.active_workspace;
        let reveal = request(
            &app,
            Operation::Reveal {
                panel_id: initial.panel_id,
            },
        );
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = one(app.apply_device_request(&reveal, ui.ctx()));
        });
        output.textures_delta.clear();
        assert!(output.viewport_output.values().all(|viewport| {
            !viewport
                .commands
                .iter()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::Focus))
        }));
        assert_eq!(app.canvas_view, root_view);
        assert_eq!(app.board.focused, Some(caller));
        assert_eq!(app.board.active_workspace, active_workspace);
        assert_eq!(app.detached_workspaces[&local].pending_device_reveal, Some(id));
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 900.0));
        app.canvas_view = app.detached_workspaces[&local].canvas_view;
        app.apply_pending_device_reveal(&local, canvas);
        let panel = app.board.panel(id).unwrap();
        let rect = egui::Rect::from_min_size(
            egui::Pos2::from(panel.layout.position),
            egui::Vec2::from(panel.layout.size),
        );
        let transform = crate::app::view::canvas_scene_transform(canvas, app.canvas_view);
        assert!(canvas.intersects(transform * rect));
        assert!(app.detached_workspaces[&local].pending_device_reveal.is_none());
        assert_eq!(app.board.focused, Some(caller));
        assert_eq!(app.board.active_workspace, active_workspace);
    }

    #[test]
    fn restored_viewer_requires_explicit_reconnect_to_acquire_ownership() {
        let (_temp, ctx, mut app) = app();
        let saved = horizon_core::PanelState {
            kind: PanelKind::Device,
            command: Some("127.0.0.1:1".into()),
            ..Default::default()
        };
        let id = app
            .board
            .create_panel(
                saved.to_panel_options(&horizon_core::browser::BrowserConfig::default()),
                app.board.panels[0].workspace_id,
            )
            .unwrap();
        let panel = app.board.panel(id).unwrap();
        assert!(!panel.device().unwrap().connect_on_start);
        let local_id = panel.local_id.clone();
        let inspect = request(
            &app,
            Operation::Inspect {
                panel_id: local_id.clone(),
            },
        );
        let stopped = one(app.apply_device_request(&inspect, &ctx));
        assert!(!stopped.owned_by_caller && !stopped.image.image_received && !stopped.image.image_displayed);
        assert_eq!(stopped.connection, device::Connection::Stopped);
        let close = request(
            &app,
            Operation::Close {
                panel_id: local_id.clone(),
            },
        );
        assert!(matches!(app.apply_device_request(&close, &ctx), Outcome::Failed { code, .. } if code == "not_owner"));
        let reconnect = request(&app, Operation::Reconnect { panel_id: local_id });
        let acquired = one(app.apply_device_request(&reconnect, &ctx));
        assert!(acquired.owned_by_caller);
        assert!(!acquired.image.image_received && !acquired.image.image_displayed);
        assert!(matches!(app.apply_device_request(&close, &ctx), Outcome::Closed { .. }));
    }
    #[test]
    fn create_list_and_inspect_share_normalized_supplied_identity() {
        let (_temp, ctx, mut app) = app();
        let identity = device::DeviceIdentity {
            machine_name: Some("  Lab workstation  ".into()),
            hostname: Some("lab-host".into()),
            ip_addresses: vec!["192.0.2.10".parse().unwrap()],
            tailscale_name: Some("lab-host.example.ts.net".into()),
        };
        let create = request(
            &app,
            Operation::Create {
                endpoint: "127.0.0.1:5900".into(),
                identity: Some(identity),
                ssh: None,
            },
        );
        let created = one(app.apply_device_request(&create, &ctx));
        assert_eq!(
            created.identity.as_ref().unwrap().machine_name.as_deref(),
            Some("Lab workstation")
        );
        for operation in [
            Operation::List,
            Operation::Inspect {
                panel_id: created.panel_id,
            },
        ] {
            let request = request(&app, operation);
            let observed = one(app.apply_device_request(&request, &ctx));
            assert_eq!(observed.identity, created.identity);
        }
        let count = app.board.panels.len();
        let invalid = request(
            &app,
            Operation::Create {
                endpoint: "127.0.0.1:5900".into(),
                identity: Some(device::DeviceIdentity {
                    machine_name: Some("a".repeat(257)),
                    ..Default::default()
                }),
                ssh: None,
            },
        );
        assert!(
            matches!(app.apply_device_request(&invalid, &ctx), Outcome::Failed { code, .. } if code == "invalid_identity")
        );
        assert_eq!(app.board.panels.len(), count);
    }

    #[test]
    fn create_with_an_ssh_route_tunnels_the_viewer_and_reports_the_route() {
        let (_temp, ctx, mut app) = app();
        let route = device::SshRoute {
            host: " lab.example ".into(),
            user: Some("deploy".into()),
            port: Some(2222),
        };
        let create = request(
            &app,
            Operation::Create {
                endpoint: "127.0.0.1:5901".into(),
                identity: None,
                ssh: Some(route),
            },
        );
        let created = one(app.apply_device_request(&create, &ctx));
        let normalized = device::SshRoute {
            host: "lab.example".into(),
            user: Some("deploy".into()),
            port: Some(2222),
        };
        assert_eq!(
            created.endpoint, "127.0.0.1:5901",
            "the endpoint is the host's loopback"
        );
        assert_eq!(created.ssh, Some(normalized.clone()));
        let panel = app
            .board
            .panels
            .iter()
            .find(|panel| panel.local_id == created.panel_id)
            .expect("device panel");
        let tunnel = panel
            .device()
            .and_then(|device| device.ssh_tunnel.clone())
            .expect("tunnel");
        assert_eq!(tunnel.host, "lab.example");
        assert_eq!(tunnel.user.as_deref(), Some("deploy"));
        assert_eq!(tunnel.port, Some(2222));
        assert!(
            tunnel.identity_file.is_none() && tunnel.proxy_jump.is_none(),
            "only the route's own fields reach ssh"
        );
        assert_eq!(
            tunnel.extra_args,
            ["-o", "StrictHostKeyChecking=yes"],
            "strict host-key checking is pinned, not inherited from ssh_config"
        );
        let argv = tunnel.stdio_forward_args("127.0.0.1:5901");
        let strict = argv
            .windows(2)
            .position(|pair| pair == ["-o", "StrictHostKeyChecking=yes"])
            .expect("strict host-key checking on the tunnel command line");
        assert!(
            argv.iter().position(|arg| arg == "deploy@lab.example") > Some(strict),
            "the option precedes the destination, so ssh applies it before any config file: {argv:?}"
        );
        assert_eq!(
            panel.ssh_connection.as_ref(),
            Some(&tunnel),
            "persisted like an SSH panel"
        );
        let listed = one(app.apply_device_request(&request(&app, Operation::List), &ctx));
        assert_eq!(listed.ssh, Some(normalized));

        let count = app.board.panels.len();
        for host in ["-oProxyCommand=id", " ", "lab example", "lab;id", "lab$(id)"] {
            let invalid = request(
                &app,
                Operation::Create {
                    endpoint: "127.0.0.1:5901".into(),
                    identity: None,
                    ssh: Some(device::SshRoute {
                        host: host.into(),
                        ..Default::default()
                    }),
                },
            );
            assert!(
                matches!(app.apply_device_request(&invalid, &ctx), Outcome::Failed { code, .. } if code == "invalid_ssh_route"),
                "{host:?}"
            );
        }
        assert_eq!(app.board.panels.len(), count, "a refused route creates nothing");
    }

    #[test]
    fn shell_panel_and_external_callers_place_viewers_in_scope_and_isolate_ownership() {
        let (_temp, ctx, mut app) = app();
        // Second workspace holds a local Shell panel, while the first workspace stays active.
        app.board.panels[1].kind = PanelKind::Shell;
        let first_ws = app.board.panels[0].workspace_id;
        let second_ws = app.board.panels[1].workspace_id;
        app.board.active_workspace = Some(first_ws);

        let shell_actor_a = manifest::live_host::session_panel_actor(
            &manifest::live_host::panel_actor(&app.board.panels[1].local_id),
            "sessa",
        )
        .unwrap();
        let shell_actor_b = manifest::live_host::session_panel_actor(
            &manifest::live_host::panel_actor(&app.board.panels[1].local_id),
            "sessb",
        )
        .unwrap();
        let shell_create = Request {
            request_id: "shell-create".into(),
            actor: shell_actor_a.clone(),
            host_instance: manifest::host_instance().into(),
            deadline_at_millis: manifest::now_millis() + 10_000,
            operation: Operation::Create {
                endpoint: "127.0.0.1:5901".into(),
                identity: None,
                ssh: None,
            },
        };
        let shell_viewer = one(app.apply_device_request(&shell_create, &ctx));
        let shell_viewer_id = app.board.panel_id_by_local_id(&shell_viewer.panel_id).unwrap();
        assert_eq!(
            app.board.panel(shell_viewer_id).unwrap().workspace_id,
            second_ws,
            "a Shell panel places its viewer in its own workspace, not the active workspace"
        );
        // A second MCP session inside the same Shell panel sees the viewer but cannot close it.
        let shell_close_other = Request {
            actor: shell_actor_b,
            operation: Operation::Close {
                panel_id: shell_viewer.panel_id.clone(),
            },
            ..shell_create.clone()
        };
        assert!(
            matches!(app.apply_device_request(&shell_close_other, &ctx), Outcome::Failed { code, .. } if code == "not_owner")
        );

        // External desktop MCP session creates in the active workspace (first_ws) and stays isolated.
        let ext_one = "horizon:external:extone";
        let ext_two = "horizon:external:exttwo";
        let ext_create = Request {
            request_id: "ext-create".into(),
            actor: ext_one.into(),
            host_instance: manifest::host_instance().into(),
            deadline_at_millis: manifest::now_millis() + 10_000,
            operation: Operation::Create {
                endpoint: "127.0.0.1:5902".into(),
                identity: None,
                ssh: None,
            },
        };
        let ext_viewer = one(app.apply_device_request(&ext_create, &ctx));
        let ext_viewer_id = app.board.panel_id_by_local_id(&ext_viewer.panel_id).unwrap();
        assert_eq!(app.board.panel(ext_viewer_id).unwrap().workspace_id, first_ws);

        // Another external MCP session cannot close ext_one's viewer or reach second_ws's viewer.
        let ext_two_close_ext = Request {
            actor: ext_two.into(),
            operation: Operation::Close {
                panel_id: ext_viewer.panel_id.clone(),
            },
            ..ext_create.clone()
        };
        assert!(
            matches!(app.apply_device_request(&ext_two_close_ext, &ctx), Outcome::Failed { code, .. } if code == "not_owner")
        );
        let ext_two_inspect_shell = Request {
            actor: ext_two.into(),
            operation: Operation::Inspect {
                panel_id: shell_viewer.panel_id,
            },
            ..ext_create.clone()
        };
        assert!(
            matches!(app.apply_device_request(&ext_two_inspect_shell, &ctx), Outcome::Failed { code, .. } if code == "panel_unavailable")
        );

        // Switching the active workspace does not break ext_one's inspection or close of its owned viewer.
        app.board.active_workspace = Some(second_ws);
        let ext_one_inspect = Request {
            operation: Operation::Inspect {
                panel_id: ext_viewer.panel_id.clone(),
            },
            ..ext_create.clone()
        };
        assert!(one(app.apply_device_request(&ext_one_inspect, &ctx)).owned_by_caller);
        let ext_one_close = Request {
            operation: Operation::Close {
                panel_id: ext_viewer.panel_id,
            },
            ..ext_create
        };
        assert!(matches!(
            app.apply_device_request(&ext_one_close, &ctx),
            Outcome::Closed { .. }
        ));
    }
}

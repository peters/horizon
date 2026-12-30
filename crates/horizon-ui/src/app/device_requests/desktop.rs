//! A workspace agent may ask for a new share. It cannot grant consent or inject input.
use super::{HorizonApp, HostCaller, Outcome, device};
use horizon_core::{
    DesktopTarget, DeviceInput, DevicePanelState, ManagedTargetId, PanelId, PanelKind, PanelOptions, SshConnection,
    WorkspaceId, browser_actor,
};

impl HorizonApp {
    /// A managed grant has no local picker. Never leave it open when its conversation closes,
    /// even if the viewer has moved to another workspace.
    pub(in crate::app) fn close_managed_desktops_of(&mut self, owner: PanelId) {
        let Some(panel) = self.board.panel(owner).filter(|p| p.kind.is_agent()) else {
            return;
        };
        let actor = browser_actor(&panel.local_id);
        let viewers: Vec<_> = self
            .panel_render_caches
            .device_ui_state
            .iter()
            .filter_map(|(&id, state)| {
                if state.owner.as_deref() != Some(actor.as_str()) {
                    return None;
                }
                let device = self.board.panel(id)?.device()?;
                matches!(device.desktop_target, Some(DesktopTarget::Managed(_))).then_some(id)
            })
            .collect();
        for viewer in viewers {
            self.close_panel(viewer);
        }
    }

    /// Opens a desktop that no agent asked for. The home keeps its keyboard focus.
    pub(in crate::app) fn start_desktop_viewer(
        &mut self,
        ctx: &egui::Context,
        options: PanelOptions,
        workspace: WorkspaceId,
    ) -> horizon_core::Result<PanelId> {
        let focused = self.board.focused;
        let id = self.board.create_panel(options, workspace)?;
        if let Some(focused) = focused {
            self.board.focus(focused);
        }
        self.start_device_viewer(ctx, id, None, true);
        Ok(id)
    }

    pub(super) fn start_device_viewer(&mut self, ctx: &egui::Context, id: PanelId, owner: Option<&str>, desktop: bool) {
        let state = self.panel_render_caches.device_ui_state.entry(id).or_default();
        state.owner = owner.map(str::to_owned);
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
    }
}

pub(super) fn place(board: &horizon_core::Board, owner: horizon_core::PanelId, options: &mut PanelOptions) {
    // Half of a 1280 × 800 display, plus space for the title and controls.
    let size = [640.0, 540.0];
    if let Some(position) = board.manual_sibling_position(owner, size) {
        options.position = Some(position);
        options.size = Some(size);
    }
}

fn shared_options(caller: HostCaller, request_control: bool) -> Result<PanelOptions, Box<Outcome>> {
    if !matches!(caller, HostCaller::Panel { .. }) {
        return Err(Outcome::failed("caller_unavailable", "Desktop sharing requires a conversation panel").into());
    }
    Ok(PanelOptions {
        kind: PanelKind::Device,
        local_id: Some(format!("desktop-direct-{}", horizon_core::new_local_id())),
        device_input: if request_control {
            DeviceInput::Accepted
        } else {
            DeviceInput::ViewOnly
        },
        ..Default::default()
    })
}

pub(super) fn managed_options(
    caller: HostCaller,
    target_id: &ManagedTargetId,
    request_control: bool,
) -> Result<PanelOptions, Box<Outcome>> {
    Ok(PanelOptions {
        name: Some(target_id.as_str().to_owned()),
        device_managed_target: Some(target_id.clone()),
        ..shared_options(caller, request_control)?
    })
}

pub(super) fn options(
    caller: HostCaller,
    mut route: device::SshRoute,
    mut identity: Option<device::DeviceIdentity>,
    request_control: bool,
) -> Result<PanelOptions, Box<Outcome>> {
    let options = shared_options(caller, request_control)?;
    route
        .normalize()
        .map_err(|error| Outcome::failed("invalid_ssh_route", &error))?;
    if let Some(labels) = identity.as_mut() {
        DevicePanelState::normalize_identity(labels)
            .map_err(|error| Outcome::failed("invalid_identity", &error.to_string()))?;
    }
    let name = identity
        .as_ref()
        .and_then(|labels| labels.machine_name.clone())
        .unwrap_or_else(|| "Shared desktop".to_owned());
    Ok(PanelOptions {
        name: Some(name),
        device_identity: identity,
        ssh_connection: Some(SshConnection {
            host: route.host,
            user: route.user,
            port: route.port,
            ..Default::default()
        }),
        ..options
    })
}

use crate::{
    DesktopTarget, DeviceInput, DevicePanelState, DeviceViewTarget, Error, ManagedTargetId, Result, SshConnection,
    panel::PanelContent,
};

use super::{Panel, PanelKind, StaticPanelSeed};

pub(super) fn spawn_device(
    mut seed: StaticPanelSeed,
    command: Option<&str>,
    is_restore: bool,
    mut identity: Option<crate::browser::manifest::device::DeviceIdentity>,
    input: DeviceInput,
    ssh_tunnel: Option<SshConnection>,
    managed: Option<ManagedTargetId>,
) -> Result<Panel> {
    if let Some(identity) = &mut identity {
        DevicePanelState::normalize_identity(identity)?;
    }
    if ssh_tunnel.as_ref().is_some_and(|connection| !connection.is_valid()) {
        return Err(Error::Config("Device SSH tunnel requires a host".into()));
    }
    if horizon_sync_protocol::is_desktop_stream_panel(&seed.local_id) {
        if !horizon_sync_protocol::is_direct_desktop_id(&seed.local_id) || is_restore || command.is_some() {
            return Err(Error::Config("Shared desktops require a new request".into()));
        }
        let target = match (managed, ssh_tunnel) {
            (Some(id), None) if identity.is_none() => DesktopTarget::Managed(id),
            (None, Some(ssh)) => DesktopTarget::Attended(ssh),
            _ => {
                return Err(Error::Config(
                    "Shared desktops require exactly one route and no managed overrides".into(),
                ));
            }
        };
        let (title, custom) = seed.take_title(|| "Shared desktop".into());
        let mut state = DevicePanelState::new(DeviceViewTarget::mirror_placeholder());
        state.identity = identity;
        state.input = input;
        state.desktop_target = Some(target);
        // Only the creating request can start a session. No reconnectable command or endpoint.
        return Ok(seed.into_panel(
            title,
            PanelKind::Device,
            PanelContent::Device(state),
            None,
            None,
            custom,
        ));
    }
    if managed.is_some() {
        return Err(Error::Config("A managed target requires a new shared desktop".into()));
    }
    let target =
        DeviceViewTarget::parse(command.ok_or_else(|| {
            Error::Config("Device panel requires an explicit numeric loopback address and port".into())
        })?)?;
    let address = target.address().to_string();
    let (title, has_custom_name) = seed.take_title(|| {
        ssh_tunnel.as_ref().map_or_else(
            || format!("Device {address}"),
            |connection| format!("Device {}", connection.display_label()),
        )
    });
    let mut device_state = DevicePanelState::new(target);
    device_state.input = input;
    device_state.identity = identity;
    device_state.connect_on_start = !is_restore;
    device_state.ssh_tunnel.clone_from(&ssh_tunnel);
    let mut panel = seed.into_panel(
        title,
        PanelKind::Device,
        PanelContent::Device(device_state),
        Some(address),
        None,
        has_custom_name,
    );
    // Persisted like an SSH panel's connection so a restart restores the route.
    panel.ssh_connection = ssh_tunnel;
    Ok(panel)
}

use crate::{DeviceInput, DevicePanelState, DeviceViewTarget, Error, Result, SshConnection, panel::PanelContent};

use super::{Panel, PanelKind, StaticPanelSeed};

pub(super) fn spawn_device(
    mut seed: StaticPanelSeed,
    command: Option<&str>,
    is_restore: bool,
    mut identity: Option<crate::browser::manifest::device::DeviceIdentity>,
    input: DeviceInput,
    ssh_tunnel: Option<SshConnection>,
) -> Result<Panel> {
    if let Some(identity) = &mut identity {
        DevicePanelState::normalize_identity(identity)?;
    }
    if ssh_tunnel.as_ref().is_some_and(|connection| !connection.is_valid()) {
        return Err(Error::Config("Device SSH tunnel requires a host".into()));
    }
    if horizon_sync_protocol::is_attended_desktop_id(&seed.local_id) {
        if is_restore || command.is_some() {
            return Err(Error::Config("Shared desktops require a new request".into()));
        }
        let ssh = ssh_tunnel.ok_or_else(|| Error::Config("Shared desktops require a direct SSH host".into()))?;
        let (title, custom) = seed.take_title(|| "Shared desktop".into());
        let mut state = DevicePanelState::new(DeviceViewTarget::mirror_placeholder());
        state.identity = identity;
        state.input = input;
        state.attended_ssh = Some(ssh);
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

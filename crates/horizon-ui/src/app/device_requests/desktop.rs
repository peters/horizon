//! A workspace agent may ask for a new share. It cannot grant consent or inject input.
use super::{HostCaller, Outcome, device};
use horizon_core::{DeviceInput, DevicePanelState, PanelKind, PanelOptions, SshConnection};

pub(super) fn options(
    caller: HostCaller,
    mut route: device::SshRoute,
    mut identity: Option<device::DeviceIdentity>,
    request_control: bool,
) -> Result<PanelOptions, Box<Outcome>> {
    if !matches!(caller, HostCaller::Panel { .. }) {
        return Err(Outcome::failed("caller_unavailable", "Desktop sharing requires a conversation panel").into());
    }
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
        kind: PanelKind::Device,
        name: Some(name),
        local_id: Some(format!("desktop-stream-{}", horizon_core::new_local_id())),
        device_identity: identity,
        device_input: if request_control {
            DeviceInput::Accepted
        } else {
            DeviceInput::ViewOnly
        },
        ssh_connection: Some(SshConnection {
            host: route.host,
            user: route.user,
            port: route.port,
            ..Default::default()
        }),
        ..Default::default()
    })
}

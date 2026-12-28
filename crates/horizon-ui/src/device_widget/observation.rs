//! Report transport and presentation separately; static pixels are not a failed stream.
use super::{DevicePanelState, DeviceUiState, Status};
use appctl_vnc::{HostKeyFailure, HostKeyRefusal};
use horizon_core::browser::manifest::{
    self,
    device::{
        Connection, ConnectionFailure, ConnectionFailureCode, Diagnostics, ImageEvidence, ObservedSshHostKey,
        PanelState, Presentation, SshHostKeyFailure, SshRoute,
    },
};
use std::time::Instant;

impl DeviceUiState {
    pub(crate) fn observation(
        &mut self,
        panel_id: String,
        device: &DevicePanelState,
        visible: bool,
        actor: &str,
    ) -> PanelState {
        if self.attended.is_some() {
            self.sync_attended_status();
        }
        if let Some(session) = &self.session {
            let observation = session.observation();
            self.image.received_sequence = observation.received_frame_sequence;
            if let Some(status) = observation.status {
                self.status = status;
            }
            let details = session.take_server_details();
            if let Some(metadata) = details.native_session {
                self.set_native_metadata(metadata);
            }
            if let Some(name) = details.name {
                self.server.name = Some(name);
            }
            if let Some(size) = details.desktop_size {
                self.server.desktop_size = Some(size);
            }
        }
        let (connection, connection_error, failure) = match &self.status {
            Status::Stopped => (Connection::Stopped, None, None),
            Status::Connecting => (Connection::Connecting, None, None),
            Status::Connected => (Connection::Connected, None, None),
            Status::Disconnected { message, host_key } => (
                Connection::Disconnected,
                Some(message.clone()),
                host_key.as_ref().map(connection_failure),
            ),
        };
        let (mut stream, mut paused) = self.session.as_ref().map_or_else(
            || (super::session::StreamEvidence::default(), true),
            super::Session::stream_evidence,
        );
        if self.attended.is_some() {
            // A grant can belong to another device. Only this viewer can report a local frame.
            paused = self.local_viewer.is_none();
            stream.sequence = self
                .local_viewer
                .as_ref()
                .and_then(horizon_core::LocalDirectDesktop::latest_frame)
                .map_or(0, |frame| frame.seq);
            self.image.received_sequence = stream.sequence;
        }
        let displayed =
            visible && self.image.received && self.image.previous_displayed && connection == Connection::Connected;
        let presentation = match connection {
            Connection::Stopped => Presentation::Stopped,
            Connection::Connecting => Presentation::Connecting,
            Connection::Disconnected => Presentation::Disconnected,
            Connection::Connected if !visible => Presentation::Hidden,
            Connection::Connected if !self.previous_rendered => Presentation::NotRendered,
            Connection::Connected if !self.image.received => Presentation::AwaitingFrame,
            Connection::Connected if displayed => Presentation::Displayed,
            Connection::Connected => Presentation::Clipped,
        };
        PanelState {
            panel_id,
            endpoint: if device.is_shared_desktop() {
                device.endpoint_label()
            } else {
                device.target.address().to_string()
            },
            identity: device.identity.clone(),
            ssh: match &device.desktop_target {
                Some(horizon_core::DesktopTarget::Managed(_)) => None,
                Some(horizon_core::DesktopTarget::Attended(ssh)) => Some(ssh),
                None => device.ssh_tunnel.as_ref(),
            }
            .map(|connection| SshRoute {
                host: connection.host.clone(),
                user: connection.user.clone(),
                port: connection.port,
            }),
            server: self.server.clone(),
            visible,
            owned_by_caller: self.owner.as_deref() == Some(actor),
            image: ImageEvidence {
                image_received: self.image.received,
                image_displayed: displayed,
                frame_sequence: self.image.sequence,
                received_frame_sequence: self.image.received_sequence,
            },
            diagnostics: Some(Diagnostics {
                observed_at_millis: manifest::now_millis(),
                connection_generation: self.connection_generation,
                presentation,
                sampling_paused: paused,
                decoded_frame_sequence: stream.sequence,
                last_decoded_age_millis: age(stream.last_frame),
                last_uploaded_age_millis: age(self.image.last_uploaded),
                last_displayed_age_millis: age(self.image.last_displayed),
                host: self.host.observation(),
            }),
            connection,
            connection_error,
            connection_failure: failure,
            mirror: None,
        }
    }
}

/// The typed cause of a refusal, with the evidence a person decides with.
/// Horizon has no operation that trusts a host.
fn connection_failure(host_key: &HostKeyFailure) -> ConnectionFailure {
    let code = match host_key.refusal {
        HostKeyRefusal::NotTrusted => ConnectionFailureCode::HostNotTrusted,
        HostKeyRefusal::Changed => ConnectionFailureCode::HostKeyChanged,
    };
    ConnectionFailure {
        code,
        ssh_host_key: Some(SshHostKeyFailure {
            host: host_key.host.clone(),
            port: host_key.port,
            observed: host_key.observed.as_ref().map(|observed| ObservedSshHostKey {
                key_type: observed.key_type.clone(),
                sha256: observed.sha256.clone(),
            }),
        }),
        action: host_key.advice(),
    }
}

fn age(at: Option<Instant>) -> Option<u64> {
    at.map(|at| u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX))
}

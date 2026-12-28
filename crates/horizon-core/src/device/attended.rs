//! One explicitly requested desktop session on a private SSH channel.
mod direct;
mod managed;
pub(super) mod protocol;
mod transport;

use super::{DeviceEventWaker, DeviceInputCommand};
use crate::ssh::SshConnection;

pub(crate) use direct::DirectGrant;
pub use direct::{DirectDesktop, DirectDesktopHandle, DirectDesktopProgress, LocalDirectDesktop, LocalDirectVideo};
pub use managed::ManagedTargetId;

/// Managed requests carry only a local alias. Only the worker may resolve its route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopTarget {
    Attended(SshConnection),
    Managed(ManagedTargetId),
}

impl From<SshConnection> for DesktopTarget {
    fn from(ssh: SshConnection) -> Self {
        Self::Attended(ssh)
    }
}

#[derive(Clone, Copy, Debug, thiserror::Error)]
enum Failure {
    #[error("Desktop sharing requires a direct SSH host and optional user and port.")]
    Destination,
    #[error("Cannot start the desktop session worker.")]
    Worker,
    #[error("Cannot start SSH for desktop sharing.")]
    Launch,
    #[error("Desktop sharing did not start. Check SSH trust, the installed helper and local approval.")]
    Approval,
    #[error("Managed desktop unavailable. Check the local target setup and its permitted access.")]
    ManagedTarget,
    #[error("Managed desktop did not start. Check the pinned SSH host, operator key and administrator policy.")]
    ManagedAccess,
    #[error("The desktop helper sent an invalid response.")]
    Protocol,
    #[error("The desktop connection closed.")]
    Closed,
    #[error("The desktop helper did not respond in time.")]
    Timeout,
}

#[cfg(test)]
mod tests;

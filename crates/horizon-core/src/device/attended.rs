//! One explicitly requested desktop session on a private SSH channel.
mod direct;
mod managed;
pub(super) mod protocol;
mod transport;
mod unattended;

use super::{DeviceEventWaker, DeviceInputCommand};
use crate::ssh::SshConnection;

pub use direct::{DirectDesktop, DirectDesktopHandle, DirectDesktopProgress, LocalDirectDesktop, LocalDirectVideo};
pub(crate) use direct::{DirectGrant, DirectWatcher};
pub use managed::{AllowDesktopError, ManagedTargetId, allow_desktop, disallow_desktop};
pub(crate) use managed::{AllowedTarget, allowed_targets};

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

/// The authority behind a session. A worker must name the one that this Home asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Profile {
    Attended,
    Managed,
    Unattended,
}

impl Profile {
    fn reply(self) -> &'static str {
        match self {
            Self::Attended => "direct-v1",
            Self::Managed => "managed-direct-v1",
            Self::Unattended => "unattended-direct-v1",
        }
    }

    fn refusal(self) -> Failure {
        match self {
            Self::Attended => Failure::Approval,
            Self::Managed => Failure::ManagedAccess,
            Self::Unattended => Failure::Unattended,
        }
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
    #[error("This home has no desktop helper for Linux. Use a Linux home with the complete Horizon package.")]
    Helper,
    #[error("Cannot install the desktop helper. Check SSH access and that the computer runs Linux.")]
    Install,
    #[error("The desktop did not open. Check that its user is signed in to GNOME on the computer.")]
    Unattended,
    #[error("The desktop helper sent an invalid response.")]
    Protocol,
    #[error("The desktop connection closed.")]
    Closed,
    #[error("The desktop helper did not respond in time.")]
    Timeout,
}

#[cfg(test)]
mod tests;

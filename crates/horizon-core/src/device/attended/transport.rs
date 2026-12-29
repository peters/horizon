//! Fixed SSH commands for a direct desktop grant. The socket never carries images or input.
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command as Process, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::{DesktopTarget, Failure, Profile, SshConnection, managed};
use crate::machines_file::{validate_ssh_host, validate_ssh_user};

pub(super) const APPROVAL_LIMIT: Duration = Duration::from_mins(2);

fn ssh_command(ssh: &SshConnection, control: bool) -> Result<Process, Failure> {
    if validate_ssh_host(&ssh.host).is_err()
        || ssh.user.as_deref().is_some_and(|user| validate_ssh_user(user).is_err())
        || ssh.port == Some(0)
        || ssh.remote_command.is_some()
        || ssh.identity_file.is_some()
        || ssh.proxy_jump.is_some()
        || !ssh.extra_args.is_empty()
    {
        return Err(Failure::Destination);
    }
    // A user config could silently add a proxy, local command or a multiplexed connection.
    let mut command = Process::new("ssh");
    command.args(["-F", "none", "-T"]);
    for option in [
        "StrictHostKeyChecking=yes",
        "UpdateHostKeys=no",
        "ClearAllForwardings=yes",
        "ForwardAgent=no",
        "ForwardX11=no",
        "PermitLocalCommand=no",
        "EscapeChar=none",
    ] {
        command.args(["-o", option]);
    }
    command.args(ssh.ssh_probe_transport_args(10)).arg(if control {
        r#"exec "$HOME/.local/lib/horizon/horizon-desktop-host" --direct --control"#
    } else {
        r#"exec "$HOME/.local/lib/horizon/horizon-desktop-host" --direct"#
    });
    Ok(command)
}

pub(super) fn launch(
    target: &DesktopTarget,
    control: bool,
    peer: UnixStream,
    stopped: impl Fn() -> bool,
) -> Result<(Child, Profile), Failure> {
    let (mut command, profile) = match target {
        DesktopTarget::Attended(ssh) => (ssh_command(ssh, control)?, Profile::Attended),
        DesktopTarget::Managed(id) => managed::ssh_command(id, control, &stopped)?,
    };
    let input = peer.try_clone().map_err(|_| Failure::Launch)?;
    command
        .stdin(Stdio::from(OwnedFd::from(input)))
        .stdout(Stdio::from(OwnedFd::from(peer)))
        .stderr(Stdio::null());
    if stopped() {
        return Err(Failure::Closed);
    }
    let child = command.spawn().map_err(|_| Failure::Launch)?;
    Ok((child, profile))
}

pub(super) fn reap(child: &mut Child) {
    // Stdin EOF also cancels an outstanding approval prompt. Allow time for remote releases.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(kind = ?error.kind(), "Cannot check desktop SSH process");
                break;
            }
        }
    }
    end(child);
}

pub(super) fn end(child: &mut Child) {
    if let Err(error) = child.kill() {
        tracing::warn!(kind = ?error.kind(), "Cannot stop desktop SSH process");
    }
    if let Err(error) = child.wait() {
        tracing::warn!(kind = ?error.kind(), "Cannot reap desktop SSH process");
    }
}

#[cfg(test)]
mod tests;

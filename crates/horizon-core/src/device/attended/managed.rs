//! Resolve one operator-provisioned alias on the desktop worker. No routes come from a request.
mod allow;

use std::fs::File;
use std::io::{self, Read};
use std::net::Ipv4Addr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rustix::fs::{Mode, OFlags, open};

pub use self::allow::{AllowDesktopError, allow_desktop, disallow_desktop};
use super::{Failure, Profile, unattended::Helper};
use crate::HorizonHome;

const TARGETS: &str = "managed-desktops";
const ACKNOWLEDGEMENT: &str = "acknowledge all-paired-devices-can-view-and-full-can-control";
const MAX_TEXT: u64 = 1024;
const MAX_KEY: u64 = 16 * 1024;

/// A public, case-stable local name. It cannot designate an arbitrary file or SSH destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedTargetId(String);

impl ManagedTargetId {
    /// Validate without opening the operator's files.
    ///
    /// # Errors
    /// Rejects names outside the ASCII pattern `[a-z0-9][a-z0-9_-]{0,47}`.
    pub fn parse(value: &str) -> crate::Result<Self> {
        if !horizon_sync_protocol::is_desktop_target_id(value) {
            return Err(crate::Error::Config("Invalid managed desktop target ID".into()));
        }
        Ok(Self(value.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn valid_name(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

fn valid_host(host: &str) -> bool {
    if host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return host.parse::<Ipv4Addr>().is_ok();
    }
    host.len() <= 253
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

struct Destination<'a> {
    host: &'a str,
    user: &'a str,
    port: u16,
    profile: Profile,
}

impl<'a> Destination<'a> {
    fn parse(text: &'a str, control: bool) -> Option<Self> {
        let mut lines = text.strip_suffix('\n')?.split('\n');
        let profile = match lines.next()? {
            "horizon-managed-v1" => Profile::Managed,
            "horizon-unattended-v1" => Profile::Unattended,
            _ => return None,
        };
        let host = lines.next()?.strip_prefix("host ")?;
        let port = lines.next()?.strip_prefix("port ")?;
        let user = lines.next()?.strip_prefix("user ")?;
        let allowed = match lines.next()? {
            "access view" => !control && profile == Profile::Managed,
            // The account that signs in over SSH owns the desktop, so a view limit would be false.
            "access control" => control || profile == Profile::Managed,
            _ => false,
        };
        if !allowed
            || lines.next()? != ACKNOWLEDGEMENT
            || lines.next().is_some()
            || !valid_host(host)
            || port.starts_with('0')
            || !port.bytes().all(|b| b.is_ascii_digit())
            || user.len() > 32
            || !user.as_bytes().first()?.is_ascii_lowercase()
            || !valid_name(user)
            || user == "root"
        {
            return None;
        }
        Some(Self {
            host,
            user,
            port: port.parse().ok()?,
            profile,
        })
    }
}

/// One computer that the operator allowed, with the host of its route. The host stays in this process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AllowedTarget {
    pub id: ManagedTargetId,
    pub host: String,
}

/// Every target that a control request could open, in name order. A target with a wrong owner, mode or text is not
/// allowed, so it is not in the list. This reads files: call it from a worker.
pub(crate) fn allowed_targets(home: &HorizonHome) -> Vec<AllowedTarget> {
    let Ok(entries) = home.root().join(TARGETS).read_dir() else {
        return Vec::new();
    };
    let mut targets: Vec<_> = entries
        .filter_map(|entry| {
            let id = ManagedTargetId::parse(entry.ok()?.file_name().to_str()?).ok()?;
            command_for(home, &id, true).ok()?;
            let text = read_text(&private_directory(home, id.as_str()).ok()?.join("target")).ok()?;
            let host = Destination::parse(&text, true)?.host.to_owned();
            Some(AllowedTarget { id, host })
        })
        .collect();
    targets.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    targets.truncate(horizon_sync_protocol::MAX_DESKTOP_TARGETS);
    targets
}

fn private_directory(home: &HorizonHome, name: &str) -> io::Result<PathBuf> {
    let root = home.root();
    let uid = crate::current_effective_uid();
    let meta = root.symlink_metadata()?;
    if !root.is_absolute()
        || root.canonicalize()? != root
        || !meta.is_dir()
        || meta.uid() != uid
        || meta.mode() & 0o022 != 0
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // A different account must not be able to replace a checked directory before SSH starts.
    for parent in root.ancestors().skip(1) {
        let dir = parent.symlink_metadata()?;
        if (dir.uid() != 0 && dir.uid() != uid) || (dir.mode() & 0o022 != 0 && dir.mode() & 0o1000 == 0) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    let base = root.join(TARGETS);
    let target = base.join(name);
    for path in [&base, &target] {
        let meta = path.symlink_metadata()?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o7777 != 0o700 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(target)
}

fn private_file(path: &Path, max: u64) -> io::Result<File> {
    if !path.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW;
    let file = File::from(open(path, flags, Mode::empty())?);
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != crate::current_effective_uid()
        || meta.mode() & 0o7777 != 0o600
        || meta.nlink() != 1
        || !(1..=max).contains(&meta.len())
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

fn read_text(path: &Path) -> io::Result<String> {
    let file = private_file(path, MAX_TEXT)?;
    let len = file.metadata()?.len();
    let mut text = String::new();
    if file.take(MAX_TEXT + 1).read_to_string(&mut text)? as u64 != len || len > MAX_TEXT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

fn single_pin(text: &str, alias: &str) -> bool {
    let Some(key) = text
        .strip_prefix(&format!("{alias} ssh-ed25519 "))
        .and_then(|line| line.strip_suffix('\n'))
    else {
        return false;
    };
    STANDARD
        .decode(key)
        .is_ok_and(|bytes| bytes.len() == 51 && bytes.starts_with(b"\0\0\0\x0bssh-ed25519\0\0\0\x20"))
}

pub(super) fn ssh_command(
    id: &ManagedTargetId,
    control: bool,
    stopped: impl Fn() -> bool,
) -> Result<(Command, Profile), Failure> {
    let home = HorizonHome::resolve();
    let route = || command_for(&home, id, control).map_err(|_| Failure::ManagedTarget);
    let (mut command, profile) = route()?;
    if profile == Profile::Unattended {
        let helper = Helper::beside_horizon()?;
        helper.install(route()?.0, stopped)?;
        command.arg(helper.start());
    }
    Ok((command, profile))
}

fn command_for(home: &HorizonHome, id: &ManagedTargetId, control: bool) -> io::Result<(Command, Profile)> {
    command_in(private_directory(home, id.as_str())?, id.as_str(), control)
}

/// An unattended route has no remote command yet, because that depends on the helper.
fn command_in(dir: PathBuf, id: &str, control: bool) -> io::Result<(Command, Profile)> {
    let text = read_text(&dir.join("target"))?;
    let destination = Destination::parse(&text, control).ok_or(io::ErrorKind::InvalidData)?;
    let alias = format!("horizon-managed-{id}");
    if !single_pin(&read_text(&dir.join("known_hosts"))?, &alias) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // Leave private key material to OpenSSH. Reject its implicit public key and certificate sidecars.
    let unattended = destination.profile == Profile::Unattended;
    let identity = match private_file(&dir.join("identity"), MAX_KEY) {
        Ok(_) => "IdentityFile=./identity",
        // The private network can authenticate this Home itself, without a key.
        Err(error) if unattended && error.kind() == io::ErrorKind::NotFound => "IdentityFile=none",
        Err(error) => return Err(error),
    };
    for sidecar in ["identity.pub", "identity-cert.pub"] {
        if !matches!(dir.join(sidecar).symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }

    // Fixed relative filenames avoid option expansion of a user directory containing '%' or spaces.
    let mut command = Command::new("/usr/bin/ssh");
    command.env_clear().current_dir(dir).args(["-F", "none", "-T"]);
    for option in [
        "BatchMode=yes",
        "ConnectTimeout=10",
        "ServerAliveInterval=15",
        "ServerAliveCountMax=1",
        "ClearAllForwardings=yes",
        "ForwardAgent=no",
        "ForwardX11=no",
        "PermitLocalCommand=no",
        "EscapeChar=none",
        "IdentityAgent=none",
        "IdentitiesOnly=yes",
        identity,
        "CertificateFile=none",
        "PreferredAuthentications=publickey",
        "PubkeyAcceptedAlgorithms=ssh-ed25519",
        "HostKeyAlgorithms=ssh-ed25519",
        "StrictHostKeyChecking=yes",
        "CheckHostIP=no",
        "VerifyHostKeyDNS=no",
        "UpdateHostKeys=no",
        "GlobalKnownHostsFile=/dev/null",
        "UserKnownHostsFile=./known_hosts",
    ] {
        command.args(["-o", option]);
    }
    command
        .arg("-o")
        .arg(format!("HostKeyAlias={alias}"))
        .arg("-p")
        .arg(destination.port.to_string())
        .arg("-l")
        .arg(destination.user)
        .arg(destination.host);
    if !unattended {
        command.arg(if control {
            "horizon-desktop managed-v1 control"
        } else {
            "horizon-desktop managed-v1 view"
        });
    }
    Ok((command, destination.profile))
}

#[cfg(test)]
mod tests;

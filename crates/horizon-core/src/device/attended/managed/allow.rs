//! Let this home open the desktop of one more computer, or stop it. The private network supplies the host key and signs
//! this home in, so no key moves and no key is trusted at first sight.
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write as _};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use horizon_sync_protocol::DIRECT_DESKTOP_PORT;

use super::{ACKNOWLEDGEMENT, Destination, ManagedTargetId, TARGETS, command_in, private_directory, single_pin};
use crate::HorizonHome;
use crate::remote_hosts::{RemoteHost, TailscaleNode, discover_tailscale_nodes};

const KEY_TYPE: &str = "ssh-ed25519 ";
const FILES: [&str; 2] = ["target", "known_hosts"];
const CHECK_LIMIT: Duration = Duration::from_secs(20);
const REACH_LIMIT: Duration = Duration::from_secs(5);
const OTHER_SYSTEM: i32 = 3;
const NO_DESKTOP: i32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AllowDesktopError {
    #[error("only a home on Linux can open the desktop of another computer")]
    HomeSystem,
    #[error("the name, the address or the user of this computer cannot be used")]
    Route,
    #[error("another computer already has this name")]
    NameInUse,
    #[error("Tailscale does not answer on this home")]
    NoNetwork,
    #[error("this computer is not on the private network")]
    NotOnNetwork,
    #[error("Tailscale SSH is off on this computer")]
    NoHostKey,
    #[error("this home cannot sign in to the computer with Tailscale SSH")]
    SignIn,
    #[error("the computer needs Linux on the same processor type as this home")]
    OtherSystem,
    #[error("the computer has no GNOME desktop")]
    NoDesktop,
    #[error("the network blocks TCP port {DIRECT_DESKTOP_PORT} from this home to the computer")]
    PortBlocked,
    #[error("no allowed computer has this name")]
    NotAllowed,
    #[error("this access has its own key, so remove its folder by hand")]
    OwnKey,
    #[error("the settings folder of this home cannot be changed")]
    Storage,
}

impl From<io::Error> for AllowDesktopError {
    fn from(error: io::Error) -> Self {
        tracing::warn!(%error, "cannot change the allowed desktops");
        Self::Storage
    }
}

/// Lets all devices with full access to this home open the desktop of `host` as `user`. It asks the private network,
/// signs in once to check the computer and writes files, so call it from a worker. Only a person may start it.
///
/// # Errors
/// Returns the reason when the computer cannot be opened later. Then nothing is stored.
pub fn allow_desktop(home: &HorizonHome, host: &RemoteHost, user: &str) -> Result<ManagedTargetId, AllowDesktopError> {
    // Only a Linux home has the helper that the computer runs.
    if !cfg!(target_os = "linux") {
        return Err(AllowDesktopError::HomeSystem);
    }
    let nodes = discover_tailscale_nodes().map_err(|error| {
        tracing::warn!(%error, "cannot read the private network");
        AllowDesktopError::NoNetwork
    })?;
    allow(home, host, user, &nodes, |ssh, address| {
        check(ssh)?;
        check_port(SocketAddrV4::new(address, DIRECT_DESKTOP_PORT), REACH_LIMIT)
    })
}

fn allow(
    home: &HorizonHome,
    host: &RemoteHost,
    user: &str,
    nodes: &[TailscaleNode],
    check: impl FnOnce(Command, Ipv4Addr) -> Result<(), AllowDesktopError>,
) -> Result<ManagedTargetId, AllowDesktopError> {
    let id = target_id(&host.label).ok_or(AllowDesktopError::Route)?;
    let address = host.target().to_ascii_lowercase();
    let port = host.ssh_connection.port.unwrap_or(22);
    let text =
        format!("horizon-unattended-v1\nhost {address}\nport {port}\nuser {user}\naccess control\n{ACKNOWLEDGEMENT}\n");
    if Destination::parse(&text, true).is_none() {
        return Err(AllowDesktopError::Route);
    }
    let base = home.root().join(TARGETS);
    if base.join(id.as_str()).symlink_metadata().is_ok() {
        return Err(AllowDesktopError::NameInUse);
    }
    let node = nodes
        .iter()
        .find(|node| node.answers_to(&address))
        .ok_or(AllowDesktopError::NotOnNetwork)?;
    let pin = node
        .ssh_host_keys
        .iter()
        .find_map(|key| pin(&id, key))
        .ok_or(AllowDesktopError::NoHostKey)?;
    let ip = node.ips.iter().find_map(|ip| ip.parse().ok());
    let ip = ip.ok_or(AllowDesktopError::Route)?;

    match DirBuilder::new().mode(0o700).create(&base) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error.into()),
        _ => {}
    }
    // No list and no request can name this folder, because its name is not a target ID.
    let draft = Draft::create(base.join(format!(".new-{}", crate::new_local_id())))?;
    draft.write(FILES[0], &text)?;
    draft.write(FILES[1], &pin)?;
    let (command, _) = command_in(private_directory(home, draft.name())?, id.as_str(), true)?;
    check(command, ip)?;
    draft.publish(&base.join(id.as_str()))?;
    Ok(id)
}

/// Ends the permission of [`allow_desktop`]. An open session continues until its panel closes.
///
/// # Errors
/// Refuses a name without a target. Keeps a target that has its own key, because the key can have no other copy.
pub fn disallow_desktop(home: &HorizonHome, id: &ManagedTargetId) -> Result<(), AllowDesktopError> {
    let dir = private_directory(home, id.as_str()).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => AllowDesktopError::NotAllowed,
        _ => error.into(),
    })?;
    for entry in dir.read_dir()? {
        if !FILES
            .iter()
            .any(|name| entry.as_ref().is_ok_and(|e| e.file_name() == *name))
        {
            return Err(AllowDesktopError::OwnKey);
        }
    }
    // Without its first file the target is not allowed, also when a later step fails. A second try then does the rest.
    for name in FILES {
        match fs::remove_file(dir.join(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(fs::remove_dir(dir)?)
}

/// The local name of a computer. Two names can become equal, so the caller must refuse a name that is in use.
fn target_id(label: &str) -> Option<ManagedTargetId> {
    let name: String = label
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            c if c.is_ascii_alphanumeric() || c == '_' => c,
            _ => '-',
        })
        .take(48)
        .collect();
    ManagedTargetId::parse(name.trim_matches(['-', '_'])).ok()
}

fn pin(id: &ManagedTargetId, key: &str) -> Option<String> {
    let blob = key.strip_prefix(KEY_TYPE)?.split_whitespace().next()?;
    let alias = format!("horizon-managed-{}", id.as_str());
    let line = format!("{alias} {KEY_TYPE}{blob}\n");
    single_pin(&line, &alias).then_some(line)
}

/// Changes nothing on the computer.
fn check(mut ssh: Command) -> Result<(), AllowDesktopError> {
    let system = format!("Linux {}", std::env::consts::ARCH);
    let mut child = ssh
        .arg(format!(
            r#"[ "$(uname -sm)" = "{system}" ] || exit {OTHER_SYSTEM}; command -v gnome-shell >/dev/null || exit {NO_DESKTOP}"#
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + CHECK_LIMIT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            // A sign-in that waits for a web page cannot end here.
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            _ => {
                super::super::transport::end(&mut child);
                return Err(AllowDesktopError::SignIn);
            }
        }
    };
    match status.code() {
        Some(0) => Ok(()),
        Some(OTHER_SYSTEM) => Err(AllowDesktopError::OtherSystem),
        Some(NO_DESKTOP) => Err(AllowDesktopError::NoDesktop),
        _ => Err(AllowDesktopError::SignIn),
    }
}

/// The picture goes past SSH, so the network must permit its port too. The helper listens only during a session. Thus
/// a refused connection is the normal reply of a computer that the network lets through, and silence is a block.
fn check_port(address: SocketAddrV4, limit: Duration) -> Result<(), AllowDesktopError> {
    match TcpStream::connect_timeout(&address.into(), limit) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => Ok(()),
        Err(error) => {
            tracing::info!(%error, "the desktop port does not answer");
            Err(AllowDesktopError::PortBlocked)
        }
    }
}

/// A target that is not allowed yet. It leaves nothing behind when a step fails.
struct Draft(PathBuf);

impl Draft {
    fn create(path: PathBuf) -> io::Result<Self> {
        DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }

    fn name(&self) -> &str {
        self.0.file_name().and_then(|name| name.to_str()).unwrap_or_default()
    }

    fn write(&self, name: &str, text: &str) -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.0.join(name))?;
        file.write_all(text.as_bytes())?;
        file.sync_all()
    }

    fn publish(self, target: &Path) -> Result<(), AllowDesktopError> {
        // Unix refuses to rename over a folder that has files.
        fs::rename(&self.0, target).map_err(|error| match error.kind() {
            io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::AlreadyExists => AllowDesktopError::NameInUse,
            _ => error.into(),
        })
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        // After a rename this path does not exist.
        for name in FILES {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

/// `true` while a control request can open this target.
#[cfg(test)]
fn is_allowed(home: &HorizonHome, id: &ManagedTargetId) -> bool {
    super::command_for(home, id, true).is_ok()
}

#[cfg(test)]
mod tests;

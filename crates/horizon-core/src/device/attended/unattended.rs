//! Put the desktop helper of this Horizon on a computer that the person already reaches over SSH.
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::Failure;

const PROGRAM: &str = "horizon-desktop-host";
const INSTALL_LIMIT: Duration = Duration::from_mins(1);
/// Horizon owns this folder. The helper for attended sharing is outside it.
const FOLDER: &str = "$HOME/.local/lib/horizon/unattended";

pub(super) struct Helper {
    file: File,
    digest: String,
}

impl Helper {
    pub(super) fn beside_horizon() -> Result<Self, Failure> {
        // The helper beside a macOS Horizon cannot run on the computer.
        if !cfg!(target_os = "linux") {
            return Err(Failure::Helper);
        }
        let program = std::env::current_exe().map_err(|_| Failure::Helper)?;
        Self::open(&program.with_file_name(PROGRAM)).map_err(|_| Failure::Helper)
    }

    fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let mut program = Vec::new();
        file.read_to_end(&mut program)?;
        file.rewind()?;
        let mut digest = String::with_capacity(64);
        for byte in Sha256::digest(&program) {
            write!(digest, "{byte:02x}").map_err(io::Error::other)?;
        }
        Ok(Self { file, digest })
    }

    /// The digest is the file name, so a start can never run the helper of another version.
    pub(super) fn start(&self) -> String {
        format!(r#"exec "{FOLDER}/{}" --unattended-direct"#, self.digest)
    }

    fn install_script(&self) -> String {
        let digest = &self.digest;
        let system = format!("Linux {}", std::env::consts::ARCH);
        // A copy that this version does not use can still run. Unix keeps its open file.
        format!(
            r#"set -eu; umask 077; d="{FOLDER}"; f="$d/{digest}"; [ ! -x "$f" ] || exit 0; [ "$(uname -sm)" = "{system}" ]; mkdir -p "$d"; t="$(mktemp "$d/.new.XXXXXX")"; trap 'rm -f "$t"' EXIT; cat >"$t"; echo "{digest}  $t" | sha256sum -c --status; chmod 700 "$t"; mv -f "$t" "$f"; find "$d" -maxdepth 1 -type f ! -name {digest} ! -name '.new.*' -delete"#
        )
    }

    /// Finish before the desktop session starts. `ssh` has the route and no remote command.
    pub(super) fn install(&self, mut ssh: Command, stopped: impl Fn() -> bool) -> Result<(), Failure> {
        let file = self.file.try_clone().map_err(|_| Failure::Helper)?;
        let mut child = ssh
            .arg(self.install_script())
            .stdin(Stdio::from(file))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Failure::Launch)?;
        let result = wait(&mut child, stopped);
        if result.is_err() {
            super::transport::end(&mut child);
        }
        result
    }
}

fn wait(child: &mut Child, stopped: impl Fn() -> bool) -> Result<(), Failure> {
    let deadline = Instant::now() + INSTALL_LIMIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) | Err(_) => return Err(Failure::Install),
            Ok(None) if stopped() => return Err(Failure::Closed),
            Ok(None) if Instant::now() >= deadline => return Err(Failure::Timeout),
            Ok(None) => thread::sleep(Duration::from_millis(20)),
        }
    }
}

#[cfg(test)]
mod tests;

//! The private files of a planned restart: `notice.json`, one empty
//! `delivered-*` marker for each agent session that received the notice, and
//! `wake.json` with the agent panels to wake after the restart.

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{RestartNotice, WakeList};
use crate::horizon_home::{HorizonHome, HorizonHomeError, current_effective_uid};

const SUBDIR: &str = "restart-drain";
const NOTICE_FILE: &str = "notice.json";
const WAKE_FILE: &str = "wake.json";
const DELIVERED_PREFIX: &str = "delivered-";
const STAGING_PREFIX: &str = ".tmp-";
/// A wake list of 256 panel IDs of 128 bytes fits.
const MAX_FILE_BYTES: u64 = 64 * 1024;
const MAX_SESSION_ID_BYTES: usize = 512;

/// The notice files of one Horizon home.
#[derive(Clone, Debug)]
pub struct NoticeStore {
    home: HorizonHome,
}

impl NoticeStore {
    #[must_use]
    pub fn new(horizon_root: &Path) -> Self {
        Self {
            home: HorizonHome::from_root(horizon_root.to_path_buf()),
        }
    }

    fn existing_dir(&self) -> io::Result<Option<PathBuf>> {
        match self.home.verify_private_subdir(SUBDIR) {
            Ok(dir) => Ok(Some(dir)),
            Err(HorizonHomeError::Create { source, .. }) if source.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io::Error::other(error.to_string())),
        }
    }

    /// Writes `notice` atomically with mode `0600` and removes the delivery
    /// markers of every earlier notice.
    ///
    /// # Errors
    /// Reports an unsafe folder and a write that fails.
    pub fn write(&self, notice: &RestartNotice) -> io::Result<()> {
        let dir = self.prepared_dir()?;
        remove_entries(&dir, |name| {
            name.starts_with(DELIVERED_PREFIX) || name.starts_with(STAGING_PREFIX)
        })?;
        write_private(&dir, NOTICE_FILE, notice)
    }

    /// Reads the pending notice. A missing folder or file gives `None`.
    ///
    /// # Errors
    /// Refuses a symbolic link, a file of another user or with group or other
    /// permissions, an oversized file and a notice with an invalid shape.
    pub fn read(&self) -> io::Result<Option<RestartNotice>> {
        let Some(dir) = self.existing_dir()? else {
            return Ok(None);
        };
        let notice: Option<RestartNotice> = read_private(&dir, NOTICE_FILE)?;
        if notice.as_ref().is_some_and(|notice| !notice.is_valid()) {
            return Err(invalid("invalid restart notice"));
        }
        Ok(notice)
    }

    /// Writes the agent panels to wake after the restart, atomically with mode
    /// `0600`.
    ///
    /// # Errors
    /// Reports an unsafe folder and a write that fails.
    pub fn write_wake(&self, wake: &WakeList) -> io::Result<()> {
        write_private(&self.prepared_dir()?, WAKE_FILE, wake)
    }

    /// Reads and removes the wake list, so that only one start of the home
    /// uses it. A missing folder or file gives `None`.
    ///
    /// # Errors
    /// Refuses the same files as [`NoticeStore::read`] and a list with an
    /// invalid shape, and reports a list that it cannot remove.
    pub fn take_wake(&self) -> io::Result<Option<WakeList>> {
        let Some(dir) = self.existing_dir()? else {
            return Ok(None);
        };
        let wake: io::Result<Option<WakeList>> = read_private(&dir, WAKE_FILE);
        match fs::remove_file(dir.join(WAKE_FILE)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let wake = wake?;
        if wake.as_ref().is_some_and(|wake| !wake.is_valid()) {
            return Err(invalid("invalid wake list"));
        }
        Ok(wake)
    }

    fn prepared_dir(&self) -> io::Result<PathBuf> {
        self.home
            .prepare_private_subdir(SUBDIR)
            .map_err(|error| io::Error::other(error.to_string()))
    }

    /// Removes the notice and every delivery marker.
    ///
    /// # Errors
    /// Reports an unsafe folder and a file that it cannot remove.
    pub fn clear(&self) -> io::Result<()> {
        let Some(dir) = self.existing_dir()? else {
            return Ok(());
        };
        remove_entries(&dir, |name| {
            name == NOTICE_FILE || name.starts_with(DELIVERED_PREFIX) || name.starts_with(STAGING_PREFIX)
        })
    }

    /// The text of the pending notice for the agent session `session_id`, one
    /// time for each notice and session. A notice that cannot be read or
    /// claimed gives `None`, so a broken file never stops the agent.
    #[must_use]
    pub fn deliver_once(&self, session_id: &str, now_ms: u64) -> Option<String> {
        let notice = self.read().ok()??;
        self.claim_delivery(&notice.id, session_id)
            .ok()?
            .then(|| notice.agent_message(now_ms))
    }

    /// Claims the delivery of `notice_id` to `session_id`. Gives `true` one
    /// time for each pair, also when two hooks of the session run at once.
    ///
    /// # Errors
    /// Refuses an empty or oversized session ID and reports a marker that it
    /// cannot write.
    pub fn claim_delivery(&self, notice_id: &str, session_id: &str) -> io::Result<bool> {
        if session_id.is_empty() || session_id.len() > MAX_SESSION_ID_BYTES {
            return Err(invalid("invalid session id"));
        }
        let Some(dir) = self.existing_dir()? else {
            return Err(invalid("no restart notice"));
        };
        let digest = Sha256::digest(session_id.as_bytes());
        let session = digest.iter().take(16).fold(String::with_capacity(32), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join(format!("{DELIVERED_PREFIX}{notice_id}-{session}")))
        {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error),
        }
    }
}

fn write_private(dir: &Path, name: &str, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    let staging = dir.join(format!("{STAGING_PREFIX}{}", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staging)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&staging, dir.join(name))?;
        File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staging);
    }
    result
}

fn read_private<T: DeserializeOwned>(dir: &Path, name: &str) -> io::Result<Option<T>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(name))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != current_effective_uid() || metadata.mode() & 0o077 != 0 {
        return Err(invalid("restart file is not a private file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(invalid("restart file exceeds size limit"));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| invalid("invalid restart file"))
}

fn remove_entries(dir: &Path, matches: impl Fn(&str) -> bool) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_str().is_some_and(&matches) {
            match fs::remove_file(entry.path()) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

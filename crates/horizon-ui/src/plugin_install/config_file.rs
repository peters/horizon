//! Atomic replacement of a configuration file that an agent owns and Horizon
//! changes a part of.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

/// A regular configuration file as Horizon read it, or its absence.
pub(super) struct ConfigFile {
    path: PathBuf,
    label: &'static str,
    before: Option<(fs::Permissions, String)>,
}

impl ConfigFile {
    /// Reads the file. Refuses a symlink and a path that is not a regular file.
    pub(super) fn read(path: PathBuf, label: &'static str) -> io::Result<Self> {
        let before = match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(io::Error::other(format!(
                    "{label} is a symlink; registration left unchanged"
                )));
            }
            Ok(metadata) if !metadata.is_file() => {
                return Err(io::Error::other(format!(
                    "{label} is not a regular file; registration left unchanged"
                )));
            }
            Ok(metadata) => Some((metadata.permissions(), fs::read_to_string(&path)?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self { path, label, before })
    }

    pub(super) fn text(&self) -> Option<&str> {
        self.before.as_ref().map(|(_, text)| text.as_str())
    }

    /// Writes `updated` in place of the file, with its permissions, or removes
    /// the file for `None`. Changes nothing when another program changed the
    /// file after [`Self::read`].
    pub(super) fn replace(&self, updated: Option<&str>) -> io::Result<()> {
        let directory = self
            .path
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "configuration file has no folder"))?;
        let temporary = match updated {
            Some(text) => {
                let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
                if let Some((permissions, _)) = &self.before {
                    temporary.as_file().set_permissions(permissions.clone())?;
                }
                temporary.write_all(text.as_bytes())?;
                temporary.as_file().sync_all()?;
                Some(temporary)
            }
            None => None,
        };
        if !self.unchanged() {
            return Err(io::Error::other(format!(
                "{} changed during registration; retry on next launch",
                self.label
            )));
        }
        match temporary {
            Some(temporary) => temporary.persist(&self.path).map(drop).map_err(|error| error.error),
            None => match fs::remove_file(&self.path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            },
        }
    }

    fn unchanged(&self) -> bool {
        match (fs::symlink_metadata(&self.path), fs::read_to_string(&self.path)) {
            (Ok(metadata), Ok(text)) => !metadata.file_type().is_symlink() && self.text() == Some(text.as_str()),
            (Err(metadata_error), Err(read_error)) => {
                self.before.is_none()
                    && metadata_error.kind() == io::ErrorKind::NotFound
                    && read_error.kind() == io::ErrorKind::NotFound
            }
            _ => false,
        }
    }
}

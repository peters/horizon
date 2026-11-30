//! Private regular-file reads, locking, and atomic `0600` writes for
//! `<horizon_home>/machines.json`.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::error::{Error, Result};

use super::MAX_MACHINES_FILE_BYTES;

#[cfg(not(test))]
const LOCK_WAIT: Duration = Duration::from_secs(5);
#[cfg(test)]
const LOCK_WAIT: Duration = Duration::from_secs(10);
const LOCK_RETRY: Duration = Duration::from_millis(5);

pub(super) struct MachinesFileLock {
    _file: File,
}

impl MachinesFileLock {
    pub(super) fn acquire(machines_path: &Path, create_parent: bool) -> Result<Option<Self>> {
        let parent = parent_dir(machines_path)?;
        if !prepare_parent_dir(parent, create_parent)? {
            return Ok(None);
        }
        let lock_path = parent.join(".machines.json.lock");
        let file = open_private_lock_file(&lock_path)?;
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(Self { _file: file })),
                Err(TryLockError::WouldBlock) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(Error::State(format!(
                            "timed out waiting for machines.json lock at {}",
                            lock_path.display()
                        )));
                    }
                    std::thread::sleep(remaining.min(LOCK_RETRY));
                    if Instant::now() >= deadline {
                        return Err(Error::State(format!(
                            "timed out waiting for machines.json lock at {}",
                            lock_path.display()
                        )));
                    }
                }
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
        }
    }
}

pub(super) fn read_private_machines_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    #[cfg(unix)]
    {
        read_private_machines_bytes_unix(path)
    }
    #[cfg(not(unix))]
    {
        read_private_machines_bytes_non_unix(path)
    }
}

pub(super) fn write_private_machines_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = parent_dir(path)?;
    prepare_parent_dir(parent, true)?;
    verify_existing_target(path)?;

    let temp_path = parent.join(format!(".machines.json.{}.tmp", Uuid::new_v4()));
    let write_result = write_temp_file(&temp_path, bytes);
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error.into());
    }
    sync_parent_dir(parent);
    Ok(())
}

fn parent_dir(path: &Path) -> Result<&Path> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => Ok(parent),
        _ => Err(Error::State(format!(
            "machines.json path {} must have a parent directory",
            path.display()
        ))),
    }
}

#[cfg(unix)]
fn check_existing_parent_dir(parent: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt as _;

    let metadata = std::fs::symlink_metadata(parent)?;
    if metadata.file_type().is_symlink() {
        return Err(Error::State(format!(
            "machines.json parent directory {} must not be a symbolic link",
            parent.display()
        )));
    }
    if !metadata.is_dir() {
        return Err(Error::State(format!(
            "machines.json parent {} is not a directory",
            parent.display()
        )));
    }
    if metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(Error::State(format!(
            "machines.json parent directory {} belongs to another user",
            parent.display()
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_existing_parent_dir(parent: &Path) -> Result<()> {
    let metadata = std::fs::symlink_metadata(parent)?;
    if metadata.file_type().is_symlink() {
        return Err(Error::State(format!(
            "machines.json parent directory {} must not be a symbolic link",
            parent.display()
        )));
    }
    if !metadata.is_dir() {
        return Err(Error::State(format!(
            "machines.json parent {} is not a directory",
            parent.display()
        )));
    }
    Ok(())
}

fn prepare_parent_dir(parent: &Path, create_if_missing: bool) -> Result<bool> {
    match std::fs::symlink_metadata(parent) {
        Ok(_) => {
            check_existing_parent_dir(parent)?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if !create_if_missing {
                return Ok(false);
            }
            create_private_dirs(parent)?;
            check_existing_parent_dir(parent)?;
            Ok(true)
        }
        Err(error) => Err(error.into()),
    }
}

fn create_private_dirs(dir: &Path) -> std::io::Result<()> {
    let mut missing = Vec::new();
    let mut current = Some(dir);
    while let Some(path) = current {
        if std::fs::symlink_metadata(path).is_ok() {
            break;
        }
        missing.push(path);
        current = path.parent().filter(|parent| !parent.as_os_str().is_empty());
    }

    #[cfg(unix)]
    let builder = {
        let mut builder = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = std::fs::DirBuilder::new();

    for path in missing.into_iter().rev() {
        match builder.create(path) {
            Ok(()) => {
                #[cfg(unix)]
                std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn open_private_lock_file(path: &Path) -> Result<File> {
    use std::os::unix::fs::MetadataExt as _;

    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;

    let fd = match rustix::fs::open(
        path,
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    ) {
        Ok(fd) => fd,
        Err(Errno::LOOP) => {
            return Err(Error::State(format!(
                "machines.json lock file {} must not be a symbolic link",
                path.display()
            )));
        }
        Err(error) => {
            return Err(Error::State(format!(
                "could not open machines.json lock file {}: {error}",
                path.display()
            )));
        }
    };
    let file = File::from(fd);
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(Error::State(format!(
            "machines.json lock file {} is not a regular file",
            path.display()
        )));
    }
    if metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(Error::State(format!(
            "machines.json lock file {} belongs to another user",
            path.display()
        )));
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(Error::State(format!(
            "machines.json lock file {} is open to group/others",
            path.display()
        )));
    }
    Ok(file)
}

#[cfg(not(unix))]
fn open_private_lock_file(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)?)
}

#[cfg(unix)]
fn open_existing_private_machines_file(path: &Path) -> Result<Option<File>> {
    use std::os::unix::fs::MetadataExt as _;

    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;

    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        match std::fs::symlink_metadata(parent) {
            Ok(_) => check_existing_parent_dir(parent)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }

    let fd = match rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => {
            return Err(Error::State(format!(
                "machines.json at {} must not be a symbolic link",
                path.display()
            )));
        }
        Err(error) => {
            return Err(Error::State(format!(
                "could not open machines.json at {}: {error}",
                path.display()
            )));
        }
    };
    let file = File::from(fd);
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(Error::State(format!(
            "machines.json at {} is not a regular file",
            path.display()
        )));
    }
    if metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(Error::State(format!(
            "machines.json at {} belongs to another user",
            path.display()
        )));
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(Error::State(format!(
            "machines.json at {} is readable or writable by group/others; use chmod 600",
            path.display()
        )));
    }
    Ok(Some(file))
}

#[cfg(unix)]
fn verify_existing_target(path: &Path) -> Result<()> {
    let _ = open_existing_private_machines_file(path)?;
    Ok(())
}

#[cfg(not(unix))]
fn verify_existing_target(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(Error::State(format!(
                    "machines.json at {} must not be a symbolic link",
                    path.display()
                )));
            }
            if !metadata.is_file() {
                return Err(Error::State(format!(
                    "machines.json at {} is not a regular file",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
fn read_private_machines_bytes_unix(path: &Path) -> Result<Option<Vec<u8>>> {
    let Some(file) = open_existing_private_machines_file(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(MAX_MACHINES_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MACHINES_FILE_BYTES {
        return Err(Error::State(format!(
            "machines.json at {} exceeds {MAX_MACHINES_FILE_BYTES} bytes",
            path.display()
        )));
    }
    Ok(Some(bytes))
}

#[cfg(not(unix))]
fn read_private_machines_bytes_non_unix(path: &Path) -> Result<Option<Vec<u8>>> {
    verify_existing_target(path)?;
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(Error::State(format!(
            "machines.json at {} is not a regular file",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_MACHINES_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MACHINES_FILE_BYTES {
        return Err(Error::State(format!(
            "machines.json at {} exceeds {MAX_MACHINES_FILE_BYTES} bytes",
            path.display()
        )));
    }
    Ok(Some(bytes))
}

fn write_temp_file(temp_path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(temp_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn sync_parent_dir(parent: &Path) {
    use rustix::fs::{Mode, OFlags};

    if let Ok(fd) = rustix::fs::open(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        let dir = File::from(fd);
        let _ = dir.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_parent: &Path) {}

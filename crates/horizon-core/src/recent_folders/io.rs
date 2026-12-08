//! Private regular-file reads and atomic `0600` writes for
//! `<horizon_home>/recent-folders.json`.

use std::fs::{File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::Path;

use uuid::Uuid;

use super::{MAX_RECENT_FOLDERS_BYTES, RecentFoldersError};

pub(super) fn read_recent_folders_bytes(path: &Path) -> Result<Option<Vec<u8>>, RecentFoldersError> {
    #[cfg(unix)]
    {
        read_recent_folders_bytes_unix(path)
    }
    #[cfg(not(unix))]
    {
        read_recent_folders_bytes_non_unix(path)
    }
}

pub(super) fn write_recent_folders_bytes(path: &Path, bytes: &[u8]) -> Result<(), RecentFoldersError> {
    let parent = parent_dir(path)?;
    prepare_parent_dir(parent)?;
    verify_existing_target(path)?;

    let temp_path = parent.join(format!(".recent-folders.{}.tmp", Uuid::new_v4()));
    if let Err(error) = write_temp_file(&temp_path, bytes) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(RecentFoldersError::Io {
            path: path.to_path_buf(),
            source: error,
        });
    }
    sync_parent_dir(parent);
    Ok(())
}

fn parent_dir(path: &Path) -> Result<&Path, RecentFoldersError> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => Ok(parent),
        _ => Err(RecentFoldersError::InvalidPath(path.to_path_buf())),
    }
}

#[cfg(unix)]
fn check_existing_parent_dir(parent: &Path) -> Result<(), RecentFoldersError> {
    use std::os::unix::fs::MetadataExt as _;

    let metadata = std::fs::symlink_metadata(parent).map_err(|source| RecentFoldersError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    if metadata.file_type().is_symlink() {
        return Err(RecentFoldersError::Symlink(parent.to_path_buf()));
    }
    if !metadata.is_dir() {
        return Err(RecentFoldersError::NotDirectory(parent.to_path_buf()));
    }
    if metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(RecentFoldersError::NotOwned(parent.to_path_buf()));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_existing_parent_dir(parent: &Path) -> Result<(), RecentFoldersError> {
    let metadata = std::fs::symlink_metadata(parent).map_err(|source| RecentFoldersError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    if metadata.file_type().is_symlink() {
        return Err(RecentFoldersError::Symlink(parent.to_path_buf()));
    }
    if !metadata.is_dir() {
        return Err(RecentFoldersError::NotDirectory(parent.to_path_buf()));
    }
    Ok(())
}

fn prepare_parent_dir(parent: &Path) -> Result<(), RecentFoldersError> {
    match std::fs::symlink_metadata(parent) {
        Ok(_) => check_existing_parent_dir(parent),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            create_private_dirs(parent).map_err(|source| RecentFoldersError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
            check_existing_parent_dir(parent)
        }
        Err(source) => Err(RecentFoldersError::Io {
            path: parent.to_path_buf(),
            source,
        }),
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
fn open_existing_private_file(path: &Path) -> Result<Option<File>, RecentFoldersError> {
    use std::os::unix::fs::MetadataExt as _;

    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;

    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        match std::fs::symlink_metadata(parent) {
            Ok(_) => check_existing_parent_dir(parent)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(RecentFoldersError::Io {
                    path: parent.to_path_buf(),
                    source,
                });
            }
        }
    }

    let fd = match rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => return Err(RecentFoldersError::Symlink(path.to_path_buf())),
        Err(error) => {
            return Err(RecentFoldersError::Io {
                path: path.to_path_buf(),
                source: std::io::Error::from_raw_os_error(error.raw_os_error()),
            });
        }
    };
    let file = File::from(fd);
    let metadata = file.metadata().map_err(|source| RecentFoldersError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !metadata.is_file() {
        return Err(RecentFoldersError::NotRegularFile(path.to_path_buf()));
    }
    if metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(RecentFoldersError::NotOwned(path.to_path_buf()));
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(RecentFoldersError::NotPrivate(path.to_path_buf()));
    }
    Ok(Some(file))
}

#[cfg(unix)]
fn verify_existing_target(path: &Path) -> Result<(), RecentFoldersError> {
    let _ = open_existing_private_file(path)?;
    Ok(())
}

#[cfg(not(unix))]
fn verify_existing_target(path: &Path) -> Result<(), RecentFoldersError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(RecentFoldersError::Symlink(path.to_path_buf()));
            }
            if !metadata.is_file() {
                return Err(RecentFoldersError::NotRegularFile(path.to_path_buf()));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(RecentFoldersError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

#[cfg(unix)]
fn read_recent_folders_bytes_unix(path: &Path) -> Result<Option<Vec<u8>>, RecentFoldersError> {
    let Some(file) = open_existing_private_file(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(MAX_RECENT_FOLDERS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| RecentFoldersError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.len() as u64 > MAX_RECENT_FOLDERS_BYTES {
        return Err(RecentFoldersError::TooLarge {
            path: path.to_path_buf(),
            limit: MAX_RECENT_FOLDERS_BYTES,
        });
    }
    Ok(Some(bytes))
}

#[cfg(not(unix))]
fn read_recent_folders_bytes_non_unix(path: &Path) -> Result<Option<Vec<u8>>, RecentFoldersError> {
    verify_existing_target(path)?;
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(RecentFoldersError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let metadata = file.metadata().map_err(|source| RecentFoldersError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !metadata.is_file() {
        return Err(RecentFoldersError::NotRegularFile(path.to_path_buf()));
    }
    let mut bytes = Vec::new();
    file.take(MAX_RECENT_FOLDERS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| RecentFoldersError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.len() as u64 > MAX_RECENT_FOLDERS_BYTES {
        return Err(RecentFoldersError::TooLarge {
            path: path.to_path_buf(),
            limit: MAX_RECENT_FOLDERS_BYTES,
        });
    }
    Ok(Some(bytes))
}

fn write_temp_file(temp_path: &Path, bytes: &[u8]) -> Result<(), RecentFoldersError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(temp_path).map_err(|source| RecentFoldersError::Io {
        path: temp_path.to_path_buf(),
        source,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|source| RecentFoldersError::Io {
                path: temp_path.to_path_buf(),
                source,
            })?;
    }
    file.write_all(bytes).map_err(|source| RecentFoldersError::Io {
        path: temp_path.to_path_buf(),
        source,
    })?;
    file.sync_all().map_err(|source| RecentFoldersError::Io {
        path: temp_path.to_path_buf(),
        source,
    })?;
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

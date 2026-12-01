//! Filesystem ownership, permission, symlink, and identity checks for `<horizon_home>/secrets`.

use std::fs;
use std::path::{Path, PathBuf};

use super::NamedSecretError;

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct FileIdentity {
    dev: u64,
    ino: u64,
}

#[cfg(not(unix))]
pub(super) type FileIdentity = ();

pub(super) fn store_error(path: &Path, reason: &str) -> NamedSecretError {
    NamedSecretError::Unavailable {
        reason: format!("secrets file {}: {reason}", path.display()),
    }
}

pub(super) fn prepare_parent_directory(file_path: &Path, create_if_missing: bool) -> Result<bool, NamedSecretError> {
    let Some(secrets_folder) = file_path.parent().filter(|parent| !parent.as_os_str().is_empty()) else {
        return Err(store_error(file_path, "path has no parent directory"));
    };
    if let Some(home_root) = secrets_folder.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        match fs::symlink_metadata(home_root) {
            Ok(meta) => check_home_root_metadata(home_root, &meta)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if !create_if_missing {
                    return Ok(false);
                }
                create_private_dirs(home_root).map_err(|err| store_error(home_root, &err.to_string()))?;
                let meta = fs::symlink_metadata(home_root).map_err(|err| store_error(home_root, &err.to_string()))?;
                check_home_root_metadata(home_root, &meta)?;
            }
            Err(error) => return Err(store_error(home_root, &error.to_string())),
        }
    }
    match fs::symlink_metadata(secrets_folder) {
        Ok(meta) => {
            check_secrets_dir_metadata(secrets_folder, &meta)?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if !create_if_missing {
                return Ok(false);
            }
            create_private_dirs(secrets_folder).map_err(|err| store_error(secrets_folder, &err.to_string()))?;
            let meta =
                fs::symlink_metadata(secrets_folder).map_err(|err| store_error(secrets_folder, &err.to_string()))?;
            check_secrets_dir_metadata(secrets_folder, &meta)?;
            Ok(true)
        }
        Err(error) => Err(store_error(secrets_folder, &error.to_string())),
    }
}

fn check_home_root_metadata(path: &Path, meta: &fs::Metadata) -> Result<(), NamedSecretError> {
    if meta.file_type().is_symlink() {
        return Err(store_error(path, "parent directory must not be a symbolic link"));
    }
    if !meta.is_dir() {
        return Err(store_error(path, "parent path is not a directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if meta.uid() != rustix::process::geteuid().as_raw() {
            return Err(store_error(path, "parent directory belongs to another user"));
        }
    }
    Ok(())
}

fn check_secrets_dir_metadata(path: &Path, meta: &fs::Metadata) -> Result<(), NamedSecretError> {
    if meta.file_type().is_symlink() {
        return Err(store_error(path, "secrets directory must not be a symbolic link"));
    }
    if !meta.is_dir() {
        return Err(store_error(path, "secrets path is not a directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if meta.uid() != rustix::process::geteuid().as_raw() {
            return Err(store_error(path, "secrets directory belongs to another user"));
        }
        if meta.mode() & 0o077 != 0 {
            return Err(store_error(
                path,
                "secrets directory is accessible to group or other users; use chmod 700",
            ));
        }
        if meta.mode() & 0o700 != 0o700 {
            return Err(store_error(
                path,
                "secrets directory must be readable, writable, and searchable by its owner; use chmod 700",
            ));
        }
    }
    Ok(())
}

fn create_private_dirs(dir: &Path) -> std::io::Result<()> {
    let mut missing = Vec::new();
    let mut current = Some(dir);
    while let Some(path) = current {
        if fs::symlink_metadata(path).is_ok() {
            break;
        }
        missing.push(path);
        current = path.parent().filter(|parent| !parent.as_os_str().is_empty());
    }
    #[cfg(unix)]
    let builder = {
        let mut builder = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = fs::DirBuilder::new();

    for path in missing.into_iter().rev() {
        match builder.create(path) {
            Ok(()) => {
                #[cfg(unix)]
                fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(super) fn check_sidecar_symlinks(path: &Path) -> Result<(), NamedSecretError> {
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let sidecar_path = PathBuf::from(sidecar);
        match fs::symlink_metadata(&sidecar_path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(store_error(&sidecar_path, "SQLite sidecar must not be a symbolic link"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(store_error(&sidecar_path, &error.to_string())),
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn check_existing_file_metadata(path: &Path) -> Result<Option<FileIdentity>, NamedSecretError> {
    use std::os::unix::fs::MetadataExt as _;

    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(store_error(path, &error.to_string())),
    };
    validate_file_metadata(path, &meta)?;
    Ok(Some(FileIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
    }))
}

#[cfg(not(unix))]
pub(super) fn check_existing_file_metadata(path: &Path) -> Result<Option<()>, NamedSecretError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(store_error(path, &error.to_string())),
    };
    if meta.file_type().is_symlink() {
        return Err(store_error(path, "must not be a symbolic link"));
    }
    if !meta.is_file() {
        return Err(store_error(path, "is not a regular file"));
    }
    Ok(Some(()))
}

#[cfg(unix)]
fn validate_file_metadata(path: &Path, meta: &fs::Metadata) -> Result<(), NamedSecretError> {
    use std::os::unix::fs::MetadataExt as _;

    if meta.file_type().is_symlink() {
        return Err(store_error(path, "must not be a symbolic link"));
    }
    if !meta.is_file() {
        return Err(store_error(path, "is not a regular file"));
    }
    if meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(store_error(path, "belongs to another user"));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(store_error(
            path,
            "is accessible to group or other users; use chmod 600",
        ));
    }
    if meta.mode() & 0o600 != 0o600 {
        return Err(store_error(
            path,
            "must be readable and writable by its owner; use chmod 600",
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn verify_existing_private_file(path: &Path) -> Result<Option<FileIdentity>, NamedSecretError> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    use std::os::unix::fs::MetadataExt as _;

    let fd = match rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => return Err(store_error(path, "must not be a symbolic link")),
        Err(error) => return Err(store_error(path, &error.to_string())),
    };
    let file = fs::File::from(fd);
    let meta = file.metadata().map_err(|err| store_error(path, &err.to_string()))?;
    validate_file_metadata(path, &meta)?;
    Ok(Some(FileIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
    }))
}

#[cfg(not(unix))]
pub(super) fn verify_existing_private_file(path: &Path) -> Result<Option<()>, NamedSecretError> {
    check_existing_file_metadata(path)
}

#[cfg(unix)]
pub(super) fn ensure_private_file(path: &Path) -> Result<FileIdentity, NamedSecretError> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    match rustix::fs::open(
        path,
        OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    ) {
        Ok(fd) => {
            let file = fs::File::from(fd);
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|err| store_error(path, &err.to_string()))?;
            let meta = file.metadata().map_err(|err| store_error(path, &err.to_string()))?;
            Ok(FileIdentity {
                dev: meta.dev(),
                ino: meta.ino(),
            })
        }
        Err(Errno::EXIST) => verify_existing_private_file(path)?
            .ok_or_else(|| store_error(path, "disappeared while verifying permissions")),
        Err(Errno::LOOP) => Err(store_error(path, "must not be a symbolic link")),
        Err(error) => Err(store_error(path, &error.to_string())),
    }
}

#[cfg(not(unix))]
pub(super) fn ensure_private_file(path: &Path) -> Result<(), NamedSecretError> {
    if check_existing_file_metadata(path)?.is_some() {
        return Ok(());
    }
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| store_error(path, &err.to_string()))?;
    drop(file);
    Ok(())
}
